//! Each provider prepares one project's build for one target. No build
//! process runs during planning. Paths under the private stage are bound later.
mod go;
mod node;
mod rust;

use crate::{Kind, Result, config::Config};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Serialize)]
pub(crate) struct Step {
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

#[derive(Serialize)]
#[serde(tag = "source", rename_all = "camelCase")]
pub(crate) enum Payload {
    Cargo { bins: Vec<String> },
    Go,
    Static { directory: PathBuf },
    Ui,
}

#[derive(Serialize)]
pub(crate) struct Build {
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
) -> Result<(Metadata, Build)> {
    if install && !matches!(kind, Kind::Js | Kind::Ts) {
        return Err("--install requires js or ts".into());
    }
    match kind {
        Kind::Rust => rust::prepare(root, cfg, test),
        Kind::Go => go::prepare(root, cfg, test),
        Kind::Js | Kind::Ts => node::prepare(root, cfg, test, install),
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
    pub fn bind(&mut self, name: &str, version: &str) {
        if matches!(self.payload, Payload::Go) {
            for step in &mut self.steps {
                for arg in &mut step.args {
                    *arg = arg.replace("${version}", version).replace("${name}", name);
                }
            }
        }
    }

    pub fn run(&self, root: &Path, stage: &Path, name: &str) -> Result<Vec<PathBuf>> {
        let (build, before) = self
            .steps
            .split_last()
            .ok_or("Missing external build step")?;
        for step in before {
            run(&mut step.command(root, None))?;
        }
        match &self.payload {
            Payload::Cargo { bins } => rust::build(build.command(root, None), bins),
            Payload::Go => {
                let dir = stage.join("bin");
                fs::create_dir(&dir)?;
                let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
                run(&mut build.command(root, Some(&path)))?;
                Ok(vec![path])
            }
            Payload::Static { .. } => {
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
