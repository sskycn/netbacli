//! Each provider prepares one project's build for one target. No build
//! process runs during planning. Paths under the private stage are bound later.
mod go;
mod node;
mod rust;

use crate::{Kind, Profile, Result, config::Config};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Serialize)]
pub struct Step {
    program: String,
    args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
}

impl Step {
    fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            env: BTreeMap::new(),
        }
    }

    fn command(&self, root: &Path, binary: Option<&Path>) -> Command {
        #[cfg(windows)]
        let program = match self.program.as_str() {
            "npm" | "pnpm" | "yarn" => format!("{}.cmd", self.program),
            _ => self.program.clone(),
        };
        #[cfg(not(windows))]
        let program = &self.program;
        let mut cmd = Command::new(program);
        cmd.current_dir(root)
            .args(self.args.iter().map(|s| match (s.as_str(), binary) {
                ("<stage>/binary", Some(path)) => path.as_os_str(),
                _ => std::ffi::OsStr::new(s),
            }))
            .envs(&self.env)
            .stdout(io::stderr());
        cmd
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "source", rename_all = "camelCase")]
pub enum Payload {
    Cargo {
        bins: Vec<String>,
    },
    Go,
    Static {
        directory: PathBuf,
    },
    Server {
        entry: PathBuf,
        directory: Option<PathBuf>,
        build: bool,
    },
    Ui,
}

#[derive(Clone, Serialize)]
pub struct Build {
    pub steps: Vec<Step>,
    #[serde(flatten)]
    pub payload: Payload,
}

#[derive(Default)]
pub(crate) struct Metadata {
    pub name: Option<String>,
    pub version: Option<String>,
}

pub(crate) fn prepare(
    root: &Path,
    kind: Kind,
    cfg: &Config,
    test: bool,
    install: bool,
    profile: Profile,
) -> Result<(Metadata, Build)> {
    if install && !matches!(kind, Kind::Js | Kind::Ts) {
        return Err("--install requires js or ts".into());
    }
    match kind {
        Kind::Rust => rust::prepare(root, cfg, test, profile),
        Kind::Go => go::prepare(root, cfg, test, profile),
        Kind::Js | Kind::Ts => node::prepare(root, cfg, test, install, profile),
        Kind::Workspace => Err("Use projects to define a workspace".into()),
        Kind::Netbaui => Ok((
            Metadata::default(),
            Build {
                steps: vec![],
                payload: Payload::Ui,
            },
        )),
    }
}

impl Build {
    pub fn configure(&mut self, target: &str, first: bool, parallelism: usize) -> Result<()> {
        if !matches!(self.payload, Payload::Cargo { .. } | Payload::Go) {
            return Ok(());
        }
        if !first {
            self.steps.drain(..self.steps.len() - 1);
        }
        let build = self.steps.last_mut().unwrap();
        if matches!(self.payload, Payload::Go) {
            let (os, arch) = target.split_once('-').unwrap();
            build.env.insert("GOOS".into(), os.into());
            build.env.insert("GOARCH".into(), arch.into());
            if target != crate::target::host() {
                build.env.entry("CGO_ENABLED".into()).or_insert("0".into());
            }
        } else if target != crate::target::host() {
            let triple = crate::target::rust_triple(target)?;
            build.args.push(format!("--target={triple}"));
        } else {
            build.args.push("--target=host-tuple".into());
        }
        if parallelism > 1 {
            let cpus = std::thread::available_parallelism().map_or(1, usize::from);
            let threads = (cpus / parallelism).max(1).to_string();
            for step in &mut self.steps {
                if step.program == "cargo" {
                    // Cargo serializes builds sharing the same target directory.
                    // Keep a reusable cache per platform for parallel releases.
                    let cache = std::env::var_os("CARGO_TARGET_DIR")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("target"))
                        .join("netba-release")
                        .join(target);
                    step.env.insert(
                        "CARGO_TARGET_DIR".into(),
                        cache
                            .to_str()
                            .ok_or("Expected UTF-8 Cargo target directory")?
                            .into(),
                    );
                    step.env.insert("CARGO_BUILD_JOBS".into(), threads.clone());
                } else {
                    step.env.insert("GOMAXPROCS".into(), threads.clone());
                }
            }
        }
        Ok(())
    }

    pub fn bind(&mut self, name: &str, version: &str) {
        if matches!(self.payload, Payload::Go) {
            for arg in &mut self.steps.last_mut().unwrap().args {
                if arg.starts_with("-ldflags=") {
                    *arg = arg.replace("${version}", version).replace("${name}", name);
                }
            }
        }
    }

    fn has_build(&self) -> bool {
        !matches!(
            self.payload,
            Payload::Ui | Payload::Server { build: false, .. }
        )
    }

    pub fn prepare_project(&self, root: &Path) -> Result<()> {
        let before = self.steps.len() - usize::from(self.has_build());
        for step in &self.steps[..before] {
            run(&mut step.command(root, None))?;
        }
        Ok(())
    }

    pub fn run(&self, root: &Path, stage: &Path, name: &str, target: &str) -> Result<Vec<PathBuf>> {
        if !self.has_build() {
            return Ok(vec![]);
        }
        let build = self.steps.last().ok_or("Missing external build step")?;
        match &self.payload {
            Payload::Cargo { bins } => rust::build(build.command(root, None), bins, target),
            Payload::Go => {
                let dir = stage.join("bin");
                fs::create_dir(&dir)?;
                let path = dir.join(format!("{name}{}", crate::target::suffix(target)));
                run(&mut build.command(root, Some(&path)))?;
                Ok(vec![path])
            }
            Payload::Static { .. } | Payload::Server { .. } => {
                run(&mut build.command(root, None))?;
                Ok(Vec::new())
            }
            Payload::Ui => Err("Use the UI adapter".into()),
        }
    }
}

fn run(cmd: &mut Command) -> Result<()> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let status = cmd
        .status()
        .map_err(|e| format!("Cannot run {program}: {e}"))?;
    if !status.success() {
        return Err(format!("{program} failed ({status})").into());
    }
    Ok(())
}
