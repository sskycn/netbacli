use super::{Cache, Index, Product, verify_files, wire};
use crate::{Result, Task};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Only declared upstream products travel to a worker. Paths are local
/// staging details and never enter the request metadata.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Dependency {
    pub target: String,
    pub digest: String,
    key: String,
    binaries: BTreeSet<String>,
    #[serde(skip)]
    snapshot: Option<Arc<Snapshot>>,
}

struct Snapshot {
    root: PathBuf,
    names: Vec<String>,
}

impl Dependency {
    pub fn send(&self, out: &mut impl io::Write, offset: u64) -> Result<()> {
        let snapshot = self.snapshot.as_ref().ok_or("Missing upstream snapshot")?;
        wire::write_files(
            out,
            snapshot
                .names
                .iter()
                .map(|name| (name.as_str(), snapshot.root.join(name))),
            offset,
        )
    }

    pub fn receive(&self, input: &mut impl io::Read, dir: &Path) -> Result<()> {
        crate::component(&self.target)?;
        let dir = dir.join(&self.target);
        fs::create_dir_all(dir.parent().unwrap())?;
        fs::create_dir(&dir)?;
        wire::read_files(input, &dir, true)?;
        verify_files(
            &dir,
            true,
            &self.key,
            Index {
                digest: self.digest.clone(),
                binaries: self.binaries.clone(),
            },
        )?;
        Ok(())
    }
}

impl Product {
    pub fn dependency(&self, task: &Task, cache: &Cache, transfer: bool) -> Dependency {
        let mut dep = Dependency {
            target: task.target.clone(),
            digest: self.digest.clone(),
            key: String::new(),
            binaries: BTreeSet::new(),
            snapshot: None,
        };
        if transfer {
            // Never send files from NETBA_DEPS_DIR, which is accessible to scripts.
            dep.key = match &self.hit {
                Some(h) => h.key.clone(),
                None => self.pending.as_ref().unwrap().key().into(),
            };
            let root = match &self.pending {
                Some(p) => p.temp.path().join("files"),
                None => cache.base.join(&dep.key).join("files"),
            };
            dep.snapshot = Some(Arc::new(Snapshot {
                root,
                names: self.files.entries.keys().cloned().collect(),
            }));
            dep.binaries = self
                .files
                .entries
                .iter()
                .filter(|(_, src)| self.files.binaries.contains(*src))
                .map(|(n, _)| n.clone())
                .collect();
        }
        dep
    }
}
