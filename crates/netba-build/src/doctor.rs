//! Local and worker toolchain inspection. Never execute project scripts.
use crate::{Kind, Plan, Result, Task, providers::Payload, scheduler, target};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Seek},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
pub struct Report {
    pub host: String,
    pub cpus: usize,
    #[serde(rename = "loadMilli", default)]
    pub load_milli: Option<u32>,
    pub success: bool,
    pub projects: Vec<Project>,
}

#[derive(Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub tools: BTreeMap<String, String>,
    pub targets: Vec<Check>,
    pub errors: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Check {
    pub target: String,
    pub status: String,
    pub detail: String,
}

// Use anonymous files so a noisy wrapper cannot block on a full pipe.
// Never print arbitrary tool output as part of a machine-readable error.
fn probe(root: &Path, program: &str, args: &[&str]) -> Result<String> {
    #[cfg(windows)]
    let program = match program {
        "npm" => "npm.cmd",
        "pnpm" => "pnpm.cmd",
        "yarn" => "yarn.cmd",
        v => v,
    };
    let mut out = tempfile::tempfile()?;
    let mut child = Command::new(program)
        .env_remove("NETBA_CACHE_TOKEN")
        .args(args)
        .current_dir(root)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env("GOTOOLCHAIN", "local")
        .env("GOPROXY", "off")
        .env("COREPACK_ENABLE_NETWORK", "0")
        .env("npm_config_offline", "true")
        .env("pnpm_config_offline", "true")
        .env("npm_config_update_notifier", "false")
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Cannot run {program}: {e}"))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(format!("{program} {} failed ({status})", args.join(" ")).into());
            }
            break;
        }
        if start.elapsed() >= Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} probe timed out").into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    out.rewind()?;
    let mut text = String::new();
    out.take(128 * 1024).read_to_string(&mut text)?;
    if text.trim().is_empty() {
        return Err(format!("No output from {program}").into());
    }
    Ok(text.trim().into())
}

// Linkers and C compilers can be arbitrary operator-supplied programs.
// Check the path only. Do not execute them or infer their target ABI.
fn installed(root: &Path, program: &str) -> bool {
    fn executable(path: &Path) -> bool {
        let Ok(m) = path.metadata() else { return false };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if m.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        m.is_file()
    }
    let found = |file: &Path| {
        #[cfg(windows)]
        if file.extension().is_none()
            && ["exe", "cmd", "bat"]
                .iter()
                .any(|ext| executable(&file.with_extension(ext)))
        {
            return true;
        }
        executable(file)
    };
    if Path::new(program).components().count() > 1 {
        return found(&root.join(program));
    }
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .any(|dir| found(&root.join(dir).join(program)))
}

impl Project {
    fn version(&mut self, root: &Path, program: &str, args: &[&str]) -> Option<String> {
        match probe(root, program, args) {
            Ok(text) => {
                self.tools.insert(
                    program.into(),
                    text.lines().next().unwrap().chars().take(200).collect(),
                );
                Some(text)
            }
            Err(e) => {
                self.errors.push(e.to_string());
                None
            }
        }
    }

    fn check(&mut self, task: &Spec, status: &'static str, detail: impl Into<String>) {
        self.targets.push(Check {
            target: task.target.clone(),
            status: status.into(),
            detail: detail.into(),
        });
    }

    fn check_program(&mut self, root: &Path, task: &Spec, program: &str, detail: String) {
        if installed(root, program) {
            self.check(task, "ok", detail);
        } else {
            self.check(
                task,
                "error",
                format!("{detail} not found or not executable"),
            );
        }
    }

    fn rust(&mut self, root: &Path, tasks: &[Spec]) -> Result<()> {
        self.version(root, "cargo", &["--version"]);
        let compiler = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let Some(version) = self.version(root, &compiler, &["-vV"]) else {
            return Ok(());
        };
        if !self.errors.is_empty() {
            return Ok(());
        }
        let host = version
            .lines()
            .find_map(|s| s.strip_prefix("host: "))
            .ok_or("Missing rustc host triple")?;
        let sysroot = probe(root, &compiler, &["--print", "sysroot"])?;
        for task in tasks {
            let triple = if task.target == target::host() {
                host
            } else {
                target::rust_triple(&task.target)?
            };
            let lib = Path::new(&sysroot)
                .join("lib/rustlib")
                .join(triple)
                .join("lib");
            let stdlib = fs::read_dir(lib).is_ok_and(|entries| {
                entries.flatten().any(|file| {
                    let name = file.file_name();
                    let name = name.to_string_lossy();
                    (name.starts_with("libstd-") || name.starts_with("std-"))
                        && name.ends_with(".rlib")
                })
            });
            if !stdlib {
                self.check(
                    task,
                    "error",
                    format!(
                        "Missing Rust standard library. Install with rustup target add {triple}"
                    ),
                );
                continue;
            }
            let key = target::linker_key(triple);
            if let Some(linker) = task.tool.clone().or_else(|| env::var(&key).ok()) {
                self.check_program(root, task, &linker, format!("{triple}, {key}={linker}"));
            } else if triple != host && !triple.starts_with("wasm32-") {
                self.check(
                    task,
                    "warning",
                    format!("{triple} installed. Verify the SDK and linker in Cargo configuration or {key}"),
                );
            } else {
                self.check(task, "ok", format!("{triple} standard library installed"));
            }
        }
        Ok(())
    }

    fn go(&mut self, root: &Path, tasks: &[Spec]) -> Result<()> {
        #[derive(Deserialize)]
        struct Platform {
            #[serde(rename = "GOOS")]
            os: String,
            #[serde(rename = "GOARCH")]
            arch: String,
            #[serde(rename = "CgoSupported")]
            cgo: bool,
        }
        if self.version(root, "go", &["version"]).is_none() {
            return Ok(());
        }
        let platforms: Vec<Platform> =
            serde_json::from_str(&probe(root, "go", &["tool", "dist", "list", "-json"])?)?;
        for task in tasks {
            let (os, arch, arm) = target::go_target(&task.target)?;
            let Some(platform) = platforms.iter().find(|p| p.os == os && p.arch == arch) else {
                self.check(
                    task,
                    "error",
                    format!("{os}/{arch} is unavailable in go tool dist list"),
                );
                continue;
            };
            let mut detail = format!("{os}/{arch}");
            if let Some(arm) = arm {
                detail.push_str(&format!(" GOARM={arm}"));
            }
            let cgo = match task.cgo {
                Some(v) => v,
                None => probe(root, "go", &["env", "CGO_ENABLED"])? == "1",
            };
            if !cgo {
                self.check(task, "ok", format!("{detail} CGO_ENABLED=0"));
                continue;
            }
            if !platform.cgo {
                self.check(task, "error", format!("{detail} does not support CGO"));
                continue;
            }
            let cc = match task.tool.clone().or_else(|| env::var("CC").ok()) {
                Some(tool) => tool,
                None if task.target == target::host() => probe(root, "go", &["env", "CC"])?,
                None => {
                    self.check(
                        task,
                        "error",
                        format!("Set go.compilers or CC for {detail} with CGO"),
                    );
                    continue;
                }
            };
            self.check_program(root, task, &cc, format!("{detail} CGO_ENABLED=1 CC={cc}"));
        }
        Ok(())
    }
}

// Send only tool requirements. No source, build commands or user environment.
#[derive(Serialize, Deserialize)]
struct Spec {
    target: String,
    tool: Option<String>,
    cgo: Option<bool>,
    coordinator: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Need {
    name: String,
    kind: Kind,
    server: bool,
    manager: Option<String>,
    targets: Vec<Spec>,
}

impl Need {
    pub(crate) fn runtime(name: &str, kind: Kind, manager: Option<String>) -> Self {
        let host = target::host();
        Self {
            name: name.into(),
            kind,
            manager,
            server: false,
            targets: vec![Spec {
                target: if kind == Kind::Netbaui {
                    "web".into()
                } else {
                    host.clone()
                },
                tool: None,
                cgo: None,
                coordinator: host,
            }],
        }
    }
    pub fn from_tasks(tasks: &[Task]) -> Self {
        let t = &tasks[0];
        let manager = matches!(t.kind, Kind::Js | Kind::Ts)
            .then(|| t.build.steps.first().map(|s| s.program.clone()))
            .flatten();
        Self {
            name: t.name.clone(),
            kind: t.kind,
            server: matches!(t.build.payload, Payload::Server { .. }),
            manager,
            targets: tasks
                .iter()
                .map(|task| {
                    let env = task.build.steps.last().map(|s| &s.env);
                    let tool = env.and_then(|vars| match task.kind {
                        Kind::Rust => vars
                            .iter()
                            .find(|(k, _)| k.ends_with("_LINKER"))
                            .map(|(_, v)| v.clone()),
                        Kind::Go => vars.get("CC").cloned(),
                        _ => None,
                    });
                    Spec {
                        target: task.target.clone(),
                        tool,
                        coordinator: target::host(),
                        cgo: env.and_then(|e| e.get("CGO_ENABLED")).map(|s| s == "1"),
                    }
                })
                .collect(),
        }
    }

    pub fn inspect(
        &self,
        root: &Path,
        worker: bool,
        ui: impl FnOnce(&Path) -> Result<String>,
    ) -> Project {
        let mut project = Project {
            name: self.name.clone(),
            kind: self.kind,
            tools: BTreeMap::new(),
            targets: vec![],
            errors: vec![],
        };
        let result = match self.kind {
            Kind::Rust => project.rust(root, &self.targets),
            Kind::Go => project.go(root, &self.targets),
            Kind::Js | Kind::Ts => {
                let manager = self.manager.as_deref();
                if manager != Some("bun") || self.server {
                    project.version(root, "node", &["--version"]);
                }
                match manager {
                    Some(m @ ("bun" | "npm" | "pnpm" | "yarn")) => {
                        project.version(root, m, &["--version"]);
                        Ok(())
                    }
                    None => Ok(()),
                    _ => Err("Invalid package manager".into()),
                }
            }
            Kind::Netbaui => ui(root).map(|v| {
                project.tools.insert("netbaui".into(), v);
            }),
            Kind::Workspace => Err("Expected a project type".into()),
        };
        if let Err(e) = result {
            project.errors.push(e.to_string())
        }
        for task in &self.targets[project.targets.len()..] {
            if project.errors.is_empty() {
                project.check(task, "ok", "Runtime available")
            } else {
                project.check(task, "error", "Toolchain unavailable")
            }
        }
        for (task, check) in self.targets.iter().zip(&mut project.targets) {
            if worker
                && task.coordinator != target::host()
                && (self.server || self.kind == Kind::Go && task.cgo != Some(false))
                && check.status != "error"
            {
                check.status = "error".into();
                check.detail = "Build requires matching host ABI".into();
            }
        }
        project
    }
}

impl Report {
    /// Check a shared workspace tool once, regardless of the number of users.
    pub fn workspace_tool(&mut self, root: &Path, program: &str, args: &[&str]) {
        let mut project = Project {
            name: program.into(),
            kind: Kind::Workspace,
            tools: BTreeMap::new(),
            targets: vec![],
            errors: vec![],
        };
        project.version(root, program, args);
        self.success &= project.errors.is_empty();
        self.projects.push(project);
    }

    pub fn new(projects: Vec<Project>) -> Self {
        let success = projects
            .iter()
            .all(|p| p.errors.is_empty() && p.targets.iter().all(|t| t.status != "error"));
        Self {
            host: target::host(),
            load_milli: load_milli(),
            cpus: std::thread::available_parallelism().map_or(1, usize::from),
            success,
            projects,
        }
    }
}

impl Plan {
    pub fn doctor(&self, ui: impl Fn(&Path) -> Result<String> + Sync) -> Result<Report> {
        let groups = self.projects();
        Ok(Report::new(scheduler::parallel(
            self.jobs,
            groups.len(),
            |i| {
                let tasks = groups[i];
                Ok(Need::from_tasks(tasks).inspect(&tasks[0].root, false, &ui))
            },
        )?))
    }
}

// Linux one-minute run queue average in thousandths. Other platforms use
// in-flight work and measured service time without spawning a sampler.
pub(crate) fn load_milli() -> Option<u32> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let data = fs::read_to_string("/proc/loadavg").ok()?;
    let load = data.split_whitespace().next()?.parse::<f64>().ok()?;
    Some((load * 1000.) as u32)
}
