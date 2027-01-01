//! A bounded, project-local undo journal. Write before the first source change.
//! Interrupted plans remain reviewable even if only a prefix reached disk.
use crate::{
    StudioResult as Result,
    workspace::files,
    workspace::store::{Plan, Workspace, hash, target},
};
use serde::{Deserialize, Serialize};
#[cfg(feature = "editor-api")]
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const DIR: &str = ".netbaui/history";
const MAX: u64 = 64 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct File {
    entry: String,
    // Explicit null means creation or removal. An omitted field is damage,
    // and must never authorize deleting or recreating a user's file.
    #[serde(deserialize_with = "Option::deserialize")]
    before: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    after: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Record {
    // Older journals only stored paths relative to the source tree.
    src: Option<String>,
    files: Vec<File>,
    folders: Vec<(String, bool)>,
    version: Option<String>,
    #[serde(default, rename = "rollbackIncomplete")]
    rollback_incomplete: bool,
}
fn location(ws: &Workspace, id: &str) -> Result<PathBuf> {
    let bare = id.strip_suffix(".pending").unwrap_or(id);
    let (time, nonce) = bare.split_once('-').ok_or("无效历史编号")?;
    if time.parse::<u128>().is_err()
        || nonce.len() != 48
        || !nonce.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("无效历史编号".into());
    }
    target(&ws.root, &format!("{DIR}/{id}.json"))
}
fn records(ws: &Workspace) -> Result<Vec<String>> {
    let dir = target(&ws.root, DIR)?;
    if !dir.try_exists().map_err(|e| e.to_string())? {
        return Ok(vec![]);
    }
    let mut names = Vec::new();
    for file in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let file = file.map_err(|e| e.to_string())?;
        if !file.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        if let Some(id) = file
            .file_name()
            .to_str()
            .and_then(|v| v.strip_suffix(".json"))
            && location(ws, id).is_ok()
        {
            names.push(id.to_owned());
        }
    }
    names.sort_unstable_by(|a, b| b.cmp(a));
    Ok(names)
}
fn read(ws: &Workspace, id: &str) -> Result<Record> {
    let file = location(ws, id)?;
    let info = fs::symlink_metadata(&file).map_err(|e| e.to_string())?;
    if !info.is_file() {
        return Err("历史记录必须是普通文件".into());
    }
    if info.len() > MAX {
        return Err("历史记录过大".into());
    }
    let record: Record = serde_json::from_slice(&fs::read(file).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    if record.files.iter().any(|f| match &f.after {
        Some(digest) => digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()),
        None => f.before.is_none(),
    }) {
        return Err("无效的历史记录".into());
    }
    Ok(record)
}
#[cfg(feature = "editor-api")]
pub fn inspect(ws: &Workspace, body: &[u8]) -> Result<Value> {
    let req: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let mut list = vec![];
    for id in records(ws)? {
        if let Some(key) = req["id"].as_str()
            && key != id
        {
            continue;
        }
        let record = match read(ws, &id) {
            Ok(record) => record,
            Err(error) if !req["id"].is_string() => {
                ws.warn(format!("无法读取历史记录 {id} · {error}"));
                continue;
            }
            Err(error) => return Err(error),
        };
        if record.src.as_ref().is_some_and(|src| src != &ws.src) {
            continue;
        }
        if let Some(entry) = req["entry"].as_str() {
            if !(files::component(ws, entry) || entry.starts_with(&format!("{}/", ws.layouts)))
                || !files::valid(entry)
                || !entry.ends_with(".html")
            {
                return Err("请选择组件".into());
            }
            let Some(f) = record
                .files
                .iter()
                .find(|f| f.entry == entry && f.before.is_some())
            else {
                continue;
            };
            if req["id"].is_string() {
                return Ok(json!({"text":f.before,"digest":f.after}));
            }
        }
        list.push(json!({
            "id":id,"version":record.version,
            "files":record.files.iter().map(|f|&f.entry).collect::<Vec<_>>(),
            "interrupted":id.ends_with(".pending"),
            "rollbackIncomplete":record.rollback_incomplete
        }));
    }
    Ok(json!(list))
}

pub fn prepare(ws: &Workspace, plan: &Plan) -> Result<Option<PathBuf>> {
    if plan.draft_stamp.is_none() {
        return Ok(None);
    }
    let prefix = format!("{}/", ws.src);
    let mut files = vec![];
    for c in &plan.changes {
        let entry = c.file.strip_prefix(&prefix).ok_or("无效的工程路径")?;
        files.push(File {
            entry: entry.to_owned(),
            before: c.before.clone(),
            after: (c.kind != "remove").then(|| hash(&c.after)),
        });
    }
    let record = Record {
        src: Some(ws.src.clone()),
        files,
        folders: plan.folders.clone(),
        version: plan.version.clone(),
        rollback_incomplete: false,
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let path = location(ws, &format!("{now}-{}.pending", plan.id))?;
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    stage(&path, &record)?
        .persist_noclobber(&path)
        .map_err(|e| e.to_string())?;
    Ok(Some(path))
}

fn stage(path: &Path, record: &Record) -> Result<tempfile::NamedTempFile> {
    let bytes = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX {
        return Err("历史记录超过 64 MiB，请分批保存".into());
    }
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|e| e.to_string())?;
    tmp.write_all(&bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    Ok(tmp)
}

fn pending_id(path: &Path) -> Result<&str> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| s.ends_with(".pending"))
        .ok_or_else(|| "无效历史编号".into())
}

// Replace only a valid journal from this workspace. If marking the conflict
// fails (e.g. disk full), the original interruption record stays recoverable.
fn mark_partial(ws: &Workspace, path: &Path) -> Result<()> {
    let id = pending_id(path)?;
    let mut record = read(ws, id)?;
    if record.src.as_ref() != Some(&ws.src) || location(ws, id)? != path {
        return Err("历史记录不属于当前工作区".into());
    }
    record.rollback_incomplete = true;
    stage(path, &record)?
        .persist(path)
        .map_err(|e| e.to_string())?;
    Ok(())
}

// A crash can happen before the first edit or after the last undo. Only
// positive evidence of the original tree permits removing an orphan journal.
fn restored(ws: &Workspace, id: &str) -> Result<bool> {
    let record = read(ws, id)?;
    if record.src.as_deref() != Some(&ws.src)
        || (record.files.is_empty() && record.folders.is_empty())
    {
        return Ok(false);
    }
    for file in record.files {
        if files::source(ws, &file.entry)? != file.before {
            return Ok(false);
        }
    }
    let prefix = format!("{}/", ws.src);
    for (folder, created) in record.folders {
        let entry = folder.strip_prefix(&prefix).ok_or("目录无效")?;
        let path = files::path(ws, entry)?;
        match fs::symlink_metadata(path) {
            Ok(meta) if !created && meta.is_dir() => (),
            Err(e) if created && e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Ok(false),
        }
    }
    Ok(true)
}

pub(super) fn discard(ws: &Workspace, path: PathBuf) -> Result<()> {
    let id = pending_id(&path)?;
    if !restored(ws, id).unwrap_or(false) {
        return Err(format!(
            "警告 · 无法确认回滚，已保留历史记录 · {}",
            path.display()
        ));
    }
    fs::remove_file(&path)
        .map_err(|e| format!("警告 · 回滚后清理历史记录失败 · {} · {e}", path.display()))
}

// Run under the workspace write lock, before a later edit can obscure a
// completed rollback. Unknown, damaged and foreign records stay untouched.
pub(crate) fn cleanup_pending(ws: &Workspace) {
    let cleanup = || -> Result<()> {
        for id in records(ws)?
            .into_iter()
            .filter(|id| id.ends_with(".pending"))
        {
            if restored(ws, &id).unwrap_or(false) {
                let path = location(ws, &id)?;
                fs::remove_file(&path).map_err(|e| format!("{} · {e}", path.display()))?;
            }
        }
        Ok(())
    };
    if let Err(e) = cleanup() {
        ws.warn(format!("警告 · 清理已恢复的历史记录失败 · {e}"));
    }
}

fn prune(ws: &Workspace) -> Result<()> {
    let mut size = 0;
    for (i, id) in records(ws)?
        .iter()
        .filter(|id| !id.ends_with(".pending"))
        .enumerate()
    {
        let file = location(ws, id)?;
        size += fs::metadata(&file).map_err(|e| e.to_string())?.len();
        if i >= 40 || size > MAX {
            fs::remove_file(&file).map_err(|e| format!("{} · {e}", file.display()))?;
        }
    }
    Ok(())
}

pub fn finish(ws: &Workspace, path: PathBuf, success: bool) -> Result<()> {
    // Never discard a journal that might still be needed for recovery.
    if !success {
        if let Err(e) = mark_partial(ws, &path) {
            return Err(format!(
                "警告 · 无法标记部分回滚 · {e}。请保留并检查 {}",
                path.display()
            ));
        }
        return Err(format!(
            "警告 · 回滚不完整，已保留待恢复的历史记录 · {}",
            path.display()
        ));
    }
    let completed = path.with_extension("").with_extension("json");
    let archive = || -> std::io::Result<()> {
        let mut pending = tempfile::TempPath::try_from_path(&path)?;
        // A failed no-clobber rename must leave the recovery file in place.
        pending.disable_cleanup(true);
        pending.persist_noclobber(completed).map_err(|e| e.error)
    };
    archive().map_err(|e| {
        format!(
            "警告 · 更改已保存，历史记录归档失败 · {e}。请保留并检查 {}",
            path.display()
        )
    })?;
    prune(ws).map_err(|e| format!("警告 · 历史记录已保存，但清理旧记录失败 · {e}"))
}
pub fn restore(ws: &Workspace, plan: &mut Plan, id: &str) -> Result<()> {
    let record = read(ws, id)?;
    if record.src.as_ref().is_some_and(|src| src != &ws.src) {
        return Err("历史记录属于其他源码目录，请先切换回原目录".into());
    }
    let prefix = format!("{}/", ws.src);
    for (folder, created) in record.folders {
        let entry = folder.strip_prefix(&prefix).ok_or("目录无效")?;
        if !files::valid(entry) || ws.managed(entry) {
            return Err("无法恢复托管目录".into());
        }
        if target(&ws.root, &folder)?.is_dir() == created {
            plan.folders.push((folder, !created));
        }
    }
    for f in record.files {
        if ws.managed(&f.entry) {
            return Err("无法恢复托管文件".into());
        }
        let current = files::source(ws, &f.entry)?;
        if current == f.before {
            continue;
        }
        if current.as_deref().map(hash) != f.after {
            return Err(format!("保留后续修改 · {}", f.entry));
        }
        let kind = if f.before.is_none() {
            "remove"
        } else if current.is_none() {
            "create"
        } else {
            "patch"
        };
        plan.record(
            format!("{prefix}{}", f.entry),
            current,
            f.before.unwrap_or_default(),
            kind,
        )?;
    }
    if id.ends_with(".pending") && record.src.is_some() {
        plan.restoring = Some(location(ws, id)?);
    }
    Ok(())
}
