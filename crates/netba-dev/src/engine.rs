use crate::{Plan, process::Process, watch};
use netba_build::{Kind, Result};
use serde_json::{Value, json};
use std::{
    io,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

struct Running {
    child: Process,
    // Keep each generation alive until after its process tree exits.
    _stage: Option<tempfile::TempDir>,
}

impl Plan {
    /// Drives one external service. All notifications are serialized on the
    /// caller's thread. Stopping also cancels an in-flight native build.
    pub fn supervise(self, stop: &AtomicBool, emit: impl FnMut(Value)) -> Result<()> {
        self.supervise_with(stop, emit, None)
    }

    pub(crate) fn supervise_with(
        mut self,
        stop: &AtomicBool,
        mut emit: impl FnMut(Value),
        slots: Option<&Slots>,
    ) -> Result<()> {
        let app = &self.launcher;
        let mut monitor = self
            .filter
            .take()
            .map(|filter| {
                watch::Monitor::start(&app.root, filter, Duration::from_millis(self.debounce))
            })
            .transpose()?;
        let mut running: Option<Running> = None;
        let start = Instant::now();
        let mut notify = |event: &str, mut data: Value| {
            data["event"] = json!(event);
            data["project"] = json!(app.name);
            data["type"] = json!(app.kind);
            data["elapsedMs"] = json!(start.elapsed().as_millis());
            emit(data);
        };
        notify("started", json!({"watchMode":self.mode}));
        let mut launch = true;
        let mut generation = 0;
        while !stop.load(Ordering::Relaxed) {
            if let Some(active) = &mut running
                && let Some(status) = active.child.status()?
            {
                notify(
                    "exited",
                    json!({"code":status.code(),"pid":active.child.pid()}),
                );
                running = None;
                if monitor.is_none() {
                    if !status.success() {
                        return Err(format!("Application exited ({status})").into());
                    }
                    break;
                }
            }
            if let Some(m) = &mut monitor
                && let Some(file) = m.take()?
            {
                notify("changed", json!({"path":file}));
                launch = true;
            }
            if !launch {
                thread::park_timeout(Duration::from_millis(80));
                continue;
            }
            launch = false;
            let stage = matches!(app.kind, Kind::Rust | Kind::Go)
                .then(|| tempfile::Builder::new().prefix("netba-dev-").tempdir())
                .transpose()?;
            let work = stage
                .as_ref()
                .map_or(app.root.as_path(), tempfile::TempDir::path);
            if let Some(mut cmd) = app.compiler(work)? {
                let _permit = if let Some(slots) = slots {
                    let Some(permit) = slots.acquire(stop) else {
                        break;
                    };
                    Some(permit)
                } else {
                    None
                };
                notify("building", json!({}));
                let mut compiler =
                    Process::spawn(&mut cmd).map_err(|e| format!("Cannot start compiler: {e}"))?;
                let status = loop {
                    if stop.load(Ordering::Relaxed) {
                        break None;
                    }
                    if let Some(status) = compiler.status()? {
                        break Some(status);
                    }
                    thread::park_timeout(Duration::from_millis(20));
                };
                let Some(status) = status else { break };
                if !status.success() {
                    let message = format!("Compilation failed ({status})");
                    if monitor.is_none() {
                        return Err(message.into());
                    }
                    notify(
                        "error",
                        json!({"message":message,"previousPid":running.as_ref().map(|s|s.child.pid())}),
                    );
                    continue;
                }
                notify("built", json!({}));
            }
            let mut command = match app.application(work) {
                Ok(command) => command,
                Err(e) if running.is_some() && monitor.is_some() => {
                    notify(
                        "error",
                        json!({"message":e.to_string(),"previousPid":running.as_ref().map(|s|s.child.pid())}),
                    );
                    continue;
                }
                Err(e) => return Err(e),
            };
            self.environment(&mut command);
            drop(running.take());
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let child = Process::spawn(&mut command).map_err(|e| {
                format!(
                    "Cannot start {}: {e}",
                    command.get_program().to_string_lossy()
                )
            })?;
            generation += 1;
            notify(
                if generation == 1 {
                    "running"
                } else {
                    "restarted"
                },
                json!({"pid":child.pid(),"generation":generation}),
            );
            running = Some(Running {
                child,
                _stage: stage,
            });
        }
        drop(running);
        notify("stopped", json!({}));
        Ok(())
    }

    fn environment(&self, cmd: &mut Command) {
        cmd.env("NETBA_DEV", "1")
            .env("NETBA_PROJECT", &self.launcher.name)
            .stdout(io::stderr());
        if let Some(port) = self.port {
            cmd.env("NETBA_PORT", port.to_string())
                .env("PORT", port.to_string());
        }
        if let Some(host) = &self.host {
            cmd.env("NETBA_HOST", host).env("HOST", host);
        }
    }
}

// Completed services never occupy compiler capacity. Rebuilds use the same
// budget as the first launch and release their permit on all error paths.
pub(crate) struct Slots {
    free: std::sync::Mutex<usize>,
    wake: std::sync::Condvar,
}
struct Permit<'a>(&'a Slots);
impl Slots {
    pub fn new(jobs: usize) -> Self {
        Self {
            free: std::sync::Mutex::new(jobs),
            wake: std::sync::Condvar::new(),
        }
    }
    fn acquire(&self, stop: &AtomicBool) -> Option<Permit<'_>> {
        let mut n = self.free.lock().unwrap();
        while *n == 0 && !stop.load(Ordering::Relaxed) {
            n = self
                .wake
                .wait_timeout(n, Duration::from_millis(100))
                .unwrap()
                .0;
        }
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        *n -= 1;
        Some(Permit(self))
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.wake.notify_one();
    }
}
