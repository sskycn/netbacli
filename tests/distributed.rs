//! Exercise the CLI boundary with independent checkouts and temporary stores.
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tiny_http::{Method, Response, Server};

const BIN: &str = env!("CARGO_BIN_EXE_netba");

fn checkout(base: &Path, name: &str) -> PathBuf {
    let root = base.join(name);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("netba.json"), r#"{"node":{"kind":"server"}}"#).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"name":"app","version":"1.0.0"}"#,
    )
    .unwrap();
    fs::write(root.join("index.js"), "console.log(1)").unwrap();
    root
}

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.current_dir(root)
        .env_remove("NETBA_CACHE_TOKEN")
        .env_remove("NETBA_REMOTE_CACHE")
        .env_remove("NETBA_CACHE_NAMESPACE")
        .env_remove("NETBA_WORKER_BIN");
    cmd
}

fn run(cmd: &mut Command, args: &[&str], ok: bool) -> Value {
    let result = cmd.args(args).arg("--json").output().unwrap();
    assert_eq!(result.status.success(), ok, "{args:?} {result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

#[test]
fn portable_keys_restore_and_isolate_inputs_namespaces_and_profiles() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let store = base.join("share");
    let project = checkout(base, "producer");
    let consumer = checkout(base, "consumer");
    let from = |p: &Path| {
        let mut cmd = cli(p);
        cmd.env("NETBA_REMOTE_CACHE", &store)
            .env("NETBA_CACHE_NAMESPACE", "ci");
        cmd
    };
    let write = run(&mut from(&project), &["build", "--cache-required"], true);
    assert_eq!(write["artifacts"][0]["source"], "local");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(consumer.join("index.js"), fs::Permissions::from_mode(0o600)).unwrap();
    }
    let read = run(&mut from(&consumer), &["build", "--cache-read-only"], true);
    assert_eq!(read["artifacts"][0]["source"], "remote");
    assert_eq!(read["artifacts"][0]["cached"], true);
    let local = run(
        &mut cli(&consumer),
        &["build", "--incremental", "--cache-namespace", "ci"],
        true,
    );
    assert_eq!(local["artifacts"][0]["source"], "cache");
    let strict = ["release", "--reuse-build", "--no-archive"];
    let release = checkout(base, "publish");
    run(
        from(&release).env("NETBA_CACHE_NAMESPACE", "other"),
        &strict,
        false,
    );
    run(&mut from(&release), &strict, true);
    assert!(release.join("releases/v1.0.0/release.json").is_file());
    fs::write(consumer.join("index.js"), "console.log(2)").unwrap();
    run(&mut from(&consumer), &strict, false);
    let debug = run(
        &mut from(&project),
        &["build", "--debug", "--cache-read-only"],
        true,
    );
    assert_eq!(debug["artifacts"][0]["source"], "local");
    assert_eq!(fs::read_dir(store).unwrap().count(), 1);
}

#[test]
fn rejects_invalid_objects_before_commit_and_can_repair_a_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let store = base.join("objects");
    let writer = checkout(base, "writer");
    let reader = checkout(base, "reader");
    let shared = |root: &Path| {
        let mut cmd = cli(root);
        cmd.env("NETBA_REMOTE_CACHE", &store);
        cmd
    };
    run(&mut shared(&writer), &["build"], true);
    let path = fs::read_dir(&store)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let bytes = fs::read(&path).unwrap();
    let mut damaged = bytes.clone();
    *damaged.last_mut().unwrap() ^= 1;
    let mut unsafe_name = bytes.clone();
    let start = unsafe_name
        .windows(8)
        .position(|w| w == b"index.js")
        .unwrap();
    unsafe_name[start..start + 8].copy_from_slice(b"../x.txt");
    let mut huge = bytes.clone();
    huge[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
    for invalid in [unsafe_name, huge, bytes[..16].to_vec(), damaged] {
        fs::write(&path, invalid).unwrap();
        run(&mut shared(&reader), &["release", "--reuse-build"], false);
        run(&mut shared(&reader), &["build", "--cache-required"], false);
        assert!(!reader.join("releases/v1.0.0").exists());
        assert!(!reader.join("build/build.json").exists());
        assert_eq!(
            fs::read_dir(reader.join(".netba-cache/v1"))
                .unwrap()
                .count(),
            0
        );
    }
    let built = run(&mut shared(&reader), &["build"], true);
    assert_eq!(built["artifacts"][0]["source"], "local");
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn http_get_put_and_strict_release_from_another_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/objects/", server.server_addr());
    let thread = std::thread::spawn(move || {
        let next = || {
            server
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap()
        };
        let get = next();
        assert_eq!(get.method(), &Method::Get);
        let path = get.url().to_string();
        assert_eq!(path.strip_prefix("/objects/").unwrap().len(), 64);
        get.respond(Response::empty(404)).unwrap();
        let mut put = next();
        assert_eq!(put.method(), &Method::Put);
        assert_eq!(put.url(), path);
        let mut body = vec![];
        put.as_reader().read_to_end(&mut body).unwrap();
        assert!(body.starts_with(b"NETBAB01"));
        put.respond(Response::empty(201)).unwrap();
        let get = next();
        assert_eq!(get.method(), &Method::Get);
        assert_eq!(get.url(), path);
        get.respond(Response::from_data(body)).unwrap();
    });
    let first = checkout(tmp.path(), "one");
    let second = checkout(tmp.path(), "two");
    let flags = ["build", "--remote-cache", &url, "--cache-required"];
    let error = run(
        cli(&first).env("NETBA_CACHE_TOKEN", "test-only"),
        &flags,
        false,
    );
    assert!(error.to_string().contains("requires HTTPS"));
    assert!(!error.to_string().contains("test-only"));
    run(&mut cli(&first), &flags, true);
    run(
        &mut cli(&second),
        &["release", "--remote-cache", &url, "--reuse-build"],
        true,
    );
    thread.join().unwrap();
}

#[test]
fn sharding_retains_all_upstream_targets_and_check_is_offline() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for name in ["shared", "api"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("go.mod"), "module example.org/app").unwrap();
    }
    fs::write(root.join("netba.json"), r#"{"build":{"targets":["linux-amd64","linux-arm64"]},
    "projects":[{"name":"api","path":"api","dependsOn":["shared"]},{"name":"shared","path":"shared"}]}"#).unwrap();
    for (spec, target) in [("1/2", "linux-amd64"), ("2/2", "linux-arm64")] {
        let result = run(
            &mut cli(root),
            &[
                "build",
                "--only",
                "api",
                "--check",
                "--shard",
                spec,
                "--worker",
                "user@worker:/repo",
                "--worker",
                "local",
                "--remote-cache",
                "https://cache.invalid/build",
            ],
            true,
        );
        let tasks = result["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0]["worker"], "user@worker:/repo");
        assert!(tasks[1]["worker"].is_null());
        assert_eq!(tasks[1]["selected"], false);
        assert_eq!(tasks[2]["target"], target);
        assert_eq!(tasks[2]["selected"], true);
        assert_eq!(tasks[2]["worker"], "user@worker:/repo");
    }
    for bad in [
        ["--shard", "0/2"],
        ["--shard", "1/5"],
        ["--shard", "2/1"],
        ["--worker", "foo:/repo;ls"],
        ["--worker", "-x:/repo"],
        ["--worker", "host:/repo/../file"],
        ["--remote-cache", "http://example.org"],
        ["--remote-cache", "https://user:secret@host"],
        ["--remote-cache", root.to_str().unwrap()],
    ] {
        let report = run(&mut cli(root), &["build", "--check", bad[0], bad[1]], false);
        assert!(!report.to_string().contains("secret"));
    }
    run(
        &mut cli(root),
        &["release", "--check", "--shard", "1/2"],
        false,
    );
    run(
        &mut cli(root),
        &["build", "--no-cache", "--worker", "server:/root"],
        false,
    );
    assert!(!root.join(".netba-cache").exists());
    assert!(!root.join(".netba-release.lock").exists());
}

#[cfg(unix)]
#[test]
fn worker_protocol_verifies_checkout_and_fallback_is_explicit() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let worker = checkout(base, "worker");
    let client = checkout(base, "client");
    let ssh = base.join("ssh");
    fs::write(
        &ssh,
        r#"#!/bin/sh
test -z "$NETBA_CACHE_TOKEN" || exit 2
cd "$WORKER_ROOT" || exit 1
exec "$TEST_BIN" build --worker-stdio
"#,
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let mock = || {
        let mut cmd = cli(&client);
        cmd.env("TEST_BIN", BIN)
            .env("WORKER_ROOT", &worker)
            .env("PATH", base)
            .env("NETBA_CACHE_TOKEN", "test-only");
        cmd
    };
    let args = ["build", "--worker", "host:/repo", "--rebuild"];
    let report = run(&mut mock(), &args, true);
    assert_eq!(report["artifacts"][0]["source"], "worker");
    assert_eq!(report["artifacts"][0]["cached"], false);
    run(
        &mut mock(),
        &["release", "--worker", "host:/repo", "--rebuild"],
        true,
    );
    fs::write(worker.join("index.js"), "throw new Error()").unwrap();
    let failure = run(&mut mock(), &args, false);
    assert!(
        failure.to_string().contains("fingerprint mismatch"),
        "{failure}"
    );
    let report = run(
        &mut mock(),
        &[&args[..], &["--worker-fallback"]].concat(),
        true,
    );
    assert_eq!(report["artifacts"][0]["source"], "local");
}

#[test]
fn required_upload_failure_preserves_previous_outputs_and_optional_upload_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path(), "api");
    run(&mut cli(&root), &["build"], true);
    let before = fs::read(root.join("build/build.json")).unwrap();
    fs::write(root.join("index.js"), "console.log(2)").unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let thread = std::thread::spawn(move || {
        for _ in 0..2 {
            let mut req = server
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            assert_eq!(req.method(), &Method::Put);
            std::io::copy(req.as_reader(), &mut std::io::sink()).unwrap();
            req.respond(Response::empty(503)).unwrap();
        }
    });
    let args = ["build", "--remote-cache", &url, "--rebuild"];
    let error = run(
        &mut cli(&root),
        &[&args[..], &["--cache-required"]].concat(),
        false,
    );
    assert!(error.to_string().contains("503"), "{error}");
    assert_eq!(fs::read(root.join("build/build.json")).unwrap(), before);
    assert_eq!(
        fs::read_dir(root.join(".netba-cache/v1")).unwrap().count(),
        0
    );
    let result = cli(&root).args(args).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("503"));
    thread.join().unwrap();
}

#[test]
fn cache_limits_prune_lru_age_and_size_without_removing_unmanaged_files() {
    use std::time::SystemTime;
    let tmp = tempfile::tempdir().unwrap();
    let p = checkout(tmp.path(), "managed");
    let base = p.join(".netba-cache/v1");
    let snapshots = || {
        fs::read_dir(&base)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.join("index.json").is_file())
            .collect::<Vec<_>>()
    };
    let build = |value: &[u8], flags: &[&str]| {
        fs::write(p.join("index.js"), value).unwrap();
        run(
            &mut cli(&p),
            &[&["build", "--incremental"][..], flags].concat(),
            true,
        )
    };
    build(b"first", &[]);
    let first = snapshots().pop().unwrap();
    build(b"second", &[]);
    let second = snapshots().into_iter().find(|s| s != &first).unwrap();
    let unmanaged = base.join("f".repeat(64));
    fs::create_dir_all(&unmanaged).unwrap();
    fs::write(unmanaged.join("data"), "keep").unwrap();
    let old = |snapshot: &Path| {
        fs::File::options()
            .write(true)
            .open(snapshot.join("index.json"))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3 * 86400))
            .unwrap();
    };
    old(&second);
    assert_eq!(
        build(b"first", &["--cache-max-entries", "2"])["artifacts"][0]["cached"],
        true
    );
    build(b"third", &["--cache-max-entries", "2"]);
    assert!(!second.exists());
    assert!(first.exists());
    old(&first);
    build(b"third", &["--cache-max-age", "1"]);
    assert!(!first.exists());
    build(&vec![b'x'; 1024 * 1024 + 16], &["--cache-max-size", "1"]);
    assert_eq!(snapshots().len(), 1);
    build(b"small", &["--cache-max-size", "1"]);
    assert_eq!(snapshots().len(), 1);
    assert_eq!(fs::read(unmanaged.join("data")).unwrap(), b"keep");
    run(&mut cli(&p), &["release", "--reuse-build"], true);
    for flags in [
        &["--no-cache", "--cache-max-age", "1"][..],
        &["--cache-max-size", "0"],
        &["--cache-max-entries", "0"],
        &["--cache-max-age", "0"],
        &["--sync-incremental"],
        &["--schedule", "dynamic"],
    ] {
        run(
            &mut cli(&p),
            &[&["build", "--check"][..], flags].concat(),
            false,
        );
    }
}

#[test]
fn offline_preview_and_multi_member_cache_preserve_current_release_set() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["a", "b"] {
        checkout(root, name);
    }
    fs::write(root.join("netba.json"),r#"{"name":"pair","projects":[{"name":"a","path":"a","node":{"kind":"server"}},{"name":"b","path":"b","node":{"kind":"server"},"dependsOn":["a"]}]}"#).unwrap();
    run(
        &mut cli(root),
        &[
            "build",
            "--check",
            "--cache-max-entries",
            "1",
            "--progress-file",
            "unwritten",
        ],
        true,
    );
    assert!(!root.join("unwritten").exists());
    assert!(!root.join(".netba-cache").exists());
    run(
        &mut cli(root),
        &["build", "--only", "b", "--cache-max-entries", "1"],
        true,
    );
    assert_eq!(
        fs::read_dir(root.join(".netba-cache/v1")).unwrap().count(),
        2
    );
    run(
        &mut cli(root),
        &["release", "--only", "b", "--reuse-build"],
        true,
    );
}

#[test]
fn monitor_reports_output_commit_errors_after_compilation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path(), "logs");
    let result = run(&mut cli(&root), &["build"], true);
    let dir = root
        .join("build")
        .join(result["artifacts"][0]["path"].as_str().unwrap());
    fs::write(dir.join("notes.txt"), "unmanaged").unwrap();
    let log = tmp.path().join("events.jsonl");
    run(
        &mut cli(&root),
        &["build", "--progress-file", log.to_str().unwrap()],
        false,
    );
    let records = fs::read_to_string(log).unwrap();
    let events: Vec<Value> = records
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(events.last().unwrap()["event"], "failed");
    assert!(!events.iter().any(|e| e["event"] == "finished"));
    assert!(dir.join("notes.txt").is_file());
}
