//! Local draft log. Immutable payloads are published by a single manifest
//! switch under an OS lock. The previous manifest remains independently usable.
use crate::{
    StudioResult as Result,
    workspace::files,
    workspace::store::{Workspace, hash, target},
};
use serde::{Deserialize, Serialize};
pub const BAD: &str = "草稿索引或文件已损坏，请保留原文件并检查浏览器草稿";
#[derive(Serialize, Deserialize, Clone)]
pub struct Version {
    pub entry: String,
    pub session: String,
    pub version: u64,
    pub time: u64,
    pub key: String,
    pub bytes: usize,
    pub active: bool,
    pub digest: Option<String>,
}
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Index {
    pub revision: u64,
    pub records: Vec<Version>,
}
use std::{collections::HashSet, fs, io::Write, path::Path};
pub fn failure(e: impl std::fmt::Display) -> String {
    format!("本地草稿不可用 · {e}")
}
fn load(ws: &Workspace, dir: &Path, name: &str) -> Result<Index> {
    let p = target(dir, name)?;
    if p.metadata().map_err(failure)?.len() > 4 * 1024 * 1024 {
        return Err(BAD.into());
    }
    let index: Index = serde_json::from_slice(&fs::read(p).map_err(failure)?).map_err(failure)?;
    let mut ids = HashSet::new();
    if index.records.len() > 2048
        || index.revision > 9_007_199_254_740_991
        || index.records.iter().any(|v| {
            !files::valid(&v.entry)
                || !files::source_file_in(ws, &v.entry)
                || v.version >= index.revision
                || !ids.insert(v.version)
                || v.bytes > 16 * 1024 * 1024
                || v.key.len() != 64
                || !v.key.bytes().all(|c| c.is_ascii_hexdigit())
                || v.session.len() != 32
                || !v.session.bytes().all(|c| c.is_ascii_hexdigit())
        })
    {
        return Err(BAD.into());
    }
    Ok(index)
}
pub fn stamp(index: &Index) -> Result<String> {
    Ok(hash(&serde_json::to_string(index).map_err(failure)?))
}
pub fn locked(ws: &Workspace) -> Result<(fs::File, std::path::PathBuf, Index, bool)> {
    let folder = format!(".netbaui/drafts/{}", hash(&ws.src));
    let dir = target(&ws.root, &folder)?;
    if !dir.try_exists().map_err(failure)? {
        fs::create_dir_all(&dir).map_err(failure)?;
        let ignore = target(&ws.root, ".netbaui/drafts/.gitignore")?;
        if let Ok(mut file) = fs::File::create_new(ignore) {
            file.write_all(b"*\n").map_err(failure)?;
        }
    }
    let dir = target(&ws.root, &folder)?;
    let guard = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(target(&dir, "lock")?)
        .map_err(failure)?;
    guard.lock().map_err(failure)?;
    let mut recovered = false;
    let index = if !target(&dir, "index.json")?.try_exists().map_err(failure)?
        && !target(&dir, "previous.json")?
            .try_exists()
            .map_err(failure)?
    {
        Index::default()
    } else {
        load(ws, &dir, "index.json").or_else(|_| {
            recovered = true;
            load(ws, &dir, "previous.json")
        })?
    };
    Ok((guard, dir, index, recovered))
}
pub fn ensure_clean(ws: &Workspace, entries: &[String]) -> Result<()> {
    lock_clean(ws, entries).map(drop)
}
pub fn lock_clean(ws: &Workspace, entries: &[String]) -> Result<fs::File> {
    let (guard, _, index, recovered) = locked(ws)?;
    if recovered
        || index
            .records
            .iter()
            .any(|v| v.active && entries.contains(&v.entry))
    {
        return Err("存在活动草稿或恢复中的索引，已阻止清理".into());
    }
    Ok(guard)
}
pub fn current_stamp(ws: &Workspace) -> Result<String> {
    let (_lock, _, index, _) = locked(ws)?;
    stamp(&index)
}
// Hold this guard across publication so a second dev process cannot change
// the draft heads between validation and the final file transaction.
pub fn verify(ws: &Workspace, expected: &str) -> Result<fs::File> {
    let (guard, _, index, recovered) = locked(ws)?;
    if recovered || stamp(&index)? != expected {
        return Err("草稿版本已变化，请刷新后重新审阅".into());
    }
    Ok(guard)
}
