#![cfg(feature = "project")]

use netbaui_compiler::{
    BuildRequest::{Changed, Check, Full},
    Project, ProjectOptions, UI_VERSION,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn put(root: &Path, name: &str, content: &str) {
    let dest = root.join(name);
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(dest, content).unwrap();
}

fn fixture() -> (tempfile::TempDir, ProjectOptions) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    put(
        root,
        "ui/package.json",
        &format!(r#"{{"version":"{UI_VERSION}","exports":{{}}}}"#),
    );
    put(root, "ui/dist/netbaui.css", "button{}");
    put(root, "netbaui.config.json", r#"{"manifest":true}"#);
    put(
        root,
        "src/pages/a.html",
        r#"<nb-include src="../parts/nav.html"></nb-include><img src="../data/icon.svg">"#,
    );
    put(
        root,
        "src/pages/b.html",
        r#"<nb-include src="../parts/nav.html"></nb-include>"#,
    );
    put(root, "src/pages/c.html", "C");
    put(
        root,
        "src/parts/nav.html",
        r#"<a href="../pages/a.html">Link</a>"#,
    );
    put(root, "src/data/icon.svg", "icon");
    let options = ProjectOptions {
        cwd: root.into(),
        ui_root: Some("ui".into()),
        ..Default::default()
    };
    (temp, options)
}

#[test]
#[cfg(unix)]
fn replacing_a_reserved_lock_blocks_the_commit() {
    let (dir, options) = fixture();
    let mut project = Project::open(options).unwrap();
    project.reserve_output().unwrap();
    let path = dir.path().join(".dist.netbaui-state.lock");
    fs::rename(&path, dir.path().join("old.lock")).unwrap();
    fs::File::create_new(&path).unwrap();
    assert_eq!(project.build(Full).unwrap_err().code, "NB5001");
    assert!(!dir.path().join("dist").exists());
    assert!(!dir.path().join(".dist.netbaui-state.json").exists());
}

#[test]
fn a_retained_project_releases_its_reservation_after_each_build_attempt() {
    let (dir, options) = fixture();
    let mut project = Project::open(options).unwrap();
    for ok in [true, false] {
        if !ok {
            put(
                dir.path(),
                "src/pages/a.html",
                r#"<nb-include src="../missing.html"></nb-include>"#,
            );
        }
        project.reserve_output().unwrap();
        let lock = fs::File::options()
            .write(true)
            .open(dir.path().join(".dist.netbaui-state.lock"))
            .unwrap();
        assert!(matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)));
        assert_eq!(project.build(Full).is_ok(), ok);
        lock.try_lock().unwrap();
    }
}

#[test]
fn incremental_graph_keeps_failed_edits_and_matches_clean_publication() {
    let (dir, mut options) = fixture();
    let root = dir.path();
    let mut app = Project::open(options.clone()).unwrap();
    let one = |name: &str| Changed(vec![name.into()]);
    assert_eq!(app.build(Full).unwrap().rebuilt.len(), 3);
    assert!(app.build(Changed(vec![])).unwrap().rebuilt.is_empty());
    assert!(app.build(one("unused")).unwrap().rebuilt.is_empty());
    put(root, "src/data/icon.svg", "modified");
    assert_eq!(app.build(one("data")).unwrap().rebuilt, ["pages/a.html"]);
    assert_eq!(
        fs::read_to_string(root.join("dist/data/icon.svg")).unwrap(),
        "modified"
    );
    let nav = r#"<a href="../pages/a.html">A</a>"#;
    put(root, "src/parts/nav.html", nav);
    assert_eq!(
        app.build(one("parts/nav.html")).unwrap().rebuilt,
        ["pages/a.html", "pages/b.html"]
    );
    put(root, "src/pages/a.html", "A");
    assert_eq!(
        app.build(one("pages/a.html")).unwrap().rebuilt,
        ["pages/a.html"]
    );
    assert!(!root.join("dist/data/icon.svg").exists());
    let manifest = || fs::read(root.join("dist/netbaui-manifest.json")).unwrap();
    let before = manifest();
    put(root, "src/pages/a.html", "<nb-missing></nb-missing>");
    put(root, "src/pages/c.html", "pending");
    assert_eq!(
        app.build(Changed(vec!["pages/c.html".into(), "pages/a.html".into()]))
            .unwrap_err()
            .code,
        "NB1001"
    );
    assert_eq!(manifest(), before);
    put(root, "src/pages/a.html", "recovered");
    assert_eq!(
        app.build(one("pages/a.html")).unwrap().rebuilt,
        ["pages/a.html", "pages/c.html"]
    );
    fs::rename(root.join("src/pages/c.html"), root.join("src/pages/d.html")).unwrap();
    assert_eq!(
        app.build(Changed(vec!["pages/c.html".into(), "pages/d.html".into()]))
            .unwrap()
            .rebuilt,
        ["pages/d.html"]
    );
    assert!(!root.join("dist/c.html").exists());
    fs::remove_file(root.join("src/pages/a.html")).unwrap();
    assert_eq!(app.build(one("pages/a.html")).unwrap_err().code, "NB2001");
    assert!(root.join("dist/a.html").exists());
    put(root, "src/parts/nav.html", "No links");
    let updated = app.build(one("parts/nav.html")).unwrap();
    assert_eq!(updated.rebuilt, ["pages/b.html"]);
    assert!(!root.join("dist/a.html").exists());
    options.overrides.insert("outDir".into(), "clean".into());
    Project::open(options).unwrap().build(Full).unwrap();
    for entry in updated.manifest.files {
        assert_eq!(
            fs::read(root.join("dist").join(&entry.path)).unwrap(),
            fs::read(root.join("clean").join(entry.path)).unwrap()
        );
    }
    assert_eq!(
        manifest(),
        fs::read(root.join("clean/netbaui-manifest.json")).unwrap()
    );
}

#[test]
fn check_does_not_publish_and_config_or_ui_changes_invalidate_pages() {
    let (dir, options) = fixture();
    let root = dir.path();
    let mut app = Project::open(options).unwrap();
    let changes = || Changed(Vec::<PathBuf>::new());
    app.build(Check).unwrap();
    assert!(!root.join("dist").exists());
    assert_eq!(app.build(changes()).unwrap().rebuilt.len(), 3);
    put(root, "ui/dist/netbaui.css", "body{}");
    assert_eq!(app.build(changes()).unwrap().rebuilt.len(), 3);
    put(root, "netbaui.config.json", r#"{"base":"/site/"}"#);
    assert_eq!(app.build(changes()).unwrap().rebuilt.len(), 3);
    assert!(
        fs::read_to_string(root.join("dist/a.html"))
            .unwrap()
            .contains("/site/_netba/netbaui.css")
    );
    assert!(!root.join("dist/netbaui-manifest.json").exists());
    put(root, "dist/a.html", "user file");
    assert_eq!(app.build(changes()).unwrap_err().code, "NB5001");
    assert_eq!(
        fs::read_to_string(root.join("dist/a.html")).unwrap(),
        "user file"
    );
}

#[test]
fn shared_build_relinks_cached_pages_and_protects_chunk_paths() {
    let (dir, mut options) = fixture();
    let root = dir.path();
    for id in ["a", "b"] {
        put(
            root,
            &format!("src/pages/{id}.html"),
            &format!(r#"<script type="module" src="../{id}.js"></script>"#),
        );
        put(
            root,
            &format!("src/{id}.js"),
            r#"export {x} from "./shared.js";"#,
        );
    }
    put(root, "src/shared.js", "export const x = 1;");
    options.overrides.insert("jsMode".into(), "shared".into());
    let mut app = Project::open(options).unwrap();
    let initial = app.build(Full).unwrap();
    let chunk = initial
        .manifest
        .files
        .iter()
        .find(|f| f.path.starts_with("_netba/chunks/"))
        .unwrap();
    let bytes = fs::read(root.join("dist").join(&chunk.path)).unwrap();

    // A URL-sensitive edge on a single page switches the entire output to modules.
    let edit = || Changed(vec!["b.js".into()]);
    put(root, "src/b.js", r#"export {x} from "./shared.js?v=2";"#);
    let modular = app.build(edit()).unwrap();
    assert_eq!(modular.rebuilt, ["pages/b.html"]);
    assert!(modular.manifest.pages[0].assets.contains_key("shared.js"));
    assert!(!root.join("dist").join(&chunk.path).exists());
    put(root, "src/b.js", r#"export {x} from "./shared.js";"#);
    let linked = app.build(edit()).unwrap();
    assert_eq!(linked.rebuilt, ["pages/b.html"]);
    assert_eq!(
        serde_json::to_vec(&linked.manifest).unwrap(),
        serde_json::to_vec(&initial.manifest).unwrap()
    );

    put(root, &format!("src/{}", chunk.path), "classic script");
    put(
        root,
        "src/pages/c.html",
        &format!(r#"<script src="../{}"></script>"#, chunk.path),
    );
    let err = app.build(Changed(vec!["pages/c.html".into()])).unwrap_err();
    assert_eq!(err.code, "NB5001");
    assert_eq!(
        fs::read(root.join("dist").join(&chunk.path)).unwrap(),
        bytes
    );
}

#[test]
fn shared_templates_keep_page_parameters_slots_dependencies_and_diagnostics_local() {
    let (dir, options) = fixture();
    let root = dir.path();
    let entry = |arg: &str, body: &str| {
        format!(r#"<nb-use src="../parts/card.html" {arg}>{body}</nb-use>"#)
    };
    put(
        root,
        "src/parts/card.html",
        r#"<nb-card title="{{nb:title}}"><nb-slot></nb-slot></nb-card>"#,
    );
    put(
        root,
        "src/pages/a.html",
        &entry(r#"title="Apple""#, "First"),
    );
    put(root, "src/pages/b.html", &entry("", "Second"));
    let mut app = Project::open(options).unwrap();
    let err = app.build(Full).unwrap_err();
    assert_eq!(err.code, "NB4001");
    assert!(err.message.contains("via pages/b.html → parts/card.html"));
    put(
        root,
        "src/pages/b.html",
        &entry(r#"title="Berry""#, "Second"),
    );
    let report = app.build(Full).unwrap();
    for (id, title, body) in [("a", "Apple", "First"), ("b", "Berry", "Second")] {
        let html = fs::read_to_string(root.join(format!("dist/{id}.html"))).unwrap();
        assert!(html.contains(title) && html.contains(body));
    }
    assert_eq!(report.manifest.pages[2].dependencies, ["pages/c.html"]);
    put(
        root,
        "src/parts/card.html",
        "<p>{{nb:title}} <nb-slot></nb-slot></p>",
    );
    let report = app.build(Changed(vec!["parts/card.html".into()])).unwrap();
    assert_eq!(report.rebuilt, ["pages/a.html", "pages/b.html"]);
    assert!(
        fs::read_to_string(root.join("dist/b.html"))
            .unwrap()
            .contains("<p>Berry Second</p>")
    );
}

#[test]
fn shared_modules_follow_entry_changes_and_modified_ui_sources() {
    let (dir, mut options) = fixture();
    let root = dir.path();
    put(
        root,
        "ui/package.json",
        &format!(r#"{{"version":"{UI_VERSION}","exports":{{"./demo":"./dist/demo.js"}}}}"#),
    );
    put(
        root,
        "ui/dist/demo.js",
        r#"export const text = "original";"#,
    );
    put(
        root,
        "src/dep.js",
        r#"export {text} from "@netba/ui/demo";"#,
    );
    put(root, "src/main.js", r#"export {text} from "./dep.js";"#);
    let tag = r#"<script type="module" src="../main.js"></script>"#;
    put(root, "src/pages/a.html", tag);
    options.overrides.insert("jsMode".into(), "shared".into());
    let mut app = Project::open(options).unwrap();
    let first = app.build(Full).unwrap();
    let main = || fs::read_to_string(root.join("dist/main.js")).unwrap();
    assert!(main().contains("original"));

    // Keep the same module set, but change the page that owns the entry.
    put(root, "src/pages/a.html", "Plain");
    put(root, "src/pages/b.html", tag);
    let moved = app
        .build(Changed(vec!["pages/a.html".into(), "pages/b.html".into()]))
        .unwrap();
    assert!(!moved.manifest.pages[0].assets.contains_key("main.js"));
    assert_eq!(
        first.manifest.pages[0].assets.keys().collect::<Vec<_>>(),
        moved.manifest.pages[1].assets.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        moved.manifest.pages[1].assets["main.js"],
        "script in pages/b.html"
    );

    // Exposing an existing dependency changes the entry set without changing any JS.
    let dep = root.join("dist/dep.js");
    assert!(!dep.exists());
    put(root, "src/pages/c.html", &tag.replace("main.js", "dep.js"));
    app.build(Changed(vec!["pages/c.html".into()])).unwrap();
    assert!(dep.exists());
    put(root, "src/pages/c.html", "Plain");
    app.build(Changed(vec!["pages/c.html".into()])).unwrap();
    assert!(!dep.exists());

    // The immutable-looking UI input is outside src. Warm the verification
    // cache and change its bytes without changing its length or mtime.
    assert!(app.build(Changed(vec![])).unwrap().rebuilt.is_empty());
    let ui = root.join("ui/dist/demo.js");
    let modified = ui.metadata().unwrap().modified().unwrap();
    put(
        root,
        "ui/dist/demo.js",
        r#"export const text = "replaced";"#,
    );
    fs::File::options()
        .write(true)
        .open(ui)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let report = app.build(Changed(vec![])).unwrap();
    assert_eq!(report.rebuilt.len(), 3);
    assert!(main().contains("replaced"));
    put(root, "dist/main.js", "edited externally");
    assert_eq!(app.build(Changed(vec![])).unwrap_err().code, "NB5001");
    assert_eq!(main(), "edited externally");
}

#[cfg(unix)]
#[test]
fn cached_ui_does_not_follow_a_replaced_parent_directory() {
    let (dir, options) = fixture();
    let root = dir.path();
    put(
        root,
        "ui/package.json",
        &format!(r#"{{"version":"{UI_VERSION}","exports":{{"./demo":"./dist/lib/demo.js"}}}}"#),
    );
    put(root, "ui/dist/lib/demo.js", "export const value=1;");
    put(
        root,
        "src/app.js",
        r#"export {value} from "@netba/ui/demo";"#,
    );
    put(
        root,
        "src/pages/c.html",
        r#"<script type="module" src="../app.js"></script>"#,
    );
    let mut app = Project::open(options).unwrap();
    app.build(Full).unwrap();
    app.build(Changed(vec![])).unwrap();
    let parent = root.join("ui/dist/lib");
    let moved = root.join("ui/dist/moved");
    fs::rename(&parent, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &parent).unwrap();
    assert_eq!(app.build(Changed(vec![])).unwrap_err().code, "NB2003");
    fs::remove_file(&parent).unwrap();
    fs::rename(moved, parent).unwrap();
    assert_eq!(app.build(Changed(vec![])).unwrap().rebuilt.len(), 3);
}

#[test]
fn unchanged_outputs_detect_external_edits_even_with_restored_size_and_mtime() {
    let (dir, options) = fixture();
    let root = dir.path();
    let mut app = Project::open(options).unwrap();
    put(root, "src/pages/c.html", "<p>other</p>");
    app.build(Full).unwrap();
    let path = root.join("dist/c.html");
    let original = fs::read_to_string(&path).unwrap();
    let modified = path.metadata().unwrap().modified().unwrap();
    app.build(Changed(vec![])).unwrap();
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);

    let edited = original.replace("other", "edits");
    assert_ne!(original, edited);
    fs::write(&path, &edited).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
    put(root, "src/pages/a.html", "Pending");
    let change = Changed(vec!["pages/a.html".into()]);
    assert_eq!(app.build(change).unwrap_err().code, "NB5001");
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);

    // A missing output must be restored, and the pending edit must survive failure.
    fs::remove_file(&path).unwrap();
    assert_eq!(
        app.build(Changed(vec![])).unwrap().rebuilt,
        ["pages/a.html"]
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    fs::write(&path, &edited).unwrap();
    fs::remove_file(root.join("src/pages/c.html")).unwrap();
    assert_eq!(
        app.build(Changed(vec!["pages/c.html".into()]))
            .unwrap_err()
            .code,
        "NB5001"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
}

#[test]
fn reused_output_plan_still_checks_ownership_and_new_names() {
    let (dir, options) = fixture();
    let root = dir.path();
    let mut project = Project::open(options).unwrap();
    project.build(Full).unwrap();
    project.build(Changed(vec![])).unwrap();
    let state = root.join(".dist.netbaui-state.json");
    let previous = fs::read_to_string(&state).unwrap();
    let mtime = state.metadata().unwrap().modified().unwrap();
    let forged = previous.replacen("netbaui-1", "netbaui-2", 1);
    assert_ne!(previous, forged);
    fs::write(&state, &forged).unwrap();
    fs::File::options()
        .write(true)
        .open(&state)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    put(root, "src/pages/c.html", "Pending");
    let change = Changed(vec!["pages/c.html".into()]);
    assert_eq!(project.build(change).unwrap_err().code, "NB5001");
    assert_eq!(fs::read_to_string(&state).unwrap(), forged);
    fs::write(&state, &previous).unwrap();
    assert_eq!(
        project.build(Changed(vec![])).unwrap().rebuilt,
        ["pages/c.html"]
    );
    put(root, "src/pages/new.html", "New");
    put(root, "dist/new.html", "Unmanaged");
    assert_eq!(
        project
            .build(Changed(vec!["pages/new.html".into()]))
            .unwrap_err()
            .code,
        "NB5001"
    );
    assert_eq!(
        fs::read_to_string(root.join("dist/new.html")).unwrap(),
        "Unmanaged"
    );
}

#[test]
fn full_sheet_cache_tracks_external_changes_and_matches_one_shot_builds() {
    let (dir, mut options) = fixture();
    let root = dir.path();
    options.overrides.insert("maxCompress".into(), true.into());
    put(root, "src/pages/c.html", "<script>void 0</script>");
    let sheet = root.join("ui/dist/netbaui.min.css");
    fs::write(&sheet, "p{color:red}").unwrap();
    let mut project = Project::open(options.clone()).unwrap();
    let first = project.build(Full).unwrap();
    let css = first
        .manifest
        .files
        .iter()
        .find(|file| {
            file.path.ends_with(".css")
                && fs::read(root.join("dist").join(&file.path)).unwrap() == b"p{color:red}"
        })
        .unwrap();
    assert!(project.build(Changed(vec![])).unwrap().rebuilt.is_empty());
    let mtime = sheet.metadata().unwrap().modified().unwrap();
    fs::write(&sheet, "p{color:tan}").unwrap();
    fs::File::options()
        .write(true)
        .open(&sheet)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let changed = project.build(Changed(vec![])).unwrap();
    assert_eq!(
        fs::read(root.join("dist").join(&css.path)).unwrap(),
        b"p{color:tan}"
    );
    let expected = serde_json::to_vec(&changed.manifest).unwrap();
    let check = Project::open(options.clone())
        .unwrap()
        .build_once(Check)
        .unwrap();
    assert_eq!(serde_json::to_vec(&check.manifest).unwrap(), expected);
    options.overrides.insert("outDir".into(), "fresh".into());
    let fresh = Project::open(options).unwrap().build_once(Full).unwrap();
    assert_eq!(serde_json::to_vec(&fresh.manifest).unwrap(), expected);
    for file in fresh
        .manifest
        .files
        .iter()
        .chain(&fresh.manifest.brotli)
        .chain(&fresh.manifest.gzip)
    {
        assert_eq!(
            fs::read(root.join("dist").join(&file.path)).unwrap(),
            fs::read(root.join("fresh").join(&file.path)).unwrap()
        );
    }
}

#[test]
fn template_layouts_are_page_local_and_incremental_rebuilds_are_atomic() {
    let (dir, options) = fixture();
    let root = dir.path();
    put(
        root,
        "netbaui.config.json",
        r#"{"base":"/","manifest":true}"#,
    );
    let layout = "<!doctype html><title>@Page.title</title><main>@RenderBody()</main>";
    put(root, "src/layouts/guide.nbhtml", layout);
    for (name, title) in [("x", "One"), ("y", "Two")] {
        put(
            root,
            &format!("src/pages/{name}.nbhtml"),
            &format!(
                "---\nlayout: ../layouts/guide.nbhtml\ntitle: {title}\n---\n<p>@Model.{name}</p>"
            ),
        );
    }
    let mut project = Project::open(options.clone()).unwrap();
    let report = project.build(Full).unwrap();
    let templates = report.manifest.ssr.unwrap().templates;
    for (page, title, expect) in [("x.html", "One", "a &amp; b"), ("y.html", "Two", "false")] {
        let preview = fs::read(root.join("dist").join(page)).unwrap();
        let plan = templates[page].verify(page, &preview).unwrap();
        let output = String::from_utf8(
            plan.render(&serde_json::json!({"x":"a & b","y":false}))
                .unwrap(),
        )
        .unwrap();
        assert!(output.contains(&format!("<title>{title}</title>")));
        assert!(output.contains(&format!("<p>{expect}</p>")));
        assert!(plan.render(&serde_json::json!({})).is_none());
    }
    let manifest = root.join("dist/netbaui-manifest.json");
    let last = fs::read(&manifest).unwrap();
    put(
        root,
        "src/layouts/guide.nbhtml",
        "<!doctype html><p>@Page.invalid</p>@RenderBody()",
    );
    assert!(
        project
            .build(Changed(vec!["layouts/guide.nbhtml".into()]))
            .is_err()
    );
    assert_eq!(fs::read(&manifest).unwrap(), last);
    put(
        root,
        "src/layouts/guide.nbhtml",
        &layout.replace("main", "article"),
    );
    let next = project.build(Changed(vec![])).unwrap();
    assert_eq!(next.rebuilt, ["pages/x.nbhtml", "pages/y.nbhtml"]);
    let clean = Project::open(options).unwrap().build_once(Check).unwrap();
    assert_eq!(
        serde_json::to_value(next.manifest).unwrap(),
        serde_json::to_value(clean.manifest).unwrap()
    );
    fs::remove_file(root.join("src/pages/x.nbhtml")).unwrap();
    let reduced = project
        .build(Changed(vec!["pages/x.nbhtml".into()]))
        .unwrap();
    assert_eq!(reduced.manifest.ssr.unwrap().templates.len(), 1);
    assert!(!root.join("dist/x.html").exists());
}

#[test]
fn static_models_are_dependencies_and_do_not_leak_into_published_files() {
    let (temp, options) = fixture();
    let root = temp.path();
    put(
        root,
        "src/pages/report.nbhtml",
        r#"---
render: ssg
title: Inventory
description: "A & B"
model: ../data/items.json
---
<!doctype html><html lang="en"><head><title>@Page.title</title></head>
<body><h1>@Page.description</h1>
@if (Model.visible) {
<ul>
@foreach (var item in Model.items) {
<li>@item.name</li>
} @empty {
<li>Empty</li>
}
</ul>
}
</body></html>"#,
    );
    let model = "src/data/items.json";
    put(
        root,
        model,
        r#"{"visible":true,"items":[{"name":"<tag>&"}],"unused":"hidden"}"#,
    );
    let mut project = Project::open(options.clone()).unwrap();
    let report = project.build(Full).unwrap();
    let page = report
        .manifest
        .pages
        .iter()
        .find(|p| p.html == "report.html")
        .unwrap();
    assert!(page.script_free);
    assert_eq!(page.render.as_deref(), Some("ssg"));
    assert!(page.dependencies.iter().any(|d| d == "data/items.json"));
    assert!(report.manifest.ssr.is_none());
    assert!(!root.join("dist/data/items.json").exists());
    let read = || fs::read_to_string(root.join("dist/report.html")).unwrap();
    let first = read();
    assert!(first.contains("A &amp; B") && first.contains("&lt;tag&gt;&amp;"));
    assert!(!first.contains("hidden") && !first.contains("nb_ssr"));
    let changed = || Changed(vec!["data/items.json".into()]);
    put(root, model, r#"{"visible":"wrong"}"#);
    assert_eq!(project.build(changed()).unwrap_err().code, "NB6004");
    assert_eq!(read(), first);
    put(root, model, r#"{"visible":true,"items":[]}"#);
    let edit = project.build(changed()).unwrap();
    assert_eq!(edit.rebuilt, ["pages/report.nbhtml"]);
    assert!(read().contains("Empty"));
    let clean = Project::open(options).unwrap().build_once(Check).unwrap();
    assert_eq!(
        serde_json::to_vec(&edit.manifest).unwrap(),
        serde_json::to_vec(&clean.manifest).unwrap()
    );
}

#[test]
fn reused_templates_match_clean_builds_after_same_markup_binding_changes() {
    let (temp, options) = fixture();
    let root = temp.path();
    put(
        root,
        "netbaui.config.json",
        r#"{"base":"/","manifest":true,"precompress":true}"#,
    );
    let dynamic = "<!doctype html><html><head><title>Test</title></head><body><p>@Model.one</p></body></html>";
    put(root, "src/pages/live.nbhtml", dynamic);
    put(
        root,
        "src/pages/static.nbhtml",
        &format!("---\nrender: ssg\nmodel: ../values.json\n---\n{dynamic}"),
    );
    put(root, "src/values.json", r#"{"one":"first"}"#);
    let mut project = Project::open(options.clone()).unwrap();
    let first = project.build(Full).unwrap();
    let unchanged = project.build(Changed(vec![])).unwrap();
    assert!(unchanged.rebuilt.is_empty());
    assert_eq!(
        serde_json::to_vec(&first.manifest).unwrap(),
        serde_json::to_vec(&unchanged.manifest).unwrap()
    );
    put(
        root,
        "src/pages/live.nbhtml",
        &dynamic.replace("Model.one", "Model.two"),
    );
    put(root, "src/values.json", r#"{"one":"second"}"#);
    let next = project
        .build(Changed(vec![
            "pages/live.nbhtml".into(),
            "values.json".into(),
        ]))
        .unwrap();
    assert_eq!(next.rebuilt.len(), 2);
    let clean = Project::open(options).unwrap().build_once(Check).unwrap();
    assert_eq!(
        serde_json::to_vec(&next.manifest).unwrap(),
        serde_json::to_vec(&clean.manifest).unwrap()
    );
    assert!(
        fs::read_to_string(root.join("dist/static.html"))
            .unwrap()
            .contains("second")
    );
    assert!(
        serde_json::to_string(&next.manifest.ssr)
            .unwrap()
            .contains("two")
    );
}

#[test]
fn incremental_models_respect_asset_edges_failed_edits_and_directory_replacement() {
    let (temp, options) = fixture();
    let root = temp.path();
    put(
        root,
        "netbaui.config.json",
        r#"{"manifest":true,"precompress":true,"base":"/"}"#,
    );
    let page = "---\nrender: ssg\nmodel: ../input/report.json\n---\n<!doctype html><html><head><title>Data</title></head><body><p>@Model.value</p></body></html>";
    let model = "src/input/report.json";
    let entry = "src/pages/report.nbhtml";
    put(root, model, r#"{"value":"first"}"#);
    put(root, entry, page);
    put(
        root,
        "src/pages/export.nbhtml",
        &page.replace(
            "</body>",
            r#"<a download href="../input/report.json">Data</a></body>"#,
        ),
    );
    let mut project = Project::open(options.clone()).unwrap();
    project.build(Full).unwrap();
    let compare = |project: &mut Project, paths: &[&str], expected: &[&str]| {
        let changed = project
            .build(Changed(paths.iter().map(PathBuf::from).collect()))
            .unwrap();
        assert_eq!(changed.rebuilt, expected);
        let mut opts = options.clone();
        opts.overrides.insert("outDir".into(), "reference".into());
        let clean = Project::open(opts).unwrap().build_once(Full).unwrap();
        assert_eq!(
            serde_json::to_vec(&changed.manifest).unwrap(),
            serde_json::to_vec(&clean.manifest).unwrap()
        );
        for record in clean
            .manifest
            .files
            .iter()
            .chain(&clean.manifest.brotli)
            .chain(&clean.manifest.gzip)
        {
            assert_eq!(
                fs::read(root.join("dist").join(&record.path)).unwrap(),
                fs::read(root.join("reference").join(&record.path)).unwrap(),
                "{}",
                record.path
            );
        }
    };
    let both = ["pages/export.nbhtml", "pages/report.nbhtml"];
    put(root, model, r#"{"value":"second"}"#);
    compare(&mut project, &["input/report.json"], &both);
    assert_eq!(
        fs::read_to_string(root.join("dist/input/report.json")).unwrap(),
        r#"{"value":"second"}"#
    );
    put(root, entry, &page.replace("Model.value", "Model.extra"));
    assert_eq!(
        project
            .build(Changed(vec!["pages/report.nbhtml".into()]))
            .unwrap_err()
            .code,
        "NB6004"
    );
    put(root, model, r#"{"value":"third","extra":"repaired"}"#);
    compare(&mut project, &["input/report.json"], &both);
    assert!(
        fs::read_to_string(root.join("dist/report.html"))
            .unwrap()
            .contains("repaired")
    );
    put(root, model, "{}");
    assert!(
        project
            .build(Changed(vec!["input/report.json".into()]))
            .is_err()
    );
    put(root, entry, page);
    put(root, model, r#"{"value":"fourth"}"#);
    compare(
        &mut project,
        &["input/report.json", "pages/report.nbhtml"],
        &both,
    );
    put(root, model, r#"{"value":"fifth"}"#);
    compare(&mut project, &["input"], &both);
    compare(&mut project, &["unrelated.json"], &[]);
}

#[test]
fn retained_minified_chunks_track_renames_exports_and_lazy_reachability() {
    let (temp, mut options) = fixture();
    let root = temp.path();
    options.overrides.insert("jsMode".into(), "shared".into());
    options.overrides.insert("minify".into(), true.into());
    options.overrides.insert("precompress".into(), true.into());
    put(root, "ui/dist/netbaui.min.css", "button{}");
    options.overrides.insert("maxCompress".into(), true.into());
    let entry = |name: &str| {
        format!(
            r#"<!doctype html><html><head><title>Test</title></head><body><script type="module" src="../{name}.js"></script></body></html>"#
        )
    };
    put(root, "src/pages/a.html", &entry("a"));
    put(root, "src/pages/b.html", &entry("b"));
    let script = r#"import {x,y} from "./common.js"; console.log(x, y);"#;
    put(root, "src/a.js", script);
    put(
        root,
        "src/b.js",
        r#"import {x,y} from "./common.js"; console.log(y,x);"#,
    );
    put(root, "src/common.js", "export const x=1,y=2;");
    put(root, "src/lazy.js", "export const value=1;");
    let mut project = Project::open(options.clone()).unwrap();
    project.build(Full).unwrap();
    let mut compare = |paths: &[&str]| {
        let actual = project
            .build(Changed(paths.iter().map(PathBuf::from).collect()))
            .unwrap();
        let mut cold = options.clone();
        cold.overrides.insert("outDir".into(), "clean".into());
        let expected = Project::open(cold).unwrap().build_once(Full).unwrap();
        assert_eq!(
            serde_json::to_vec(&actual.manifest).unwrap(),
            serde_json::to_vec(&expected.manifest).unwrap()
        );
        for file in expected
            .manifest
            .files
            .iter()
            .chain(&expected.manifest.brotli)
            .chain(&expected.manifest.gzip)
        {
            assert_eq!(
                fs::read(root.join("dist").join(&file.path)).unwrap(),
                fs::read(root.join("clean").join(&file.path)).unwrap(),
                "{}",
                file.path
            );
        }
    };
    put(root, "src/aa.js", script);
    put(root, "src/pages/a.html", &entry("aa"));
    compare(&["aa.js", "pages/a.html"]);
    assert!(!root.join("dist/a.js").exists());
    put(root, "src/common.js", "export const x=12,y=42;");
    compare(&["common.js"]);
    put(
        root,
        "src/values.js",
        &format!("export const one='{}',two=2;", "sample".repeat(400)),
    );
    for binding in ["one as x,two as y", "two as x,one as y"] {
        put(
            root,
            "src/common.js",
            &format!(r#"export {{{binding}}} from "./values.js";"#),
        );
        compare(&["common.js", "values.js"]);
        let html = fs::read_to_string(root.join("dist/b.html")).unwrap();
        assert_eq!(html.matches("modulepreload").count(), 1);
    }
    put(root, "src/common.js", "export const x=41,y=12;");
    compare(&["common.js"]);
    assert!(
        !fs::read_to_string(root.join("dist/b.html"))
            .unwrap()
            .contains("modulepreload")
    );
    for guard in ["false", "window.load", "false"] {
        put(
            root,
            "src/aa.js",
            &format!(r#"{script} if ({guard}) import("./lazy.js");"#),
        );
        compare(&["aa.js"]);
    }
}

#[test]
fn guarded_install_restores_fresh_replaced_and_retired_outputs() {
    for scenario in ["fresh", "replace", "retire"] {
        let (dir, options) = fixture();
        let root = dir.path();
        let state = root.join(".dist.netbaui-state.json");
        if scenario != "fresh" {
            Project::open(options.clone())
                .unwrap()
                .build_verified()
                .unwrap();
            put(root, "dist/handwritten.txt", "keep");
        }
        let snapshot = || {
            [
                "dist/a.html",
                "dist/c.html",
                "dist/netbaui-manifest.json",
                "dist/new/page.html",
                "dist/handwritten.txt",
                ".dist.netbaui-state.json",
            ]
            .map(|path| fs::read(root.join(path)).ok())
        };
        let before = snapshot();
        put(root, "src/pages/a.html", "replacement");
        if scenario == "retire" {
            fs::remove_file(root.join("src/pages/c.html")).unwrap();
            put(root, "src/pages/new/page.html", "added");
        }
        let mut project = Project::open(options).unwrap();
        let error = project
            .build_guarded(true, |_, _, phase| {
                if phase == netbaui_compiler::PublicationPhase::Installed {
                    assert_ne!(fs::read(&state).ok(), before[5]);
                    assert!(
                        fs::read_to_string(root.join("dist/a.html"))
                            .unwrap()
                            .contains("replacement")
                    );
                    return Err("late validation failure".into());
                }
                Ok(())
            })
            .unwrap_err();
        assert!(
            error.message.contains("late validation failure"),
            "{scenario}: {error}"
        );
        assert_eq!(snapshot(), before, "{scenario}");
        assert_eq!(root.join("dist").exists(), scenario != "fresh");
        assert!(!root.join("dist/new").exists());
        assert!(fs::read_dir(root).unwrap().all(|f| {
            !f.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".netbaui-stage-")
        }));
    }
}

#[test]
fn guarded_build_rechecks_dependencies_configuration_and_cache_hits() {
    for edit in [
        "fragment",
        "installed",
        "entry",
        "config",
        "cache",
        "deep-cache",
    ] {
        let (dir, options) = fixture();
        let root = dir.path();
        let mut project = Project::open(options).unwrap();
        project.build_guarded(true, |_, _, _| Ok(())).unwrap();
        let before = fs::read(root.join(".dist.netbaui-state.json")).unwrap();
        let page = fs::read(root.join("dist/c.html")).unwrap();
        if !edit.ends_with("cache") {
            put(root, "src/pages/c.html", "candidate");
        }
        // The review callback is a deterministic synchronization point after
        // staging. A writer outside the advisory lock can still modify inputs.
        let result =
            project.build_guarded(!matches!(edit, "cache" | "installed"), |_, _, phase| {
                match edit {
                    "installed" if phase == netbaui_compiler::PublicationPhase::Staged => (),
                    "installed" => put(root, "src/pages/c.html", "late edit"),
                    "fragment" => put(root, "src/parts/nav.html", "changed"),
                    "entry" => put(root, "src/pages/new.html", "new"),
                    "config" => put(root, "netbaui.config.json", r#"{"outDir":"other"}"#),
                    _ => return Err("review changed".into()),
                }
                Ok(())
            });
        assert!(result.is_err(), "{edit}");
        assert_eq!(
            fs::read(root.join(".dist.netbaui-state.json")).unwrap(),
            before
        );
        assert_eq!(fs::read(root.join("dist/c.html")).unwrap(), page);
        assert!(!root.join("other").exists());
    }
}

#[test]
fn failed_first_publication_preserves_unmanaged_concurrent_additions() {
    let (dir, options) = fixture();
    let root = dir.path();
    let err = Project::open(options)
        .unwrap()
        .build_guarded(true, |_, _, phase| {
            if phase == netbaui_compiler::PublicationPhase::Installed {
                put(root, "dist/data/manual.txt", "external");
                return Err("cancelled".into());
            }
            Ok(())
        })
        .unwrap_err();
    assert!(err.message.contains("cancelled"), "{err}");
    assert!(!root.join(".dist.netbaui-state.json").exists());
    assert!(!root.join("dist/a.html").exists());
    assert_eq!(
        fs::read_to_string(root.join("dist/data/manual.txt")).unwrap(),
        "external"
    );
}

#[test]
fn failed_replacement_keeps_concurrent_edit_and_original_backup() {
    let (dir, options) = fixture();
    let root = dir.path();
    let mut project = Project::open(options).unwrap();
    project.build_guarded(true, |_, _, _| Ok(())).unwrap();
    let old = fs::read(root.join("dist/a.html")).unwrap();
    put(root, "src/pages/a.html", "candidate");
    let err = project
        .build_guarded(true, |_, _, phase| {
            if phase == netbaui_compiler::PublicationPhase::Installed {
                put(root, "dist/a.html", "external");
                return Err("cancelled".into());
            }
            Ok(())
        })
        .unwrap_err();
    assert!(err.message.contains("Rollback incomplete"), "{err}");
    assert_eq!(fs::read(root.join("dist/a.html")).unwrap(), b"external");
    assert!(fs::read_dir(root).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if !path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".netbaui-stage-")
        {
            return false;
        }
        if path.is_dir() {
            fs::read_dir(path)
                .unwrap()
                .any(|item| fs::read(item.unwrap().path()).ok().as_ref() == Some(&old))
        } else {
            fs::read(path).unwrap() == old
        }
    }));
}

#[test]
fn large_restart_checks_both_halves_before_reusing_the_manifest() {
    let (dir, mut options) = fixture();
    let root = dir.path();
    for index in 0..70 {
        put(root, &format!("src/pages/p{index:02}.html"), "before");
    }
    for manifest in [true, false] {
        options.overrides.insert("manifest".into(), manifest.into());
        let build = || Project::open(options.clone()).unwrap().build_once(Full);
        build().unwrap();
        assert!(build().unwrap().rebuilt.is_empty());
        for page in ["p00", "p35", "p69"] {
            let src = format!("src/pages/{page}.html");
            let out = root.join(format!("dist/{page}.html"));
            put(root, &src, "change");
            assert!(!build().unwrap().rebuilt.is_empty());
            let generated = fs::read(&out).unwrap();
            assert!(String::from_utf8_lossy(&generated).contains("change"));
            fs::write(&out, vec![b'x'; generated.len()]).unwrap();
            assert_eq!(build().unwrap_err().code, "NB5001");
            assert_eq!(fs::read(&out).unwrap(), vec![b'x'; generated.len()]);
            fs::write(&out, generated).unwrap();
            put(root, &src, "before");
            build().unwrap();
            assert!(build().unwrap().rebuilt.is_empty());
        }
    }
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn broad_layout_edit_preserves_concurrent_edits_and_rolls_back_publication() {
    use netbaui_compiler::PublicationPhase::{Installed, Staged};
    for (phase, target) in [
        (Staged, "dist/p53.html"),
        (Staged, "dist/netbaui-manifest.json"),
        (Staged, ".dist.netbaui-state.json"),
        (Installed, "dist/p53.html"),
    ] {
        let (dir, options) = fixture();
        let root = dir.path();
        for page in 0..72 {
            put(
                root,
                &format!("src/pages/p{page}.html"),
                r#"<nb-include src="../parts/nav.html"></nb-include>"#,
            );
        }
        let mut project = Project::open(options).unwrap();
        project.build_guarded(true, |_, _, _| Ok(())).unwrap();
        let victim = root.join(target);
        let old = fs::read(&victim).unwrap();
        let paths = [
            "dist/p0.html",
            "dist/p71.html",
            "dist/netbaui-manifest.json",
            ".dist.netbaui-state.json",
        ];
        let snapshot =
            || paths.map(|name| (name != target).then(|| fs::read(root.join(name)).unwrap()));
        let before = snapshot();
        put(root, "dist/manual.txt", "unmanaged");
        put(root, "src/parts/nav.html", "<p>new layout</p>");
        let err = project
            .build_guarded(true, |_, _, current| {
                if phase == current {
                    fs::write(&victim, b"external").unwrap();
                    if phase == Installed {
                        return Err("reject".into());
                    }
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(fs::read(&victim).unwrap(), b"external");
        assert_eq!(
            fs::read(root.join("dist/manual.txt")).unwrap(),
            b"unmanaged"
        );
        assert_eq!(snapshot(), before);
        if phase == Installed {
            assert!(err.message.contains("Rollback incomplete"), "{err}");
            assert!(fs::read_dir(root).unwrap().flatten().any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".netbaui-stage-")
                    && fs::read_dir(entry.path())
                        .unwrap()
                        .flatten()
                        .any(|backup| fs::read(backup.path()).unwrap() == old)
            }));
        } else {
            assert!(err.message.contains("Output changed"), "{err}");
        }
    }
}

#[test]
fn large_retained_replacements_report_the_first_conflict_before_staging_and_retry() {
    let (dir, options) = fixture();
    let root = dir.path();
    for i in 0..260 {
        put(
            root,
            &format!("src/pages/p{i:03}.html"),
            r#"<nb-include src="../parts/nav.html"></nb-include>"#,
        );
    }
    let mut project = Project::open(options).unwrap();
    project.build(Full).unwrap();
    let first = root.join("dist/p005.html");
    let later = root.join("dist/p251.html");
    let old = fs::read(&first).unwrap();
    let state = root.join(".dist.netbaui-state.json");
    let before = fs::read(&state).unwrap();
    put(root, "src/parts/nav.html", "<p>updated</p>");
    fs::write(&first, b"external").unwrap();
    fs::write(&later, b"another edit").unwrap();
    let failure = project
        .build(Changed(vec!["parts/nav.html".into()]))
        .unwrap_err();
    assert_eq!(failure.code, "NB5001");
    assert!(failure.message.contains("p005.html"), "{failure}");
    assert_eq!(fs::read(&state).unwrap(), before);
    assert_eq!(fs::read(root.join("dist/p000.html")).unwrap(), old);
    assert_eq!(fs::read(&later).unwrap(), b"another edit");
    fs::remove_file(&later).unwrap();
    fs::create_dir(&later).unwrap();
    let failure = project.build(Changed(vec![])).unwrap_err();
    assert!(failure.message.contains("p005.html"), "{failure}");
    fs::remove_dir(&later).unwrap();
    fs::write(&first, &old).unwrap();
    fs::write(&later, &old).unwrap();
    project.build(Changed(vec![])).unwrap();
    for path in [first, later] {
        assert!(fs::read_to_string(path).unwrap().contains("updated"));
    }
}

#[test]
fn template_reads_enforce_source_limits_and_reject_links() {
    use netbaui_compiler::{HtmlOptions, compile_html};
    let temp = tempfile::tempdir().unwrap();
    let options = HtmlOptions {
        cwd: temp.path().into(),
        max_bytes: 128,
        ..Default::default()
    };
    let source = r#"<nb-include src="part.html"></nb-include>"#;
    put(temp.path(), "part.html", &"x".repeat(128 - source.len()));
    compile_html(source, &options).unwrap();
    put(temp.path(), "part.html", &"x".repeat(129));
    assert_eq!(compile_html(source, &options).unwrap_err().code, "NB2004");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("part.html", temp.path().join("link.html")).unwrap();
        let linked = source.replace("part.html", "link.html");
        assert_eq!(compile_html(&linked, &options).unwrap_err().code, "NB2003");
    }
}

#[test]
fn large_build_stops_read_ahead_on_error_and_preserves_mixed_inputs() {
    let (dir, options) = fixture();
    let root = dir.path();
    for i in 0..256 {
        put(
            root,
            &format!("src/pages/z{i:03}.html"),
            &format!("<p>page {i}</p>"),
        );
    }
    put(
        root,
        "src/pages/first.html",
        r#"<nb-include src="missing.html"></nb-include>"#,
    );
    let mut project = Project::open(options).unwrap();
    let err = project.build(Full).unwrap_err();
    assert_eq!(err.code, "NB2001");
    assert!(!root.join("dist").exists());
    let large = "abc".repeat(24 * 1024);
    put(root, "src/pages/first.html", &large);
    put(
        root,
        "src/pages/report.nbhtml",
        "---\nrender: ssg\nmodel: ../data/items.json\n---\n<!doctype html><html><head><title>Items</title></head><body><p>@Model.title</p></body></html>",
    );
    put(root, "src/data/items.json", r#"{"title":"from model"}"#);
    project.build(Full).unwrap();
    let read = |name: &str| fs::read_to_string(root.join("dist").join(name)).unwrap();
    assert!(read("first.html").contains(&large));
    assert!(read("report.html").contains("from model"));
    assert!(read("z255.html").contains("page 255"));
}

#[test]
fn small_publications_preserve_edits_made_during_staging() {
    use netbaui_compiler::PublicationPhase::Staged;
    for action in ["replace", "remove", "create"] {
        let (dir, options) = fixture();
        let root = dir.path();
        let mut project = Project::open(options).unwrap();
        project.build_guarded(true, |_, _, _| Ok(())).unwrap();
        let state = root.join(".dist.netbaui-state.json");
        let before = fs::read(&state).unwrap();
        let page = if action == "create" {
            "new.html"
        } else {
            "c.html"
        };
        let src = root.join("src/pages").join(page);
        let dest = root.join("dist").join(page);
        if action == "remove" {
            fs::remove_file(src).unwrap();
        } else {
            fs::write(src, "candidate").unwrap();
        }
        let result = project.build_guarded(true, |_, _, phase| {
            if phase == Staged {
                fs::write(&dest, "external").unwrap();
            }
            Ok(())
        });
        assert!(result.is_err(), "{action}");
        assert_eq!(fs::read(dest).unwrap(), b"external");
        assert_eq!(fs::read(state).unwrap(), before);
    }
}
