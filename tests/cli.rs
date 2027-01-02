//! Exercise the executable as an offline consumer, with no tools on PATH.
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    process::{Command, Output},
    sync::OnceLock,
};
use tempfile::TempDir;

struct Kit {
    root: TempDir,
}

impl Kit {
    fn new() -> Self {
        static ASSETS: OnceLock<BTreeMap<String, Vec<u8>>> = OnceLock::new();
        // Keep each install beside the Cargo executable so hard links stay
        // on one filesystem. No test opens an executable for writing while
        // another thread forks, which can cause ETXTBSY on Linux.
        let binary = std::path::Path::new(env!("CARGO_BIN_EXE_netba"));
        let root = tempfile::tempdir_in(binary.parent().unwrap()).unwrap();
        for (name, bytes) in ASSETS.get_or_init(|| netbaui_compiler::runtime_assets().unwrap()) {
            let file = root.path().join("ui").join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        fs::hard_link(binary, root.path().join(exe("netba"))).unwrap();
        fs::create_dir(root.path().join("project")).unwrap();
        Self { root }
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.root.path().join("project").join(name)
    }

    fn command(&self, name: &str) -> Command {
        let mut command = Command::new(self.root.path().join(exe(name)));
        command
            .env("PATH", "")
            .env_remove("NETBA_STUDIO_BIN")
            .env("NETBA_HOME", self.file(".test-products"))
            .env("NETBAUI_RS", "unused")
            .current_dir(self.file(""));
        command
    }

    fn invoke(&self, name: &str, args: &[&str], expected: i32) -> Output {
        let output = self.command(name).args(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{name} {args:?}: {output:?}"
        );
        output
    }

    fn run(&self, args: &[&str]) -> String {
        String::from_utf8(self.invoke("netba", args, 0).stdout).unwrap()
    }

    fn json(&self, args: &[&str], expected: i32) -> Value {
        let output = self.invoke("netba", args, expected);
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{args:?}: {output:?}"))
    }
}

fn finish_with_timeout(mut child: std::process::Child) -> Output {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("command stalled while waiting for a lock");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn cached_builds_share_reads_but_concurrent_misses_serialize() {
    use std::{process::Stdio, thread, time::Duration};
    let kit = Kit::new();
    kit.run(&["init"]);
    kit.run(&["build"]);
    let reader = fs::File::open(kit.file(".dist.netbaui-state.lock")).unwrap();
    reader.lock_shared().unwrap();
    let build = || {
        kit.command("netba")
            .args(["build", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let finish = |child| {
        let result = finish_with_timeout(child);
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["rebuilt"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(finish(build()), 0);
    let before = fs::read(kit.file("dist/index.html")).unwrap();
    fs::write(kit.file("src/pages/index.html"), "<p>Changed</p>").unwrap();
    let mut a = build();
    let mut b = build();
    thread::sleep(Duration::from_millis(200));
    assert!(a.try_wait().unwrap().is_none() && b.try_wait().unwrap().is_none());
    assert_eq!(fs::read(kit.file("dist/index.html")).unwrap(), before);
    reader.unlock().unwrap();
    assert_eq!(finish(a) + finish(b), 1);
    kit.run(&["check", "--deep"]);
}

#[test]
fn stale_output_lock_waiters_leave_the_previous_build_intact() {
    use std::{process::Stdio, thread, time::Duration};
    let kit = Kit::new();
    kit.run(&["init"]);
    let config = kit.file("netbaui.config.json");
    let original = fs::read(&config).unwrap();
    kit.run(&["build"]);
    let path = kit.file(".dist.netbaui-state.lock");
    let index = kit.file("dist/index.html");
    let before = fs::read(&index).unwrap();
    for action in ["clean", "build", "check", "verify", "replace"] {
        if action == "replace" && !cfg!(unix) {
            continue; // Windows denies replacement while a lock handle is open.
        }
        let lock = fs::File::options().write(true).open(&path).unwrap();
        lock.lock().unwrap();
        let mut command = kit.command("netba");
        match action {
            "replace" => command.arg("clean"),
            "verify" => command.args(["check", "--deep"]),
            _ => command.arg(action),
        };
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none());
        if action == "replace" {
            fs::rename(&path, kit.file("retired.lock")).unwrap();
            fs::File::create_new(&path).unwrap();
        } else {
            fs::write(&config, r#"{"outDir":"other"}"#).unwrap();
        }
        lock.unlock().unwrap();
        let result = finish_with_timeout(child);
        assert_eq!(result.status.code(), Some(1), "{action}: {result:?}");
        assert_eq!(fs::read(&index).unwrap(), before);
        assert!(!kit.file("other").exists());
        fs::write(&config, &original).unwrap();
    }
}

#[test]
fn aliased_publication_locks_fail_without_deadlocking() {
    use std::process::Stdio;
    let kit = Kit::new();
    kit.run(&["init"]);
    kit.run(&["publish"]);
    let output = kit.file(".dist.netbaui-state.lock");
    fs::remove_file(&output).unwrap();
    fs::hard_link(kit.file(".netbaui/drafts/write.lock"), &output).unwrap();
    let child = kit
        .command("netba")
        .arg("publish")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let result = finish_with_timeout(child);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(kit.file("dist/index.html").is_file());
}

#[test]
fn clean_does_not_create_missing_build_directories() {
    let kit = Kit::new();
    kit.run(&["init"]);
    fs::write(
        kit.file("netbaui.config.json"),
        r#"{"outDir":"never/built"}"#,
    )
    .unwrap();
    kit.run(&["clean"]);
    assert!(!kit.file("never").exists());
}

#[test]
fn builds_and_cleanup_serialize_on_the_output_directory() {
    use std::{process::Stdio, thread, time::Duration};
    let kit = Kit::new();
    kit.run(&["init"]);
    let path = kit.file(".dist.netbaui-state.lock");
    kit.run(&["check"]);
    kit.run(&["clean", "--check"]);
    assert!(!path.exists());
    kit.run(&["build"]);
    let lock = fs::File::options().write(true).open(path).unwrap();
    for action in ["build", "clean"] {
        lock.lock().unwrap();
        let mut child = kit
            .command("netba")
            .arg(action)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(150));
        assert!(child.try_wait().unwrap().is_none());
        assert!(kit.file("dist/index.html").exists());
        lock.unlock().unwrap();
        let result = finish_with_timeout(child);
        assert!(result.status.success(), "{result:?}");
    }
    assert!(!kit.file("dist/index.html").exists());
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn a_slow_descriptor_pipe_does_not_block_registry_readers() {
    use rustix::fs::{CWD, Mode, OFlags, mkfifoat, openat};
    use std::{
        io::Write,
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };
    let kit = Kit::new();
    let path = kit.file("descriptor");
    mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
    let products = kit.file(".test-products/products");
    fs::create_dir_all(&products).unwrap();
    let lock = fs::File::create_new(products.join(".lock")).unwrap();
    let mut child = kit
        .command("netba")
        .args(["install", "descriptor"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Opening the writer succeeds only after the installer has opened its reader.
    let start = Instant::now();
    let mut pipe = loop {
        match openat(CWD, &path, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()) {
            Ok(fd) => break fs::File::from(fd),
            Err(rustix::io::Errno::NXIO)
                if start.elapsed() < Duration::from_secs(5)
                    && child.try_wait().unwrap().is_none() =>
            {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("installer did not open the descriptor: {e}");
            }
        }
    };
    let available = lock.try_lock();
    if available.is_ok() {
        lock.unlock().unwrap();
    }
    let descriptor = serde_json::json!({"schema":1,"name":"db","version":"1.0",
        "executable":kit.root.path().join(exe("netba"))});
    pipe.write_all(descriptor.to_string().as_bytes()).unwrap();
    drop(pipe);
    let result = finish_with_timeout(child);
    assert!(result.status.success(), "{result:?}");
    available.unwrap();
}

#[test]
fn registry_readers_and_writers_wait_for_the_same_lock_before_checking_state() {
    use std::{process::Stdio, thread, time::Duration};
    let kit = Kit::new();
    let registry = kit.file(".test-products/products");
    fs::create_dir_all(&registry).unwrap();
    let lock = fs::File::create_new(registry.join(".lock")).unwrap();
    let descriptor = serde_json::json!({"schema":1,"name":"db","version":"1.0",
        "executable":kit.root.path().join(exe("netba"))});
    fs::write(kit.file("db.json"), descriptor.to_string()).unwrap();
    for (action, arg) in [
        ("install", "db.json"),
        ("info", "db"),
        ("update", "db.json"),
        ("uninstall", "db"),
    ] {
        lock.lock().unwrap();
        let mut child = kit
            .command("netba")
            .args([action, arg, "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(150));
        if child.try_wait().unwrap().is_some() {
            panic!(
                "{action} exited while locked: {:?}",
                finish_with_timeout(child)
            );
        }
        // Both the input descriptor and the registry can change while waiting.
        if action == "install" {
            let mut newer = descriptor.clone();
            newer["version"] = "2.0".into();
            fs::write(kit.file("db.json"), newer.to_string()).unwrap();
        }
        if action == "update" {
            fs::remove_file(registry.join("db.json")).unwrap();
        }
        lock.unlock().unwrap();
        let output = finish_with_timeout(child);
        assert_eq!(output.status.success(), action != "update", "{output:?}");
        if matches!(action, "install" | "info") {
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout).unwrap()["product"]["version"],
                "2.0"
            );
        }
        if action == "update" {
            assert!(!registry.join("db.json").exists());
            kit.run(&["install", "db.json"]);
        }
    }
    assert!(!registry.join("db.json").exists());
    assert!(registry.join(".lock").is_file());
}

#[test]
fn release_and_deploy_options_share_project_argument_rules() {
    let kit = Kit::new();
    kit.run(&["init"]);
    kit.run(&[
        "--config",
        "netbaui.config.json",
        "package",
        "--base=",
        "--",
        "-site",
    ]);
    let plan = kit.json(
        &[
            "--connect-timeout",
            "2",
            "deploy",
            "web:/site",
            "--out-dir=-site",
            "--health-url=http://localhost:8080/ready",
            "--health-timeout=2",
            "--timeout=5",
            "--check",
            "--json",
        ],
        0,
    );
    assert_eq!(plan["activated"], false);
    assert_eq!(plan["activation"]["autoRollback"], true);
    assert_eq!(plan["activation"]["healthTimeout"], 2);
    let cluster = kit.json(
        &[
            "ui",
            "deploy",
            "a:/site",
            "b:/site",
            "--out-dir=-site",
            "--canary=1",
            "--check",
            "--json",
        ],
        0,
    );
    assert_eq!(cluster["release"], plan["release"]);
    assert_eq!(cluster["nodes"][0]["canary"], true);
    assert_eq!(cluster["nodes"][1]["batch"], 2);
    let rollback = kit.json(
        &[
            "rollback",
            "web:/site",
            &"a".repeat(64),
            "--service",
            "api@prod",
            "--service-scope=user",
            "--check",
            "--json",
        ],
        0,
    );
    assert_eq!(rollback["activation"]["service"], "api@prod.service");
    assert_eq!(rollback["activation"]["serviceScope"], "user");
    assert_eq!(rollback["activated"], false);
    for flags in [
        &["deploy", "web:/site", "--timeout=0"][..],
        &["deploy", "web:/site", "--connect-timeout", "-1"],
        &["deploy", "web:/site", "--timeout", "1", "--timeout=2"],
        &["serve", "--timeout=10"],
        &["package", "abc", "--ssr", "a", "--ssr=b"],
        &["compile", "a", "-o", "b", "--output=c"],
    ] {
        assert_eq!(
            kit.json(&[flags, &["--json"]].concat(), 1)["error"]["code"],
            "NB5002"
        );
    }
}

#[cfg(unix)]
#[test]
fn ssh_connect_and_overall_timeouts_apply_to_deploy_and_rollback() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let kit = Kit::new();
    kit.run(&["init"]);
    kit.run(&["build", "--manifest"]);
    let script = |name: &str, body: &str| {
        let path = kit.file(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let run = |args: &[&str]| {
        kit.command("netba")
            .args(args)
            .env("PATH", format!("{}:/bin:/usr/bin", kit.file("").display()))
            .output()
            .unwrap()
    };
    let id = "a".repeat(64);
    script(
        "ssh",
        r#"printf '%s\n' "$@" > ssh.args
echo previous"#,
    );
    let result = run(&["rollback", "web:/site", &id, "--json"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["previous"],
        "previous"
    );
    let flags = fs::read_to_string(kit.file("ssh.args")).unwrap();
    assert!(flags.lines().any(|s| s == "-oConnectTimeout=15"));
    fs::remove_file(kit.file("ssh.args")).unwrap();
    script(
        "ssh",
        r#"printf '%s\n' "$@" > ssh.args
exec sleep 10"#,
    );
    for args in [
        &["deploy", "web:/site"][..],
        &["rollback", "web:/site", &id],
    ] {
        let start = Instant::now();
        let output = run(&[args, &["--connect-timeout=1", "--timeout", "1", "--json"]].concat());
        assert_eq!(output.status.code(), Some(1));
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["error"]["code"], "NB8003", "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(6));
        let flags = fs::read_to_string(kit.file("ssh.args")).unwrap();
        assert!(flags.lines().any(|s| s == "-oConnectTimeout=1"));
        fs::remove_file(kit.file("ssh.args")).unwrap();
    }
    script("tar", "exec sleep 10");
    let start = Instant::now();
    let output = run(&["deploy", "web:/site", "--timeout=1", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("timed out"));
    assert!(start.elapsed() < Duration::from_secs(6));
    assert!(!kit.file("ssh.args").exists());
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

#[test]
fn project_lifecycle_and_release() {
    let kit = Kit::new();
    kit.run(&["ui", "init", "--template", "minimal"]);
    let analysis = kit.json(&["ui", "analyze", "--json"], 0);
    assert_eq!(analysis["transfer"][0]["html"], "index.html");
    assert!(!kit.file("dist").exists());
    let built = kit.json(&["ui", "build", "--manifest", "--analyze", "--json"], 0);
    assert!(built["analysis"]["stagesMs"].is_object());
    assert_eq!(built["manifest"], analysis["manifest"]);
    kit.run(&["studio", "check", "--deep"]);
    kit.run(&["test"]);
    kit.run(&[
        "ui",
        "compile",
        "src/pages/index.html",
        "-o",
        "single/a.html",
    ]);
    assert!(kit.file("single/a.html").exists());
    kit.run(&["ui", "release", "site"]);
    assert_eq!(
        kit.json(&["ui", "release", "site", "--json"], 1)["error"]["code"],
        "NB5001"
    );
    for cmd in ["serve", "preview"] {
        assert_eq!(
            kit.json(&["ui", cmd, "--out-dir", "site", "--check", "--json"], 0)["verified"],
            true
        );
    }
    let plan = kit.json(
        &[
            "ui",
            "deploy",
            "example:/srv/www",
            "--out-dir",
            "site",
            "--check",
            "--json",
        ],
        0,
    );
    assert_eq!(plan["activated"], false);
    assert_eq!(plan["release"].as_str().unwrap().len(), 64);
    fs::write(kit.file("site/index.html"), "external edit").unwrap();
    assert_eq!(
        kit.json(
            &["ui", "serve", "--out-dir", "site", "--check", "--json"],
            1
        )["error"]["code"],
        "NB8003"
    );
}

#[test]
fn openapi_review_round_trip() {
    let kit = Kit::new();
    kit.run(&["studio", "init", "--template", "shell"]);
    fs::write(kit.file("teams.json"), include_str!("fixtures/teams.json")).unwrap();
    let check = ["ui", "openapi", "teams.json", "--check", "--json"];
    let changes = kit.json(&check, 2);
    assert_eq!(changes["status"], "pending");
    let page = kit.file("src/pages/teams");
    assert!(!page.exists());
    let write = |hash: &str, status| {
        kit.json(
            &[
                "studio",
                "openapi",
                "teams.json",
                "--write",
                "--expect",
                hash,
                "--json",
            ],
            status,
        )
    };
    assert_eq!(write("stale", 1)["status"], "blocked");
    assert!(!page.exists());
    assert_eq!(
        write(changes["planHash"].as_str().unwrap(), 0)["status"],
        "written"
    );
    assert!(page.is_dir());
    assert_eq!(kit.json(&check, 0)["status"], "clean");
    assert_eq!(
        kit.json(&["upgrade", "--check", "--json"], 0)["status"],
        "clean"
    );
    assert_eq!(
        kit.json(&["studio", "publish", "--json"], 0)["verified"],
        true
    );
}

#[test]
fn invalid_input_cannot_write_a_project() {
    let kit = Kit::new();
    for args in &[
        &["ui", "build", "--strict", "--no-strict", "--json"][..],
        &["studio", "upgrade", "--write", "--json"],
        &["studio", "build", "--base=", "--json"],
        &["ui", "release", "bad", "--no-manifest", "--json"],
        &["ui", "serve", "--check", "--port", "0", "--json"],
        &["ui", "build", "--analyze", "--analyze", "--json"],
        &["ui", "compile", "a", "-o", "b", "--output=c", "--json"],
        &["studio", "content", "--write", "--write", "--json"],
    ] {
        assert_eq!(kit.json(args, 1)["error"]["code"], "NB5002");
    }
    assert!(
        kit.invoke("netba", &["ui", "serve", "--", "--json"], 1)
            .stdout
            .is_empty()
    );
    let blocked = kit.json(&["ui", "openapi", "--bad", "--json"], 1);
    assert_eq!(blocked["diagnostics"][0]["code"], "NB8002");
    fs::write(kit.root.path().join("ui/dist/netbaui.css"), "changed").unwrap();
    kit.invoke("netba", &["ui", "init", "app"], 1);
    kit.invoke("netba", &["ui", "release", "bad"], 1);
    assert_eq!(fs::read_dir(kit.file("")).unwrap().count(), 0);
}

#[test]
fn prefixes_aliases_and_project_flags() {
    let kit = Kit::new();
    assert!(kit.run(&["--help"]).contains("netba studio"));
    assert!(kit.run(&["help", "ui"]).contains("deploy"));
    assert!(
        kit.run(&["ui", "openapi", "--help"])
            .starts_with("netba ui openapi")
    );
    assert!(kit.run(&["ui", "preview", "--help"]).contains("--ssr"));
    for (name, group) in [("netbastudio", "studio"), ("netbaui-rs", "ui")] {
        fs::hard_link(
            kit.root.path().join(exe("netba")),
            kit.root.path().join(exe(name)),
        )
        .unwrap();
        let version = kit.invoke(name, &["--version"], 0);
        assert_eq!(version.stdout, kit.run(&[group, "--version"]).as_bytes());
    }
    kit.invoke("netbastudio", &["init"], 0);
    kit.run(&[
        "ui",
        "--config",
        "netbaui.config.json",
        "build",
        "--base=",
        "--manifest",
    ]);
    kit.run(&["ui", "--ui-root", "../ui", "analyze", "--base", ""]);
    kit.invoke("netbaui-rs", &["serve", "--check"], 0);
    kit.invoke("netba", &["ui", "build", "--base=", "--base=/"], 1);
    assert!(kit.run(&["__node_api"]).starts_with("1@"));
    kit.invoke("netba", &["__bridge", "old"], 1);
}

#[test]
fn headless_build_rejects_interactive_sessions() {
    let kit = Kit::new();
    for args in [&["studio", "dev"][..], &["studio", "projects", "."]] {
        let output = kit.invoke("netba", args, 1);
        assert!(String::from_utf8_lossy(&output.stderr).contains("NB5002"));
    }
}

fn company() -> Kit {
    use sha2::{Digest, Sha256};
    let kit = Kit::new();
    kit.run(&["ui", "init"]);
    for dir in ["src/layouts", "src/content"] {
        fs::create_dir_all(kit.file(dir)).unwrap();
    }
    let routes = r#"{"routes":[{"path":"/index.html","file":"index.html","mode":"static"}]}"#;
    let digest: String = Sha256::digest(routes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let app = serde_json::json!({
        "template":"company", "title":"Test", "description":"Test", "origin":"https://example.test",
        "pageSize":5, "entry":"index.html", "collection":[], "generated":{"application.routes.json":digest}
    });
    for (file, text) in [
        ("src/application.json", app.to_string().as_str()),
        ("src/application.routes.json", routes),
        ("src/layouts/site.html", "<header>News</header>"),
        ("src/layouts/footer.html", "<footer>Footer</footer>"),
        ("src/pages/site.css", "p{color:blue}"),
    ] {
        fs::write(kit.file(file), text).unwrap();
    }
    kit
}

#[test]
fn inventory_publish_keeps_route_ownership_after_formatting() {
    let kit = company();
    let config = kit.file("src/application.json");
    let mut app: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    app["template"] = "inventory".into();
    fs::write(&config, app.to_string()).unwrap();
    kit.run(&["publish"]);
    let before = fs::read(&config).unwrap();
    assert_eq!(
        kit.json(&["publish", "--json"], 0)["changes"],
        serde_json::json!([])
    );
    assert_eq!(fs::read(config).unwrap(), before);
}

#[test]
fn nbhtml_route_in_directory_containing_html_extension() {
    let kit = company();
    fs::rename(kit.file("src/pages"), kit.file("src/views.html")).unwrap();
    fs::rename(
        kit.file("src/views.html/index.html"),
        kit.file("src/views.html/index.nbhtml"),
    )
    .unwrap();
    fs::write(
        kit.file("netbaui.config.json"),
        r#"{"pages":"views.html","manifest":true,"base":"/"}"#,
    )
    .unwrap();
    kit.run(&["publish"]);
    assert!(kit.file("dist/index.html").is_file());
}

#[test]
fn content_review_protects_user_edits() {
    let kit = company();
    let news = kit.file("src/pages/news.html");
    assert_eq!(
        kit.json(&["studio", "content", "--json"], 0)["write"],
        false
    );
    assert!(!news.exists());
    kit.run(&["ui", "content", "--write"]);
    assert!(news.exists());
    assert_eq!(kit.json(&["publish", "--json"], 0)["verified"], true);
    fs::write(&news, "my changes").unwrap();
    kit.invoke("netba", &["ui", "content", "--write"], 1);
    assert_eq!(fs::read_to_string(news).unwrap(), "my changes");
}

#[test]
fn aliases_flags_and_managed_cleanup_protect_user_edits() {
    let kit = Kit::new();
    assert_eq!(
        kit.json(&["--json", "version"], 0)["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(kit.json(&["doctor", "--json"], 0)["project"], false);
    assert_eq!(kit.json(&["new", "--json"], 0)["template"], "minimal");
    assert_eq!(kit.json(&["doctor", "--json"], 0)["project"], true);
    assert!(
        kit.run(&["generate", "openapi", "--help"])
            .contains("openapi")
    );
    assert!(kit.run(&["run", "--help"]).contains("--reload"));
    assert!(kit.run(&["--quiet", "build", "--manifest"]).is_empty());
    let verbose = kit.invoke("netba", &["--verbose", "build", "--manifest", "--json"], 0);
    assert!(!verbose.stderr.is_empty());
    assert!(
        serde_json::from_slice::<Value>(&verbose.stdout).unwrap()["rebuilt"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    kit.json(&["package", "release", "--json"], 0);
    let index = kit.file("dist/index.html");
    let before = fs::read(&index).unwrap();
    let extra = kit.file("dist/notes.txt");
    fs::write(&extra, "owned by user").unwrap();
    let plan = kit.json(&["clean", "--check", "--json"], 0);
    assert!(
        plan["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "index.html")
    );
    assert_eq!(fs::read(&index).unwrap(), before);
    fs::write(&index, "edited").unwrap();
    kit.json(&["clean", "--json"], 1);
    assert_eq!(fs::read_to_string(&index).unwrap(), "edited");
    fs::write(&index, &before).unwrap();
    let cleaned = kit.json(&["clean", "--json"], 0);
    assert_eq!(cleaned["files"], plan["files"]);
    assert!(!index.exists());
    assert_eq!(fs::read_to_string(&extra).unwrap(), "owned by user");
    assert_eq!(
        kit.json(&["clean", "--json"], 0)["files"],
        serde_json::json!([])
    );
    kit.run(&["build"]);
    assert_eq!(fs::read(&index).unwrap(), before);
    kit.json(&["build", "--verbose", "--quiet", "--json"], 1);
}

#[test]
fn local_product_lifecycle_only_manages_the_registration() {
    let kit = Kit::new();
    assert_eq!(
        kit.json(&["list", "--json"], 0)["products"],
        serde_json::json!([])
    );
    let file = kit.file("db.json");
    let program = kit.root.path().join(exe("netba"));
    let mut item = serde_json::json!({"schema":1,"name":"db","version":"1.0","executable":program,
        "actions":{"status":["version"]}});
    fs::write(&file, item.to_string()).unwrap();
    kit.json(&["update", "db.json", "--json"], 1);
    assert_eq!(
        kit.json(&["install", "db.json", "--json"], 0)["product"],
        item
    );
    kit.json(&["install", "db.json", "--json"], 1);
    assert_eq!(kit.json(&["info", "db", "--json"], 0)["product"], item);
    assert_eq!(
        kit.json(&["status", "db", "--json"], 0)["version"],
        env!("CARGO_PKG_VERSION")
    );
    kit.json(&["stop", "db", "--json"], 1);
    kit.json(&["uninstall", "../db", "--json"], 1);
    item["version"] = "2.0".into();
    fs::write(&file, item.to_string()).unwrap();
    assert_eq!(
        kit.json(&["update", "db.json", "--json"], 0)["product"],
        item
    );
    for (key, value) in [
        ("schema", "2"),
        ("name", "../bad"),
        ("executable", "local-bin"),
    ] {
        let mut bad = item.clone();
        bad[key] = value.into();
        fs::write(&file, bad.to_string()).unwrap();
        kit.json(&["update", "db.json", "--json"], 1);
    }
    assert_eq!(kit.json(&["list", "--json"], 0)["products"][0], item);
    kit.run(&["uninstall", "db"]);
    assert!(file.is_file() && program.is_file());
    assert_eq!(
        kit.json(&["list", "--json"], 0)["products"],
        serde_json::json!([])
    );
}

const ARTICLE: &str =
    "---\ntitle: Story\nslug: story\ndate: 2026-01-01\ntags: blue, red, blue, red\n---\nFirst";

#[test]
fn content_respects_nested_page_and_layout_directories() {
    let kit = company();
    fs::rename(kit.file("src"), kit.file("web")).unwrap();
    fs::create_dir_all(kit.file("web/ui")).unwrap();
    fs::rename(kit.file("web/pages"), kit.file("web/ui/views")).unwrap();
    fs::rename(kit.file("web/layouts"), kit.file("web/ui/parts")).unwrap();
    fs::write(
        kit.file("netbaui.config.json"),
        r#"{"src":"web","pages":"ui/views","layouts":"ui/parts","outDir":"public"}"#,
    )
    .unwrap();
    fs::write(kit.file("web/content/a.md"), ARTICLE).unwrap();
    kit.run(&["content", "--write"]);
    assert!(
        fs::read_to_string(kit.file("web/ui/parts/latest.html"))
            .unwrap()
            .contains("../views/story.html")
    );
    let html = fs::read_to_string(kit.file("web/ui/views/story.html")).unwrap();
    assert!(html.contains("../parts/site.html"));
    assert_eq!(html.matches("标签 · blue").count(), 1);
    assert!(!kit.file("web/pages").exists());
    let report = kit.json(&["publish", "--json"], 0);
    assert_eq!(report["changes"], serde_json::json!([]));
    assert!(kit.file("public/story.html").is_file());
    fs::remove_file(kit.file("web/content/a.md")).unwrap();
    kit.run(&["publish"]);
    assert!(!kit.file("public/story.html").exists());
    assert!(!kit.file("web/ui/views/story.html").exists());
    assert!(
        !fs::read_to_string(kit.file("web/application.routes.json"))
            .unwrap()
            .contains("story.html")
    );
}

#[test]
fn publication_rechecks_inputs_and_article_membership_after_waiting_for_writer() {
    use std::{
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };
    for edit in [
        "config",
        "application",
        "routes",
        "generated",
        "route-edit",
        "route-remove",
        "output-lock",
        "retired-reappears",
        "first",
        "add",
        "remove",
        "rename",
        "edit",
        "add-with-plan",
    ] {
        let kit = company();
        let article = kit.file("src/content/a.md");
        if edit != "first" {
            fs::write(&article, ARTICLE).unwrap();
        }
        kit.run(&["content", "--write"]);
        if edit == "retired-reappears" {
            fs::remove_file(&article).unwrap();
            fs::remove_file(kit.file("src/pages/story.html")).unwrap();
        }
        if edit == "add-with-plan" {
            fs::write(&article, ARTICLE.replace("First", "Second")).unwrap();
        }
        let news = kit.file("src/pages/news.html");
        let before = fs::read(&news).unwrap();
        let drafts = kit.file(".netbaui/drafts");
        let stamp = fs::read_dir(&drafts)
            .unwrap()
            .map(|p| p.unwrap().path())
            .find(|p| p.is_dir())
            .unwrap()
            .join("lock");
        fs::remove_file(&stamp).unwrap();
        let lock = if edit == "output-lock" {
            kit.file(".dist.netbaui-state.lock")
        } else {
            drafts.join("write.lock")
        };
        let writer = fs::File::options().write(true).open(lock).unwrap();
        writer.lock().unwrap();
        let command: &[&str] = if edit == "first" {
            &["content", "--write", "--json"]
        } else {
            &["publish", "--json"]
        };
        let mut child = kit
            .command("netba")
            .args(command)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Reading the draft stamp follows rendering. Block the final commit
        // until the concurrent filesystem edit is complete.
        let start = Instant::now();
        while !stamp.exists() {
            assert!(
                child.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(15)
            );
            thread::sleep(Duration::from_millis(5));
        }
        match edit {
            "config" => {
                fs::write(kit.file("netbaui.config.json"), r#"{"outDir":"elsewhere"}"#).unwrap()
            }
            "application" => fs::write(kit.file("src/application.json"), "{}").unwrap(),
            "routes" => fs::remove_file(kit.file("src/application.routes.json")).unwrap(),
            "generated" => fs::write(kit.file("src/feed.xml"), "handwritten").unwrap(),
            "route-edit" => fs::write(kit.file("src/pages/index.html"), "<p>Later</p>").unwrap(),
            "route-remove" => fs::remove_file(kit.file("src/pages/index.html")).unwrap(),
            "retired-reappears" => {
                fs::write(kit.file("src/pages/story.html"), "recreated").unwrap()
            }
            "remove" => fs::remove_file(&article).unwrap(),
            "rename" => fs::rename(&article, kit.file("src/content/b.md")).unwrap(),
            "edit" => fs::write(&article, ARTICLE.replace("First", "Other")).unwrap(),
            _ => fs::write(
                kit.file("src/content/b.md"),
                ARTICLE.replace("story", "extra"),
            )
            .unwrap(),
        }
        writer.unlock().unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{edit}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("变化"),
            "{edit}: {output:?}"
        );
        assert_eq!(fs::read(news).unwrap(), before);
        if edit == "add-with-plan" {
            assert!(
                fs::read_to_string(kit.file("src/pages/story.html"))
                    .unwrap()
                    .contains("First")
            );
        }
        assert!(!kit.file("elsewhere").exists());
    }
}

fn set_routes(kit: &Kit, routes: Value) {
    let config = kit.file("src/application.json");
    let mut app: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    let text = serde_json::json!({"routes":routes}).to_string();
    app["generated"]["application.routes.json"] = netba_tools::workspace::store::hash(&text).into();
    fs::write(config, app.to_string()).unwrap();
    fs::write(kit.file("src/application.routes.json"), text).unwrap();
}

#[test]
fn route_checks_match_across_content_and_publish() {
    for args in [&["content"][..], &["content", "--write"], &["publish"]] {
        for path in ["/news/", "/:slug", "/blog/:x/:x", "/bad%2Fpath"] {
            let kit = company();
            set_routes(
                &kit,
                serde_json::json!([
                    {"path":path, "file":"index.html","name":"home","mode":"csr"}
                ]),
            );
            let before = fs::read(kit.file("src/application.json")).unwrap();
            kit.invoke("netba", args, 1);
            assert_eq!(fs::read(kit.file("src/application.json")).unwrap(), before);
            assert!(!kit.file("src/pages/news.html").exists());
            assert!(!kit.file("dist").exists());
        }
    }
}

#[test]
fn deep_failure_restores_sources_state_and_outputs() {
    let kit = company();
    fs::write(
        kit.file("netbaui.config.json"),
        r#"{"base":"/","manifest":true}"#,
    )
    .unwrap();
    fs::write(kit.file("src/content/a.md"), ARTICLE).unwrap();
    kit.run(&["publish"]);
    let snapshot = || {
        [
            "src/application.json",
            "src/application.routes.json",
            "src/pages/story.html",
            "src/feed.xml",
            "dist/story.html",
            "dist/netbaui-manifest.json",
            ".dist.netbaui-state.json",
        ]
        .map(|path| fs::read(kit.file(path)).unwrap())
    };
    let before = snapshot();
    fs::write(
        kit.file("src/content/a.md"),
        ARTICLE.replace("First", "Second"),
    )
    .unwrap();
    fs::write(
        kit.file("src/content/b.md"),
        ARTICLE.replace("story", "added"),
    )
    .unwrap();
    fs::write(
        kit.file("src/pages/index.html"),
        r#"<a href="/missing.html">broken</a>"#,
    )
    .unwrap();
    let result = kit.invoke("netba", &["publish"], 1);
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("missing output"),
        "{result:?}"
    );
    assert!(!kit.file("src/pages/added.html").exists());
    assert!(!kit.file("dist/added.html").exists());
    assert_eq!(before, snapshot());
}

#[test]
fn concurrent_article_edit_after_source_writes_aborts_publication() {
    use std::{
        process::Stdio,
        time::{Duration, Instant},
    };
    for args in [&["publish"][..], &["content", "--write"]] {
        let kit = company();
        let article = kit.file("src/content/a.md");
        fs::write(&article, ARTICLE).unwrap();
        kit.run(&["publish"]);
        let original = fs::read(kit.file("src/application.json")).unwrap();
        let state = fs::read(kit.file(".dist.netbaui-state.json")).unwrap();
        for i in 0..40 {
            fs::write(
                kit.file(&format!("src/content/post-{i}.md")),
                ARTICLE.replace("story", &format!("extra-{i}")),
            )
            .unwrap();
        }
        let mut child = kit
            .command("netba")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let generated = kit.file("src/pages/extra-0.html");
        while !generated.exists() {
            assert!(child.try_wait().unwrap().is_none() && Instant::now() < deadline);
            std::thread::yield_now();
        }
        fs::write(&article, ARTICLE.replace("First", "Concurrent")).unwrap();
        let result = finish_with_timeout(child);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("变化"),
            "{result:?}"
        );
        assert!(!generated.exists());
        assert_eq!(
            fs::read(kit.file("src/application.json")).unwrap(),
            original
        );
        assert_eq!(
            fs::read(kit.file(".dist.netbaui-state.json")).unwrap(),
            state
        );
        assert!(!kit.file("dist/extra-0.html").exists());
        assert!(fs::read_to_string(article).unwrap().contains("Concurrent"));
    }
}

#[test]
fn global_flags_are_independent_of_command_position() {
    let kit = Kit::new();
    fs::write(kit.file("teams.json"), include_str!("fixtures/teams.json")).unwrap();
    for prefix in [
        &["ui", "openapi"][..],
        &["studio", "openapi"],
        &["generate", "openapi"],
        &["openapi"],
    ] {
        let args = [prefix, &["--list", "teams.json"]].concat();
        let expected = kit.json(&[args.as_slice(), &["--json"]].concat(), 0);
        for i in 0..=args.len() {
            let mut flags = args.clone();
            flags.insert(i, "--json");
            assert_eq!(kit.json(&flags, 0), expected, "{flags:?}");
            flags.push("--json");
            assert_eq!(kit.json(&flags, 1)["status"], "blocked");
        }
    }
    for args in [
        &["list", "--json", "--help"][..],
        &["--json", "info", "db", "-h"],
        &["--help", "install", "--json"],
    ] {
        assert_eq!(kit.json(args, 0), kit.json(&["help", "--json"], 0));
    }
    for args in [
        &["status", "--json", "db", "--version"][..],
        &["--json", "--version", "info"],
        &["install", "-v", "--json"],
    ] {
        assert_eq!(kit.json(args, 0), kit.json(&["version", "--json"], 0));
    }
    for group in ["ui", "studio"] {
        let help = kit.run(&[group, "openapi", "--help"]);
        assert_eq!(
            kit.json(&[group, "--json", "-h", "openapi"], 0)["help"],
            help.trim_end()
        );
        let version = kit.run(&[group, "openapi", "--version"]);
        assert_eq!(
            kit.json(&[group, "--json", "openapi", "--version"], 0)["version"],
            version.trim_end()
        );
    }
    for args in [
        &["list", "--json", "--json"][..],
        &["--json", "build", "--json"],
        &["--json", "--help", "--json"],
    ] {
        assert_eq!(kit.json(args, 1)["error"]["code"], "NB5002");
    }
    fs::write(kit.file("--json"), include_str!("fixtures/teams.json")).unwrap();
    assert_eq!(
        kit.json(&["ui", "--json", "openapi", "--list", "--", "--json"], 0)["status"],
        "listed"
    );
    assert!(
        kit.invoke("netba", &["list", "--", "--help", "--json"], 1)
            .stdout
            .is_empty()
    );
}

#[test]
fn stdout_errors_preserve_status_and_never_panic() {
    use std::{io::pipe, process::Stdio};
    let kit = Kit::new();
    kit.run(&["init"]);
    fs::write(kit.file("teams.json"), include_str!("fixtures/teams.json")).unwrap();
    for (args, code) in [
        (&["--help"][..], 0),
        (&["ui", "--version"], 0),
        (&["list", "--json"], 0),
        (&["doctor", "--json"], 0),
        (&["openapi", "teams.json", "--check", "--json"], 2),
        (&["build", "--bad", "--json"], 1),
        (&["watch", "--json"], 0),
    ] {
        let (reader, writer) = pipe().unwrap();
        drop(reader);
        let child = kit
            .command("netba")
            .args(args)
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let result = finish_with_timeout(child);
        assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
        if code != 1 {
            assert!(result.stderr.is_empty(), "{args:?}: {result:?}");
        } else {
            assert!(String::from_utf8_lossy(&result.stderr).contains("NB5002"));
        }
    }
    // A read-only descriptor is a deterministic non-pipe output failure.
    for args in [
        &["--version"][..],
        &["doctor", "--json"],
        &["list", "--json"],
    ] {
        let readonly = fs::File::open(kit.file("teams.json")).unwrap();
        let result = kit
            .command("netba")
            .args(args)
            .stdout(readonly)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("stdout") && !stderr.contains("panicked"),
            "{stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn service_terminator_preserves_all_forwarded_flags() {
    let kit = Kit::new();
    let descriptor = serde_json::json!({"schema":1,"name":"example","version":"1",
        "executable":"/bin/sh","actions":{"status":["-c","printf '%s\\n' \"$@\"","service"]}});
    fs::write(kit.file("service.json"), descriptor.to_string()).unwrap();
    kit.run(&["install", "service.json"]);
    let forwarded = [
        "--help",
        "--version",
        "-h",
        "--quiet",
        "--verbose",
        "--json",
        "--json",
        "--",
    ];
    let args = [&["status", "example", "--"][..], &forwarded].concat();
    assert_eq!(kit.run(&args), format!("{}\n", forwarded.join("\n")));

    // The second terminator belongs to the product. Its literal arguments
    // must not swallow the manager's own JSON switch.
    let extra = ["user", "--", "--help", "--json", "last"];
    for prefix in [
        ["--json", "status", "example", "--"],
        ["status", "example", "--json", "--"],
    ] {
        let args = [prefix.as_slice(), &extra].concat();
        assert_eq!(kit.run(&args), format!("--json\n{}\n", extra.join("\n")));
    }
}

#[test]
fn automatic_release_uses_the_ui_adapter_without_external_tools() {
    let kit = Kit::new();
    kit.run(&["init", "demo"]);
    let info = kit.json(&["release", "--project", "demo", "--check", "--json"], 0);
    assert_eq!(info["type"], "netbaui");
    assert!(!kit.file("demo/releases").exists());
    kit.run(&["release", "--project", "demo", "--release-version=1.0.0"]);
    kit.run(&["serve", "--out-dir", "demo/releases/v1.0.0", "--check"]);
    kit.run(&["release", "site", "--config", "demo/netbaui.config.json"]);
    assert!(kit.file("demo/site/netbaui-manifest.json").is_file());
}

#[test]
fn workspace_ui_site_keeps_the_verified_manifest() {
    let kit = Kit::new();
    kit.run(&["init", "front"]);
    fs::write(
        kit.file("netba.release.json"),
        r#"{"projects":[{"name":"site","path":"front","type":"netbaui"}]}"#,
    )
    .unwrap();
    let report = kit.json(&["release", "out", "--no-archive", "--json"], 0);
    assert_eq!(report["type"], "workspace");
    kit.run(&["serve", "--out-dir", "out/site/web", "--check"]);
}

#[test]
fn build_dispatch_preserves_standalone_ui_and_verifies_workspace_sites() {
    let kit = Kit::new();
    kit.run(&["init", "front"]);
    let plan = kit.json(&["build", "--project", "front", "--check", "--json"], 0);
    assert_eq!(plan["type"], "netbaui");
    assert_eq!(plan["tasks"][0]["target"], "web");
    let doctor = kit.json(
        &[
            "build",
            "--project",
            "front",
            "--doctor",
            "--test",
            "--json",
        ],
        0,
    );
    assert_eq!(doctor["success"], true);
    assert!(doctor["projects"][0]["tools"]["netbaui"].is_string());
    assert!(!kit.file("front/dist").exists());
    kit.run(&["build", "--project", "front", "--manifest", "--analyze"]);
    kit.run(&["serve", "--out-dir", "front/dist", "--check"]);
    fs::write(
        kit.file("netba.json"),
        r#"{"projects":[{"name":"ui","path":"front"}]}"#,
    )
    .unwrap();
    let report = kit.json(&["build", "--test", "--json"], 0);
    assert_eq!(report["artifacts"][0]["path"], "ui/web/release");
    kit.run(&["serve", "--out-dir", "build/ui/web/release", "--check"]);
}

#[test]
fn workspace_ui_reuses_verified_snapshots_for_release() {
    let kit = Kit::new();
    kit.run(&["init", "site"]);
    fs::write(
        kit.file("netba.json"),
        r#"{"projects":[{"name":"ui","path":"site"}]}"#,
    )
    .unwrap();
    for cached in [false, true] {
        let result = kit.json(&["build", "--incremental", "--test", "--json"], 0);
        assert_eq!(result["artifacts"][0]["cached"], cached);
    }
    kit.run(&["release", "published", "--reuse-build", "--no-archive"]);
    kit.run(&["serve", "--out-dir", "published/ui/web", "--check"]);
}
