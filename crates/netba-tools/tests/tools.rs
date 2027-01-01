//! Exercise the same host API with and without Studio linked.
use netba_tools::{Command, Development, Event, Message, ProjectOptions, Status, Upgrade, execute};
use std::fs;

fn fixture() -> (tempfile::TempDir, ProjectOptions) {
    let dir = tempfile::tempdir().unwrap();
    let ui = dir.path().join("ui");
    for (file, data) in netbaui_compiler::runtime_assets().unwrap() {
        let path = ui.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    let mut options = ProjectOptions {
        cwd: dir.path().to_owned(),
        ui_root: Some(ui),
        ..Default::default()
    };
    let created = execute(
        options.clone(),
        Command::Init {
            directory: "project".into(),
            template: "minimal".into(),
        },
    )
    .unwrap();
    assert_eq!(created.status, Status::Success);
    options.cwd.push("project");
    (dir, options)
}

#[test]
fn commands_share_configuration_but_do_not_change_process_state() {
    let cwd = std::env::current_dir().unwrap();
    let (_fixture, options) = fixture();
    let old = fs::read(options.cwd.join("src/pages/index.html")).unwrap();
    for command in [Command::Build, Command::Check { deep: true }, Command::Test] {
        let report = execute(options.clone(), command).unwrap();
        assert_eq!(report.status, Status::Success, "{:?}", report.diagnostics);
        assert_eq!(
            report.data["manifest"]["pages"].as_array().unwrap().len(),
            1
        );
        assert!(report.output[0].starts_with("Verified 1 pages"));
    }
    let report = execute(
        options.clone(),
        Command::Upgrade {
            options: Upgrade::default(),
            check: true,
        },
    )
    .unwrap();
    assert_eq!(report.data["status"], "clean");
    assert_eq!(
        fs::read(options.cwd.join("src/pages/index.html")).unwrap(),
        old
    );
    assert_eq!(std::env::current_dir().unwrap(), cwd);
}

#[test]
fn runtime_verification_checks_the_entire_file_and_rejects_aliases() {
    let (_fixture, mut options) = fixture();
    let file = options.ui_root.as_ref().unwrap().join("dist/netbaui.css");
    let original = fs::read(&file).unwrap();
    let mut changed = original.clone();
    changed.extend_from_slice(&[0; 128 * 1024]);
    fs::write(&file, changed).unwrap();
    let err = netba_tools::check_ui(&mut options).unwrap_err();
    assert!(err.contains("Mismatched netbaui.css"), "{err}");
    fs::write(&file, original).unwrap();
    netba_tools::check_ui(&mut options).unwrap();
    #[cfg(unix)]
    {
        let moved = file.with_extension("previous");
        fs::rename(&file, &moved).unwrap();
        std::os::unix::fs::symlink(moved, &file).unwrap();
        let err = netba_tools::check_ui(&mut options).unwrap_err();
        assert!(err.contains("Invalid UI file netbaui.css"), "{err}");
    }
}

#[test]
fn text_only_builds_keep_messages_and_status_without_copying_the_manifest() {
    let (_fixture, options) = fixture();
    execute(options.clone(), Command::Build).unwrap();
    let full = execute(options.clone(), Command::Build).unwrap();
    let plain = netba_tools::tools::execute_for_output(options, Command::Build, false).unwrap();
    assert!(full.data["manifest"].is_object());
    assert!(plain.data.is_null());
    assert_eq!(plain.output, full.output);
    assert_eq!(plain.diagnostics, full.diagnostics);
    assert_eq!(plain.status, full.status);
}

#[test]
fn headless_watch_stops_on_the_host_channel() {
    let (_fixture, mut options) = fixture();
    let worker = Development::watch(&mut options).unwrap();
    assert_eq!(worker.preview_port(), None);
    let tx = worker.sender();
    let mut ready = false;
    worker
        .run(|event, _, preview| {
            assert!(preview.is_none());
            if matches!(event, Event::Ready) {
                ready = true;
                tx.send(Message::Stop).unwrap();
            }
            Ok(())
        })
        .unwrap();
    assert!(ready);
}

#[test]
fn compiler_failures_and_openapi_diagnostics_keep_their_public_shapes() {
    let (_fixture, mut options) = fixture();
    let blocked = execute(
        options.clone(),
        Command::OpenApi(netba_tools::OpenApi {
            menu: true,
            ..Default::default()
        }),
    )
    .unwrap();
    assert_eq!(blocked.status, Status::Failure);
    assert_eq!(blocked.data["status"], "blocked");
    assert!(
        blocked.data["diagnostics"][0]["code"]
            .as_str()
            .unwrap()
            .starts_with("NB")
    );
    options.config = Some("missing.json".into());
    let failure = execute(options, Command::Build).unwrap();
    assert_eq!(failure.status, Status::Failure);
    assert!(
        failure.data["error"]["code"]
            .as_str()
            .unwrap()
            .starts_with("NB")
    );
}

#[test]
fn host_can_render_without_global_streams() {
    use netba_tools::ToolReport;
    let (_dir, opts) = fixture();
    let report = execute(opts, Command::Check { deep: true }).unwrap();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    report.write_to(true, &mut stdout, &mut stderr).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&stdout).unwrap(),
        report.data
    );
    assert!(stderr.is_empty());
    stdout.clear();
    let error = ToolReport::failure("NB5002 Invalid option".into());
    error.write_to(false, &mut stdout, &mut stderr).unwrap();
    assert!(stdout.is_empty());
    assert_eq!(stderr, b"NB5002 Invalid option\n");
    assert_eq!(Status::Success.exit_code(), 0);
    assert_eq!(error.status.exit_code(), 1);
    assert_eq!(Status::Pending.exit_code(), 2);
}

#[test]
fn development_serves_only_when_requested_and_releases_its_port() {
    let (_dir, mut options) = fixture();
    let address = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap();
    options
        .overrides
        .insert("port".into(), serde_json::json!(address.port()));
    options
        .overrides
        .insert("host".into(), serde_json::json!("127.0.0.1"));
    assert!(Development::<()>::open(&mut options, false, true).is_err());
    let dev = Development::dev(&mut options, false).unwrap();
    let port = dev.preview_port().unwrap();
    assert_eq!(port, address.port());
    let stop = dev.sender();
    let mut ready = false;
    dev.run(|event, _, preview| {
        assert_eq!(preview.unwrap().port(), port);
        if matches!(event, Event::Ready) {
            ready = true;
            stop.send(Message::Stop).unwrap();
        }
        Ok(())
    })
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::net::TcpListener::bind(address).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "Preview port remained busy"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ready);
}

#[test]
fn recovered_draft_index_cannot_authorize_a_reviewed_write() {
    use netba_tools::workspace::{recovery, store::Workspace};
    let (_dir, options) = fixture();
    let ws = Workspace::open(&options).unwrap();
    let (guard, dir, index, _) = recovery::locked(&ws).unwrap();
    let stamp = recovery::stamp(&index).unwrap();
    fs::write(
        dir.join("previous.json"),
        serde_json::to_vec(&index).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("index.json"), "{").unwrap();
    drop(guard);
    assert_eq!(recovery::current_stamp(&ws).unwrap(), stamp);
    assert!(recovery::verify(&ws, &stamp).is_err());
}

#[test]
fn incomplete_journal_must_not_turn_an_edit_into_a_deletion() {
    use netba_tools::workspace::{
        history,
        store::{Workspace, hash},
    };
    let (_dir, options) = fixture();
    let ws = Workspace::open(&options).unwrap();
    let entry = "pages/index.html";
    let text = ws.source(entry).unwrap().unwrap();
    let id = format!("123-{}.pending", "a".repeat(48));
    let dir = ws.root.join(".netbaui/history");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{id}.json"));
    for file in [
        serde_json::json!({"entry":entry, "after":hash(&text)}),
        serde_json::json!({"entry":"pages/missing.html", "before":"lost"}),
    ] {
        let invalid = serde_json::json!({"files":[file], "folders":[]});
        fs::write(&path, invalid.to_string()).unwrap();
        let mut plan = ws.empty_plan().unwrap();
        assert!(history::restore(&ws, &mut plan, &id).is_err());
        assert!(plan.changes.is_empty());
        assert!(path.exists());
    }
}

#[test]
fn recovery_is_scoped_to_the_original_source_directory() {
    use netba_tools::workspace::{history, store::Workspace};
    let (_dir, options) = fixture();
    let ws = Workspace::open(&options).unwrap();
    let entry = "pages/index.html";
    let before = ws.source(entry).unwrap().unwrap();
    let mut plan = ws.empty_plan().unwrap();
    plan.draft_stamp = Some("reviewed".into());
    plan.patch(&ws, entry, before, "updated".into()).unwrap();
    plan.apply(&ws, || Ok(())).unwrap();
    let record = fs::read_dir(ws.root.join(".netbaui/history"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let id = record.file_stem().unwrap().to_str().unwrap();
    fs::create_dir_all(ws.root.join("other/pages")).unwrap();
    fs::write(ws.root.join("other/pages/index.html"), "updated").unwrap();
    fs::write(ws.root.join("netbaui.config.json"), r#"{"src":"other"}"#).unwrap();
    let other = Workspace::open(&options).unwrap();
    let mut undo = other.empty_plan().unwrap();
    assert!(history::restore(&other, &mut undo, id).is_err());
    assert!(undo.changes.is_empty());
    #[cfg(feature = "editor-api")]
    assert_eq!(
        history::inspect(&other, b"{}").unwrap(),
        serde_json::json!([])
    );
    // Journals written by older versions still work in the original workspace.
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("src");
    fs::write(&record, legacy.to_string()).unwrap();
    history::restore(&ws, &mut ws.empty_plan().unwrap(), id).unwrap();
}

#[cfg(feature = "editor-api")]
#[test]
fn damaged_journal_does_not_hide_recoverable_component_history() {
    use netba_tools::workspace::{files, history, store::Workspace};
    let (_dir, options) = fixture();
    fs::write(
        options.cwd.join("netbaui.config.json"),
        r#"{"components":"ui/parts"}"#,
    )
    .unwrap();
    let ws = Workspace::open(&options).unwrap();
    fs::create_dir_all(ws.root.join("src/ui/parts")).unwrap();
    let entry = "ui/parts/button.html";
    fs::write(ws.root.join("src").join(entry), "before").unwrap();
    let mut plan = ws.empty_plan().unwrap();
    plan.draft_stamp = Some("reviewed".into());
    plan.patch(&ws, entry, "before".into(), "after".into())
        .unwrap();
    plan.apply(&ws, || Ok(())).unwrap();
    let dir = ws.root.join(".netbaui/history");
    let bad = format!("9999999999999-{}.pending", "a".repeat(48));
    fs::write(dir.join(format!("{bad}.json")), "{").unwrap();
    let list = history::inspect(&ws, b"{}").unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(
        ws.take_warnings()
            .iter()
            .any(|message| message.contains(&bad))
    );
    assert!(history::restore(&ws, &mut ws.empty_plan().unwrap(), &bad).is_err());
    let query = serde_json::json!({"entry":entry,"id":list[0]["id"]});
    assert_eq!(
        history::inspect(&ws, query.to_string().as_bytes()).unwrap()["text"],
        "before"
    );
    assert_eq!(
        files::source(&ws, "ui/parts/button.html.bindings.json").unwrap(),
        None
    );
    assert!(files::source(&ws, "other/button.html.bindings.json").is_err());
}

#[test]
fn failed_history_finalization_retains_a_restorable_record_and_warns() {
    use netba_tools::workspace::{history, store::Workspace};
    let (_dir, options) = fixture();
    let ws = Workspace::open(&options).unwrap();
    let entry = "pages/index.html";
    let before = ws.source(entry).unwrap().unwrap();
    let mut plan = ws.empty_plan().unwrap();
    plan.draft_stamp = Some("reviewed".into());
    plan.patch(&ws, entry, before.clone(), "updated".into())
        .unwrap();
    let history_dir = ws.root.join(".netbaui/history");
    plan.apply(&ws, || {
        let pending = fs::read_dir(&history_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::create_dir(pending.with_extension("").with_extension("json")).unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(ws.source(entry).unwrap().unwrap(), "updated");
    let warnings = ws.take_warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("归档失败") && warnings[0].contains(".pending.json"));
    let pending = fs::read_dir(history_dir)
        .unwrap()
        .map(|p| p.unwrap().path())
        .find(|p| p.is_file())
        .unwrap();
    let id = pending.file_stem().unwrap().to_str().unwrap();
    let mut undo = ws.empty_plan().unwrap();
    history::restore(&ws, &mut undo, id).unwrap();
    undo.apply(&ws, || Ok(())).unwrap();
    assert!(!pending.exists());
    assert_eq!(ws.source(entry).unwrap().unwrap(), before);
    assert!(ws.take_warnings().is_empty());
}

#[test]
fn journal_failures_do_not_leave_unreported_changes() {
    use netba_tools::workspace::store::Workspace;
    let (_dir, options) = fixture();
    let ws = Workspace::open(&options).unwrap();
    let entry = "pages/index.html";
    let before = ws.source(entry).unwrap().unwrap();
    let plan = || {
        let mut plan = ws.empty_plan().unwrap();
        plan.draft_stamp = Some("reviewed".into());
        plan.patch(&ws, entry, before.clone(), "replacement".into())
            .unwrap();
        plan
    };
    let history = ws.root.join(".netbaui/history");
    fs::create_dir_all(history.parent().unwrap()).unwrap();
    fs::write(&history, "blocked").unwrap();
    let error = plan().apply(&ws, || panic!("must not build")).unwrap_err();
    assert!(error.contains("无法保存历史记录"));
    assert_eq!(ws.source(entry).unwrap().unwrap(), before);
    assert_eq!(fs::read_to_string(&history).unwrap(), "blocked");
    fs::remove_file(&history).unwrap();
    let error = plan()
        .apply(&ws, || Err("build failed".into()))
        .unwrap_err();
    assert!(error.contains("build failed") && !error.contains(".pending.json"));
    assert_eq!(ws.source(entry).unwrap().unwrap(), before);
    assert_eq!(fs::read_dir(history).unwrap().count(), 0);
}

#[test]
fn partial_rollback_keeps_evidence_and_never_overwrites_external_changes() {
    use netba_tools::workspace::{history, store::Workspace};
    let (_dir, options) = fixture();
    let ws = Workspace::open(&options).unwrap();
    let entry = "pages/index.html";
    let before = ws.source(entry).unwrap().unwrap();
    let mut plan = ws.empty_plan().unwrap();
    plan.draft_stamp = Some("reviewed".into());
    plan.patch(&ws, entry, before.clone(), "candidate".into())
        .unwrap();
    plan.record("src/pages/new.html".into(), None, "new".into(), "create")
        .unwrap();
    let new = ws.root.join("src/pages/new.html");
    let error = plan
        .apply(&ws, || {
            fs::write(&new, "external").unwrap();
            Err("build failed".into())
        })
        .unwrap_err();
    assert!(error.contains("回滚") && error.contains(".pending.json"));
    assert_eq!(ws.source(entry).unwrap().unwrap(), before);
    assert_eq!(fs::read_to_string(&new).unwrap(), "external");
    let record = fs::read_dir(ws.root.join(".netbaui/history"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let id = record.file_stem().unwrap().to_str().unwrap();
    assert!(id.ends_with(".pending"));
    #[cfg(feature = "editor-api")]
    assert_eq!(
        history::inspect(&ws, b"{}").unwrap()[0]["rollbackIncomplete"],
        true
    );
    assert!(history::restore(&ws, &mut ws.empty_plan().unwrap(), id).is_err());
    assert!(record.is_file());
}

#[test]
fn interrupted_prefix_can_be_undone_and_only_resolved_records_are_pruned() {
    use netba_tools::workspace::{history, store::Workspace};
    let (_dir, options) = fixture();
    let ws = Workspace::open(&options).unwrap();
    let mut plan = ws.empty_plan().unwrap();
    plan.draft_stamp = Some("reviewed".into());
    for name in ["one", "two"] {
        plan.record(
            format!("src/pages/{name}.html"),
            None,
            name.into(),
            "create",
        )
        .unwrap();
    }
    // Simulate an interruption immediately after a single rename.
    let pending = history::prepare(&ws, &plan).unwrap().unwrap();
    let id = pending.file_stem().unwrap().to_str().unwrap();
    let first = ws.root.join("src/pages/one.html");
    fs::write(&first, "one").unwrap();
    #[cfg(feature = "editor-api")]
    {
        let pending = history::inspect(&ws, b"{}").unwrap();
        assert_eq!(pending[0]["interrupted"], true);
        assert_eq!(pending[0]["rollbackIncomplete"], false);
    }
    let dir = pending.parent().unwrap();
    let damaged = dir.join(format!("111-{}.pending.json", "b".repeat(48)));
    fs::write(&damaged, "{").unwrap();
    let folder = dir.join(format!("112-{}.pending.json", "c".repeat(48)));
    fs::write(
        &folder,
        r#"{"src":"src","files":[],"folders":[["src/pages",true]]}"#,
    )
    .unwrap();
    let foreign = dir.join(format!("113-{}.pending.json", "d".repeat(48)));
    fs::write(&foreign, r#"{"src":"other","files":[{"entry":"pages/other.html","before":null,"after":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],"folders":[]}"#).unwrap();
    let untouched = dir.join(format!("114-{}.pending.json", "e".repeat(48)));
    fs::write(
        &untouched,
        r#"{"src":"src","files":[],"folders":[["src/unused",true]]}"#,
    )
    .unwrap();
    let mut undo = ws.empty_plan().unwrap();
    undo.draft_stamp = Some("reviewed".into());
    history::restore(&ws, &mut undo, id).unwrap();
    assert_eq!(undo.changes.len(), 1);
    assert!(pending.is_file());
    undo.apply(&ws, || Ok(())).unwrap();
    assert!(!first.exists());
    assert!(!pending.exists());
    assert!(!untouched.exists());
    assert!(damaged.is_file() && folder.is_file() && foreign.is_file());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
}
