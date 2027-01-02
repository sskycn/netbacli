//! Plan selected projects and targets, then commit their outputs as one release.
mod artifact;
pub mod bundle;
pub use config::component;
pub use target::host;
mod config;
mod install;
mod plan;
mod providers;
mod scheduler;
mod target;

pub use artifact::Artifact;
pub use config::{Archive, Kind};
pub use install::install_release;
pub use plan::{Plan, plan};
use serde::Serialize;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Default)]
pub struct Options {
    pub project: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub kind: Option<Kind>,
    pub version: Option<String>,
    pub output: Option<PathBuf>,
    pub archive: Option<Archive>,
    pub test: bool,
    pub install: bool,
    pub targets: Vec<String>,
    pub all: bool,
    pub only: Vec<String>,
    pub jobs: Option<usize>,
}

#[derive(Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Release {
    schema_version: u32,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub name: String,
    pub version: String,
    pub commit: Option<String>,
    pub artifacts: Vec<Artifact>,
}

impl Plan {
    pub fn execute(&self) -> Result<Release> {
        self.execute_with_ui(|_, _| Err("Use the UI adapter".into()))
    }

    /// Workspace sites use the host's verified UI publisher, without coupling
    /// the native and Node providers to the UI compiler.
    pub fn execute_with_ui(
        &self,
        ui: impl Fn(&Path, &Path) -> Result<()> + Sync,
    ) -> Result<Release> {
        if self.kind() == Kind::Netbaui {
            return Err("Use the UI adapter".into());
        }
        let parent = self.output.parent().ok_or("Missing output parent")?;
        let check_output = || -> Result<()> {
            if self.output.try_exists()? {
                return Err(format!("Refusing to replace {}", self.output.display()).into());
            }
            Ok(())
        };
        check_output()?;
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
        check_output()?;
        fs::create_dir_all(parent)?;
        let stage = tempfile::Builder::new()
            .prefix(".netba-release-")
            .tempdir_in(parent)?;
        let out = stage.path().join("release");
        fs::create_dir(&out)?;
        // Install/test exactly once per project, on the host. No target starts
        // until the pre-build steps have succeeded.
        let mut projects = tasks.iter().collect::<Vec<_>>();
        projects.dedup_by_key(|task| &task.root);
        scheduler::parallel(self.jobs, projects.len(), |i| {
            let task = projects[i];
            task.build
                .prepare_project(&task.root)
                .map_err(|e| format!("{}: {e}", task.name).into())
        })?;
        let groups = scheduler::parallel(self.jobs, tasks.len(), |i| {
            let task = &tasks[i];
            self.run_task(task, &stage.path().join(i.to_string()), &out, &ui)
                .map_err(|e| format!("{} [{}]: {e}", task.name, task.target).into())
        })?;
        let artifacts: Vec<_> = groups.into_iter().flatten().collect();
        if self.checksum {
            let mut sums =
                std::io::BufWriter::new(fs::File::create_new(out.join("checksums.sha256"))?);
            for artifact in &artifacts {
                writeln!(sums, "{}  {}", artifact.sha256, artifact.file)?;
            }
            sums.flush()?;
        }
        let report = Release {
            schema_version: 1,
            kind: self.kind(),
            name: self.name().to_owned(),
            version: self.version.clone(),
            commit: self.commit.clone(),
            artifacts,
        };
        let mut manifest = std::io::BufWriter::new(fs::File::create_new(out.join("release.json"))?);
        serde_json::to_writer_pretty(&mut manifest, &report)?;
        manifest.flush()?;
        drop(manifest);
        for (lock, path) in &locks {
            netba_lock::verify(&lock.file, path)?;
        }
        install_release(&out, &self.output)?;
        Ok(report)
    }

    fn run_task(
        &self,
        task: &plan::Task,
        work: &Path,
        out: &Path,
        ui: &impl Fn(&Path, &Path) -> Result<()>,
    ) -> Result<Vec<Artifact>> {
        fs::create_dir(work)?;
        let workspace = self.kind() == Kind::Workspace;

        let built = if task.kind == Kind::Netbaui {
            ui(&task.root, &work.join("site"))?;
            vec![]
        } else {
            task.build.run(&task.root, work, &task.name, &task.target)?
        };
        let mut prefix = String::new();
        if workspace {
            prefix = format!("{}/", task.name);
        }
        if task.archive == Archive::None && (workspace || self.tasks().len() > 1) {
            prefix.push_str(&task.target);
            prefix.push('/');
        }
        let mut items = artifact::package(
            task,
            self.root(),
            &self.version,
            &out.join(&prefix),
            work,
            &built,
        )?;
        for item in &mut items {
            item.file = format!("{prefix}{}", item.file);
            if workspace {
                item.project = Some(task.name.clone());
            }
        }
        Ok(items)
    }
}
