//! Operator-controlled destinations. Project files cannot direct network I/O.
pub(crate) mod ssh;
mod store;
use crate::{CacheMode, Result, Task, component, files};
use serde::Serialize;
use std::{collections::BTreeSet, path::Path};
pub(crate) use store::Store;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Distribution {
    pub remote_cache: Option<String>,
    pub namespace: Option<String>,
    pub read_only: bool,
    pub required: bool,
    pub workers: Vec<String>,
    pub fallback: bool,
    pub shard: Option<String>,
}

impl Distribution {
    pub(crate) fn enabled(&self) -> bool {
        self.remote_cache.is_some() || !self.workers.is_empty()
    }

    pub(crate) fn configure(
        &self,
        root: &Path,
        tasks: &mut Vec<Task>,
        mode: CacheMode,
        release: bool,
        config: Option<&Path>,
    ) -> Result<()> {
        if let Some(name) = &self.namespace {
            component(name)?;
        }
        if let Some(base) = &self.remote_cache {
            store::validate(root, base)?;
        } else if self.required || self.read_only {
            return Err("Cache policy requires --remote-cache".into());
        }
        if self.enabled() && mode == CacheMode::Off {
            return Err("--no-cache conflicts with remote caching and workers".into());
        }
        if self.fallback && self.workers.is_empty() {
            return Err("--worker-fallback requires --worker".into());
        }
        if !self.workers.is_empty() {
            if mode == CacheMode::Reuse {
                return Err("--reuse-build cannot dispatch workers".into());
            }
            if let Some(path) = config {
                files::relative(path)?;
            }
            for worker in &self.workers {
                if worker != "local" {
                    ssh::destination(worker)?;
                }
            }
        }
        if let Some(spec) = &self.shard {
            if release {
                return Err("Only build supports --shard".into());
            }
            shard(tasks, spec)?;
        }
        // Dependents consume locally staged artifacts. Only independent
        // members may cross the SSH boundary, so no source files are sent.
        for (i, t) in tasks
            .iter_mut()
            .filter(|t| t.depends_on.is_empty())
            .enumerate()
        {
            if !self.workers.is_empty() {
                let worker = &self.workers[i % self.workers.len()];
                if worker != "local" {
                    t.worker = Some(worker.clone());
                }
            }
        }
        Ok(())
    }
}

fn shard(tasks: &mut Vec<Task>, spec: &str) -> Result<()> {
    let (index, total) = spec.split_once('/').ok_or("Expected --shard INDEX/TOTAL")?;
    let (index, total) = (index.parse::<usize>()?, total.parse::<usize>()?);
    if index == 0 || index > total || total > tasks.iter().filter(|t| t.selected).count() {
        return Err("Expected 1 <= shard index <= total <= selected task count".into());
    }
    for (next, task) in tasks.iter_mut().filter(|t| t.selected).enumerate() {
        task.selected = next % total == index - 1;
    }
    let mut deps = BTreeSet::new();
    for task in tasks.iter().rev() {
        if task.selected || deps.contains(&task.name) {
            deps.extend(task.depends_on.iter().cloned());
        }
    }
    tasks.retain(|t| t.selected || deps.contains(&t.name));
    Ok(())
}
