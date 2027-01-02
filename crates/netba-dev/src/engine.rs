use crate::{
    Plan, Target, docker,
    health::{Driver, Monitor},
    process::Process,
    watch,
};
use netba_build::{Kind, Result};
use serde_json::{Value, json};
use std::{
    io,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

// A crash retries the last successful command and native binary. Only source
// changes need another compiler slot or a new staging directory.
struct Program {
    command: Command,
    _stage: Option<tempfile::TempDir>,
}

struct Running {
    child: Process,
    lease: Option<docker::Lease>,
    monitor: Monitor,
}

impl Plan {
    pub fn supervise(mut self, stop: &AtomicBool, emit: impl FnMut(Value)) -> Result<()> {
        self.check_forwards()?;
        let driver = if let Some(probe) = &self.service.probe {
            // Do not count another application's listener as this project's readiness.
            std::net::TcpListener::bind(probe.address)
                .map_err(|e| format!("Cannot bind {}: {e}", probe.address))?;
            self.remote.is_none().then(Driver::new).transpose()?
        } else {
            None
        };
        self.supervise_with(stop, emit, None, driver.as_ref())
    }

    pub(crate) fn supervise_with(
        &mut self,
        stop: &AtomicBool,
        mut emit: impl FnMut(Value),
        slots: Option<&Slots>,
        driver: Option<&Driver>,
    ) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.supervise(self, stop, emit);
        }
        let service = &self.service;
        let check = service.probe.as_ref().zip(driver);
        let mut watcher = self
            .filter
            .clone()
            .map(|filter| {
                watch::Monitor::start(self.root(), filter, Duration::from_millis(self.debounce))
            })
            .transpose()?;
        let start = Instant::now();
        let mut notify = |event: &str, mut data: Value| {
            data["event"] = json!(event);
            data["project"] = json!(self.name());
            data["type"] = self.kind();
            data["elapsedMs"] = json!(start.elapsed().as_millis());
            emit(data);
        };
        notify("started", json!({"watchMode":self.mode}));
        // Drop the child before deleting its executable, including on errors.
        let mut program = None;
        let mut running: Option<Running> = None;
        let mut rebuild = true;
        let mut generation = 0u64;
        let mut attempt = 0;
        let mut retry_at = None;
        while !stop.load(Ordering::Acquire) {
            if let Some(active) = &mut running {
                let pid = active.child.pid();
                let failure = if let Some(status) = active.child.status()? {
                    service.set_ready(false);
                    notify("exited", json!({"code":status.code(),"pid":pid}));
                    if status.success() && check.is_none() && !service.required {
                        running = None;
                        if watcher.is_none() {
                            break;
                        }
                        continue;
                    }
                    Some(format!("Application exited ({status})"))
                } else if let Some((probe, driver)) = check {
                    let attached = active.monitor.ready_since.is_some()
                        || active.lease.as_mut().is_none_or(docker::Lease::attached);
                    match active.monitor.tick(probe, driver, stop, attached) {
                        Ok(true) => {
                            notify("ready", json!({"pid":pid,"generation":generation}));
                            service.set_ready(true);
                            None
                        }
                        Ok(_) => None,
                        Err(_) if stop.load(Ordering::Acquire) => break,
                        Err(e) => {
                            service.set_ready(false);
                            notify("unhealthy", json!({"pid":pid,"message":e.to_string()}));
                            Some(e.to_string())
                        }
                    }
                } else {
                    None
                };
                if let Some(reason) = failure {
                    let uptime = active
                        .monitor
                        .ready_since
                        .map_or(Duration::ZERO, |t| t.elapsed());
                    running = None;
                    if let Some(policy) = service.restart {
                        let Some(delay) = policy.delay(&mut attempt, uptime) else {
                            notify("failed", json!({"attempts":attempt,"message":reason}));
                            return Err(format!(
                                "{reason}. Restart budget exhausted after {attempt} retries"
                            )
                            .into());
                        };
                        notify(
                            "retrying",
                            json!({"attempt":attempt,"delayMs":delay.as_millis(),"message":reason}),
                        );
                        retry_at = Some(Instant::now() + delay);
                    } else if watcher.is_none() {
                        return Err(reason.into());
                    }
                }
            }
            if let Some(m) = &mut watcher
                && let Some(file) = m.take()?
            {
                notify("changed", json!({"path":file}));
                rebuild = true;
            }
            if self
                .changes
                .as_ref()
                .is_some_and(|signal| signal.swap(false, Ordering::AcqRel))
            {
                notify("changed", json!({}));
                rebuild = true;
            }
            let retry = retry_at.is_some_and(|deadline| Instant::now() >= deadline);
            if !rebuild && !retry {
                let idle = Duration::from_millis(50);
                thread::park_timeout(retry_at.map_or(idle, |t| {
                    idle.min(t.saturating_duration_since(Instant::now()))
                }));
                continue;
            }
            let next = if rebuild && self.app().is_some() {
                rebuild = false;
                let Some(next) = self.prepare(
                    stop,
                    slots,
                    &mut notify,
                    running.as_ref().map(|r| r.child.pid()),
                    watcher.is_some() || self.changes.is_some(),
                )?
                else {
                    continue;
                };
                Some(next)
            } else {
                None
            };
            if !service.wait(stop, || {
                notify("waiting", json!({"dependsOn":service.names()}))
            }) {
                break;
            }
            if let Some(next) = next {
                service.set_ready(false);
                drop(running.take());
                program = Some(next);
                attempt = 0;
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            retry_at = None;
            rebuild = false;
            let (child, lease) = match &self.target {
                Target::Container(c) => {
                    let (child, lease) = c.launch(self)?;
                    (child, Some(lease))
                }
                Target::App(app) => {
                    let cmd = &mut program.as_mut().ok_or("Missing service command")?.command;
                    let child =
                        Process::launch(cmd, &app.name, self.log.as_ref(), false).map_err(|e| {
                            format!("Cannot start {}: {e}", cmd.get_program().to_string_lossy())
                        })?;
                    (child, None)
                }
            };
            generation += 1;
            let pid = child.pid();
            notify(
                if generation == 1 {
                    "running"
                } else {
                    "restarted"
                },
                json!({"pid":pid,"generation":generation}),
            );
            let mut monitor = Monitor::new(service.timeout_ms);
            if check.is_none()
                && (service.required || service.restart.is_some() || self.log.is_some())
            {
                monitor.ready_since = Some(Instant::now());
                notify("ready", json!({"pid":pid,"generation":generation}));
                service.set_ready(true);
            }
            running = Some(Running {
                child,
                monitor,
                lease,
            });
        }
        service.set_ready(false);
        if let Some(active) = &mut running
            && let Some(lease) = &mut active.lease
            && active.child.status()?.is_none()
            && let Err(e) = lease.stop()
        {
            notify("warning", json!({"message":e.to_string()}));
            return Err(e);
        }
        drop(running);
        notify("stopped", json!({}));
        Ok(())
    }

    fn prepare(
        &self,
        stop: &AtomicBool,
        slots: Option<&Slots>,
        notify: &mut impl FnMut(&str, Value),
        previous: Option<u32>,
        watching: bool,
    ) -> Result<Option<Program>> {
        let app = self.app().ok_or("Expected application")?;
        let stage = matches!(app.kind, Kind::Rust | Kind::Go)
            .then(|| tempfile::Builder::new().prefix("netba-dev-").tempdir())
            .transpose()?;
        let work = stage
            .as_ref()
            .map_or(app.root.as_path(), tempfile::TempDir::path);
        if let Some(mut cmd) = app.compiler(work)? {
            let _permit = if let Some(slots) = slots {
                let Some(permit) = slots.acquire(stop) else {
                    return Ok(None);
                };
                Some(permit)
            } else {
                None
            };
            notify("building", json!({}));
            let mut compiler = Process::launch(
                &mut cmd,
                &app.name,
                self.log.as_ref(),
                app.kind == Kind::Rust,
            )
            .map_err(|e| format!("Cannot start compiler: {e}"))?;
            let status = loop {
                if stop.load(Ordering::Acquire) {
                    return Ok(None);
                }
                if let Some(status) = compiler.status()? {
                    break status;
                }
                thread::park_timeout(Duration::from_millis(20));
            };
            if !status.success() {
                let message = format!("Compilation failed ({status})");
                if !watching {
                    return Err(message.into());
                }
                notify("error", json!({"message":message,"previousPid":previous}));
                return Ok(None);
            }
            notify("built", json!({}));
        }
        let mut command = match app.application(work) {
            Ok(command) => command,
            Err(e) if previous.is_some() && watching => {
                notify(
                    "error",
                    json!({"message":e.to_string(),"previousPid":previous}),
                );
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        self.environment(&mut command);
        Ok(Some(Program {
            command,
            _stage: stage,
        }))
    }

    fn environment(&self, cmd: &mut Command) {
        cmd.envs(&self.vars)
            .env("NETBA_DEV", "1")
            .env("NETBA_PROJECT", self.name())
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
