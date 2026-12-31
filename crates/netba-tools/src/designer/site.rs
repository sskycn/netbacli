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
use std::collections::BTreeSet;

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
    validate_routes(routes["routes"].as_array().ok_or("Invalid route list")?)?;
    if app["template"] == "inventory" || app.get("collection").is_none() {
        return Ok(());
    }
    let site = serde_json::from_value(app.clone()).map_err(|e| e.to_string())?;
    let (docs, _) = articles(ws)?;
    let files = content::render_project(ws, &site, &docs)?;
    let old: BTreeSet<String> =
        serde_json::from_value(app["collection"].clone()).map_err(|e| e.to_string())?;
    if old != files.keys().cloned().collect() {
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
        let key = old.replace(".nbhtml", ".html");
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
            let name = format!(
                "{}{}",
                target.replace(".nbhtml", ".html"),
                &file[key.len()..]
            );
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

// Apply the same aliases as the authoring preview, including directory indexes.
// Only patterns need pairwise comparison. A large static collection stays O(n log n).
pub fn validate_routes(entries: &[Value]) -> Result<()> {
    use std::collections::BTreeMap;
    let mut paths = BTreeMap::<String, usize>::new();
    let mut patterns = Vec::new();
    let mut outputs = BTreeSet::new();
    for (owner, r) in entries.iter().enumerate() {
        let file = r["file"]
            .as_str()
            .ok_or("Invalid route output")?
            .to_lowercase();
        let path = r["path"].as_str().ok_or("Invalid route")?;
        if !files::valid(&file)
            || !outputs.insert(file.clone())
            || !path.starts_with('/')
            || path.contains(['?', '#', '\\'])
            || path.contains("//")
            || path.split('/').any(|v| v == "." || v == "..")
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
                    .unwrap_or_else(|| file.trim_end_matches(".html"))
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
