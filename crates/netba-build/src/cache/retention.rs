//! Best-effort LRU pruning. Callers hold the project or source-store lock.
use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};
use walkdir::WalkDir;

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub days: Option<u32>,
    pub bytes: Option<u64>,
    pub entries: Option<usize>,
}

pub(crate) fn digest_name(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

#[derive(Serialize, Default)]
pub(crate) struct Pruned {
    pub removed: usize,
    pub bytes: u64,
}

struct Entry {
    path: PathBuf,
    used: SystemTime,
    size: u64,
}

impl Limits {
    pub fn active(self) -> bool {
        self.days.is_some() || self.bytes.is_some() || self.entries.is_some()
    }

    pub fn validate(self) -> Result<()> {
        if self.bytes == Some(0) || self.days == Some(0) || self.entries == Some(0) {
            return Err("Cache limits must be positive".into());
        }
        Ok(())
    }

    pub(crate) fn prune(
        self,
        base: &Path,
        pinned: &BTreeSet<String>,
        sources: bool,
    ) -> Result<Pruned> {
        self.validate()?;
        let mut items = vec![];
        let now = SystemTime::now();
        let mut total = 0u64;
        let mut count = 0;
        let over_limit = |bytes, entries| {
            self.bytes.is_some_and(|n| bytes > n) || self.entries.is_some_and(|n| entries > n)
        };
        let expired = |used| {
            self.days.is_some_and(|d| {
                now.duration_since(used).unwrap_or_default().as_secs() >= u64::from(d) * 86400
            })
        };
        for entry in fs::read_dir(base)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|n| digest_name(n)) else {
                continue;
            };
            let path = entry.path();
            let ty = entry.file_type()?;
            let (stamp, size) = if sources && ty.is_file() {
                (path.clone(), entry.metadata()?.len())
            } else if !sources && ty.is_dir() {
                let Some(size) = snapshot_size(&path) else {
                    continue;
                };
                (path.join("index.json"), size)
            } else {
                continue;
            };
            total = total.saturating_add(size);
            count += 1;
            if pinned.contains(name) {
                if let Ok(file) = fs::OpenOptions::new().write(true).open(&stamp) {
                    let _ = file.set_modified(now);
                }
                continue;
            }
            items.push(Entry {
                path,
                size,
                used: stamp.symlink_metadata()?.modified()?,
            });
        }
        // Age-only eviction needs a linear scan. Order candidates only if
        // the store actually exceeds a capacity limit.
        if over_limit(total, count) {
            items.sort_unstable_by(|a, b| a.used.cmp(&b.used).then_with(|| a.path.cmp(&b.path)));
        }
        let mut stats = Pruned::default();
        for item in items {
            if !expired(item.used) && !over_limit(total, count) {
                continue;
            }
            if sources {
                fs::remove_file(item.path)?
            } else {
                fs::remove_dir_all(item.path)?
            }
            stats.removed += 1;
            stats.bytes += item.size;
            total -= item.size;
            count -= 1;
        }
        Ok(stats)
    }
}

// Never treat a bare hash-shaped directory, unknown top-level files, or a
// symlink as an owned snapshot. Do not follow links even when counting bytes.
fn snapshot_size(path: &Path) -> Option<u64> {
    let index = path.join("index.json");
    let meta = index.symlink_metadata().ok()?;
    if !meta.is_file()
        || meta.len() > 4 * 1024 * 1024
        || !path.join("files").symlink_metadata().ok()?.is_dir()
        || fs::read_dir(path).ok()?.count() != 2
    {
        return None;
    }
    let index: super::Index = serde_json::from_reader(fs::File::open(index).ok()?).ok()?;
    if !digest_name(&index.digest) {
        return None;
    }
    let mut size = meta.len();
    for f in WalkDir::new(path.join("files")).follow_root_links(false) {
        let f = f.ok()?;
        if f.file_type().is_file() {
            size = size.checked_add(f.metadata().ok()?.len())?
        } else if !f.file_type().is_dir() {
            return None;
        }
    }
    Some(size)
}
