//! Shared project detection, target planning, bounded compilation and file collection.
mod cache;
mod config;
pub mod development;
mod doctor;
mod engine;
mod files;
mod graph;
mod output;
mod plan;
mod progress;
mod providers;
pub use progress::{Format as ProgressFormat, Progress};
mod remote;
mod scheduler;
mod target;
mod worker;

pub use cache::{CacheMode, Hit, retention::Limits};
pub use config::{Archive, Kind, Profile, component};
pub use doctor::Report as DoctorReport;
pub use files::{Files, checked};
pub use graph::dependency_order;
pub use netba_lock::install_new;
pub use output::{Artifact, BuildReport};
pub use plan::{Plan, Task, plan, release_plan};
pub use remote::{Distribution, Pool, Schedule, WorkerReport, serve_probe};
use std::path::PathBuf;
pub use target::{TARGETS, Target, host};
pub use worker::{serve_missing, serve_worker, serve_worker_with_ui_fingerprint};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Default)]
pub struct Options {
    pub profile: Option<Profile>,
    pub distribution: Distribution,
    pub cache: Option<CacheMode>,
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
}
