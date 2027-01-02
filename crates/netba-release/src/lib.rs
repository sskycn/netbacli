//! Add release-specific archives, checksums and immutable installation to a shared build.
mod artifact;
pub mod bundle;
pub use artifact::Artifact;
pub use netba_build::{
    Archive, Kind, Options, Result, component, host, install_new as install_release,
};
use serde::Serialize;
use std::{fs, io::Write, path::Path};

#[derive(Serialize)]
#[serde(transparent)]
pub struct Plan(netba_build::Plan);

pub fn plan(options: Options) -> Result<Plan> {
    netba_build::release_plan(options).map(Plan)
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
    pub fn with_ui_fingerprint(self, fingerprint: &'static str) -> Self {
        Self(self.0.with_ui_fingerprint(fingerprint))
    }

    pub fn build_plan(&self) -> &netba_build::Plan {
        &self.0
    }
    pub fn root(&self) -> &Path {
        self.0.root()
    }
    pub fn output(&self) -> &Path {
        self.0.output()
    }
    pub fn kind(&self) -> Kind {
        self.0.kind()
    }
    pub fn execute(&self) -> Result<Release> {
        self.execute_with_ui(
            |_| Err("Use the UI adapter".into()),
            |_, _| Err("Use the UI adapter".into()),
        )
    }

    /// Workspace sites use the host's verified UI publisher, without coupling
    /// the native and Node providers to the UI compiler.
    pub fn execute_with_ui(
        &self,
        prepare_ui: impl Fn(&Path) -> Result<()> + Sync,
        ui: impl Fn(&Path, &Path) -> Result<()> + Sync,
    ) -> Result<Release> {
        if self.kind() == Kind::Netbaui {
            return Err("Use the UI adapter".into());
        }
        self.0.with_progress(|progress| {
            let parent = self.output().parent().ok_or("Missing output parent")?;
            let check_output = || -> Result<()> {
                if self.output().try_exists()? {
                    return Err(format!("Refusing to replace {}", self.output().display()).into());
                }
                Ok(())
            };
            check_output()?;
            let locks = self.0.lock()?;
            check_output()?;
            fs::create_dir_all(parent)?;
            let stage = tempfile::Builder::new()
                .prefix(".netba-release-")
                .tempdir_in(parent)?;
            let out = stage.path().join("release");
            fs::create_dir(&out)?;
            let groups = self.0.run_graph(
                progress,
                stage.path(),
                prepare_ui,
                ui,
                |task, files, _cached| {
                    if !task.selected {
                        return Ok(vec![]);
                    }
                    let workspace = self.kind() == Kind::Workspace;
                    let mut prefix = String::new();
                    if workspace {
                        prefix = format!("{}/", task.name);
                    }
                    if task.archive == Archive::None && (workspace || self.0.tasks().len() > 1) {
                        prefix.push_str(&task.target);
                        prefix.push('/');
                    }
                    let mut items =
                        artifact::package(task, &self.0.version, &out.join(&prefix), files)?;
                    for item in &mut items {
                        item.file = format!("{prefix}{}", item.file);
                        if workspace {
                            item.project = Some(task.name.clone());
                        }
                    }
                    Ok(items)
                },
            )?;
            let artifacts: Vec<_> = groups.into_iter().flatten().collect();
            if self.0.checksum {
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
                name: self.0.name().to_owned(),
                version: self.0.version.clone(),
                commit: self.0.commit.clone(),
                artifacts,
            };
            let mut manifest =
                std::io::BufWriter::new(fs::File::create_new(out.join("release.json"))?);
            serde_json::to_writer_pretty(&mut manifest, &report)?;
            manifest.flush()?;
            drop(manifest);
            locks.verify()?;
            install_release(&out, self.output())?;
            Ok(report)
        })
    }
}
