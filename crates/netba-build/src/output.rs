//! Repeatable loose builds. Only replace selected, previously managed leaves.
//! Commit the report last and undo completed moves if a later move fails.
use crate::{Files, Kind, Plan, Profile, Result, Task, install_new};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Instant,
};

const MANIFEST: &str = "build.json";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    schema_version: u32,
    generator: &'static str,
    pub success: bool,
    pub profile: Profile,
    pub output: PathBuf,
    pub duration_ms: u128,
    pub artifacts: Vec<Artifact>,
}

#[derive(Serialize)]
pub struct Artifact {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub target: String,
    pub cached: bool,
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    pub attempts: usize,
    pub path: String,
    pub size: u64,
}

impl Task {
    fn directory(&self, profile: Profile) -> String {
        format!("{}/{}/{}", self.name, self.target, profile.name())
    }

    fn collect(
        &self,
        files: Files,
        stage: &Path,
        profile: Profile,
        hit: Option<&crate::Hit>,
        output: &Path,
    ) -> Result<Vec<Artifact>> {
        let prefix = self.directory(profile);
        let dir = stage.join(&prefix);
        let cached = hit.is_some_and(|h| matches!(h.source, "cache" | "remote"));
        let keep = hit.is_some_and(|h| {
            self.include.is_empty()
                && crate::checked(output, Path::new(&prefix))
                    .is_ok_and(|p| h.matches(self, &files, &p))
        });
        let artifact = |path, size| Artifact {
            name: self.name.clone(),
            kind: self.kind,
            target: self.target.clone(),
            cached,
            worker: hit.and_then(|h| h.worker.clone()),
            attempts: hit.map_or(1, |h| h.attempts),
            source: hit.map_or("local", |h| h.source),
            path,
            size,
        };
        let mut artifacts = Vec::new();
        let mut total = 0;
        for (name, source) in &files.entries {
            let dest = dir.join(name);
            if !keep {
                fs::create_dir_all(dest.parent().unwrap())?;
            }
            // Go writes into this task's private stage on the same filesystem.
            // Move that binary directly. Keep Cargo caches and script outputs intact.
            let size = if keep {
                source.metadata()?.len()
            } else if hit.is_none() && self.kind == Kind::Go && files.binaries.contains(source) {
                let size = source.metadata()?.len();
                install_new(source, &dest)?;
                size
            } else {
                let mut output = File::create_new(&dest)?;
                let mut input = File::open(source)?;
                let size = io::copy(&mut input, &mut output)?;
                output.set_permissions(input.metadata()?.permissions())?;
                size
            };
            total += size;
            if files.binaries.contains(source) {
                artifacts.push(artifact(format!("{prefix}/{name}"), size));
            }
        }
        if files.binaries.is_empty() {
            artifacts.push(artifact(prefix, total));
        }
        if keep {
            return Ok(artifacts);
        }
        // Store ownership alongside the output, never inside a web root.
        let marker = dir.with_file_name(format!(".{}.netba.json", profile.name()));
        let mut writer = io::BufWriter::new(File::create_new(marker)?);
        serde_json::to_writer(&mut writer, &files.entries.keys().collect::<Vec<_>>())?;
        writer.flush()?;
        Ok(artifacts)
    }
}

fn exists(path: &Path, dir: bool) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if if dir { m.is_dir() } else { m.is_file() } => Ok(true),
        Ok(_) => Err(format!("Unexpected file type or link at {}", path.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn managed(dir: &Path, marker: &Path) -> Result<()> {
    let known: std::collections::HashSet<String> = serde_json::from_slice(&fs::read(marker)?)?;
    for entry in walkdir::WalkDir::new(dir)
        .min_depth(1)
        .follow_root_links(false)
    {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(dir)?
            .to_str()
            .ok_or("Expected UTF-8 output")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if !entry.file_type().is_file() || !known.contains(&relative) {
            return Err(format!(
                "Refusing to replace unmanaged file {}",
                entry.path().display()
            )
            .into());
        }
    }
    Ok(())
}

impl Plan {
    pub fn preview(&self) -> Value {
        let tasks = self
            .tasks()
            .iter()
            .map(|t| {
                let output = if self.kind() == Kind::Netbaui {
                    self.output.clone()
                } else {
                    self.output.join(t.directory(self.profile))
                };
                let mut task = json!(t.build);
                task["worker"] = json!(t.worker);
                task["level"] = json!(t.level);
                task["selected"] = json!(t.selected);
                task["dependsOn"] = json!(t.depends_on);
                task["name"] = json!(t.name);
                task["type"] = json!(t.kind);
                task["target"] = json!(t.target);
                task["root"] = json!(t.root);
                task["output"] = json!(output);
                task
            })
            .collect::<Vec<_>>();
        json!({
            "distribution": self.distribution, "cache":self.cache,"name": self.name(), "type":self.kind(), "profile":self.profile,
            "output":self.output, "version":self.version, "jobs":self.jobs, "tasks":tasks
        })
    }

    fn destinations(&self, stage: &Path) -> Result<Vec<(PathBuf, bool)>> {
        let mut paths = vec![];
        exists(&self.output, true)?;
        for t in self.tasks() {
            let rel = PathBuf::from(t.directory(self.profile));
            let dir = self.output.join(&rel);
            exists(&self.output.join(&t.name), true)?;
            exists(dir.parent().unwrap(), true)?;
            let marker = rel.with_file_name(format!(".{}.netba.json", self.profile.name()));
            let old = exists(&dir, true)?;
            let tracked = exists(&self.output.join(&marker), false)?;
            if old && !tracked {
                return Err(
                    format!("Refusing to replace unmanaged directory {}", dir.display()).into(),
                );
            }
            if old {
                managed(&dir, &self.output.join(&marker))?;
            }
            if !stage.join(&rel).try_exists()? {
                if !old {
                    return Err("Cached output disappeared during build".into());
                }
                continue;
            }
            paths.push((rel, old));
            paths.push((marker, tracked));
        }
        let manifest = self.output.join(MANIFEST);
        let old = exists(&manifest, false)?;
        if old {
            let data: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
            if data["generator"] != "netba-build" || data["schemaVersion"] != 1 {
                return Err("Refusing to replace unmanaged build.json".into());
            }
        }
        paths.push((MANIFEST.into(), old));
        Ok(paths)
    }

    pub fn execute(&self) -> Result<BuildReport> {
        self.execute_with_ui(
            |_| Err("Use the UI adapter".into()),
            |_, _| Err("Use the UI adapter".into()),
        )
    }

    pub fn execute_with_ui(
        &self,
        prepare_ui: impl Fn(&Path) -> Result<()> + Sync,
        ui: impl Fn(&Path, &Path) -> Result<()> + Sync,
    ) -> Result<BuildReport> {
        if self.release || self.kind() == Kind::Netbaui {
            return Err("Expected a managed build plan".into());
        }
        self.with_progress(|progress| {
            let start = Instant::now();
            let locks = self.lock()?;
            let parent = self.output.parent().ok_or("Missing build output parent")?;
            fs::create_dir_all(parent)?;
            let stage = tempfile::Builder::new()
                .prefix(".netba-build-")
                .tempdir_in(parent)?;
            let out = stage.path().join("out");
            fs::create_dir(&out)?;
            let groups = self.run_graph(
                progress,
                stage.path(),
                prepare_ui,
                ui,
                |task, files, cached| task.collect(files, &out, self.profile, cached, &self.output),
            )?;
            let report = BuildReport {
                schema_version: 1,
                generator: "netba-build",
                success: true,
                profile: self.profile,
                output: self.output.clone(),
                duration_ms: start.elapsed().as_millis(),
                artifacts: groups.into_iter().flatten().collect(),
            };
            let mut file = io::BufWriter::new(File::create_new(out.join(MANIFEST))?);
            serde_json::to_writer_pretty(&mut file, &report)?;
            file.flush()?;
            drop(file);
            locks.verify()?;
            let paths = self.destinations(&out)?;
            self.commit(stage, &out, paths)?;
            Ok(report)
        })
    }

    fn commit(
        &self,
        stage: tempfile::TempDir,
        out: &Path,
        paths: Vec<(PathBuf, bool)>,
    ) -> Result<()> {
        let mut moves = Vec::new();
        let mut move_new = |source: PathBuf, dest: PathBuf| -> io::Result<()> {
            install_new(&source, &dest)?;
            moves.push((source, dest));
            Ok(())
        };
        let result = (|| -> io::Result<()> {
            for (i, (rel, old)) in paths.into_iter().enumerate() {
                let dest = self.output.join(&rel);
                fs::create_dir_all(dest.parent().unwrap())?;
                if old {
                    move_new(dest.clone(), stage.path().join(format!("backup-{i}")))?;
                }
                move_new(out.join(rel), dest)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            let mut failed = false;
            for (source, dest) in moves.into_iter().rev() {
                failed |= install_new(&dest, &source).is_err();
            }
            if failed {
                return Err(format!(
                    "{e}. Inspect retained backups at {}",
                    stage.keep().display()
                )
                .into());
            }
            return Err(e.into());
        }
        Ok(())
    }
}
