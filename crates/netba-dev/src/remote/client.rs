//! Keep source transfers off the control path. Closing stdin asks the remote
//! worker to reap its child tree. A bounded grace period covers stuck SSH I/O.
use super::{Remote, receive, sync};
use crate::{Plan, process::Process};
use netba_build::Result;
use serde_json::{Value, json};
use std::{
    io::{BufReader, BufWriter},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

impl Remote {
    pub(crate) fn supervise(
        &self,
        plan: &Plan,
        stop: &AtomicBool,
        mut emit: impl FnMut(Value),
    ) -> Result<()> {
        let mut attempts = 0;
        let mut notify = |mut value: Value| {
            value["project"] = json!(plan.name());
            value["type"] = plan.kind();
            emit(value);
        };
        let mut generation = 0;
        while plan.service.wait(stop, || {
            notify(json!({"event":"waiting","dependsOn":plan.service.names()}))
        }) {
            let mut since = None;
            let mut failure = None;
            let result = self.connect(plan, stop, |mut data| {
                match data["event"].as_str() {
                    Some("ready") => {
                        since = Some(Instant::now());
                        plan.service.set_ready(true);
                    }
                    Some("running" | "restarted") => {
                        plan.service.set_ready(false);
                        generation += 1;
                        if generation > 1 {
                            data["event"] = json!("restarted");
                        }
                        data["generation"] = json!(generation);
                    }
                    Some("unhealthy" | "exited" | "stopped") => plan.service.set_ready(false),
                    Some("failed") => {
                        failure = data["message"].as_str().map(str::to_owned);
                        return;
                    }
                    _ => {}
                }
                notify(data);
            });
            plan.service.set_ready(false);
            if stop.load(Ordering::Acquire) {
                break;
            }
            let reason = failure.unwrap_or_else(|| {
                result
                    .err()
                    .map_or_else(|| "Remote service disconnected".into(), |e| e.to_string())
            });
            let uptime = since.map_or(Duration::ZERO, |t| t.elapsed());
            let Some(delay) = plan
                .service
                .restart
                .and_then(|p| p.delay(&mut attempts, uptime))
            else {
                notify(json!({"event":"failed","attempts":attempts,"message":reason}));
                return Err(reason.into());
            };
            notify(
                json!({"event":"retrying","attempt":attempts,"delayMs":delay.as_millis(),"message":reason}),
            );
            let deadline = Instant::now() + delay;
            while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::park_timeout(
                    Duration::from_millis(50)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
        }
        notify(json!({"event":"stopped"}));
        Ok(())
    }

    fn connect(&self, plan: &Plan, stop: &AtomicBool, mut emit: impl FnMut(Value)) -> Result<()> {
        let mut command = Command::new("ssh");
        command.args(self.args(plan, false));
        let (mut ssh, input, output) =
            Process::channel(&mut command, plan.name(), plan.log.as_ref())?;
        let pid = ssh.pid();
        emit(json!({"event":"connecting","pid":pid,"host":self.host}));
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            let (tx, rx) = mpsc::channel::<Result<Value>>();
            let (inventory, initial) = mpsc::channel();
            let reader = tx.clone();
            scope.spawn(move || {
                let read = || -> Result<()> {
                    let mut stream = BufReader::new(output);
                    inventory
                        .send(receive(&mut stream)?)
                        .map_err(|_| "Upload cancelled")?;
                    loop {
                        let value: Value = receive(&mut stream)?;
                        if !value.is_object() {
                            return Err("Invalid remote event".into());
                        }
                        if reader.send(Ok(value)).is_err() {
                            break;
                        }
                    }
                    Ok(())
                };
                if let Err(e) = read() {
                    let _ = reader.send(Err(
                        format!("SSH channel on {} closed: {e}", self.host).into()
                    ));
                }
            });
            let cancel = &done;
            scope.spawn(move || {
                if let Err(e) = sync::upload(self, plan, initial, BufWriter::new(input), cancel) {
                    let _ = tx.send(Err(e));
                }
            });
            let mut deadline = Some(Instant::now() + Duration::from_secs(120));
            let result = loop {
                if stop.load(Ordering::Acquire) {
                    break Ok(());
                }
                if deadline.is_some_and(|t| Instant::now() >= t) {
                    break Err("Remote handshake or initial sync timed out".into());
                }
                match rx.recv_timeout(Duration::from_millis(60)) {
                    Ok(Ok(mut data)) => {
                        match data["event"].as_str() {
                            Some("synced") => deadline = None,
                            Some("syncError" | "workerError") => {
                                break Err(data["message"]
                                    .as_str()
                                    .unwrap_or("Remote sync failed")
                                    .to_owned()
                                    .into());
                            }
                            _ => {}
                        }
                        if data["pid"].is_u64() {
                            data["remotePid"] = data["pid"].take();
                            data["pid"] = json!(pid);
                        }
                        emit(data);
                    }
                    Ok(Err(e)) => break Err(e),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        break Err("SSH disconnected".into());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            };
            done.store(true, Ordering::Release);
            let end = Instant::now() + Duration::from_secs(2);
            while matches!(ssh.status(), Ok(None)) && Instant::now() < end {
                thread::sleep(Duration::from_millis(25));
            }
            drop(ssh);
            result
        })
    }
}
