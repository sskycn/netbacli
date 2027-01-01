//! Bounded source access shared by the editor, recovery and publication.
use super::{
    media,
    store::{Workspace, target},
};
use crate::StudioResult as Result;
use std::{fs, path::PathBuf};
use swc_html_parser::{parse_file_as_document, parser::ParserConfig};

pub fn valid(entry: &str) -> bool {
    entry.len() <= 1024
        && !entry.contains(['\\', ':', '?', '#', '<', '>', '"', '|', '*'])
        && !entry.chars().any(char::is_control)
        && entry
            .split('/')
            .all(|p| !p.is_empty() && !p.starts_with('.') && !p.ends_with([' ', '.']))
}

fn under(entry: &str, dir: &str) -> bool {
    dir.is_empty()
        || entry
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub(crate) fn component(ws: &Workspace, entry: &str) -> bool {
    under(entry, &ws.components)
}

/// Default project layout for callers without an open workspace.
pub fn source_file(entry: &str) -> bool {
    is_source(entry, "components")
}

pub fn source_file_in(ws: &Workspace, entry: &str) -> bool {
    is_source(entry, &ws.components)
}

fn is_source(entry: &str, components: &str) -> bool {
    // Do not expose arbitrary JSON (environment files, exports or secrets).
    if matches!(
        entry,
        "application.json"
            | "modules.json"
            | "application.routes.json"
            | "sitemap.xml"
            | "feed.xml"
    ) || (under(entry, components) && entry.ends_with(".html.bindings.json"))
        || (entry.starts_with("content/") && entry.ends_with(".md"))
        || (entry.starts_with("data/routes/") && entry.ends_with(".json"))
    {
        return valid(entry);
    }
    entry.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "html" | "htm" | "nbhtml" | "js" | "mjs" | "ts" | "mts" | "css"
        )
    })
}

pub fn path(ws: &Workspace, entry: &str) -> Result<PathBuf> {
    if !valid(entry) {
        return Err("请选择源码目录内的普通文件或目录".into());
    }
    let path = target(&ws.root, &format!("{}/{entry}", ws.src))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fs::metadata(&path).is_ok_and(|m| m.is_file() && m.nlink() > 1) {
            return Err("不能编辑硬链接".into());
        }
    }
    Ok(path)
}

pub fn source(ws: &Workspace, entry: &str) -> Result<Option<String>> {
    path(ws, entry)?;
    if !source_file_in(ws, entry) && media::mime(entry).is_none() {
        return Err("仅支持 HTML、CSS、JS、TS、Markdown、XML、JSON 源码".into());
    }
    ws.source(entry)
}

// A directory transfer must account for every child, including empty folders.
// The tree can omit inaccessible items, but a transfer must fail closed.
pub fn walk(ws: &Workspace, root: &str, strict: bool) -> Result<Vec<(String, bool)>> {
    let mut items = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(entry) = pending.pop() {
        let dir = if entry.is_empty() {
            target(&ws.root, &ws.src)?
        } else {
            path(ws, &entry)?
        };
        for child in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let child = child.map_err(|e| e.to_string())?;
            let kind = child.file_type().map_err(|e| e.to_string())?;
            let name = child.file_name();
            let name = name.to_string_lossy();
            let name = if entry.is_empty() {
                name.into_owned()
            } else {
                format!("{entry}/{name}")
            };
            if !valid(&name) || name.contains('\u{fffd}') || (!kind.is_dir() && !kind.is_file()) {
                if strict {
                    return Err("目录包含隐藏文件、链接或特殊路径".into());
                }
                continue;
            }
            if kind.is_dir() {
                pending.push(name.clone());
            }
            if items.len() >= 10000 {
                return Err("项目条目超过 10000".into());
            }
            items.push((name, kind.is_dir()));
        }
    }
    items.sort();
    Ok(items)
}

pub fn parse(
    raw: &str,
    template: bool,
) -> Result<(
    swc_html_ast::Document,
    impl Fn(swc_common::BytePos) -> usize,
)> {
    let mut html = raw.trim_start_matches('\u{feff}');
    if template && html.lines().next() == Some("---") {
        let mut lines = html.split_inclusive('\n');
        lines.next();
        if lines.any(|line| line.trim_end() == "---") {
            html = &html[html.len() - lines.map(str::len).sum::<usize>()..];
        }
    }
    let cm = swc_common::SourceMap::default();
    let file = cm.new_source_file(swc_common::FileName::Anon.into(), html.to_owned());
    let tree = parse_file_as_document(&file, ParserConfig::default(), &mut vec![])
        .map_err(|_| "无法定位页面元素")?;
    let base = raw.len() - file.src.len();
    let offset =
        move |pos: swc_common::BytePos| base + pos.0.saturating_sub(file.start_pos.0) as usize;
    Ok((tree, offset))
}
