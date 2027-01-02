//! Each managed service owns a cancellable run. Manual stops cancel builds,
//! dependency waits, health checks and embedded previews through the same
//! signal. Stopped services sleep without retaining a process or watcher.
use crate::{Plan, Session, Workspace};
use netba_build::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Condvar, Mutex, atomic::Ordering},
    time::Duration,
};

pub type LogSink = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

#[derive(Default)]
struct State {
    enabled: bool,
    closed: bool,
    active: Option<Arc<Session>>,
}

struct Slot {
    dependencies: Vec<String>,
    state: Mutex<State>,
    wake: Condvar,
}

impl Slot {
    fn cancel(&self, close: bool) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.closed |= close;
        state.enabled = false;
        let active = state.active.clone();
        self.wake.notify_all();
        drop(state);
        if let Some(run) = active {
            run.stop();
            if !close {
                let (state, _) = self
                    .wake
                    .wait_timeout_while(self.state.lock().unwrap(), Duration::from_secs(10), |s| {
                        s.active.is_some()
                    })
                    .unwrap();
                if state.active.is_some() {
                    return Err("Timed out stopping service".into());
                }
            }
        }
        Ok(())
    }

    fn next(&self) -> Option<Arc<Session>> {
        let mut state = self
            .wake
            .wait_while(self.state.lock().unwrap(), |s| !s.enabled && !s.closed)
            .unwrap();
        if state.closed {
            return None;
        }
        let run = Arc::new(Session::default());
        state.active = Some(run.clone());
        Some(run)
    }
}

pub struct Controller {
    slots: BTreeMap<String, Slot>,
    pub(crate) log: LogSink,
}

impl Controller {
    pub fn new(group: &Workspace, log: LogSink) -> Self {
        let slots = group
            .members
            .iter()
            .map(|m| {
                let dependencies = m
                    .plan
                    .service
                    .names()
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                (
                    m.plan.launcher.name.clone(),
                    Slot {
                        dependencies,
                        state: Mutex::new(State {
                            enabled: true,
                            ..State::default()
                        }),
                        wake: Condvar::new(),
                    },
                )
            })
            .collect();
        Self { slots, log }
    }

    /// Requests are serialized by the session owner. Always restore missing
    /// prerequisites, but never restart healthy siblings or downstream services.
    pub fn apply(&self, action: &str, name: &str) -> Result<()> {
        let slot = self
            .slots
            .get(name)
            .ok_or_else(|| format!("Unknown service: {name}"))?;
        match action {
            "stop" => return slot.cancel(false),
            "restart" => slot.cancel(false)?,
            "start" => {}
            _ => return Err("Unknown service action".into()),
        }
        let mut seen = BTreeSet::new();
        let mut pending = vec![name];
        while let Some(name) = pending.pop() {
            if !seen.insert(name) {
                continue;
            }
            let slot = &self.slots[name];
            pending.extend(slot.dependencies.iter().map(String::as_str));
            let mut state = slot.state.lock().unwrap();
            if state.closed {
                return Err("Session stopping".into());
            }
            state.enabled = true;
            slot.wake.notify_one();
        }
        Ok(())
    }
    pub(crate) fn close(&self) {
        for slot in self.slots.values() {
            let _ = slot.cancel(true);
        }
    }
    pub(crate) fn manage(
        &self,
        mut plan: Plan,
        emit: &impl Fn(Value),
        mut run: impl FnMut(&mut Plan, &Session) -> Result<()>,
    ) {
        let name = plan.launcher.name.clone();
        let slot = &self.slots[&name];
        plan.log = Some(self.log.clone());
        while let Some(local) = slot.next() {
            for (_, dependency) in &plan.service.dependencies {
                let signal = dependency.clone();
                local.on_stop(move || signal.wake());
            }
            emit(json!({"event":"starting","project":name}));
            let result = run(&mut plan, &local);
            plan.service.set_ready(false);
            let mut state = slot.state.lock().unwrap();
            state.enabled = false;
            state.active = None;
            if let Err(e) = result
                && !local.stopped.load(Ordering::Acquire)
            {
                emit(json!({"event":"failed","project":name,"message":e.to_string()}));
            } else {
                emit(json!({"event":"stopped","project":name}));
            }
            slot.wake.notify_all();
        }
    }
}

#[cfg(unix)]
pub fn detach() -> Result<()> {
    nix::unistd::setsid()?;
    Ok(())
}
