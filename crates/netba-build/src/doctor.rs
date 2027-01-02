//! Explicit, project-local probes. Planning and normal builds never pay for
//! these subprocesses. Probes do not run build scripts or install toolchains.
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

#[derive(Serialize)]
pub struct Report {
    pub host: String,
    pub success: bool,
    pub projects: Vec<Project>,
}

#[derive(Serialize)]
pub struct Project {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub tools: BTreeMap<String, String>,
    pub targets: Vec<Check>,
    pub errors: Vec<String>,
}

#[derive(Serialize)]
pub struct Check {
    pub target: String,
    pub status: &'static str,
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

    fn check(&mut self, task: &Task, status: &'static str, detail: impl Into<String>) {
        self.targets.push(Check {
            target: task.target.clone(),
            status,
            detail: detail.into(),
        });
    }

    fn check_program(&mut self, task: &Task, program: &str, detail: String) {
        if installed(&task.root, program) {
            self.check(task, "ok", detail);
        } else {
            self.check(
                task,
                "error",
                format!("{detail} not found or not executable"),
            );
        }
    }

    fn rust(&mut self, tasks: &[Task]) -> Result<()> {
        let root = &tasks[0].root;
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
            let step = task.build.steps.last().unwrap();
            if let Some(linker) = step.env.get(&key).cloned().or_else(|| env::var(&key).ok()) {
                self.check_program(task, &linker, format!("{triple}, {key}={linker}"));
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

    fn go(&mut self, tasks: &[Task]) -> Result<()> {
        #[derive(Deserialize)]
        struct Platform {
            #[serde(rename = "GOOS")]
            os: String,
            #[serde(rename = "GOARCH")]
            arch: String,
            #[serde(rename = "CgoSupported")]
            cgo: bool,
        }
        let root = &tasks[0].root;
        if self.version(root, "go", &["version"]).is_none() {
            return Ok(());
        }
        let platforms: Vec<Platform> =
            serde_json::from_str(&probe(root, "go", &["tool", "dist", "list", "-json"])?)?;
        for task in tasks {
            let vars = &task.build.steps.last().unwrap().env;
            let (os, arch) = (&vars["GOOS"], &vars["GOARCH"]);
            let Some(platform) = platforms.iter().find(|p| p.os == *os && p.arch == *arch) else {
                self.check(
                    task,
                    "error",
                    format!("{os}/{arch} is unavailable in go tool dist list"),
                );
                continue;
            };
            let mut detail = format!("{os}/{arch}");
            if let Some(arm) = vars.get("GOARM") {
                detail.push_str(&format!(" GOARM={arm}"));
            }
            let cgo = match vars.get("CGO_ENABLED") {
                Some(v) => v == "1",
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
            let cc = match vars.get("CC").cloned().or_else(|| env::var("CC").ok()) {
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
            self.check_program(task, &cc, format!("{detail} CGO_ENABLED=1 CC={cc}"));
        }
        Ok(())
    }
}

impl Plan {
    pub fn doctor(&self, ui: impl Fn(&Path) -> Result<String> + Sync) -> Result<Report> {
        let groups = self.projects();
        let projects = scheduler::parallel(self.jobs, groups.len(), |i| {
            let tasks = groups[i];
            let t = &tasks[0];
            let mut project = Project {
                name: t.name.clone(),
                kind: t.kind,
                tools: BTreeMap::new(),
                targets: vec![],
                errors: vec![],
            };
            let result = match t.kind {
                Kind::Rust => project.rust(tasks),
                Kind::Go => project.go(tasks),
                Kind::Js | Kind::Ts => {
                    let manager = t.build.steps.first().map(|s| s.program.as_str());
                    if manager != Some("bun") || matches!(t.build.payload, Payload::Server { .. }) {
                        project.version(&t.root, "node", &["--version"]);
                    }
                    if let Some(manager) = manager {
                        project.version(&t.root, manager, &["--version"]);
                    }
                    Ok(())
                }
                Kind::Netbaui => ui(&t.root).map(|v| {
                    project.tools.insert("netbaui".into(), v);
                }),
                Kind::Workspace => unreachable!(),
            };
            if let Err(e) = result {
                project.errors.push(e.to_string())
            }
            for task in &tasks[project.targets.len()..] {
                if project.errors.is_empty() {
                    project.check(task, "ok", "Runtime available")
                } else {
                    project.check(task, "error", "Toolchain unavailable")
                }
            }
            Ok(project)
        })?;
        let success = projects
            .iter()
            .all(|p| p.errors.is_empty() && p.targets.iter().all(|t| t.status != "error"));
        Ok(Report {
            host: target::host(),
            success,
            projects,
        })
    }
}
