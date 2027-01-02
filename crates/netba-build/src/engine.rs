//! Execute a dependency level at a time with one global concurrency budget.
//! Cache only provider files. Release includes and archives stay invocation-local.
use crate::{
    CacheMode, Files, Kind, Plan, Result, Task,
    cache::{self, Cache, Upstream},
    scheduler,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

impl Plan {
    pub fn run_tasks<T: Send>(
        &self,
        stage: &Path,
        prepare_ui: impl Fn(&Path) -> Result<()> + Sync,
        ui: impl Fn(&Path, &Path) -> Result<()> + Sync,
        consume: impl Fn(&Task, Files, Option<&crate::Hit>) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        let cache = Cache::open(self)?;
        let deps = stage.join("deps");
        let fleet = crate::remote::Fleet::new(self);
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
                let run = || -> Result<_> {
                    let dir = (!task.depends_on.is_empty()).then_some(deps.as_path());
                    let mut product = cache::Product::build(
                        &fleet,
                        &upstream,
                        task,
                        cache.as_ref(),
                        sources.get(&task.name).map_or("", |v| v.as_str()),
                        || {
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
                    Ok((value, parent, product.pending))
                };
                run().map_err(|e| format!("{} [{}]: {e}", task.name, task.target).into())
            })?;
            if cache.is_some() && results.iter().any(|(_, _, p)| p.is_some()) {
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
            for (task, (value, parent, entry)) in level.iter().zip(results) {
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
        Ok(outputs)
    }
}
