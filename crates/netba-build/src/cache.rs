//! Verified, content-addressed snapshots. Never hard-link mutable outputs to
//! cached files. Use the project lock and same-filesystem directory moves.
mod dependency;
mod fingerprint;
pub(crate) mod retention;
use dependency::Dependency;
pub(crate) mod wire;
use crate::{Files, Kind, Plan, Result, Task, install_new, providers::Payload};
pub(crate) use fingerprint::{Upstream, key, sources, visit_inputs};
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
    pub(crate) worker: Option<String>,
    pub(crate) attempts: usize,
    pub(crate) source: &'static str,
    digest: String,
    pub(crate) key: String,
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
        fleet: &crate::remote::Fleet<'_>,
        upstream: &Upstream,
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
        let plan = fleet.plan;
        let before = key(plan, task, inputs)?;
        if let Some((files, hit)) = cache.local(task, &before)? {
            return Ok(Self {
                files,
                digest: hit.digest.clone(),
                hit: Some(hit),
                pending: None,
            });
        }
        if cache.mode != CacheMode::Rebuild
            && let Some(store) = &cache.store
        {
            match cache.fetch(store, task, &before) {
                Ok(Some(p)) => return Ok(p),
                Ok(None) => {}
                Err(e) if !cache.required && cache.mode != CacheMode::Reuse => {
                    eprintln!("Remote cache miss for {} [{}]: {e}", task.name, task.target)
                }
                Err(e) => return Err(format!("Remote cache lookup failed: {e}").into()),
            }
        }
        if cache.mode == CacheMode::Reuse {
            return Err("No matching cached build. Run netba build --incremental first".into());
        }
        let local = |attempts| {
            let files = compile()?;
            let after = key(plan, task, inputs)?;
            let (entry, digest) = cache.stage(&files, &after)?;
            Ok(Self {
                files,
                hit: (attempts > 1).then(|| Hit {
                    source: "local",
                    worker: None,
                    attempts,
                    digest: digest.clone(),
                    key: after,
                }),
                digest,
                pending: Some(entry),
            })
        };
        fleet.dispatch(
            task,
            local,
            || {
                crate::worker::request(
                    plan,
                    task,
                    &before,
                    upstream,
                    fleet.sources.get(task.name.as_str()),
                )
            },
            |worker, attempts, data| {
                let mut product = cache.receive(task, &before, data, "worker")?;
                let hit = product.hit.as_mut().unwrap();
                hit.worker = Some(worker.into());
                hit.attempts = attempts;
                Ok(product)
            },
        )
    }
}

pub(crate) struct Cache {
    pub(crate) base: PathBuf,
    mode: CacheMode,
    store: Option<crate::remote::Store>,
    required: bool,
    read_only: bool,
}

pub(crate) struct Pending {
    temp: tempfile::TempDir,
    dest: PathBuf,
    names: Vec<String>,
    upload: bool,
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
                if plan.cache == CacheMode::Reuse && plan.distribution.remote_cache.is_none() {
                    return Err("Missing build cache. Run netba build --incremental first".into());
                }
                fs::create_dir(&base)?;
            }
        }
        Ok(Some(Self {
            base,
            mode: plan.cache,
            store: plan
                .distribution
                .remote_cache
                .as_deref()
                .map(crate::remote::Store::open)
                .transpose()?,
            required: plan.distribution.required,
            read_only: plan.distribution.read_only || plan.cache == CacheMode::Reuse,
        }))
    }

    fn local(&self, task: &Task, key: &str) -> Result<Option<(Files, Hit)>> {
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
                            worker: None,
                            attempts: 0,
                            source: "cache",
                            key: key.to_owned(),
                            digest,
                        },
                    )));
                }
                Err(e) if self.mode == CacheMode::Reuse && self.store.is_none() => {
                    return Err(format!("Invalid cached build: {e}").into());
                }
                Err(_) => return Ok(None),
            }
        }
        Ok(None)
    }

    fn receive(
        &self,
        task: &Task,
        key: &str,
        data: fs::File,
        source: &'static str,
    ) -> Result<Product> {
        let (mut entry, files, digest) = wire::decode(data, &self.base, key, task)?;
        entry.upload = source == "worker";
        let hit = Hit {
            worker: None,
            attempts: 0,
            source,
            key: key.into(),
            digest: digest.clone(),
        };
        Ok(Product {
            files,
            hit: Some(hit),
            pending: Some(entry),
            digest,
        })
    }

    fn fetch(
        &self,
        store: &crate::remote::Store,
        task: &Task,
        key: &str,
    ) -> Result<Option<Product>> {
        let mut data = tempfile::tempfile()?;
        if !store.get(key, &mut data)? {
            return Ok(None);
        }
        self.receive(task, key, data, "remote").map(Some)
    }

    pub(crate) fn publish(&self, entries: &[Pending], jobs: usize) -> Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        if self.read_only {
            return Ok(());
        }
        let uploads: Vec<_> = entries.iter().filter(|e| e.upload).collect();
        crate::scheduler::parallel(jobs, uploads.len(), |i| {
            let e = uploads[i];
            let send = || -> Result<()> {
                let mut data = tempfile::tempfile()?;
                e.encode(&mut data)?;
                store.put(e.key(), data)
            };
            match send() {
                Err(e) if !self.required => {
                    eprintln!("Remote cache upload skipped: {e}");
                    Ok(())
                }
                r => r,
            }
        })?;
        Ok(())
    }

    pub(crate) fn stage(&self, files: &Files, key: &str) -> Result<(Pending, String)> {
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
                names: files.entries.keys().cloned().collect(),
                upload: true,
            },
            digest,
        ))
    }
}

impl Pending {
    pub(crate) fn key(&self) -> &str {
        self.dest.file_name().unwrap().to_str().unwrap()
    }
    pub(crate) fn commit(self) -> Result<()> {
        let previous = if directory(&self.dest)? {
            let backup = tempfile::tempdir_in(self.dest.parent().unwrap())?;
            install_new(&self.dest, &backup.path().join("old"))?;
            Some(backup)
        } else {
            None
        };
        if let Err(e) = install_new(self.temp.path(), &self.dest) {
            if let Some(backup) = previous
                && let Err(rollback) = install_new(&backup.path().join("old"), &self.dest)
            {
                return Err(format!(
                    "{e}. Cache rollback failed ({rollback}). Backup at {}",
                    backup.keep().display()
                )
                .into());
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

fn verify(data: &Path, task: &Task, key: &str, index: Index) -> Result<(Files, String)> {
    if matches!(task.kind, Kind::Go | Kind::Rust) == index.binaries.is_empty() {
        return Err("Cache checksum or file set mismatch".into());
    }
    verify_files(
        data,
        matches!(task.build.payload, Payload::Server { .. }),
        key,
        index,
    )
}

fn verify_files(data: &Path, server: bool, key: &str, mut index: Index) -> Result<(Files, String)> {
    let mut files = Files::default();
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
        || fingerprint::digest(&files, key, None)? != index.digest
    {
        return Err("Cache checksum or file set mismatch".into());
    }
    Ok((files, index.digest))
}
