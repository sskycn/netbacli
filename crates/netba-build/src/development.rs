//! Host-only adapters. Development can use a package with no production
//! build script and must never activate release workers, archives or caches.
use crate::{
    Kind, Options, Profile, Result, Task,
    config::{self, Config},
    doctor::Need,
    providers::{self, Step},
};
use serde_json::Value;
use std::{
    fs,
    io::BufReader,
    path::{Path, PathBuf},
    process::Command,
};

/// Shared, bounded transport primitives for authenticated SSH workers.
pub mod transfer {
    pub use crate::cache::wire::{bytes, field, read_files, validate_name, write_files};
    pub use crate::remote::ssh::{absolute, destination};
    pub use crate::worker::delta::hash;
}

pub struct Project {
    pub root: PathBuf,
    pub kind: Kind,
    pub settings: Option<Value>,
    config: Config,
}

pub enum Layout {
    Single(Box<Project>),
    Workspace {
        settings: Option<Value>,
        members: Vec<Project>,
    },
}

impl Layout {
    pub fn load(root: &Path, kind: Option<Kind>) -> Result<Self> {
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err("Expected a project directory".into());
        }
        let mut config = Config::read(&root, None, false)?;
        if config.projects.is_none() {
            return Ok(Self::Single(Box::new(Project::from_config(
                root, config, kind,
            )?)));
        }

        // Reuse build's name/path/containment checks. Only build needs
        // topological order and build dependencies, so retain declaration order.
        let opts = Options {
            kind,
            ..Default::default()
        };
        let mut roots = crate::graph::members(&root, &config, &opts, true)?
            .into_iter()
            .map(|(dir, c, _)| (c.name.clone(), dir))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut members = Vec::with_capacity(roots.len());
        for mut member in config.projects.take().unwrap() {
            let dir = roots
                .remove(&member.name)
                .ok_or("Missing development member")?;
            member.path = None;
            member.depends_on.clear();
            members.push(Project::from_config(dir, member, None)?);
        }
        Ok(Self::Workspace {
            settings: config.dev,
            members,
        })
    }
}

// The remote host resolves a fresh native launcher. Only send provider
// settings, never the workspace manifest, dev variables or release settings.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Recipe {
    kind: Kind,
    version: Option<String>,
    rust: Option<config::Rust>,
    go: Option<config::Go>,
    node: Option<config::Node>,
}
impl Recipe {
    pub fn restore(self, root: PathBuf, name: String) -> Result<Project> {
        let config = Config {
            name: Some(name),
            version: self.version,
            rust: self.rust,
            go: self.go,
            node: self.node,
            ..Default::default()
        };
        Project::from_config(root, config, Some(self.kind))
    }
}
impl Project {
    pub fn recipe(&self) -> Recipe {
        let c = &self.config;
        Recipe {
            kind: self.kind,
            version: c.version.clone(),
            rust: c.rust.clone(),
            go: c.go.clone(),
            node: c.node.clone(),
        }
    }
    fn from_config(root: PathBuf, mut config: Config, kind: Option<Kind>) -> Result<Self> {
        let kind = match kind.or(config.kind) {
            Some(k) => k,
            None => config::detect(&root)?,
        };
        config.validate(kind)?;
        Ok(Self {
            root,
            kind,
            settings: config.dev.take(),
            config,
        })
    }

    pub fn name(&self) -> Option<&str> {
        self.config.name.as_deref()
    }

    pub fn server(&self) -> bool {
        matches!(
            self.config
                .node
                .as_ref()
                .and_then(|node| node.kind.as_deref()),
            Some("service" | "server")
        )
    }

    pub fn prepare(mut self, bin: Option<String>, script: Option<&str>) -> Result<Launcher> {
        let kind = self.kind;
        let mut name = self.config.name.clone();
        let driver = match kind {
            Kind::Rust | Kind::Go => {
                if kind == Kind::Rust {
                    let rust = self.config.rust.get_or_insert_default();
                    // Allow Cargo to update the lockfile when a dependency is
                    // edited, unless the operator explicitly requires --locked.
                    rust.locked.get_or_insert(false);
                    if let Some(bin) = bin {
                        rust.bins = vec![bin];
                    }
                    if rust.bins.len() > 1 {
                        return Err("Select one Rust binary with --bin NAME".into());
                    }
                }
                let target = crate::host();
                let opts = Options {
                    kind: Some(kind),
                    targets: vec![target.clone()],
                    ..Default::default()
                };
                let (mut tasks, version) = crate::plan::expand(
                    &self.root,
                    &self.config,
                    &opts,
                    Profile::Debug,
                    false,
                    false,
                )?;
                let mut task = tasks.pop().ok_or("Expected one native task")?;
                task.build.configure(&target, true, None, &task.name)?;
                task.build.bind(
                    &task.name,
                    self.config
                        .version
                        .as_deref()
                        .or(version.as_deref())
                        .unwrap_or("dev"),
                );
                name = Some(task.name.clone());
                Driver::Native(Box::new(task))
            }
            Kind::Js | Kind::Ts => {
                let (pkg, step, script) =
                    providers::node::development(&self.root, &self.config, script)?;
                name = name.or(pkg);
                Driver::Node { step, script }
            }
            Kind::Netbaui => Driver::Ui,
            Kind::Workspace => return Err("Use --project DIR to select one project".into()),
        };
        let name = name.unwrap_or_else(|| crate::plan::default_name(&self.root));
        crate::component(&name)?;
        Ok(Launcher {
            root: self.root,
            name,
            kind,
            driver,
        })
    }
}

pub struct Launcher {
    pub root: PathBuf,
    pub name: String,
    pub kind: Kind,
    driver: Driver,
}
enum Driver {
    Native(Box<Task>),
    Node { step: Step, script: Option<String> },
    Ui,
}

impl Launcher {
    pub fn script(&self) -> Option<&str> {
        if let Driver::Node { script, .. } = &self.driver {
            script.as_deref()
        } else {
            None
        }
    }
    /// A bare Vite command does not read PORT. In a workspace it must
    /// listen on the exact planned socket, including on a port conflict.
    pub fn bind_vite(&mut self, address: std::net::SocketAddr) {
        if let Driver::Node {
            step,
            script: Some(script),
        } = &mut self.driver
            && matches!(script.trim(), "vite" | "vite dev" | "vite serve")
        {
            if step.program == "npm" {
                step.args.push("--".into());
            }
            step.args.extend([
                "--host".into(),
                address.ip().to_string(),
                "--port".into(),
                address.port().to_string(),
                "--strictPort".into(),
            ]);
        }
    }

    pub fn steps(&self) -> Value {
        match &self.driver {
            Driver::Native(t) => serde_json::json!(t.build.steps),
            Driver::Node { step, .. } => serde_json::json!([step]),
            Driver::Ui => serde_json::json!([]),
        }
    }
    pub fn doctor(&self, ui: impl FnOnce(&Path) -> Result<String>) -> crate::DoctorReport {
        let need = match &self.driver {
            Driver::Native(t) => Need::from_tasks(std::slice::from_ref(t)),
            Driver::Node { step, .. } => Need::runtime(
                &self.name,
                self.kind,
                (step.program != "node").then(|| step.program.clone()),
            ),
            Driver::Ui => Need::runtime(&self.name, self.kind, None),
        };
        crate::DoctorReport::new(vec![need.inspect(&self.root, false, ui)])
    }

    pub fn compiler(&self, stage: &Path) -> Result<Option<Command>> {
        let Driver::Native(task) = &self.driver else {
            return Ok(None);
        };
        let binary = stage.join(format!("app{}", std::env::consts::EXE_SUFFIX));
        let mut command = task.build.steps.last().ok_or("Missing compiler")?.command(
            &self.root,
            Some(&binary),
            None,
        );
        if self.kind == Kind::Rust {
            command.stdout(fs::File::create(stage.join("cargo.jsonl"))?);
        }
        Ok(Some(command))
    }

    pub fn application(&self, stage: &Path) -> Result<Command> {
        match &self.driver {
            Driver::Native(_) => {
                // Run a private copy so a live process never locks Cargo's next output.
                let binary = stage.join(format!("app{}", std::env::consts::EXE_SUFFIX));
                if self.kind == Kind::Rust {
                    let file = fs::File::open(stage.join("cargo.jsonl"))?;
                    let paths = providers::rust::artifacts(BufReader::new(file))?;
                    fs::remove_file(stage.join("cargo.jsonl"))?;
                    let [path] = paths.as_slice() else {
                        return Err("Expected one Rust binary. Select one with --bin NAME".into());
                    };
                    fs::copy(path, &binary)?;
                }
                let mut command = Command::new(binary);
                command.current_dir(&self.root);
                Ok(command)
            }
            Driver::Node { step, .. } => Ok(step.command(&self.root, None, None)),
            Driver::Ui => Err("NetbaUI uses an embedded preview".into()),
        }
    }
}
