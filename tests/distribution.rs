//! Real release archives and isolated registries. Never use GitHub credentials.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str], ok: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_netba"));
    if args.contains(&"--github") {
        // Restrict lookup to the test double.
        cmd.env("PATH", root).env("ASSETS", root.join("assets"));
    }
    let result = cmd
        .current_dir(root)
        .env("NETBA_HOME", root.join("home"))
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(result.status.success(), ok, "{args:?} {result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

fn build(root: &Path, version: &str, format: &str) -> Value {
    fs::write(
        root.join("netba.release.json"),
        r#"{"node":{"kind":"server"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("package.json"),
        json!({"name":"app","version":version,"main":"index.js"}).to_string(),
    )
    .unwrap();
    fs::write(
        root.join("index.js"),
        "console.log(JSON.stringify(require(process.cwd()+'/package.json').version))",
    )
    .unwrap();
    run(root, &["release", version, "--archive", format], true)
}

#[test]
fn pinned_install_update_and_rollback_check_the_saved_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let node = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    let node = std::str::from_utf8(&node.stdout).unwrap().trim();
    let v1 = build(p, "1.0.0", "zip");
    let push = ["release", "push", "1.0.0", "--registry", "store"];
    run(p, &[&push[..], &["--check"]].concat(), true);
    assert!(!p.join("store").exists());
    let info = run(p, &push, true);
    run(p, &push, false);
    let pull = [
        "release",
        "pull",
        "app",
        "1.0.0",
        "copy",
        "--registry",
        "store",
        "--sha256",
    ];
    run(p, &[&pull[..], &[&"0".repeat(64)]].concat(), false);
    assert!(!p.join("copy").exists());
    run(
        p,
        &[&pull[..], &[info["sha256"].as_str().unwrap()]].concat(),
        true,
    );
    assert_eq!(
        fs::read(p.join("copy/release.json")).unwrap(),
        fs::read(p.join("1.0.0/release.json")).unwrap()
    );
    run(
        p,
        &["install", "--release", "copy", "--node", node, "--check"],
        true,
    );
    assert!(!p.join("home").exists());
    run(
        p,
        &[
            "install",
            "app",
            "--registry",
            "store",
            "--release-version",
            "1.0.0",
            "--node",
            node,
            "--sha256",
            info["sha256"].as_str().unwrap(),
        ],
        true,
    );
    assert_eq!(run(p, &["start", "app"], true), "1.0.0");
    run(p, &["install", "copy", "--node", node], false);
    build(p, "2.0.0", "tar.gz");
    run(p, &["update", "--release", "2.0.0"], false);
    assert_eq!(run(p, &["start", "app"], true), "1.0.0");
    assert_eq!(
        run(p, &["update", "--release", "2.0.0", "--node", node], true)["previous"],
        "1.0.0"
    );
    run(p, &["rollback", "app", "1.0.0", "--check"], true);
    assert_eq!(run(p, &["start", "app"], true), "2.0.0");
    run(p, &["rollback", "app", "1.0.0"], true);
    assert_eq!(run(p, &["start", "app"], true), "1.0.0");
    fs::write(p.join("home/releases/app/2.0.0/app/index.js"), "changed").unwrap();
    run(p, &["rollback", "app", "2.0.0"], false);
    assert_eq!(
        run(p, &["info", "app"], true)["product"]["version"],
        "1.0.0"
    );
    fs::write(
        p.join("store/app/1.0.0")
            .join(v1["artifacts"][0]["file"].as_str().unwrap()),
        "modified",
    )
    .unwrap();
    run(
        p,
        &[
            "release",
            "pull",
            "app",
            "1.0.0",
            "bad",
            "--registry",
            "store",
        ],
        false,
    );
    assert!(!p.join("bad").exists());
    run(p, &["uninstall", "app"], true);
    assert!(p.join("home/releases/app/1.0.0/app/index.js").is_file());
}

#[test]
fn http_manifest_is_last_and_archives_roundtrip() {
    use tiny_http::{Method, Response, Server};
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let index = build(p, "1.0.0", "tar.gz");
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/objects", server.server_addr());
    let worker = std::thread::spawn(move || {
        let mut files = std::collections::BTreeMap::new();
        let mut paths = Vec::new();
        for _ in 0..5 {
            let mut request = server
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
                .unwrap();
            let path = request.url().to_string();
            assert!(path.starts_with("/objects/app/1.0.0/"));
            let data = if request.method() == &Method::Put {
                assert!(
                    request
                        .headers()
                        .iter()
                        .any(|h| h.field.equiv("If-None-Match") && h.value.as_str() == "*")
                );
                let mut bytes = vec![];
                request.as_reader().read_to_end(&mut bytes).unwrap();
                files.insert(path.clone(), bytes);
                vec![]
            } else {
                files[&path].clone()
            };
            paths.push(path);
            request.respond(Response::from_data(data)).unwrap();
        }
        paths
    });
    run(p, &["release", "push", "1.0.0", "--registry", &url], true);
    run(
        p,
        &[
            "release",
            "pull",
            "app",
            "1.0.0",
            "copy",
            "--registry",
            &url,
        ],
        true,
    );
    let paths = worker.join().unwrap();
    assert_eq!(paths[2], "/objects/app/1.0.0/release.json");
    assert_eq!(paths[3], paths[2]);
    let file = index["artifacts"][0]["file"].as_str().unwrap();
    assert_eq!(
        fs::read(p.join("copy").join(file)).unwrap(),
        fs::read(p.join("1.0.0").join(file)).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn github_workspace_flattens_assets_and_restores_member_paths() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let service = p.join("member");
    fs::create_dir(&service).unwrap();
    build(&service, "1.0.0", "zip");
    fs::write(p.join("netba.release.json"),r#"{"name":"suite","projects":[{"name":"member","path":"member","node":{"kind":"server"}}]}"#).unwrap();
    let report = run(p, &["release", "out", "--release-version", "1.0.0"], true);
    fs::create_dir(p.join("assets")).unwrap();
    let gh = p.join("gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
set -eu
test "$1" = release
test "$3" = v1.0.0
test "$4" = --repo && test "$5" = example/suite
case "$2" in
create)
    echo "$@" > "$ASSETS/log"
    for arg in "$@"; do
        if [ -f "$arg" ]; then /bin/cp "$arg" "$ASSETS/"; fi
    done ;;
download)
    test "$6" = --pattern
    test "$8" = --output && test "$9" = -
    /bin/cat "$ASSETS/$7" ;;
*) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(gh, fs::Permissions::from_mode(0o755)).unwrap();
    run(
        p,
        &[
            "release",
            "push",
            "out",
            "--github",
            "example/suite",
            "--draft",
        ],
        true,
    );
    let log = fs::read_to_string(p.join("assets/log")).unwrap();
    assert!(log.contains("--verify-tag --draft"));
    run(
        p,
        &[
            "release",
            "pull",
            "suite",
            "1.0.0",
            "copy",
            "--github",
            "example/suite",
        ],
        true,
    );
    let file = report["artifacts"][0]["file"].as_str().unwrap();
    assert!(file.starts_with("member/"));
    assert_eq!(
        fs::read(p.join("copy").join(file)).unwrap(),
        fs::read(p.join("out").join(file)).unwrap()
    );
    run(p, &["install", "--release", "copy", "--check"], false);
}

#[test]
fn rejects_invalid_stores_and_manifests_before_transfer() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let mut index = build(p, "1.0.0", "zip");
    for url in [
        "http://example.org",
        "https://user:pass@example.org",
        "https://example.org/?token=bad",
    ] {
        run(
            p,
            &["release", "push", "1.0.0", "--registry", url, "--check"],
            false,
        );
    }
    index["artifacts"][0]["file"] = json!("../outside.zip");
    fs::write(p.join("1.0.0/release.json"), index.to_string()).unwrap();
    run(
        p,
        &["release", "push", "1.0.0", "--registry", "store"],
        false,
    );
    assert!(!p.join("store").exists());
}

#[cfg(unix)]
fn linux_fixture(p: &Path, version: &str) -> std::path::PathBuf {
    let mut index = build(p, version, "zip");
    // Stand in for an archive built on a Linux Node worker.
    let item = &mut index["artifacts"][0];
    let original = p.join(version).join(item["file"].as_str().unwrap());
    let path = p
        .join(version)
        .join(format!("app-{version}-linux-amd64.zip"));
    if original != path {
        fs::rename(original, &path).unwrap();
    }
    item["target"] = json!("linux-amd64");
    item["file"] = json!(path.file_name().unwrap().to_str().unwrap());
    fs::write(p.join(version).join("release.json"), index.to_string()).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn ssh_receives_only_verified_files_and_matching_release_id() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let path = linux_fixture(p, "1.0.0");
    let ssh = p.join("ssh");
    fs::write(
        &ssh,
        r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > ssh.log
for last in "$@"; do :; done
case "$last" in
  *" application")
    mkdir sent
    tar -xf - -C sent ;;
  *" rollback") echo previous ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let call = |args: &[&str], ok| {
        let result = Command::new(env!("CARGO_BIN_EXE_netba"))
            .args(args)
            .arg("--json")
            .current_dir(p)
            .env("PATH", format!("{}:/bin:/usr/bin", p.display()))
            .output()
            .unwrap();
        assert_eq!(result.status.success(), ok, "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let deploy = ["deploy", "test:/srv/app", "--release", "1.0.0"];
    let check = call(&[&deploy[..], &["--check"]].concat(), true);
    let policy = [
        "--service=api.service",
        "--restart-timeout=8",
        "--health-url=http://[::1]:8080/ready",
        "--health-interval=2",
    ];
    let planned = call(&[&deploy[..], &policy, &["--check"]].concat(), true);
    assert_eq!(planned["release"], check["release"]);
    assert_eq!(planned["activation"]["service"], "api.service");
    assert_eq!(planned["activation"]["healthInterval"], 2);
    assert_eq!(planned["activation"]["restartTimeout"], 8);
    for bad in [
        &["--service=api;exit"][..],
        &["--service=-foo"],
        &["--service=*.service"],
        &["--service=api@"],
        &["--health-url=https://example.com"],
        &["--health-url=http://name:pass@localhost"],
        &["--health-url=http://localhost/?token=test"],
        &["--health-url=file:///tmp"],
        &["--health-interval=0"],
        &["--health-timeout=1"],
        &["--restart-timeout=1"],
        &["--service-scope=user"],
        &["--service=api", "--service-scope=other"],
        &["--service=api", "--service=api"],
    ] {
        let error = call(&[&deploy[..], bad].concat(), false);
        assert_eq!(error["error"]["code"], "NB5002", "{bad:?}");
    }
    assert!(!p.join("ssh.log").exists());
    let result = call(&deploy, true);
    let id = result["release"].as_str().unwrap();
    assert_eq!(check["release"], id);
    assert!(
        fs::read_to_string(p.join("ssh.log"))
            .unwrap()
            .contains(&format!("/srv/app {id} application"))
    );
    assert_eq!(
        id,
        netba_release::bundle::digest(&fs::read(p.join("sent/sums")).unwrap())
    );
    assert!(p.join("sent/app/index.js").is_file());
    assert!(!p.join("sent/app/release.json").exists());
    assert_eq!(
        call(&["rollback", "test:/srv/app", id], true)["previous"],
        "previous"
    );
    let before = fs::read(p.join("ssh.log")).unwrap();
    assert!(String::from_utf8_lossy(&before).contains(&format!("{id} rollback")));
    fs::write(path, "broken").unwrap();
    call(&deploy, false);
    assert_eq!(fs::read(p.join("ssh.log")).unwrap(), before);
}

#[cfg(unix)]
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "requires Linux deployment tools")]
fn real_http_readiness_holds_lock_and_rechecks_after_rollback() {
    use std::{os::unix::fs::PermissionsExt, process::Stdio, time::Duration};
    use tiny_http::{Response, Server};
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().canonicalize().unwrap();
    let root = p.join("service");
    fs::create_dir(&root).unwrap();
    for version in ["1.0.0", "2.0.0"] {
        linux_fixture(&p, version);
    }
    // Execute the exact SSH command in this temporary directory.
    let ssh = p.join("ssh");
    fs::write(
        &ssh,
        r#"#!/bin/sh
set -eu
for cmd in "$@"; do :; done
exec /bin/sh -c "$cmd"
"#,
    )
    .unwrap();
    fs::set_permissions(ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let destination = format!("test.invalid:{}", root.display());
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/ready", server.server_addr());
    let command = |verb: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_netba"));
        cmd.current_dir(&p)
            .env(
                "PATH",
                format!("{}:{}", p.display(), std::env::var("PATH").unwrap()),
            )
            .args([verb, &destination, "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    };
    let start = |version: &str, timeout: &str, interval: &str| {
        command("deploy")
            .args([
                "--release",
                version,
                "--health-url",
                &url,
                "--health-timeout",
                timeout,
                "--health-interval",
                interval,
            ])
            .spawn()
            .unwrap()
    };
    let request = || {
        let request = server
            .recv_timeout(Duration::from_secs(12))
            .unwrap()
            .expect("missing health probe");
        assert_eq!(request.url(), "/ready");
        request
    };
    let first = start("1.0.0", "5", "1");
    request().respond(Response::empty(503)).unwrap();
    request().respond(Response::empty(204)).unwrap();
    let result = first.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let id = report["release"].as_str().unwrap();
    let current = || fs::read_link(root.join("current")).unwrap();
    let old = current();
    let second = start("2.0.0", "2", "3");
    let probe = request();
    assert_ne!(current(), old);
    let concurrent = command("rollback").arg(id).output().unwrap();
    assert!(!concurrent.status.success());
    assert!(String::from_utf8_lossy(&concurrent.stderr).contains("Another deployment is active"));
    probe.respond(Response::empty(302)).unwrap();
    // The retry delay exceeds this probe window. The next request must
    // belong to the restored release, which has its own readiness deadline.
    let recovery = request();
    assert_eq!(current(), old);
    recovery.respond(Response::empty(200)).unwrap();
    let failure = second.wait_with_output().unwrap();
    assert!(!failure.status.success());
    let error: Value = serde_json::from_slice(&failure.stdout).unwrap();
    assert_eq!(error["error"]["code"], "NB8003");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&format!("Automatic rollback succeeded: {id}"))
    );
    assert_eq!(current(), old);
}

#[cfg(unix)]
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "requires Linux deployment tools")]
fn cluster_restores_each_predecessor_even_after_a_lost_ssh_reply() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().canonicalize().unwrap();
    for version in ["1.0.0", "2.0.0", "3.0.0"] {
        linux_fixture(&p, version);
    }
    let mut fleet = String::new();
    for host in ["a", "b", "c", "d"] {
        let root = p.join(host);
        fs::create_dir(&root).unwrap();
        fleet.push_str(&format!("{host}:{}\n", root.display()));
    }
    fs::write(p.join("fleet"), &fleet).unwrap();
    let script = |name: &str, body: &str| {
        let path = p.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    // Acknowledge neither success nor failure after c actually switched.
    script(
        "ssh",
        r#"
while [ "$#" -gt 2 ]; do shift; done
case "$1:${2##* }" in
  c:application:*) if [ -f lose ]; then /bin/sh -c "$2" >/dev/null; exit 255; fi;;
esac
exec /bin/sh -c "$2"
"#,
    );
    script(
        "tar",
        r#"
for arg in "$@"; do
  if [ "$arg" = -cf ]; then echo pack >> "$LOG"; fi
done
exec /usr/bin/tar "$@"
"#,
    );
    let call = |args: &[&str], ok| {
        let result = Command::new(env!("CARGO_BIN_EXE_netba"))
            .current_dir(&p)
            .env(
                "PATH",
                format!("{}:{}", p.display(), std::env::var("PATH").unwrap()),
            )
            .env("LOG", p.join("packing"))
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(result.status.success(), ok, "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let mut targets = fleet.lines();
    let first = call(
        &["deploy", targets.next().unwrap(), "--release", "1.0.0"],
        true,
    );
    let second = call(
        &["deploy", targets.next().unwrap(), "--release", "2.0.0"],
        true,
    );
    fs::write(p.join("packing"), "").unwrap();
    fs::write(p.join("lose"), "").unwrap();
    let args = [
        "deploy",
        "--release",
        "3.0.0",
        "--hosts",
        "fleet",
        "--canary=25%",
        "--batch-size=2",
    ];
    let result = call(&args, false);
    assert_eq!(fs::read_to_string(p.join("packing")).unwrap(), "pack\n");
    let nodes = &result["nodes"];
    assert_eq!(nodes[0]["previous"], first["release"]);
    assert_eq!(nodes[1]["previous"], second["release"]);
    assert_eq!(nodes[2]["status"], "failed");
    assert_eq!(nodes[2]["rollback"], "restored");
    assert_eq!(nodes[3]["status"], "skipped");
    assert!(!p.join("c/current").is_symlink());
    assert!(!p.join("d/.netba-releases").exists());
    let version = |host: &str| {
        serde_json::from_slice::<Value>(
            &fs::read(p.join(host).join("current/package.json")).unwrap(),
        )
        .unwrap()["version"]
            .clone()
    };
    assert_eq!(version("a"), "1.0.0");
    assert_eq!(version("b"), "2.0.0");
    fs::remove_file(p.join("lose")).unwrap();
    assert_eq!(call(&args, true)["activated"], true);
    for host in ["a", "b", "c", "d"] {
        assert_eq!(version(host), "3.0.0");
    }
    // The requested rollback revision was never installed on b.
    let failure = call(
        &[
            "rollback",
            "--hosts",
            "fleet",
            first["release"].as_str().unwrap(),
        ],
        false,
    );
    assert_eq!(failure["nodes"][0]["rollback"], "restored");
    assert_eq!(failure["nodes"][1]["rollback"], "notRequired");
    assert_eq!(version("a"), "3.0.0");
}
