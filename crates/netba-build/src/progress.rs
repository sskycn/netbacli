//! One synchronized event stream per build. Never mix progress with stdout.
use crate::{Plan, Result, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Write},
    path::Path,
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

#[derive(Default, Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Off,
    Plain,
    Json,
}

pub struct Progress {
    state: Option<Mutex<State>>,
    start: Instant,
    total: usize,
}

struct State {
    format: Format,
    file: Option<File>,
    active: BTreeMap<String, Value>,
    completed: usize,
}

impl Progress {
    pub(crate) fn new(plan: &Plan) -> Result<Self> {
        let cfg = &plan.distribution;
        let file = if let Some(path) = &cfg.progress_file {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            if parent.canonicalize()?.starts_with(plan.root()) {
                return Err("Use a progress file outside the project".into());
            }
            Some(File::create_new(path)?)
        } else {
            None
        };
        let state = (cfg.progress != Format::Off || file.is_some()).then(|| {
            Mutex::new(State {
                format: cfg.progress,
                file,
                active: BTreeMap::new(),
                completed: 0,
            })
        });
        Ok(Self {
            state,
            start: Instant::now(),
            total: plan.tasks().len(),
        })
    }

    pub fn event(&self, event: &str, task: Option<&Task>, fields: impl FnOnce() -> Value) {
        let Some(state) = &self.state else { return };
        let mut state = state.lock().unwrap();
        let mut record = fields();
        record["event"] = json!(event);
        record["elapsedMs"] = json!(self.start.elapsed().as_millis());
        if let Some(t) = task {
            record["name"] = json!(t.name);
            record["target"] = json!(t.target);
            let id = format!("{}/{}", t.name, t.target);
            match event {
                "completed" | "taskFailed" => {
                    state.active.remove(&id);
                    state.completed += usize::from(event == "completed");
                }
                _ => {
                    state.active.insert(id, record.clone());
                }
            }
        }
        if event == "heartbeat" {
            record["active"] = json!(state.active);
        }
        record["completed"] = json!(state.completed);
        record["total"] = json!(self.total);
        match state.format {
            Format::Off => {}
            Format::Json => {
                let _ = writeln!(io::stderr().lock(), "{record}");
            }
            Format::Plain => {
                let label = task
                    .map(|t| format!("{} [{}]", t.name, t.target))
                    .unwrap_or_default();
                let destination = record["worker"]
                    .as_str()
                    .or(record["source"].as_str())
                    .unwrap_or_default();
                let detail = match event {
                    "heartbeat" => state.active.keys().cloned().collect::<Vec<_>>().join(", "),
                    "sync" => format!(
                        "{destination} {} files, {} bytes",
                        record["sentFiles"], record["sentBytes"]
                    ),
                    "pruned" => format!("{} entries, {} bytes", record["removed"], record["bytes"]),
                    _ => destination.to_owned(),
                };
                let _ = writeln!(
                    io::stderr().lock(),
                    "[{}/{} +{}ms] {event} {label} {detail}",
                    state.completed,
                    self.total,
                    record["elapsedMs"]
                );
            }
        }
        if let Some(file) = &mut state.file
            && writeln!(file, "{record}").is_err()
        {
            state.file = None;
            eprintln!("Cannot continue writing build progress");
        }
    }

    pub(crate) fn track<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        if self.state.is_none() {
            return work();
        }
        self.event("started", None, || json!({}));
        thread::scope(|scope| {
            let (stop, rx) = mpsc::channel::<()>();
            let timer = thread::Builder::new().spawn_scoped(scope, move || {
                while matches!(
                    rx.recv_timeout(Duration::from_secs(5)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    self.event("heartbeat", None, || json!({}));
                }
            })?;
            let result = work();
            drop(stop);
            timer.join().map_err(|_| "Progress timer failed")?;
            self.event(
                if result.is_ok() { "finished" } else { "failed" },
                None,
                || json!({}),
            );
            result
        })
    }
}
