//! Site ownership, routing and content freshness for editing and publication.
#[cfg(feature = "editor-api")]
use super::content;
use crate::{
    StudioResult as Result,
    workspace::{
        files,
        store::{Workspace, hash},
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub fn pretty(v: &Value) -> Result<String> {
    serde_json::to_string_pretty(v)
        .map(|s| s + "\n")
        .map_err(|e| e.to_string())
}

pub fn read(ws: &Workspace, entry: &str) -> Result<String> {
    files::source(ws, entry)?.ok_or_else(|| format!("Missing source: {entry}"))
}

// A Studio delivery must not silently bypass a changed Markdown collection.
// The UI owns review. The CLI can apply the same refresh non-interactively.
#[cfg(feature = "editor-api")]
pub fn ensure_current(ws: &Workspace) -> Result<()> {
    let Some(text) = files::source(ws, "application.json")? else {
        return Ok(());
    };
    let app: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if app.get("generated").is_none() {
        return Ok(());
    }
    let raw = read(ws, "application.routes.json")?;
    let routes: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    route_sources(
        ws,
        routes["routes"].as_array().ok_or("Invalid route list")?,
        std::iter::empty(),
        &[],
    )?;
    if app["template"] == "inventory" || app.get("collection").is_none() {
        return Ok(());
    }
    let site = serde_json::from_value(app.clone()).map_err(|e| e.to_string())?;
    let (docs, _) = articles(ws)?;
    let files = content::render_project(ws, &site, &docs)?;
    if site
        .collection
        .as_ref()
        .is_none_or(|old| old.iter().ne(files.keys()))
    {
        return Err("内容集合已变化，请先生成并审阅或运行 publish".into());
    }
    for (entry, expected) in files {
        if files::source(ws, &entry)?.as_ref() != Some(&expected) {
            return Err(format!(
                "待发布内容或页面已变化 · {entry}，请先审阅或运行 publish"
            ));
        }
    }
    Ok(())
}
type Articles = (Vec<String>, Vec<(String, String)>);

/// The ordered list is part of the reviewed input, even when it is empty.
pub(crate) fn article_entries(ws: &Workspace) -> Result<Vec<String>> {
    Ok(files::walk(ws, "content", true)?
        .into_iter()
        .filter(|(entry, dir)| {
            !dir && entry.ends_with(".md")
                && entry
                    .strip_prefix("content/")
                    .is_some_and(|name| !name.contains('/'))
        })
        .map(|(entry, _)| entry)
        .collect())
}

pub fn articles(ws: &Workspace) -> Result<Articles> {
    let mut docs = vec![];
    let mut inputs = vec![];
    for entry in article_entries(ws)? {
        let text = read(ws, &entry)?;
        inputs.push((format!("{}/{entry}", ws.src), hash(&text)));
        docs.push(text);
    }
    Ok((docs, inputs))
}

pub fn sitemap(app: &Value, entries: &[Value]) -> Result<String> {
    let mut xml = String::from("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
    for r in entries {
        let path = r["path"].as_str().ok_or("Invalid route")?;
        if path.contains(':')
            || r["redirect"].as_str().is_some_and(|s| !s.is_empty())
            || matches!(r["file"].as_str(), Some("404.html" | "error.html"))
        {
            continue;
        }
        let loc = format!(
            "{}{path}",
            app["origin"].as_str().ok_or("Missing site origin")?
        );
        xml.push_str(&format!(
            "<url><loc>{}</loc></url>\n",
            crate::designer::generate::escape(&loc)
        ));
    }
    Ok(xml + "</urlset>\n")
}

// Follow handwritten pages registered as ordinary static routes. Generated,
// redirected and manually reformatted mappings require explicit review.
pub fn track_page(
    ws: &Workspace,
    plan: &mut crate::workspace::store::Plan,
    from: &str,
    to: Option<&str>,
) -> Result<()> {
    let prefix = format!("{}/", ws.pages);
    let Some(old) = from.strip_prefix(&prefix) else {
        return Ok(());
    };
    let Some(config) = files::source(ws, "application.json")? else {
        return Ok(());
    };
    let mut app: Value = serde_json::from_str(&config).map_err(|e| e.to_string())?;
    let manifest = "application.routes.json";
    if app["generated"].get(manifest).is_none() {
        return Ok(());
    }
    let raw = read(ws, manifest)?;
    let mut routes: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let entries = routes["routes"].as_array_mut().ok_or("Invalid routes")?;
    let mut affected = false;
    let mut next = vec![];
    for mut r in std::mem::take(entries) {
        let file = r["file"].as_str().ok_or("Invalid file")?;
        let key = output_name(old);
        if file != key && !file.starts_with(&(key.clone() + "/")) {
            next.push(r);
            continue;
        }
        if r["mode"] != "static"
            || r["path"] != format!("/{file}")
            || r.get("name").is_some()
            || app["entry"] == file
            || app["roles"].get(file).is_some()
        {
            return Err(format!("请在应用中调整路由或权限 · {file}"));
        }
        affected = true;
        if let Some(dest) = to {
            let target = dest
                .strip_prefix(&prefix)
                .ok_or("注册页面不能移出页面目录")?;
            let name = format!("{}{}", output_name(target), &file[key.len()..]);
            if !name.ends_with(".html") {
                return Err("请保留页面扩展名".into());
            }
            r["path"] = json!(format!("/{name}"));
            r["file"] = json!(name);
            next.push(r);
        }
    }
    if !affected {
        return Ok(());
    }
    if pretty(&app)? != config {
        return Err("保留手写应用配置，请在应用中更新页面".into());
    }
    next.sort_by_key(|r| {
        r.get("name")
            .is_none()
            .then(|| r["file"].as_str().unwrap_or_default().to_owned())
    });
    validate_routes(&next)?;
    let mut edits = vec![];
    if app["template"] != "inventory" {
        edits.push(("sitemap.xml", sitemap(&app, &next)?));
    }
    *entries = next;
    edits.push((manifest, pretty(&routes)?));
    for (file, text) in edits {
        let before = read(ws, file)?;
        if app["generated"][file] != hash(&before) {
            return Err(format!("保留手写修改 · {file}"));
        }
        app["generated"][file] = json!(hash(&text));
        plan.patch(ws, file, before, text)?;
    }
    plan.patch(ws, "application.json", config, pretty(&app)?)
}

fn output_name(source: &str) -> String {
    match source.rsplit_once('.') {
        Some((name, ext)) if ext.eq_ignore_ascii_case("nbhtml") => format!("{name}.html"),
        _ => source.to_owned(),
    }
}

// Check the proposed tree, including handwritten pages that are not listed
// in the manifest. Return the exact source spelling for input verification.
pub(crate) fn route_sources<'a>(
    ws: &Workspace,
    entries: &[Value],
    generated: impl Iterator<Item = &'a String>,
    retire: &[String],
) -> Result<Vec<String>> {
    let prefix = format!("{}/", ws.pages);
    let generated: BTreeSet<_> = generated.filter(|k| k.starts_with(&prefix)).collect();
    let retired: BTreeSet<_> = retire.iter().collect();
    let mut available = BTreeMap::new();
    for (path, dir) in files::walk(ws, &ws.pages, false)? {
        if dir || retired.contains(&path) || generated.contains(&path) {
            continue;
        }
        let file = output_name(&path[prefix.len()..]);
        if !file.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
        }) {
            continue;
        }
        if generated.contains(&format!("{prefix}{file}"))
            || available.insert(file.clone(), path).is_some()
        {
            return Err(format!("Duplicate route output: {file}"));
        }
    }
    let mut sources = Vec::new();
    for r in entries {
        let file = r["file"].as_str().ok_or("Missing file")?;
        if !generated.contains(&format!("{prefix}{file}")) {
            sources.push(
                available
                    .remove(file)
                    .ok_or_else(|| format!("Missing or duplicate route source: {file}"))?,
            );
        }
    }
    let other = available
        .keys()
        .map(|file| json!({"file":file,"path":format!("/{file}")}))
        .collect::<Vec<_>>();
    validate(entries.iter().chain(&other))?;
    sources.extend(available.into_values());
    Ok(sources)
}

fn parameter(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn valid_path(path: &str, route: &Value) -> bool {
    if !path.starts_with('/')
        || path.contains("//")
        || path.contains('%')
        || path.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let mut params = BTreeSet::new();
    for part in path.trim_matches('/').split('/').filter(|p| !p.is_empty()) {
        if let Some(name) = part.strip_prefix(':') {
            if !parameter(name) || !params.insert(name) {
                return false;
            }
        } else if !files::valid(part) {
            return false;
        }
    }
    if let Some(query) = route.get("query").and_then(Value::as_str)
        && !query.is_empty()
        && (params.contains(query) || !parameter(query))
    {
        return false;
    }
    // SSG routes in the public manifest must already have been expanded.
    match route.get("mode").and_then(Value::as_str) {
        Some("static" | "ssg") => params.is_empty(),
        Some("csr" | "ssr") => true,
        _ => route.get("mode").is_none(),
    }
}

// Apply the same aliases as the authoring preview, including directory indexes.
// Only patterns need pairwise comparison. A large static collection stays O(n log n).
pub fn validate_routes(entries: &[Value]) -> Result<()> {
    validate(entries.iter())
}

fn validate<'a>(entries: impl Iterator<Item = &'a Value>) -> Result<()> {
    let mut paths = BTreeMap::<String, usize>::new();
    let mut patterns = Vec::new();
    let mut outputs = BTreeSet::new();
    for (owner, r) in entries.enumerate() {
        let file = r["file"]
            .as_str()
            .ok_or("Invalid route output")?
            .to_lowercase();
        let path = r["path"].as_str().ok_or("Invalid route")?;
        if !files::valid(&file)
            || !file.ends_with(".html") && !file.ends_with(".htm")
            || file.contains('%')
            || file.chars().any(char::is_whitespace)
            || !outputs.insert(file.clone())
            || !valid_path(path, r)
            || r.get("name")
                .is_some_and(|n| n.as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(format!(
                "Invalid or duplicate route output: {path} → {file}"
            ));
        }
        let mut aliases = vec![path.to_lowercase(), format!("/{file}")];
        if r.get("name").is_none() {
            aliases.push(format!(
                "/{}",
                file.strip_suffix("index.html")
                    .filter(|s| s.is_empty() || s.ends_with('/'))
                    .unwrap_or_else(|| file.rsplit_once('.').unwrap().0)
            ));
        }
        for alias in aliases {
            let key = alias.trim_end_matches('/').to_owned();
            if paths
                .insert(key.clone(), owner)
                .is_some_and(|other| other != owner)
            {
                return Err(format!("Conflicting route {alias}"));
            }
            if key.contains(':') {
                patterns.push((owner, key));
            }
        }
    }
    for (owner, pattern) in patterns {
        for (path, other) in &paths {
            if owner != *other
                && path.split('/').count() == pattern.split('/').count()
                && path
                    .split('/')
                    .zip(pattern.split('/'))
                    .all(|(a, b)| a == b || a.starts_with(':') || b.starts_with(':'))
            {
                return Err(format!("Conflicting routes {pattern} and {path}"));
            }
        }
    }
    Ok(())
}

#[test]
fn aliases_and_patterns_are_exclusive_across_owners() {
    for path in ["/posts/:id", "/posts/one", "/posts/one.html", "/POSTS/ONE/"] {
        assert!(
            validate_routes(&[
                json!({"file":"posts/one.html","path":"/posts/one.html"}),
                json!({"file":"second.html","path":path})
            ])
            .is_err()
        );
    }
}

#[test]
fn routes_validate_segments_outputs_and_directory_ownership_in_both_orders() {
    for path in [
        "relative", "//host", "/../x", "/a/./b", "/a b", "/x#y", "/x?y", "/%2e", "/:", "/a:b",
        "/:1bad", "/:x-y", "/:x/:x", "/x\u{0}",
    ] {
        assert!(
            validate_routes(&[json!({"path":path,"file":"route.html","mode":"csr"})]).is_err(),
            "{path:?}"
        );
    }
    for file in ["../other.html", "data.json", "x.nbhtml", "/index.html"] {
        assert!(
            validate_routes(&[json!({"path":"/x","file":file})]).is_err(),
            "{file}"
        );
    }
    for mode in ["ssg", "static", "unknown"] {
        assert!(validate_routes(&[json!({"path":"/p/:id","file":"p.html","mode":mode})]).is_err());
    }
    for (file, path) in [
        ("blog/index.html", "/BLOG/"),
        ("about.htm", "/about"),
        ("index.html", "/"),
        ("post/a.html", "/post/:id"),
    ] {
        let mut routes = [
            json!({"path":format!("/{file}"),"file":file}),
            json!({"path":path,"file":"other.html","name":"details","mode":"ssr"}),
        ];
        assert!(validate_routes(&routes).is_err());
        routes.reverse();
        assert!(validate_routes(&routes).is_err());
    }
    assert!(
        validate_routes(&[
            json!({"path":"/p/:item_id","file":"post.html","name":"post","mode":"csr"}),
            json!({"path":"/post","file":"other.html","name":"list","mode":"static"})
        ])
        .is_ok()
    );
}
