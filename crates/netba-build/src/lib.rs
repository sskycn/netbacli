//! Shared project detection, target planning, bounded compilation and file collection.
mod config;
mod doctor;
mod files;
mod install;
mod output;
mod plan;
mod providers;
mod scheduler;
mod target;

pub use config::{Archive, Kind, Profile, component};
pub use doctor::Report as DoctorReport;
pub use files::{Files, checked};
pub use install::install_new;
pub use output::{Artifact, BuildReport};
pub use plan::{Plan, Task, plan, release_plan};
use std::{
    fs,
    path::{Path, PathBuf},
};
pub use target::{TARGETS, Target, host};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Default)]
pub struct Options {
    pub profile: Option<Profile>,
    pub project: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub kind: Option<Kind>,
    pub version: Option<String>,
    pub output: Option<PathBuf>,
    pub archive: Option<Archive>,
    pub test: bool,
    pub install: bool,
    pub targets: Vec<String>,
    pub project_targets: std::collections::BTreeMap<String, Vec<String>>,
    pub all: bool,
    pub only: Vec<String>,
    pub jobs: Option<usize>,
}

pub struct Locks(Vec<(netba_lock::Lock, PathBuf)>);
impl Locks {
    pub fn verify(&self) -> Result<()> {
        for (lock, path) in &self.0 {
            netba_lock::verify(&lock.file, path)?;
        }
        Ok(())
    }
}
impl Plan {
    pub(crate) fn projects(&self) -> Vec<&[Task]> {
        self.tasks().chunk_by(|a, b| a.root == b.root).collect()
    }

    pub fn lock(&self) -> Result<Locks> {
        let tasks = self.tasks();
        // Always lock canonical roots in the same order, including standalone
        // projects being published concurrently with their parent workspace.
        let roots: std::collections::BTreeSet<_> = tasks
            .iter()
            .map(|t| t.root.as_path())
            .chain([self.root()])
            .collect();
        let mut locks = vec![];
        for root in roots {
            let path = root.join(".netba-release.lock");
            locks.push((netba_lock::exclusive(&path)?, path));
        }

        Ok(Locks(locks))
    }

    /// Use a separate work directory for every task. Consumers stream files
    /// directly into the final format, without an intermediate build copy.
    pub fn run_tasks<T: Send>(
        &self,
        stage: &Path,
        ui: impl Fn(&Path, &Path) -> Result<()> + Sync,
        consume: impl Fn(&Task, Files) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        let tasks = self.tasks();
        // Install/test exactly once per project, on the host. No target starts
        // until the pre-build steps have succeeded.
        let groups = self.projects();
        let projects = groups
            .iter()
            .map(|g| &g[0])
            .filter(|task| task.build.needs_preparation())
            .collect::<Vec<_>>();
        scheduler::parallel(self.jobs, projects.len(), |i| {
            let task = projects[i];
            task.build
                .prepare_project(&task.root)
                .map_err(|e| format!("{}: {e}", task.name).into())
        })?;

        scheduler::targets(self.jobs, &groups, |i| {
            let task = &tasks[i];
            let work = stage.join(i.to_string());
            let run = || -> Result<T> {
                fs::create_dir(&work)?;
                let built = if task.kind == Kind::Netbaui {
                    ui(&task.root, &work.join("site"))?;
                    vec![]
                } else {
                    task.build
                        .run(&task.root, &work, &task.name, &task.target)?
                };
                let files = Files::collect(task, self.root(), &work, &built)?;
                consume(task, files)
            };
            run().map_err(|e| format!("{} [{}]: {e}", task.name, task.target).into())
        })
    }
}
