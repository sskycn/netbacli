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
    sync::{Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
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
    name: Option<String>,
    slots: Option<usize>,
    weight: usize,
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
            let member = self.distribution.pool.as_ref().map(|p| &p.workers[i]);
            let name = member.map(|w| w.name.clone());
            let slots = member.map(|w| w.slots);
            let weight = member.map_or(1, |w| w.weight);
            Ok(match result {
                Ok(report) => Node {
                    worker,
                    name,
                    slots,
                    weight,
                    report: Some(report),
                    error: None,
                },
                Err(err) => Node {
                    worker,
                    name,
                    slots,
                    weight,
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
    service_ms: u64,
    load_milli: Option<u32>,
}

impl Load {
    // Predict queue cost in integer units. Bound timing feedback to avoid
    // starving a node after one unusually slow compile.
    fn cost(self, slots: usize, weight: usize, cpus: usize, initial: Option<u32>) -> u64 {
        let pressure = self.load_milli.or(initial).unwrap_or(0) as u64 / cpus as u64;
        let time = if self.service_ms == 0 {
            1000
        } else {
            self.service_ms.clamp(250, 4000)
        };
        (self.running + 1) as u64 * (1000 + pressure.min(8000)) * time / (slots * weight) as u64
    }
}

pub(crate) struct Fleet<'a> {
    pub plan: &'a Plan,
    pub sources: std::collections::BTreeMap<&'a str, worker::SharedSources>,
    pub progress: &'a crate::progress::Progress,
    available: Condvar,
    report: OnceLock<std::result::Result<WorkerReport, String>>,
    load: Mutex<Vec<Load>>,
}

// A task may unwind inside the caller's build or receive callback.
// Always return its slot before the scheduler joins the remaining workers.
struct Attempt<'a> {
    fleet: &'a Fleet<'a>,
    index: usize,
    start: Instant,
    failed: bool,
    sample: Option<u32>,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.fleet.finish(
            self.index,
            self.failed || thread::panicking(),
            self.start,
            self.sample,
        );
    }
}

impl<'a> Fleet<'a> {
    pub fn new(plan: &'a Plan, progress: &'a crate::progress::Progress) -> Self {
        Self {
            plan,
            sources: if plan.distribution.sync_incremental {
                plan.projects()
                    .iter()
                    .map(|p| (p[0].name.as_str(), OnceLock::new()))
                    .collect()
            } else {
                Default::default()
            },
            progress,
            available: Condvar::new(),
            report: OnceLock::new(),
            load: Mutex::new(vec![Load::default(); plan.distribution.workers.len()]),
        }
    }

    fn select(&self, task: &Task, used: &[usize]) -> Result<usize> {
        let policy = &self.plan.distribution;
        if policy.schedule == Schedule::RoundRobin {
            let worker = task.worker.as_deref().unwrap_or("local");
            let start = policy
                .workers
                .iter()
                .position(|w| w == worker)
                .ok_or("Unknown worker")?;
            let index = (start + used.len()) % policy.workers.len();
            self.load.lock().unwrap()[index].running += 1;
            return Ok(index);
        }
        let report = self
            .report
            .get_or_init(|| {
                self.progress.event(
                    "probing",
                    None,
                    || serde_json::json!({"nodes":policy.workers.len()}),
                );
                self.plan.worker_report().map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(String::as_str)?;
        let candidates: Vec<_> = report
            .workers
            .iter()
            .enumerate()
            .filter_map(|(i, node)| Some((i, node, node.quality(task)?)))
            .collect();
        if candidates.is_empty() {
            return Err("No capable worker. Inspect build --doctor --worker ...".into());
        }
        let dynamic = policy.schedule == Schedule::Dynamic;
        let mut loads = self.load.lock().unwrap();
        loop {
            let best = candidates
                .iter()
                .filter_map(|&(i, node, quality)| {
                    let load = loads[i];
                    let info = node.report.as_ref()?;
                    let cpus = info.cpus.clamp(1, 1024);
                    let cost = if dynamic {
                        let slots = node.slots.unwrap_or(cpus);
                        if load.running >= slots {
                            return None;
                        }
                        load.cost(slots, node.weight, cpus, info.load_milli)
                    } else {
                        (load.running * 1024 / cpus) as u64
                    };
                    Some((
                        used.iter().filter(|&&n| n == i).count(),
                        load.failures,
                        quality,
                        cost,
                        load.started,
                        i,
                    ))
                })
                .min();
            if let Some((_, _, _, _, _, index)) = best {
                loads[index].running += 1;
                loads[index].started += 1;
                return Ok(index);
            }
            loads = self.available.wait(loads).unwrap();
        }
    }

    fn finish(&self, index: usize, failed: bool, start: Instant, sample: Option<u32>) {
        let mut loads = self.load.lock().unwrap();
        let load = &mut loads[index];
        load.running -= 1;
        if failed {
            load.failures += 1
        } else {
            let ms = start.elapsed().as_millis().clamp(1, 1800000) as u64;
            load.service_ms = if load.service_ms == 0 {
                ms
            } else {
                (3 * load.service_ms + ms) / 4
            };
            load.failures = load.failures.saturating_sub(1);
            load.load_milli = sample;
        }
        self.available.notify_all();
    }

    // Prepare once. Retries rewind full requests or negotiate a new delta.
    // Never repeat a local build or a local staging failure.
    pub fn dispatch<T>(
        &self,
        task: &Task,
        local: impl FnOnce(usize) -> Result<T>,
        prepare: impl FnOnce() -> Result<worker::Request>,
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
            let index = match self.select(task, &used) {
                Ok(index) => index,
                Err(err) => break err,
            };
            let node = &policy.workers[index];
            let mut attempt = Attempt {
                fleet: self,
                index,
                start: Instant::now(),
                failed: false,
                sample: None,
            };
            self.progress.event(
                "attempt",
                Some(task),
                || serde_json::json!({"worker":node,"attempt":used.len()+1}),
            );
            if node == "local" {
                let result = local(used.len() + 1);
                attempt.failed = result.is_err();
                if policy.schedule == Schedule::Dynamic {
                    attempt.sample = crate::doctor::load_milli();
                }
                return result;
            }
            if let Some(make) = prepare.take() {
                match make() {
                    Ok(data) => request = Some(data),
                    Err(err) => break err,
                }
            }
            if used.contains(&index) {
                pause(used.len() - 1)
            }
            used.push(index);
            let result = request
                .as_mut()
                .unwrap()
                .execute(node, self.progress, task)
                .and_then(|(data, load)| {
                    attempt.sample = load;
                    receive(node, used.len(), data)
                });
            attempt.failed = result.is_err();
            drop(attempt);
            if result.is_err() && used.len() <= retries {
                self.progress.event(
                    "retry",
                    Some(task),
                    || serde_json::json!({"worker":node,"attempt":used.len()}),
                );
            }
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
        self.progress.event(
            "fallback",
            Some(task),
            || serde_json::json!({"worker":"local","attempt":used.len()+1}),
        );
        local(used.len() + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::Load;
    #[test]
    fn unwinding_a_local_build_releases_the_worker_slot() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("go.mod"), "module example.org/app").unwrap();
        let plan = crate::plan(crate::Options {
            project: Some(dir.path().into()),
            distribution: crate::Distribution {
                workers: vec!["local".into()],
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        let progress = crate::Progress::new(&plan).unwrap();
        let fleet = super::Fleet::new(&plan, &progress);
        let result = std::panic::catch_unwind(|| {
            fleet.dispatch::<()>(
                &plan.tasks()[0],
                |_| panic!("local build"),
                || unreachable!(),
                |_, _, _| unreachable!(),
            )
        });
        assert!(result.is_err());
        assert_eq!(fleet.load.lock().unwrap()[0].running, 0);
    }

    #[test]
    fn price_tracks_active_tasks_capacity_weight_timing_and_recent_pressure() {
        let idle = Load::default();
        let normal = idle.cost(2, 1, 4, None);
        assert!(Load { running: 1, ..idle }.cost(2, 1, 4, None) > normal);
        assert!(idle.cost(4, 1, 4, None) < normal);
        assert!(idle.cost(2, 2, 4, None) < normal);
        assert!(
            Load {
                service_ms: 2000,
                ..idle
            }
            .cost(2, 1, 4, None)
                > normal
        );
        let busy = idle.cost(2, 1, 4, Some(8000));
        assert!(busy > normal);
        assert_eq!(
            Load {
                load_milli: Some(0),
                ..idle
            }
            .cost(2, 1, 4, Some(8000)),
            normal
        );
    }
}
