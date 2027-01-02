//! Execute a dependency level at a time with one global concurrency budget.
//! Cache only provider files. Release includes and archives stay invocation-local.
use crate::{
    CacheMode, Files, Kind, Plan, Result, Task,
    cache::{self, Cache, Upstream},
    scheduler,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

impl Plan {
    pub fn with_progress<T>(&self, work: impl FnOnce(&crate::Progress) -> Result<T>) -> Result<T> {
        let progress = crate::Progress::new(self)?;
        progress.track(|| work(&progress))
    }

    pub fn run_tasks<T: Send>(
        &self,
        stage: &Path,
        prepare_ui: impl Fn(&Path) -> Result<()> + Sync,
        ui: impl Fn(&Path, &Path) -> Result<()> + Sync,
        consume: impl Fn(&Task, Files, Option<&crate::Hit>) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        self.with_progress(|p| self.run_graph(p, stage, prepare_ui, ui, consume))
    }

    pub fn run_graph<T: Send>(
        &self,
        progress: &crate::progress::Progress,
        stage: &Path,
        prepare_ui: impl Fn(&Path) -> Result<()> + Sync,
        ui: impl Fn(&Path, &Path) -> Result<()> + Sync,
        consume: impl Fn(&Task, Files, Option<&crate::Hit>) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        let cache = Cache::open(self)?;
        let deps = stage.join("deps");
        let fleet = crate::remote::Fleet::new(self, progress);
        let limits = self.distribution.limits;
        let mut pinned = BTreeSet::new();
        let required: BTreeSet<_> = self.tasks().iter().flat_map(|t| &t.depends_on).collect();
        let transfer = self.distribution.workers.iter().any(|w| w != "local");
        let local_deps = !transfer
            || self.distribution.fallback
            || self.distribution.workers.iter().any(|w| w == "local")
            || self
                .tasks()
                .iter()
                .any(|t| !t.depends_on.is_empty() && t.build.needs_preparation());
        let mut upstream = Upstream::new();
        let mut outputs = Vec::with_capacity(self.tasks().len());
        let mut pending = vec![];
        for level in self.tasks().chunk_by(|a, b| a.level == b.level) {
            let groups: Vec<_> = level.chunk_by(|a, b| a.root == b.root).collect();
            let prepare = |i: usize| -> Result<String> {
                let t = &groups[i][0];
                progress.event("preparing", None, || json!({"name":t.name}));
                let dir = (!t.depends_on.is_empty()).then_some(deps.as_path());
                if t.kind == Kind::Netbaui {
                    prepare_ui(&t.root).map_err(|e| format!("{}: {e}", t.name))?;
                }
                if t.build.needs_preparation() {
                    t.build
                        .prepare_project(&t.root, dir)
                        .map_err(|e| format!("{}: {e}", t.name))?;
                }
                if cache.is_some() {
                    cache::sources(self, t, &upstream)
                        .map_err(|e| format!("{}: {e}", t.name).into())
                } else {
                    Ok(String::new())
                }
            };
            let inputs = if cache.is_some()
                || groups
                    .iter()
                    .any(|g| g[0].kind == Kind::Netbaui || g[0].build.needs_preparation())
            {
                scheduler::parallel(self.jobs, groups.len(), prepare)?
            } else {
                vec![]
            };
            let sources: BTreeMap<_, _> = groups
                .iter()
                .zip(&inputs)
                .map(|(g, v)| (&g[0].name, v))
                .collect();
            let offset = outputs.len();
            let results = scheduler::targets(self.jobs, &groups, |i| {
                let task = &level[i];
                progress.event("queued", Some(task), || json!({"level":task.level}));
                let run = || -> Result<_> {
                    let dir = (!task.depends_on.is_empty()).then_some(deps.as_path());
                    let mut product = cache::Product::build(
                        &fleet,
                        &upstream,
                        task,
                        cache.as_ref(),
                        sources.get(&task.name).map_or("", |v| v.as_str()),
                        || {
                            progress.event("building", Some(task), || json!({"worker":"local"}));
                            let work = stage.join((offset + i).to_string());
                            fs::create_dir(&work)?;
                            let built = if task.kind == Kind::Netbaui {
                                ui(&task.root, &work.join("site"))?;
                                vec![]
                            } else {
                                task.build
                                    .run(&task.root, &work, &task.name, &task.target, dir)?
                            };
                            Files::collect(task, self.root(), &work, &built)
                        },
                    )?;
                    if local_deps && self.cache != CacheMode::Reuse && required.contains(&task.name)
                    {
                        product
                            .files
                            .copy_to(&deps.join(&task.name).join(&task.target))?;
                    }
                    let parent = cache
                        .as_ref()
                        .filter(|_| required.contains(&task.name))
                        .map(|cache| product.dependency(task, cache, transfer));
                    if !self.release || task.selected {
                        product.files.includes(task)?;
                    }
                    let value = consume(task, product.files, product.hit.as_ref())?;
                    let key = if limits.active() {
                        product
                            .hit
                            .as_ref()
                            .map(|hit| hit.key.clone())
                            .or_else(|| product.pending.as_ref().map(|e| e.key().to_owned()))
                    } else {
                        None
                    };
                    progress.event("completed", Some(task), || {
                        let hit = product.hit.as_ref();
                        json!({
                            "source":hit.map_or("local",|h|h.source),
                            "worker":hit.and_then(|h|h.worker.as_deref()),
                            "attempts":hit.map_or(1,|h|h.attempts)
                        })
                    });
                    Ok((value, parent, product.pending, key))
                };
                run().map_err(|e| {
                    progress.event("taskFailed", Some(task), || json!({}));
                    format!("{} [{}]: {e}", task.name, task.target).into()
                })
            })?;
            if cache.is_some() && results.iter().any(|(_, _, p, _)| p.is_some()) {
                // Do not associate products with inputs that changed during compilation.
                scheduler::parallel(self.jobs, groups.len(), |i| {
                    let t = &groups[i][0];
                    if cache::sources(self, t, &upstream)? != inputs[i] {
                        return Err(format!(
                            "{}: inputs changed while building. Retry or use --no-cache",
                            t.name
                        )
                        .into());
                    }
                    Ok(())
                })?;
            }
            for (task, (value, parent, entry, key)) in level.iter().zip(results) {
                pinned.extend(key);
                if let Some(dependency) = parent {
                    upstream
                        .entry(task.name.clone())
                        .or_default()
                        .push(dependency);
                }
                outputs.push(value);
                pending.extend(entry);
            }
        }
        if let Some(cache) = &cache {
            cache.publish(&pending, self.jobs)?;
        }
        for entry in pending {
            entry.commit()?
        }
        if let Some(cache) = cache
            && limits.active()
        {
            match limits.prune(&cache.base, &pinned, false) {
                Ok(stats) => progress.event("pruned", None, || json!(stats)),
                Err(err) => eprintln!("Build cache pruning skipped: {err}"),
            }
        }
        Ok(outputs)
    }
}
