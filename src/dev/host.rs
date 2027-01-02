//! One background owner per workspace. A private, single-writer mailbox
//! accepts only lifecycle actions against the owner's existing plan.
use super::{
    logs::Logs,
    status::Snapshot,
    store::{self, Reply, Request},
};
use netba_build::Result;
use netba_dev::{Controller, Plan, Session, Workspace};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering},
    thread,
    time::Duration,
};

pub struct Owner {
    pub root: PathBuf,
    pub id: String,
    pub run: String,
}

impl Owner {
    pub fn serve(
        self,
        group: Workspace,
        session: &Session,
        ui: impl Fn(&Plan, &dyn Fn(), &Session, &dyn Fn(Value)) -> Result<()> + Sync,
    ) -> Result<()> {
        let dir = store::directory(&self.id, true)?;
        let _lock = store::lock(&dir, "owner")?.ok_or("Session already running")?;
        let logs = Arc::new(Mutex::new(Logs::open(&dir, &self.run)?));
        let state = Mutex::new(Snapshot::new(self.id, self.run.clone(), self.root, &group));
        store::put(&dir, "state", &*state.lock().unwrap())?;
        let sink = logs.clone();
        let failure = Arc::new(Mutex::new(None));
        let log_error = failure.clone();
        let controls = Arc::new(Controller::new(
            &group,
            Arc::new(move |name, stream, line| {
                if let Err(e) = sink.lock().unwrap().append(name, stream, line) {
                    *log_error.lock().unwrap() = Some(e.to_string());
                }
            }),
        ));
        let emit = |event: Value| {
            let mut snapshot = state.lock().unwrap();
            let name = event["project"].as_str().unwrap_or("dev");
            let kind = event["event"].as_str().unwrap_or("");
            let detail = ["message", "url", "path", "pid"]
                .iter()
                .find_map(|key| event.get(key))
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_default();
            let text = if kind == "synced" {
                format!(
                    "synced {} changed {} removed {} bytes",
                    event["changed"], event["removed"], event["bytes"]
                )
            } else {
                format!("{kind} {detail}")
            };
            let write = logs.lock().unwrap().append(name, "event", text.trim_end());
            let result = write.and_then(|_| {
                if snapshot.update(&event) {
                    store::put(&dir, "state", &*snapshot)?;
                }
                Ok(())
            });
            if let Err(e) = result {
                *failure.lock().unwrap() = Some(e.to_string());
            }
        };
        let result = thread::scope(|scope| -> Result<()> {
            let mailbox = thread::Builder::new().spawn_scoped(scope, || {
                let result = listen(&dir, &self.run, session, &controls, &failure);
                session.stop();
                result
            })?;
            let result = group.run(
                session,
                emit,
                |plan, ready, local| ui(plan, ready, local, &emit),
                Some(controls.clone()),
            );
            session.stop();
            mailbox.join().map_err(|_| "Session controller failed")??;
            result
        });
        let mut final_state = state.lock().unwrap();
        final_state.end(result.as_ref().err().map(|e| e.to_string()));
        store::put(&dir, "state", &*final_state)?;
        result
    }
}

fn listen(
    dir: &Path,
    run: &str,
    session: &Session,
    control: &Controller,
    failure: &Mutex<Option<String>>,
) -> Result<()> {
    let path = dir.join("request");
    while !session.stopped.load(Ordering::Acquire) {
        if let Some(error) = failure.lock().unwrap().take() {
            return Err(error.into());
        }
        if path.try_exists()? {
            let req: Request = store::get(dir, "request")?;
            std::fs::remove_file(&path)?;
            if req.run == run {
                let stop = req.action == "stop" && req.service.is_none();
                let result = match req.service {
                    Some(name) => control.apply(&req.action, &name),
                    None if stop => Ok(()),
                    _ => Err("Specify a service".into()),
                };
                store::put(
                    dir,
                    "reply",
                    &Reply {
                        serial: req.serial,
                        error: result.err().map(|e| e.to_string()),
                    },
                )?;
                if stop {
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}
