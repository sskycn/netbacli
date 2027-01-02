//! Local, content-addressed snapshots. Never hard-link mutable outputs to
//! cached files. Use the project lock and same-filesystem directory moves.
mod fingerprint;
use crate::{Files, Kind, Plan, Result, Task, install_new, providers::Payload};
pub(crate) use fingerprint::{Upstream, key, sources};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheMode {
    Off,
    Incremental,
    Rebuild,
    Reuse,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    digest: String,
    binaries: BTreeSet<String>,
}

/// Proof of a verified hit, used to avoid replacing identical managed outputs.
pub struct Hit {
    digest: String,
    key: String,
}

impl Hit {
    pub(crate) fn matches(&self, task: &Task, files: &Files, dir: &Path) -> bool {
        let binaries = files
            .entries
            .iter()
            .filter(|(_, src)| files.binaries.contains(*src))
            .map(|(name, _)| name.clone())
            .collect();
        verify(
            dir,
            task,
            &self.key,
            Index {
                digest: self.digest.clone(),
                binaries,
            },
        )
        .is_ok()
    }
}

pub(crate) struct Product {
    pub files: Files,
    pub hit: Option<Hit>,
    pub pending: Option<Pending>,
    pub digest: String,
}

impl Product {
    pub(crate) fn build(
        plan: &Plan,
        task: &Task,
        cache: Option<&Cache>,
        inputs: &str,
        compile: impl FnOnce() -> Result<Files>,
    ) -> Result<Self> {
        let Some(cache) = cache else {
            return Ok(Self {
                files: compile()?,
                hit: None,
                pending: None,
                digest: String::new(),
            });
        };
        let before = key(plan, task, inputs)?;
        if let Some((files, hit)) = cache.load(task, &before)? {
            return Ok(Self {
                files,
                digest: hit.digest.clone(),
                hit: Some(hit),
                pending: None,
            });
        }
        let files = compile()?;
        let after = key(plan, task, inputs)?;
        let (entry, digest) = cache.stage(&files, &after)?;
        Ok(Self {
            files,
            digest,
            hit: None,
            pending: Some(entry),
        })
    }
}

pub(crate) struct Cache {
    base: PathBuf,
    mode: CacheMode,
}

pub(crate) struct Pending {
    temp: tempfile::TempDir,
    dest: PathBuf,
}

fn directory(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(format!("Unsafe cache path {}", path.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

impl Files {
    // Destinations must be private, newly created staging roots.
    pub(crate) fn copy_to(&self, dir: &Path) -> Result<()> {
        for (name, src) in &self.entries {
            let dest = dir.join(name);
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut out = fs::File::create_new(dest)?;
            let mut file = fs::File::open(src)?;
            io::copy(&mut file, &mut out)?;
            out.set_permissions(file.metadata()?.permissions())?;
        }
        Ok(())
    }
}

impl Cache {
    pub(crate) fn open(plan: &Plan) -> Result<Option<Self>> {
        if plan.cache == CacheMode::Off {
            return Ok(None);
        }
        let mut base = plan.root().to_owned();
        for name in [".netba-cache", "v1"] {
            base.push(name);
            if !directory(&base)? {
                if plan.cache == CacheMode::Reuse {
                    return Err("Missing build cache. Run netba build --incremental first".into());
                }
                fs::create_dir(&base)?;
            }
        }
        Ok(Some(Self {
            base,
            mode: plan.cache,
        }))
    }

    fn load(&self, task: &Task, key: &str) -> Result<Option<(Files, Hit)>> {
        let entry = self.base.join(key);
        if self.mode == CacheMode::Rebuild {
            return Ok(None);
        }
        if directory(&entry)? {
            match read(&entry, task, key) {
                Ok((files, digest)) => {
                    return Ok(Some((
                        files,
                        Hit {
                            key: key.to_owned(),
                            digest,
                        },
                    )));
                }
                Err(e) if self.mode == CacheMode::Reuse => {
                    return Err(format!("Invalid cached build: {e}").into());
                }
                Err(_) => return Ok(None),
            }
        }
        if self.mode == CacheMode::Reuse {
            return Err("No matching cached build. Run netba build --incremental first".into());
        }
        Ok(None)
    }

    fn stage(&self, files: &Files, key: &str) -> Result<(Pending, String)> {
        let temp = tempfile::tempdir_in(&self.base)?;
        let data = temp.path().join("files");

        let binaries = files
            .entries
            .iter()
            .filter(|(_, src)| files.binaries.contains(*src))
            .map(|(name, _)| name.clone())
            .collect();
        let digest = fingerprint::digest(files, key, Some(&data))?;
        let index = Index {
            digest: digest.clone(),
            binaries,
        };
        fs::write(temp.path().join("index.json"), serde_json::to_vec(&index)?)?;
        Ok((
            Pending {
                temp,
                dest: self.base.join(key),
            },
            digest,
        ))
    }
}

impl Pending {
    pub(crate) fn commit(self) -> Result<()> {
        let previous = if directory(&self.dest)? {
            let backup = tempfile::tempdir_in(self.dest.parent().unwrap())?;
            install_new(&self.dest, &backup.path().join("old"))?;
            Some(backup)
        } else {
            None
        };
        if let Err(e) = install_new(self.temp.path(), &self.dest) {
            if let Some(backup) = previous {
                install_new(&backup.path().join("old"), &self.dest)?;
            }
            return Err(e.into());
        }
        Ok(())
    }
}

fn read(entry: &Path, task: &Task, key: &str) -> Result<(Files, String)> {
    let index = entry.join("index.json");
    let data = entry.join("files");
    if !index.symlink_metadata()?.is_file() || !directory(&data)? {
        return Err("Invalid cache layout".into());
    }
    verify(&data, task, key, serde_json::from_slice(&fs::read(index)?)?)
}

fn verify(data: &Path, task: &Task, key: &str, mut index: Index) -> Result<(Files, String)> {
    let mut files = Files::default();
    let server = matches!(task.build.payload, Payload::Server { .. });
    // Discover real names on disk. Manifest strings are never opened as paths.
    for file in WalkDir::new(data).min_depth(1).follow_root_links(false) {
        let file = file?;
        if file.file_type().is_dir() {
            continue;
        }
        let name = file.path().strip_prefix(data)?;
        files.insert(file.path(), name, server)?;
        if index
            .binaries
            .remove(&name.to_str().unwrap().replace('\\', "/"))
        {
            files.binaries.insert(file.path().to_owned());
        }
    }
    if files.entries.is_empty()
        || !index.binaries.is_empty()
        || matches!(task.kind, Kind::Go | Kind::Rust) == files.binaries.is_empty()
        || fingerprint::digest(&files, key, None)? != index.digest
    {
        return Err("Cache checksum or file set mismatch".into());
    }
    Ok((files, index.digest))
}
