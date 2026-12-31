//! Offline publication uses the same renderer, source guards and staged
//! compiler checks as Studio. This command never executes project scripts.
use crate::ToolReport;
use crate::{
    StudioResult as Result,
    build::changes::{self, Edit, Request},
    designer::{
        content,
        site::{articles, pretty, read, sitemap, validate_routes},
    },
    workspace::files,
    workspace::links,
    workspace::recovery,
    workspace::store::{Workspace, hash},
};
use netbaui_compiler::{BuildRequest, Project, ProjectOptions};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn run(options: ProjectOptions, write: bool, deep: bool) -> Result<ToolReport> {
    let write = write || deep;
    let ws = Workspace::open(&options)?;
    if deep && files::source(&ws, "application.json")?.is_none() {
        if files::source(&ws, "application.routes.json")?.is_some() {
            return Err("Found routes without application.json".into());
        }
        let report = Project::production(options.clone())
            .and_then(|p| p.build_once(BuildRequest::Full))
            .map_err(|e| e.to_string())?;
        Project::production(options)
            .and_then(Project::verify)
            .map_err(|e| e.to_string())?;
        return Ok(ToolReport {
            data: json!({"changes":[],"write":true,"rebuilt":report.rebuilt,"verified":true}),
            output: vec![format!(
                "Deep check passed, {} page(s) rebuilt",
                report.rebuilt.len()
            )],
            ..Default::default()
        });
    }
    let config = read(&ws, "application.json")?;
    let mut app: Value = serde_json::from_str(&config).map_err(|e| e.to_string())?;
    let site = serde_json::from_value(app.clone()).map_err(|e| e.to_string())?;
    let inventory = deep && app["template"] == "inventory";
    let old: BTreeSet<String> = if inventory {
        BTreeSet::new()
    } else {
        serde_json::from_value(app["collection"].clone())
            .map_err(|_| "Regenerate the collection in Studio once to establish ownership")?
    };
    let (docs, mut inputs) = if inventory {
        Default::default()
    } else {
        articles(&ws)?
    };
    let mut files = if inventory {
        Default::default()
    } else {
        content::render(&site, &docs)?
    };
    let mut retire = Vec::new();
    for entry in old.iter().filter(|k| !files.contains_key(*k)) {
        if !entry.starts_with("pages/") || !entry.ends_with(".html") {
            return Err(format!("Unexpected collection entry {entry}"));
        }
        if files::source(&ws, entry)?.is_some() {
            retire.push(entry.clone());
        }
        app["generated"]
            .as_object_mut()
            .ok_or("Missing ownership")?
            .remove(entry);
    }
    if !inventory {
        app["collection"] = json!(files.keys().collect::<Vec<_>>());
    }
    let manifest = "application.routes.json";
    let mut routes: Value =
        serde_json::from_str(&read(&ws, manifest)?).map_err(|e| e.to_string())?;
    let entries = routes["routes"]
        .as_array_mut()
        .ok_or("Invalid route list")?;
    entries.retain(|r| !old.contains(&format!("pages/{}", r["file"].as_str().unwrap_or_default())));
    let mut reserved = BTreeSet::new();
    for r in entries.iter() {
        let path = r["path"].as_str().ok_or("Invalid route")?;
        reserved.insert(path.trim_end_matches('/').to_lowercase());
        reserved.insert(
            format!("/{}", r["file"].as_str().ok_or("Invalid route output")?).to_lowercase(),
        );
    }
    for file in files.keys().filter_map(|k| k.strip_prefix("pages/")) {
        let path = format!("/{file}");
        if reserved.contains(&path) || reserved.contains(path.trim_end_matches(".html")) {
            return Err(format!("Conflicting route {path}"));
        }
        entries.push(json!({"path":path,"file":file,"mode":"static"}));
    }
    if !entries.iter().any(|v| v["file"] == app["entry"]) {
        return Err("Missing application entry".into());
    }
    entries.sort_by_key(|r| {
        if r.get("name").is_some() {
            None
        } else {
            r["file"].as_str().map(str::to_owned)
        }
    });
    if deep {
        validate_routes(entries)?;
        let mut available: BTreeSet<_> = files::walk(&ws, &ws.pages, false)?
            .into_iter()
            .filter(|(_, dir)| !dir)
            .map(|(p, _)| p)
            .filter(|k| !retire.contains(k))
            .collect();
        available.extend(files.keys().cloned());
        for r in entries.iter() {
            let file = r["file"].as_str().ok_or("Missing file")?;
            let path = format!("{}/{file}", ws.pages);
            if !available.contains(&path) && !available.contains(&path.replace(".html", ".nbhtml"))
            {
                return Err(format!("Missing route source: {file}"));
            }
        }
    }
    if !inventory {
        files.insert("sitemap.xml".into(), sitemap(&app, entries)?);
    }
    files.insert(manifest.into(), pretty(&routes)?);
    let mut edits = Vec::new();
    for (entry, text) in files {
        let before = files::source(&ws, &entry)?;
        let digest = before.as_deref().map(hash);
        if digest.is_some() && app["generated"][&entry].as_str() != digest.as_deref() {
            return Err(format!("Preserved edited or unowned file: {entry}"));
        }
        if before.as_deref() != Some(&text) {
            app["generated"][&entry] = json!(hash(&text));
            edits.push(Edit {
                entry,
                digest,
                text,
            });
        } else {
            inputs.push((format!("{}/{entry}", ws.src), hash(&text)));
        }
    }
    let updated = if inventory {
        config.clone()
    } else {
        pretty(&app)?
    };
    if updated != config {
        edits.push(Edit {
            entry: "application.json".into(),
            digest: Some(hash(&config)),
            text: updated,
        });
    }
    let stamp = recovery::current_stamp(&ws)?;
    let paths = edits.iter().map(|e| e.entry.clone()).collect::<Vec<_>>();
    recovery::ensure_clean(&ws, &paths)?;
    let req = Request::generated(&ws, stamp.clone(), edits, retire);
    let mut plan = changes::review(&ws, &options, req, &mut links::Index::default())?;
    plan.copies.extend(inputs);
    let changes = plan.files();
    let mut rebuilt = Vec::new();
    if write {
        let _lock = ws.lock_writes()?;
        let _guard = recovery::verify(&ws, &stamp)?;
        let mut publish = || {
            rebuilt = Project::production(options.clone())
                .and_then(|p| p.build_once(BuildRequest::Full))
                .map_err(|e| e.to_string())?
                .rebuilt;
            if deep {
                Project::production(options.clone())
                    .and_then(Project::verify)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        };
        if changes.is_empty() {
            publish()?;
        } else {
            plan.apply(&Workspace::open(&options)?, publish)?;
        }
    }
    let mut output = ToolReport {
        data: json!({"changes":changes,"write":write,"rebuilt":rebuilt,"verified":deep}),
        ..Default::default()
    };
    if deep {
        output.output.push("Deep check passed".into());
    }
    for item in &changes {
        output
            .output
            .push(format!("{} {}", item["kind"], item["file"]));
    }
    output.output.push(format!(
        "{} change(s), {} page(s) rebuilt",
        changes.len(),
        rebuilt.len()
    ));
    Ok(output)
}
