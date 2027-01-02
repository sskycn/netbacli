//! Each provider prepares one project's build for one target. No build
//! process runs during planning. Paths under the private stage are bound later.
mod go;
pub(crate) mod node;
pub(crate) mod rust;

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
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) env: BTreeMap<String, String>,
}

impl Step {
    fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            env: BTreeMap::new(),
        }
    }

    pub(crate) fn command(
        &self,
        root: &Path,
        binary: Option<&Path>,
        deps: Option<&Path>,
    ) -> Command {
        #[cfg(windows)]
        let program = match self.program.as_str() {
            "npm" | "pnpm" | "yarn" => format!("{}.cmd", self.program),
            _ => self.program.clone(),
        };
        #[cfg(not(windows))]
        let program = &self.program;
        let mut cmd = Command::new(program);
        if let Some(dir) = deps {
            cmd.env("NETBA_DEPS_DIR", dir);
        } else {
            cmd.env_remove("NETBA_DEPS_DIR");
        }
        cmd.env_remove("NETBA_CACHE_TOKEN")
            .current_dir(root)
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
    pub(crate) fn tool(&mut self, name: &str, tool: &str) -> Result<()> {
        let step = self.steps.last_mut().ok_or("Expected native build")?;
        match self.payload {
            Payload::Go => {
                step.env.insert("CGO_ENABLED".into(), "1".into());
                step.env.insert("CC".into(), tool.into());
            }
            Payload::Cargo { .. } => {
                let key = crate::target::linker_key(crate::target::rust_triple(name)?);
                step.env.insert(key, tool.into());
            }
            _ => return Err("Expected native build".into()),
        }
        Ok(())
    }

    pub fn configure(
        &mut self,
        target: &str,
        first: bool,
        threads: Option<&str>,
        project: &str,
    ) -> Result<()> {
        if !matches!(self.payload, Payload::Cargo { .. } | Payload::Go) {
            return Ok(());
        }
        if !first {
            self.steps.drain(..self.steps.len() - 1);
        }
        let build = self.steps.last_mut().unwrap();
        if matches!(self.payload, Payload::Go) {
            let (os, arch, arm) = crate::target::go_target(target)?;
            if let Some(arm) = arm {
                build.env.insert("GOARM".into(), arm.into());
            }
            if arch == "wasm" && build.env.get("CGO_ENABLED").is_some_and(|v| v == "1") {
                return Err("Go WebAssembly targets require cgo=false".into());
            }
            build.env.insert("GOOS".into(), os.into());
            build.env.insert("GOARCH".into(), arch.into());
            if target != crate::target::host() {
                // Android executables other than arm64 need the external linker.
                let external = os == "android" && arch != "arm64";
                let cgo = build
                    .env
                    .entry("CGO_ENABLED".into())
                    .or_insert_with(|| u8::from(external).to_string());
                if external && cgo == "0" {
                    return Err(format!("{target} needs CGO and the Android NDK").into());
                }
            }
        } else if target != crate::target::host() {
            let triple = crate::target::rust_triple(target)?;
            build.args.push(format!("--target={triple}"));
        } else {
            build.args.push("--target=host-tuple".into());
        }
        if let Some(threads) = threads {
            for step in &mut self.steps {
                if step.program == "cargo" {
                    // Cargo serializes builds sharing the same target directory.
                    // Keep a reusable cache per target and project.
                    let cache = std::env::var_os("CARGO_TARGET_DIR")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("target"))
                        .join("netba-release")
                        .join(target)
                        .join(project);
                    step.env.insert(
                        "CARGO_TARGET_DIR".into(),
                        cache
                            .to_str()
                            .ok_or("Expected UTF-8 Cargo target directory")?
                            .into(),
                    );
                    step.env.insert("CARGO_BUILD_JOBS".into(), threads.into());
                } else {
                    step.env.insert("GOMAXPROCS".into(), threads.into());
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

    pub(crate) fn has_build(&self) -> bool {
        !matches!(
            self.payload,
            Payload::Ui | Payload::Server { build: false, .. }
        )
    }

    pub(crate) fn needs_preparation(&self) -> bool {
        self.steps.len() > usize::from(self.has_build())
    }

    pub fn prepare_project(&self, root: &Path, deps: Option<&Path>) -> Result<()> {
        let before = self.steps.len() - usize::from(self.has_build());
        for step in &self.steps[..before] {
            run(&mut step.command(root, None, deps))?;
        }
        Ok(())
    }

    pub fn run(
        &self,
        root: &Path,
        stage: &Path,
        name: &str,
        target: &str,
        deps: Option<&Path>,
    ) -> Result<Vec<PathBuf>> {
        if !self.has_build() {
            return Ok(vec![]);
        }
        let build = self.steps.last().ok_or("Missing external build step")?;
        match &self.payload {
            Payload::Cargo { bins } => rust::build(build.command(root, None, deps), bins, target),
            Payload::Go => {
                let dir = stage.join("bin");
                fs::create_dir(&dir)?;
                let path = dir.join(format!("{name}{}", crate::target::suffix(target)));
                run(&mut build.command(root, Some(&path), deps))?;
                Ok(vec![path])
            }
            Payload::Static { .. } | Payload::Server { .. } => {
                run(&mut build.command(root, None, deps))?;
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
