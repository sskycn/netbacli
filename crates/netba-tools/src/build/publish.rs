//! Offline publication uses the same renderer, source guards and staged
//! compiler checks as Studio. This command never executes project scripts.
use crate::ToolReport;
use crate::{
    StudioResult as Result,
    build::changes::{self, Edit, Request},
    designer::{
        content,
        site::{article_entries, articles, pretty, read, route_sources, sitemap},
    },
    workspace::files,
    workspace::history,
    workspace::links,
    workspace::recovery,
    workspace::store::{Plan, STALE, Workspace, hash},
};
use netbaui_compiler::{Project, ProjectOptions};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn run(options: ProjectOptions, write: bool, deep: bool) -> Result<ToolReport> {
    let write = write || deep;
    let mut project = Project::production(options.clone()).map_err(|e| e.to_string())?;
    let ws = Workspace::from_project(&project)?;
    if deep && files::source(&ws, "application.json")?.is_none() {
        let _lock = ws.lock_writes()?;
        project.reserve_output().map_err(|e| e.to_string())?;
        let validate = |project: &Project| {
            let current = Workspace::from_project(project)?;
            if current.revision != ws.revision
                || current.root != ws.root
                || files::source(&current, "application.json")?.is_some()
            {
                return Err(STALE.into());
            }
            if files::source(&current, "application.routes.json")?.is_some() {
                return Err("Found routes without application.json".into());
            }
            Ok(())
        };
        validate(&project)?;
        let report = project
            .build_guarded(true, |project, _, _| validate(project))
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
    let site: content::Site = serde_json::from_value(app.clone()).map_err(|e| e.to_string())?;
    let inventory = deep && app["template"] == "inventory";
    let old = if inventory {
        &BTreeSet::new()
    } else {
        site.collection
            .as_ref()
            .ok_or("Regenerate the collection in Studio once to establish ownership")?
    };
    let (docs, mut inputs) = if inventory {
        Default::default()
    } else {
        articles(&ws)?
    };
    let reviewed_articles: Vec<_> = inputs.iter().map(|(path, _)| path.clone()).collect();
    let pages = format!("{}/", ws.pages);
    let mut files = if inventory {
        Default::default()
    } else {
        content::render_project(&ws, &site, &docs)?
    };
    let mut retire = Vec::new();
    let mut absent = Vec::new();
    for entry in old.iter().filter(|k| !files.contains_key(*k)) {
        if !entry.starts_with(&pages) || !entry.ends_with(".html") {
            return Err(format!("Unexpected collection entry {entry}"));
        }
        if files::source(&ws, entry)?.is_some() {
            retire.push(entry.clone());
        } else {
            absent.push(entry.clone());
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
    let route_source = read(&ws, manifest)?;
    let mut routes: Value = serde_json::from_str(&route_source).map_err(|e| e.to_string())?;
    let entries = routes["routes"]
        .as_array_mut()
        .ok_or("Invalid route list")?;
    // Only replace the automatic mappings of the previous collection.
    // A named or remapped route must participate in conflict detection.
    entries.retain(|r| {
        !r["file"].as_str().is_some_and(|file| {
            old.contains(&format!("{pages}{file}"))
                && r.get("name").is_none()
                && r["path"] == format!("/{file}")
                && (r.get("mode").is_none() || r["mode"] == "static")
        })
    });
    for file in files.keys().filter_map(|k| k.strip_prefix(&pages)) {
        entries.push(json!({"path":format!("/{file}"),"file":file,"mode":"static"}));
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
    let mut route_inputs = Vec::new();
    let mut expected_pages = files
        .keys()
        .filter(|path| path.starts_with(&pages))
        .cloned()
        .collect::<BTreeSet<_>>();
    for source in route_sources(&ws, entries, files.keys(), &retire)? {
        if write {
            let digest = project.source_digest(&source).map_err(|e| e.to_string())?;
            expected_pages.insert(source.clone());
            route_inputs.push((source, digest));
        }
    }
    if !inventory {
        files.insert("sitemap.xml".into(), sitemap(&app, entries)?);
    }
    files.insert(manifest.into(), pretty(&routes)?);
    let mut edits = Vec::new();
    for (entry, text) in files {
        let before = files::source(&ws, &entry)?;
        if entry == manifest && before.as_ref() != Some(&route_source) {
            return Err(STALE.into());
        }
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
    let updated = if inventory && edits.is_empty() {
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
    } else {
        inputs.push((format!("{}/application.json", ws.src), hash(&config)));
    }
    let stamp = recovery::current_stamp(&ws)?;
    let paths = edits.iter().map(|e| e.entry.clone()).collect::<Vec<_>>();
    recovery::ensure_clean(&ws, &paths)?;
    let req = Request::generated(&ws, stamp.clone(), edits, retire);
    let mut plan = changes::review(&ws, &options, req, &mut links::Index::default())?;
    plan.copies.extend(inputs);
    let changes = plan.files();
    let mut rebuilt = Vec::new();
    let mut warnings = Vec::new();
    if write {
        let _lock = ws.lock_writes()?;
        let _guard = recovery::verify(&ws, &stamp)?;
        project.reserve_output().map_err(|e| e.to_string())?;
        let validate = |project: &Project, current: &Workspace| -> Result<()> {
            if current.root != ws.root || current.revision != ws.revision {
                return Err(STALE.into());
            }
            for entry in &absent {
                if files::source(current, entry)?.is_some() {
                    return Err(STALE.into());
                }
            }
            for (entry, digest) in &route_inputs {
                if project.source_digest(entry).as_ref().ok() != Some(digest) {
                    return Err(STALE.into());
                }
            }
            // Individual digests cannot detect an article added after review.
            if !inventory
                && article_entries(current)?
                    .into_iter()
                    .map(|entry| format!("{}/{entry}", current.src))
                    .ne(reviewed_articles.iter().cloned())
            {
                return Err(STALE.into());
            }
            Ok(())
        };
        let current = Workspace::open(&options)?;
        validate(&project, &current)?;
        let mut publish = |plan: &Plan| {
            rebuilt = project
                .build_guarded(deep, |project, manifest, _| {
                    if manifest.pages.len() != expected_pages.len()
                        || manifest
                            .pages
                            .iter()
                            .any(|p| !expected_pages.contains(&p.entry))
                    {
                        return Err(STALE.into());
                    }
                    let latest = Workspace::from_project(project)?;
                    validate(project, &latest)?;
                    plan.verify_inputs(&latest, true)
                })
                .map_err(|e| e.to_string())?
                .rebuilt;
            Ok(())
        };
        if changes.is_empty() {
            history::cleanup_pending(&current);
            plan.verify_inputs(&current, false)?;
            publish(&plan)?;
        } else {
            plan.apply_reviewed(&current, publish)?;
        }
        warnings = current.take_warnings();
    }
    let mut output = ToolReport {
        data: json!({"changes":changes,"write":write,"rebuilt":rebuilt,"verified":deep}),
        ..Default::default()
    };
    if !warnings.is_empty() {
        output.data["warnings"] = json!(warnings);
        output.diagnostics = warnings;
    }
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
