//! Typed source changes shared by publication and interactive reviews.
use crate::{
    StudioResult as Result,
    workspace::store::{Plan, Workspace, hash},
    workspace::{
        files::{path, source, source_file, walk},
        media,
    },
};
use netbaui_compiler::ProjectOptions;
use serde::Deserialize;
use serde_json::{Value, json};

pub const CONFLICT: &str = "文件已在外部修改，请先比较并合并草稿";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    revision: String,
    #[serde(rename = "draftStamp")]
    draft_stamp: Option<String>,
    #[serde(default)]
    edits: Vec<Edit>,
    #[serde(default)]
    retire: Vec<String>,
    version: Option<String>,
    operation: Option<Operation>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub entry: String,
    pub digest: Option<String>,
    pub text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    to: String,
    digest: Option<String>,
    data: String,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Operation {
    Restore {
        id: String,
    },
    Assets {
        items: Vec<Upload>,
    },
    Asset {
        to: String,
        digest: Option<String>,
        data: String,
    },
    Remove {
        entry: String,
        digest: String,
    },
    Mkdir {
        to: String,
    },
    Copy {
        from: String,
        to: String,
    },
    Move {
        from: String,
        to: String,
    },
}

fn vacant(ws: &Workspace, to: &str) -> Result<String> {
    if path(ws, to)?.try_exists().map_err(|e| e.to_string())? || ws.managed(to) {
        return Err(format!("目标已存在或由项目工具管理 · {to}"));
    }
    Ok(format!("{}/{to}", ws.src))
}

fn transfer(ws: &Workspace, plan: &mut Plan, from: &str, to: &str, moving: bool) -> Result<()> {
    let src = path(ws, from)?;
    let dest = vacant(ws, to)?;
    if src.is_dir() && (to.to_lowercase() + "/").starts_with(&(from.to_lowercase() + "/")) {
        return Err("不能移入自身".into());
    }
    let mut items = vec![(from.to_string(), src.is_dir())];
    if src.is_dir() {
        if !ws.root.join(dest).parent().is_some_and(|p| p.is_dir()) {
            return Err("请选择已有父目录".into());
        }
        items.extend(walk(ws, from, true)?);
    }
    let ownership = if moving {
        generated(ws)?
    } else {
        Default::default()
    };
    let mut budget = 16 * 1024 * 1024usize;
    for (entry, dir) in items {
        let name = format!("{to}{}", &entry[from.len()..]);
        let file = vacant(ws, &name)?;
        let old = format!("{}/{entry}", ws.src);
        if dir {
            plan.folders.push((file, true));
            if moving {
                plan.folders.push((old, false));
            }
        } else {
            if (!source_file(&name) && media::mime(&name).is_none())
                || media::mime(&entry) != media::mime(&name)
                || ws.managed(&entry)
            {
                return Err("不能转移托管文件或非源码文件".into());
            }
            if ownership.contains_key(&entry)
                || matches!(entry.as_str(), "application.json" | "modules.json")
            {
                return Err(format!("请通过应用管理调整生成文件 · {entry}"));
            }
            let text = source(ws, &entry)?.ok_or(CONFLICT)?;
            budget = budget
                .checked_sub(text.len())
                .ok_or("单次转移不能超过 16 MiB")?;
            plan.record(file, None, text.clone(), "create")?;
            if moving {
                plan.record(old, Some(text), String::new(), "remove")?;
            } else {
                plan.copies.push((old, hash(&text)));
            }
        }
    }
    Ok(())
}

// Keep the optional ownership manifest in the same reviewed, reversible
// transaction. Never turn an edited file into an upgradeable generated file.
fn track_module(ws: &Workspace, plan: &mut Plan, from: &str, to: Option<&str>) -> Result<()> {
    if from.starts_with("components/")
        && from.ends_with(".html")
        && source(ws, &format!("{from}.bindings.json"))?.is_some()
    {
        return Err("业务组件包含绑定文件，请移动整个组件目录".into());
    }
    let Some(before) = source(ws, "modules.json")? else {
        return Ok(());
    };
    let mut model: Value = serde_json::from_str(&before).map_err(|e| e.to_string())?;
    if model["version"] != 1 {
        return Err("无法更新模块版本".into());
    }
    let canonical = serde_json::to_string_pretty(&model).map_err(|e| e.to_string())? + "\n";
    let folder = format!("{from}/");
    let mut changed = false;
    for item in model["modules"].as_array_mut().ok_or("缺少模块表")? {
        let mut edits = Vec::new();
        let files = item["files"].as_array_mut().ok_or("缺少模块文件表")?;
        for entry in files.iter_mut() {
            let old = entry.as_str().ok_or("无效的模块文件")?;
            if old == from || old.starts_with(&folder) {
                let dest = to.ok_or("请先在业务模块中解除归属")?;
                let path = format!("{dest}{}", &old[from.len()..]);
                edits.push((old.to_string(), path.clone()));
                *entry = json!(path);
            }
        }
        if !edits.is_empty() {
            files.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            if files.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err("模块文件路径冲突".into());
            }
        }
        for (old, new) in edits {
            if item["entry"] == old {
                if !new.starts_with(&format!("{}/", ws.pages)) {
                    return Err("模块入口应保留在页面目录".into());
                }
                item["entry"] = json!(new);
            }
            if let Some(generated) = item.get_mut("generated").and_then(Value::as_object_mut) {
                generated.remove(&old);
            }
            changed = true;
        }
    }
    if changed {
        if before != canonical {
            return Err("保留手写模块配置，请先在业务模块中调整文件归属".into());
        }
        let after = serde_json::to_string_pretty(&model).map_err(|e| e.to_string())? + "\n";
        plan.patch(ws, "modules.json", before, after)?;
    }
    Ok(())
}

impl Request {
    pub(super) fn generated(
        ws: &Workspace,
        stamp: String,
        edits: Vec<Edit>,
        retire: Vec<String>,
    ) -> Self {
        Self {
            revision: ws.revision.clone(),
            draft_stamp: Some(stamp),
            edits,
            retire,
            version: None,
            operation: None,
        }
    }
}

pub fn review(
    ws: &Workspace,
    options: &ProjectOptions,
    req: Request,
    index: &mut crate::workspace::links::Index,
) -> Result<Plan> {
    let plan = candidate(ws, req, Some(index))?;
    if !plan.changes.is_empty() {
        ws.check_staged(&plan, options)?;
    }
    Ok(plan)
}

fn upload(ws: &Workspace, plan: &mut Plan, Upload { to, digest, data }: Upload) -> Result<()> {
    if media::mime(&to).is_none() || ws.managed(&to) {
        return Err("请选择受支持的资源".into());
    }
    media::validate(&to, &data)?;
    let before = source(ws, &to)?;
    if before.as_deref().map(hash) != digest {
        return Err(format!("{CONFLICT} · {to}"));
    }
    plan.record(format!("{}/{to}", ws.src), before, data, "asset")
}

fn generated(ws: &Workspace) -> Result<serde_json::Map<String, Value>> {
    let Some(text) = source(ws, "application.json")? else {
        return Ok(Default::default());
    };
    let mut app: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(app
        .get_mut("generated")
        .and_then(Value::as_object_mut)
        .map(std::mem::take)
        .unwrap_or_default())
}

// Check incoming references in the proposed tree, including simultaneous
// removals. The staging build and final digest check still run afterwards.
fn check_removals(
    ws: &Workspace,
    index: &mut crate::workspace::links::Index,
    entries: &[String],
    edits: &[Edit],
) -> Result<()> {
    crate::workspace::recovery::ensure_clean(ws, entries)?;
    let changes = edits
        .iter()
        .map(|e| (e.entry.clone(), e.text.clone()))
        .collect();
    let uses = index.analyze_with(ws, &changes)?;
    for entry in entries {
        if let Some(owner) = uses
            .get(entry)
            .and_then(|owners| owners.iter().find(|v| !entries.contains(v)))
        {
            return Err(format!("{entry} 仍由 {owner} 引用"));
        }
    }
    Ok(())
}

pub fn candidate(
    ws: &Workspace,
    req: Request,
    index: Option<&mut crate::workspace::links::Index>,
) -> Result<Plan> {
    if req.revision != ws.revision {
        return Err("项目配置已变化，请刷新后重新审阅".into());
    }
    let mut plan = ws.empty_plan()?;
    if index.is_some() {
        if let Some(stamp) = &req.draft_stamp {
            drop(crate::workspace::recovery::verify(ws, stamp)?);
        }
        plan.draft_stamp = Some(match req.draft_stamp {
            Some(stamp) => stamp,
            None => crate::workspace::recovery::current_stamp(ws)?,
        });
    }
    if let Some(v) = req.version {
        if v.len() > 24 || !v.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return Err("组件版本无效".into());
        }
        plan.version = Some(v);
    }
    let mut index = index;
    if let Some(op) = req.operation {
        if !req.edits.is_empty() || !req.retire.is_empty() {
            return Err("请先保存已修改的文件".into());
        }
        match op {
            Operation::Restore { id } => {
                crate::workspace::history::restore(ws, &mut plan, &id)?;
                let mut removed = vec![];
                let mut edits = vec![];
                let mut all = vec![];
                for c in &plan.changes {
                    let entry = c.file[ws.src.len() + 1..].to_owned();
                    all.push(entry.clone());
                    if c.kind == "remove" {
                        removed.push(entry);
                    } else if source_file(&entry) {
                        edits.push(Edit {
                            entry,
                            text: c.after.clone(),
                            digest: None,
                        });
                    }
                }
                crate::workspace::recovery::ensure_clean(ws, &all)?;
                if !removed.is_empty() {
                    check_removals(
                        ws,
                        index.as_deref_mut().ok_or("请通过历史面板恢复")?,
                        &removed,
                        &edits,
                    )?;
                }
            }
            Operation::Asset { to, digest, data } => {
                upload(ws, &mut plan, Upload { to, digest, data })?
            }
            Operation::Assets { items } => {
                if items.is_empty() || items.len() > 32 {
                    return Err("每批限 1 至 32 个文件".into());
                }
                let mut names = std::collections::HashSet::new();
                for item in items {
                    if !names.insert(item.to.to_lowercase()) {
                        return Err("批次中的文件重名".into());
                    }
                    upload(ws, &mut plan, item)?;
                }
            }
            Operation::Remove { entry, digest } => {
                crate::designer::site::track_page(ws, &mut plan, &entry, None)?;
                track_module(ws, &mut plan, &entry, None)?;
                let text = if entry.starts_with("components/")
                    && entry.ends_with(".html")
                    && !ws.managed(&entry)
                {
                    source(ws, &entry)?.ok_or("找不到组件")?
                } else {
                    ws.handwritten(&entry)?
                };
                if hash(&text) != digest || entry == format!("{}/index.html", ws.pages) {
                    return Err("首页或已变更文件不能移除".into());
                }
                if generated(ws)?.contains_key(&entry) {
                    return Err("请从应用路由或内容集合移除生成页面".into());
                }
                check_removals(
                    ws,
                    index.as_deref_mut().ok_or("预览不能移除文件")?,
                    std::slice::from_ref(&entry),
                    &[],
                )?;
                plan.record(
                    format!("{}/{entry}", ws.src),
                    Some(text),
                    String::new(),
                    "remove",
                )?;
            }
            Operation::Mkdir { to } => plan.folders.push((vacant(ws, &to)?, true)),
            Operation::Move { from, to } => {
                transfer(ws, &mut plan, &from, &to, true)?;
                index
                    .as_deref_mut()
                    .ok_or("预览不支持移动")?
                    .transfer(ws, &from, &to, &mut plan, true)?;
                crate::designer::site::track_page(ws, &mut plan, &from, Some(&to))?;
                track_module(ws, &mut plan, &from, Some(&to))?;
            }
            Operation::Copy { from, to } => {
                transfer(ws, &mut plan, &from, &to, false)?;
                index
                    .as_deref_mut()
                    .ok_or("预览不支持复制")?
                    .transfer(ws, &from, &to, &mut plan, false)?;
            }
        }
    }
    if !req.retire.is_empty() {
        let ownership = generated(ws)?;
        let config = req
            .edits
            .iter()
            .find(|v| v.entry == "application.json")
            .ok_or("清理需要新应用清单")?;
        let next: Value = serde_json::from_str(&config.text).map_err(|e| e.to_string())?;
        let kept = next["generated"].as_object().ok_or("应用清单缺失")?;
        let retired = &req.retire;
        check_removals(ws, index.ok_or("预览不能清理文件")?, retired, &req.edits)?;
        for entry in retired {
            let text = source(ws, entry)?.ok_or(CONFLICT)?;
            if kept.contains_key(entry)
                || ws.managed(entry)
                || !source_file(entry)
                || entry == "application.json"
                || entry.starts_with("content/")
                || ownership.get(entry).and_then(Value::as_str) != Some(hash(&text).as_str())
            {
                return Err(format!("不能移除手改或非生成文件 · {entry}"));
            }
            plan.record(
                format!("{}/{entry}", ws.src),
                Some(text),
                String::new(),
                "remove",
            )?;
        }
    }
    for Edit {
        entry,
        digest,
        text,
    } in req.edits
    {
        if !source_file(&entry) || ws.managed(&entry) || text.contains('\0') {
            return Err("不能修改托管文件或写入无效字符".into());
        }
        let before = source(ws, &entry)?;
        if before.as_deref().map(hash) != digest {
            return Err(format!("{CONFLICT} · {entry}"));
        }
        if let Some(before) = before {
            if !before.trim().is_empty() && text.trim().is_empty() {
                return Err(format!("不能清空整个文件 · {entry}"));
            }
            plan.patch(ws, &entry, before, text)?;
        } else {
            plan.record(vacant(ws, &entry)?, None, text, "create")?;
        }
    }
    Ok(plan)
}
