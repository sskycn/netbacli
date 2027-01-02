//! Real worker processes behind an isolated SSH test double. No credentials,
//! external network or globally installed JS tooling needed.
#![cfg(unix)]
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const BIN: &str = env!("CARGO_BIN_EXE_netba");
fn program(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Farm {
    tmp: tempfile::TempDir,
    project: PathBuf,
}

impl Farm {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let project = base.join("checkout");
        for name in [
            "first", "second", "bad", "missing", "corrupt", "retry", "offline",
        ] {
            fs::create_dir(base.join(name)).unwrap();
            fs::write(base.join(name).join("keep"), "untouched").unwrap();
        }
        // Preserve the SSH command boundary, but run each worker in its own sandbox.
        program(
            base,
            "ssh",
            r#"
for arg in "$@"; do prev=${last:-}; last=$arg; done
export NODE_NAME=$prev
case "$last" in
    *"build --worker-missing") mode=--worker-missing;;
    *"build --worker-probe") mode=--worker-probe;;
    *"build --worker-stdio") mode=--worker-stdio;;
    *) exit 42;;
esac
echo "$NODE_NAME $mode" >> "$FARM/log"
test -z "${NETBA_CACHE_TOKEN:-}"
cd "$FARM/$NODE_NAME"
test "$NODE_NAME" != offline || exit 255
if test "$mode" = --worker-stdio; then
    case "$NODE_NAME" in
        bad) exit 1;;
        retry) if ! test -e "$FARM/again"; then touch "$FARM/again"; exit 1; fi;;
        corrupt) cat > "$FARM/request"
            n=$(wc -c < "$FARM/request")
            printf '!' | dd of="$FARM/request" bs=1 seek=$((n - 1)) conv=notrunc 2>/dev/null
            exec "$BIN" build "$mode" < "$FARM/request";;
    esac
fi
exec "$BIN" build "$mode"
"#,
        );
        program(
            base,
            "node",
            r#"test "${NODE_NAME:-local}" != missing
test "$1" = --version && echo 24"#,
        );
        program(
            base,
            "npm",
            r#"
if test "$1" = --version; then echo 11; exit 0; fi
test "$1 $2" = "run build"
test ! -e ../private
test ! -e node_modules
test ! -e .git
test ! -e dist
mkdir dist
case "$(basename "$PWD")" in
    ui)
        test ! -e ../api
        test -x script
        cat source ../theme > dist/index.html;;
    api)
        test ! -e ../ui
        cat "$NETBA_DEPS_DIR/ui/web/index.html" source > dist/index.html;;
    *) exit 1;;
esac
"#,
        );
        for name in ["ui", "api", "private"] {
            let dir = project.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("package.json"),
                r#"{"scripts":{"build":"exit 1"}}"#,
            )
            .unwrap();
            fs::write(dir.join("source"), name).unwrap();
        }
        fs::write(project.join("private/.env"), "excluded").unwrap();
        fs::write(project.join("theme"), "theme").unwrap();
        program(&project.join("ui"), "script", "exit 0");
        for name in ["node_modules", ".git", "dist"] {
            fs::create_dir(project.join("ui").join(name)).unwrap();
            fs::write(project.join("ui").join(name).join("extra"), "ignored").unwrap();
        }
        fs::write(
            project.join("netba.json"),
            r#"{"name":"app","projects":[
            {"name":"api","path":"api","dependsOn":["ui"]},
            {"name":"ui","path":"ui","inputs":["theme"]},
            {"name":"private","path":"private"}
        ]}"#,
        )
        .unwrap();
        Self { tmp, project }
    }

    fn run(&self, args: &[&str], success: bool) -> Value {
        let base = self.tmp.path();
        let result = Command::new(BIN)
            .current_dir(&self.project)
            .env("PATH", format!("{}:/usr/bin:/bin", base.display()))
            .env("BIN", BIN)
            .env("FARM", base)
            .env("NETBA_CACHE_TOKEN", "private")
            .env_remove("NETBA_REMOTE_CACHE")
            .env_remove("NETBA_WORKER_BIN")
            .env_remove("NETBA_CACHE_NAMESPACE")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(result.status.success(), success, "{args:?} {result:?}");
        serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
    }

    fn log(&self) -> String {
        fs::read_to_string(self.tmp.path().join("log")).unwrap_or_default()
    }
    fn clean(&self, node: &str) {
        let dir = self.tmp.path().join(node);
        assert_eq!(fs::read_to_string(dir.join("keep")).unwrap(), "untouched");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }
}

#[test]
fn sync_is_isolated_and_direct_dependencies_survive_cache_hits_and_release() {
    let f = Farm::new();
    let flags = [
        "build",
        "--sync-source",
        "--only",
        "api",
        "--worker",
        "first:/slot",
        "--worker",
        "second:/slot",
        "--schedule",
        "smart",
    ];
    let out = f.run(&flags, true);
    assert_eq!(out["artifacts"][0]["worker"], "first:/slot");
    assert_eq!(out["artifacts"][1]["worker"], "second:/slot");
    let log = f.log();
    assert_eq!(log.matches("--worker-probe").count(), 2);
    assert_eq!(log.matches("--worker-stdio").count(), 2);
    let product = f.project.join("build/api/web/release/index.html");
    assert_eq!(fs::read_to_string(&product).unwrap(), "uithemeapi");
    assert_eq!(f.run(&flags, true)["artifacts"][1]["cached"], true);
    assert_eq!(f.log(), log);
    fs::write(f.project.join("api/source"), "updated").unwrap();
    let next = f.run(&flags, true);
    assert_eq!(next["artifacts"][0]["source"], "cache");
    assert_eq!(next["artifacts"][1]["source"], "worker");
    assert_eq!(fs::read_to_string(&product).unwrap(), "uithemeupdated");
    f.run(
        &[
            "release",
            "--only",
            "api",
            "--reuse-build",
            "--no-archive",
            "--release-version",
            "1",
        ],
        true,
    );
    assert!(f.project.join("releases/v1/api/web/index.html").exists());
    assert!(!f.project.join("releases/v1/ui").exists());
    f.run(
        &[
            "release",
            "--only",
            "api",
            "--sync-source",
            "--worker",
            "first:/slot",
            "--worker",
            "second:/slot",
            "--rebuild",
            "--release-version",
            "2",
        ],
        true,
    );
    f.clean("first");
    f.clean("second");
}

#[test]
fn smart_selection_skips_unavailable_tools_and_retries_on_a_healthy_node() {
    let f = Farm::new();
    let flags = [
        "build",
        "--only",
        "ui",
        "--schedule",
        "smart",
        "--sync-source",
        "--worker",
        "offline:/slot",
        "--worker",
        "missing:/slot",
        "--worker",
        "bad:/slot",
        "--worker",
        "first:/slot",
    ];
    f.run(&[&flags[..], &["--check"]].concat(), true);
    assert_eq!(f.log(), "");
    let report = f.run(
        &[&flags[..], &["--doctor", "--worker-retries", "0"]].concat(),
        true,
    );
    assert!(report["workers"][0]["error"].is_string());
    assert_eq!(
        report["workers"][1]["projects"][0]["targets"][0]["status"],
        "error"
    );
    assert!(report["workers"][2]["cpus"].as_u64().unwrap() > 0);
    assert_eq!(report["workers"][3]["projects"][0]["tools"]["node"], "24");
    assert!(!f.log().contains("--worker-stdio"));
    let out = f.run(&flags, true);
    assert_eq!(out["artifacts"][0]["worker"], "first:/slot");
    assert_eq!(out["artifacts"][0]["attempts"], 2);
    assert!(!f.log().contains("missing --worker-stdio"));
    assert!(f.log().contains("bad --worker-stdio"));
    f.clean("first");
}

#[test]
fn retries_rewind_input_and_corruption_never_replaces_good_outputs() {
    let f = Farm::new();
    let out = f.run(
        &[
            "build",
            "--only",
            "ui",
            "--sync-source",
            "--worker",
            "retry:/slot",
        ],
        true,
    );
    assert_eq!(out["artifacts"][0]["attempts"], 2);
    let before = fs::read(f.project.join("build/build.json")).unwrap();
    let error = f.run(
        &[
            "build",
            "--only",
            "api",
            "--sync-source",
            "--worker",
            "first:/slot",
            "--worker",
            "corrupt:/slot",
            "--worker-retries",
            "0",
        ],
        false,
    );
    assert!(error.to_string().contains("checksum"), "{error}");
    assert_eq!(
        fs::read(f.project.join("build/build.json")).unwrap(),
        before
    );
    assert_eq!(f.log().matches("corrupt --worker-stdio").count(), 1);
    assert!(!f.project.join("build/api").exists());
    f.clean("corrupt");
    f.clean("retry");
}

#[test]
fn invalid_policies_sensitive_inputs_and_incapable_nodes_do_not_dispatch() {
    let f = Farm::new();
    for flags in [
        &["--sync-source"][..],
        &["--schedule", "unknown"],
        &["--schedule", "smart"],
        &["--worker", "first:/slot", "--worker-retries", "6"],
        &["--worker", "local", "--sync-source"],
    ] {
        f.run(&[&["build", "--check"][..], flags].concat(), false);
    }
    fs::write(f.project.join("ui/.env"), "private").unwrap();
    f.run(
        &[
            "build",
            "--only",
            "ui",
            "--sync-source",
            "--worker",
            "first:/slot",
        ],
        false,
    );
    assert_eq!(f.log(), "");
    f.run(
        &[
            "build",
            "--only",
            "ui",
            "--schedule",
            "smart",
            "--worker",
            "missing:/slot",
        ],
        false,
    );
    assert!(!f.log().contains("--worker-stdio"));
    assert!(!f.project.join("build").exists());
}

#[test]
fn multi_target_dependencies_reach_only_their_consumer_without_copying_sources() {
    let f = Farm::new();
    let base = f.tmp.path();
    let config = r#"{"projects":[
        {"name":"tool","path":"tool","go":{"cgo":false},"targets":["linux-amd64","linux-arm64"]},
        {"name":"api","path":"api","dependsOn":["tool"]}
    ]}"#;
    for root in [&f.project, &base.join("first"), &base.join("second")] {
        fs::write(root.join("netba.json"), config).unwrap();
        if !root.ends_with("second") {
            fs::create_dir(root.join("tool")).unwrap();
            fs::write(root.join("tool/go.mod"), "module example.org/tool").unwrap();
        }
        if root.ends_with("second") {
            fs::create_dir(root.join("api")).unwrap();
            for file in ["package.json", "source"] {
                fs::copy(
                    f.project.join("api").join(file),
                    root.join("api").join(file),
                )
                .unwrap();
            }
        }
    }
    program(
        base,
        "go",
        r#"
test "$NODE_NAME" = first
test "$1 $2" = "build -o"
printf 'binary-%s ' "$GOARCH" > "$3"
chmod 755 "$3"
"#,
    );
    program(
        base,
        "npm",
        r#"
test "$NODE_NAME" = second
test ! -e ../tool
test -x "$NETBA_DEPS_DIR/tool/linux-arm64/tool"
mkdir dist
cat "$NETBA_DEPS_DIR/tool/linux-amd64/tool" "$NETBA_DEPS_DIR/tool/linux-arm64/tool" > dist/index.html
"#,
    );
    f.run(
        &[
            "build",
            "--only",
            "tool",
            "--worker",
            "first:/slot",
            "--jobs",
            "2",
        ],
        true,
    );
    let out = f.run(
        &["build", "--only", "api", "--worker", "second:/slot"],
        true,
    );
    assert_eq!(out["artifacts"][0]["source"], "cache");
    assert_eq!(out["artifacts"][1]["source"], "cache");
    assert_eq!(out["artifacts"][2]["worker"], "second:/slot");
    assert_eq!(
        fs::read_to_string(f.project.join("build/api/web/release/index.html")).unwrap(),
        "binary-amd64 binary-arm64 "
    );
}

fn events(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn incremental_source_sync_deduplicates_repairs_and_handles_renames_and_deletes() {
    let f = Farm::new();
    let files = f.project.join("ui");
    fs::write(files.join("same"), "ui").unwrap();
    let run = |id: &str| {
        let path = f.tmp.path().join(id);
        let report = f.run(
            &[
                "build",
                "--only",
                "ui",
                "--worker",
                "first:/slot",
                "--sync-incremental",
                "--rebuild",
                "--progress-file",
                path.to_str().unwrap(),
                "--cache-max-entries",
                "1",
            ],
            true,
        );
        assert_eq!(report["artifacts"][0]["source"], "worker");
        let log = events(&path);
        assert_eq!(log[0]["event"], "started");
        assert_eq!(log.last().unwrap()["event"], "finished");
        assert_eq!(log.last().unwrap()["completed"], 1);
        assert!(
            log.windows(2)
                .all(|w| w[0]["elapsedMs"].as_u64() <= w[1]["elapsedMs"].as_u64())
        );
        assert!(log.windows(2).any(|pair| {
            pair[0]["event"] == "sync"
                && pair[1]["event"] == "building"
                && pair[1]["worker"] == "first:/slot"
        }));
        log.into_iter().find(|e| e["event"] == "sync").unwrap()
    };
    let first = run("cold");
    assert_eq!(
        first["sentFiles"].as_u64().unwrap() + 1,
        first["files"].as_u64().unwrap()
    );
    assert_eq!(run("warm")["sentBytes"], 0);
    fs::rename(files.join("same"), files.join("renamed")).unwrap();
    assert_eq!(run("renamed")["sentFiles"], 0);
    fs::remove_file(files.join("renamed")).unwrap();
    fs::write(files.join("source"), "new").unwrap();
    assert_eq!(run("change")["sentBytes"], 3);
    let base = f.tmp.path().join("first/.netba-cache/sources-v1/default");
    let blobs = fs::read_dir(base)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.file_name().unwrap().len() == 64)
        .collect::<Vec<_>>();
    assert!(blobs.iter().all(|p| fs::read(p).unwrap() != b"ui"));
    let blob = blobs
        .iter()
        .find(|p| fs::read(p).unwrap() == b"new")
        .unwrap();
    fs::write(blob, b"bad").unwrap();
    assert_eq!(run("repair")["sentBytes"], 3);
    assert_eq!(fs::read(blob).unwrap(), b"new");
    assert_eq!(
        fs::read(f.project.join("build/ui/web/release/index.html")).unwrap(),
        b"newtheme"
    );
    f.run(
        &[
            "release",
            "--only",
            "ui",
            "--worker",
            "first:/slot",
            "--sync-incremental",
            "--rebuild",
        ],
        true,
    );
}

#[test]
fn pool_operations_are_atomic_and_dynamic_dispatch_obeys_enabled_nodes_and_weights() {
    let f = Farm::new();
    let path = f.tmp.path().join("pool.json");
    let pool = path.to_str().unwrap();
    let manage = |args: &[&str], ok| f.run(&[&["build", "pool", pool][..], args].concat(), ok);
    manage(&["add", "one", "first:/slot"], true);
    manage(&["add", "two", "second:/slot", "2", "100"], true);
    let before = fs::read(&path).unwrap();
    for invalid in [
        &["add", "two", "other:/slot"][..],
        &["add", "x", "first:/slot"],
        &["set", "one", "0", "1"],
        &["add", "x", "-option:/slot"],
        &["set", "two", "1", "101"],
    ] {
        manage(invalid, false);
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    let args = [
        "build",
        "--worker-pool",
        pool,
        "--only",
        "ui",
        "--sync-incremental",
        "--rebuild",
    ];
    assert_eq!(
        f.run(&[&args[..], &["--check"]].concat(), true)["distribution"]["schedule"],
        "dynamic"
    );
    assert_eq!(f.log(), "");
    let report = f.run(&args, true);
    assert_eq!(report["artifacts"][0]["worker"], "second:/slot");
    manage(&["disable", "two"], true);
    assert_eq!(f.run(&args, true)["artifacts"][0]["worker"], "first:/slot");
    let probe = f.run(
        &["build", "--worker-pool", pool, "--doctor", "--only", "ui"],
        true,
    );
    assert_eq!(probe["workers"].as_array().unwrap().len(), 1);
    assert_eq!(probe["workers"][0]["name"], "one");
    manage(&["disable", "one"], true);
    f.run(&args, false);
    manage(&["enable", "one"], true);
    manage(&["remove", "two"], true);
    manage(&["set", "one", "3", "4"], true);
    assert_eq!(manage(&["list"], true)["workers"][0]["slots"], 3);
    f.run(&[&args[..], &["--worker", "local"]].concat(), false);
}

#[test]
fn parallel_tasks_wait_for_a_free_slot_and_emit_live_events() {
    let f = Farm::new();
    let root = f.tmp.path();
    let pool = root.join("pool");
    let log = root.join("events");
    let mut projects = vec![];
    for n in 0..4 {
        let id = format!("web{n}");
        let dir = f.project.join(&id);
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"build":"exit 1"}}"#,
        )
        .unwrap();
        projects.push(serde_json::json!({"name":id,"path":id}));
    }
    fs::write(
        f.project.join("netba.json"),
        serde_json::json!({"projects":projects}).to_string(),
    )
    .unwrap();
    fs::write(&pool,r#"{"workers":[{"name":"one","address":"first:/slot"},{"name":"two","address":"second:/slot"}]}"#).unwrap();
    program(
        root,
        "npm",
        r#"
if test "$1" = --version; then echo 11; exit 0; fi
# The event must already be visible before the compiler exits.
grep -q '"event":"building"' "$FARM/events"
mkdir "$FARM/busy-$NODE_NAME" || exit 81
trap 'rmdir "$FARM/busy-$NODE_NAME"' EXIT
sleep 0.15
mkdir dist
echo "$NODE_NAME" > dist/index.html"#,
    );
    let report = f.run(
        &[
            "build",
            "--jobs",
            "4",
            "--worker-pool",
            pool.to_str().unwrap(),
            "--worker-retries",
            "0",
            "--sync-incremental",
            "--progress-file",
            log.to_str().unwrap(),
        ],
        true,
    );
    let jobs = report["artifacts"].as_array().unwrap();
    assert_eq!(jobs.len(), 4);
    assert!(jobs.iter().any(|j| j["worker"] == "first:/slot"));
    assert!(jobs.iter().any(|j| j["worker"] == "second:/slot"));
    let log = events(&log);
    assert_eq!(log.iter().filter(|e| e["event"] == "completed").count(), 4);
    assert_eq!(log.last().unwrap()["completed"], 4);
}

#[test]
fn failure_and_retry_events_do_not_change_stdout_or_clobber_logs() {
    let f = Farm::new();
    let file = f.tmp.path().join("failed.jsonl");
    let flags = [
        "build",
        "--only",
        "ui",
        "--worker",
        "bad:/slot",
        "--progress=json",
        "--progress-file",
        file.to_str().unwrap(),
    ];
    f.run(&flags, false);
    let log = events(&file);
    assert!(log.iter().any(|e| e["event"] == "retry"));
    assert!(log.iter().any(|e| e["event"] == "taskFailed"));
    assert_eq!(log.last().unwrap()["event"], "failed");
    assert_eq!(log.last().unwrap()["completed"], 0);
    f.run(&flags, false);
    assert_eq!(events(&file), log);
}
