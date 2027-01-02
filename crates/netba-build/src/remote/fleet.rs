//! Discover each node once, lazily on the first miss. Scheduling state is
//! per invocation, shared by all levels of the build graph.
use super::Schedule;
use crate::{
    Plan, Result, Task,
    doctor::{Need, Report},
    scheduler, worker,
};
use serde::Serialize;
use std::{
    io::{self, Read},
    path::Path,
    sync::{Mutex, OnceLock},
    thread,
    time::Duration,
};

const PROBE_LIMIT: u64 = 1024 * 1024;

fn message<T: serde::de::DeserializeOwned>(reader: impl Read) -> Result<T> {
    let mut data = Vec::new();
    reader.take(PROBE_LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > PROBE_LIMIT {
        return Err("Worker probe too large".into());
    }
    Ok(serde_json::from_slice(&data)?)
}

pub fn serve_probe(ui_version: &str) -> Result<()> {
    let needs: Vec<Need> = message(io::stdin().lock())?;
    let projects = needs
        .iter()
        .map(|n| n.inspect(Path::new("."), true, |_| Ok(ui_version.into())))
        .collect();
    serde_json::to_writer(io::stdout().lock(), &Report::new(projects))?;
    Ok(())
}

#[derive(Serialize)]
pub struct WorkerReport {
    pub success: bool,
    workers: Vec<Node>,
}

#[derive(Serialize)]
struct Node {
    worker: String,
    #[serde(flatten)]
    report: Option<Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Node {
    fn quality(&self, task: &Task) -> Option<(bool, bool)> {
        let report = self.report.as_ref()?;
        let project = report
            .projects
            .iter()
            .find(|p| p.name == task.name && p.kind == task.kind && p.errors.is_empty())?;
        let check = project
            .targets
            .iter()
            .find(|t| t.target == task.target && matches!(t.status.as_str(), "ok" | "warning"))?;
        Some((
            check.status == "warning",
            task.target != "web" && report.host != task.target,
        ))
    }
}

impl Plan {
    pub fn worker_report(&self) -> Result<WorkerReport> {
        let groups = self.projects();
        let needs: Vec<_> = groups.iter().map(|g| Need::from_tasks(g)).collect();
        let workers = scheduler::parallel(self.jobs, self.distribution.workers.len(), |i| {
            let worker = self.distribution.workers[i].clone();
            let inspect = || -> Result<Report> {
                if worker == "local" {
                    return Ok(Report::new(
                        needs
                            .iter()
                            .zip(&groups)
                            .map(|(n, g)| n.inspect(&g[0].root, true, |_| Ok("embedded".into())))
                            .collect(),
                    ));
                }
                let mut input = tempfile::tempfile()?;
                serde_json::to_writer(&mut input, &needs)?;
                if input.metadata()?.len() > PROBE_LIMIT {
                    return Err("Worker probe too large".into());
                }
                message(worker::invoke(&worker, "--worker-probe", &input, 120)?)
            };
            let mut result = inspect();
            for attempt in 0..self.distribution.retries.unwrap_or(1) {
                if result.is_ok() {
                    break;
                }
                pause(attempt);
                result = inspect();
            }
            Ok(match result {
                Ok(report) => Node {
                    worker,
                    report: Some(report),
                    error: None,
                },
                Err(err) => Node {
                    worker,
                    report: None,
                    error: Some(err.to_string()),
                },
            })
        })?;
        let success = self
            .tasks()
            .iter()
            .all(|t| workers.iter().any(|w| w.quality(t).is_some()));
        Ok(WorkerReport { success, workers })
    }
}

fn pause(attempt: usize) {
    thread::sleep(Duration::from_millis(100 << attempt));
}

#[derive(Default, Clone, Copy)]
struct Load {
    running: usize,
    started: usize,
    failures: usize,
}

pub(crate) struct Fleet<'a> {
    pub plan: &'a Plan,
    report: OnceLock<std::result::Result<WorkerReport, String>>,
    load: Mutex<Vec<Load>>,
}

impl<'a> Fleet<'a> {
    pub fn new(plan: &'a Plan) -> Self {
        Self {
            plan,
            report: OnceLock::new(),
            load: Mutex::new(vec![Load::default(); plan.distribution.workers.len()]),
        }
    }

    fn select(&self, task: &Task, attempt: usize, used: &[usize]) -> Result<usize> {
        let policy = &self.plan.distribution;
        let report = if policy.schedule == Schedule::Smart {
            Some(
                self.report
                    .get_or_init(|| self.plan.worker_report().map_err(|e| e.to_string()))
                    .as_ref()
                    .map_err(String::as_str)?,
            )
        } else {
            None
        };
        let mut load = self.load.lock().unwrap();
        let index = if let Some(report) = report {
            report
                .workers
                .iter()
                .enumerate()
                .filter_map(|(i, node)| {
                    let quality = node.quality(task)?;
                    let l = load[i];
                    let cpus = node.report.as_ref()?.cpus.clamp(1, 1024);
                    Some((
                        (
                            used.iter().filter(|&&n| n == i).count(),
                            l.failures,
                            quality,
                            l.running * 1024 / cpus,
                            l.started,
                            i,
                        ),
                        i,
                    ))
                })
                .min()
                .map(|(_, i)| i)
                .ok_or("No capable worker. Inspect build --doctor --worker ...")?
        } else {
            let worker = task.worker.as_deref().unwrap_or("local");
            let first = policy.workers.iter().position(|w| w == worker).unwrap();
            (first + attempt) % load.len()
        };
        load[index].running += 1;
        load[index].started += 1;
        Ok(index)
    }

    fn finish(&self, index: usize, failed: bool) {
        let mut load = self.load.lock().unwrap();
        load[index].running -= 1;
        load[index].failures += usize::from(failed);
    }

    // Prepare one immutable request on the first remote attempt. Retries
    // rewind it. Never repeat a local build or a local staging failure.
    pub fn dispatch<T>(
        &self,
        task: &Task,
        local: impl FnOnce(usize) -> Result<T>,
        prepare: impl FnOnce() -> Result<std::fs::File>,
        receive: impl Fn(&str, usize, std::fs::File) -> Result<T>,
    ) -> Result<T> {
        let policy = &self.plan.distribution;
        if policy.workers.is_empty() {
            return local(1);
        }
        let retries = policy.retries.unwrap_or(1);
        let mut used = Vec::new();
        let mut prepare = Some(prepare);
        let mut request = None;
        let failure = loop {
            let index = match self.select(task, used.len(), &used) {
                Ok(index) => index,
                Err(err) => break err,
            };
            let node = &policy.workers[index];
            if node == "local" {
                let result = local(used.len() + 1);
                self.finish(index, result.is_err());
                return result;
            }
            if let Some(make) = prepare.take() {
                match make() {
                    Ok(data) => request = Some(data),
                    Err(err) => {
                        self.finish(index, false);
                        break err;
                    }
                }
            }
            if used.contains(&index) {
                pause(used.len() - 1)
            }
            used.push(index);
            let result = worker::invoke(node, "--worker-stdio", request.as_ref().unwrap(), 1800)
                .and_then(|data| receive(node, used.len(), data));
            self.finish(index, result.is_err());
            match result {
                Ok(value) => return Ok(value),
                Err(e) if used.len() <= retries => eprintln!(
                    "{} [{}] on {node} failed, retry {}/{}: {e}",
                    task.name,
                    task.target,
                    used.len(),
                    retries
                ),
                Err(e) => break e,
            }
        };
        if !policy.fallback {
            return Err(failure);
        }
        eprintln!(
            "Worker failed, building {} [{}] locally: {failure}",
            task.name, task.target
        );
        local(used.len() + 1)
    }
}
