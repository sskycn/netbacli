//! Offline end-to-end coverage of the shared build graph and product cache.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn run(root: &Path, args: &[&str], success: bool) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(root)
        .args(args)
        .arg("--json")
        .env("CI", "true")
        .env("npm_config_offline", "true")
        .env("npm_config_update_notifier", "false")
        .env("pnpm_config_offline", "true")
        .env("CARGO_NET_OFFLINE", "true")
        .env_remove("CARGO_TARGET_DIR")
        .env("RUN_LOG", root.join("calls"))
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{args:?}: {result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

fn hits(result: &Value) -> Vec<bool> {
    result["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["cached"].as_bool().unwrap())
        .collect()
}

fn site(root: &Path, name: &str, source: &str) {
    let pm = if cfg!(windows) || Command::new("npm").arg("--version").output().is_ok() {
        "npm"
    } else {
        "pnpm"
    };
    write(root,&format!("{name}/package.json"),&json!({
        "name":name,"packageManager":pm,"scripts":{"build":"node make.cjs","test":"node make.cjs test"}
    }).to_string());
    write(
        root,
        &format!("{name}/make.cjs"),
        &format!(
            r#"
const fs=require("fs"),path=require("path");
const text={source};
fs.appendFileSync(process.env.RUN_LOG,"{name}:"+(process.argv[2]||"build")+"\n");
if(process.argv[2]) process.exit(0);
if(text==="fail") process.exit(1);
fs.mkdirSync("dist",{{recursive:true}});
fs.writeFileSync("dist/index.html",text);
"#
        ),
    );
}

#[test]
fn graph_closure_is_stable_and_invalid_graphs_are_read_only() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    for name in ["base", "left", "right", "app"] {
        write(p, &format!("{name}/go.mod"), "module demo");
    }
    write(
        p,
        "netba.json",
        r#"{"projects":[
        {"name":"app","path":"app","dependsOn":["left","right"]},
        {"name":"right","path":"right","dependsOn":["base"]},
        {"name":"base","path":"base"},
        {"name":"absent","path":"absent"},
        {"name":"left","path":"left","dependsOn":["base"]}
    ]}"#,
    );
    let preview = run(
        p,
        &[
            "build",
            "--only=app",
            "--project-target=base=linux-armv7,linux-386",
            "--incremental",
            "--check",
        ],
        true,
    );
    let steps = preview["tasks"].as_array().unwrap();
    assert_eq!(
        steps
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["base", "base", "right", "left", "app"]
    );
    assert_eq!(steps[4]["level"], 2);
    assert_eq!(steps[0]["selected"], false);
    assert_eq!(preview["cache"], "incremental");
    for invalid in [
        &["build", "--incremental", "--no-cache"][..],
        &["build", "--incremental", "--rebuild"],
        &["build", "--reuse-build"],
        &["release", "--reuse-build", "--test"],
        &["release", "--reuse-build", "--install"],
        &["release", "--reuse-build", "--rebuild"],
    ] {
        run(p, &[invalid, &["--only=app", "--check"]].concat(), false);
    }
    for (a, b) in [
        (json!(["left"]), json!(["app"])),
        (json!(["app"]), json!([])),
        (json!(["unknown"]), json!([])),
        (json!(["left", "left"]), json!([])),
    ] {
        write(
            p,
            "netba.json",
            &json!({"projects":[
            {"name":"app","path":"app","dependsOn":a},{"name":"left","path":"left","dependsOn":b}]})
            .to_string(),
        );
        run(p, &["build", "--incremental"], false);
    }
    for name in ["build", ".netba-cache", ".netba-release.lock", "releases"] {
        assert!(!p.join(name).exists());
    }
}

#[test]
fn downstream_consumes_verified_upstream_and_only_publishes_selected_members() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    site(
        p,
        "app",
        r#"fs.readFileSync(path.join(process.env.NETBA_DEPS_DIR,"base","web","index.html"),"utf8")"#,
    );
    site(p, "base", r#"fs.readFileSync("input","utf8")"#);
    site(p, "other", r#""independent""#);
    write(p, "base/input", "first");
    write(p, "app/LICENSE", "current license");
    write(
        p,
        "netba.json",
        r#"{"build":{"incremental":true},"projects":[
        {"name":"app","path":"app","dependsOn":["base"],"include":["LICENSE"]},
        {"name":"base","path":"base"},{"name":"other","path":"other"}
    ]}"#,
    );
    assert_eq!(
        hits(&run(p, &["build", "--jobs=2"], true)),
        [false, false, false]
    );
    let product = p.join("build/app/web/release/index.html");
    let stamp = product.metadata().unwrap().modified().unwrap();
    fs::remove_dir_all(p.join("base/dist")).unwrap();
    assert_eq!(
        hits(&run(
            p,
            &["build", "--jobs=1", "--test", "--only=app"],
            true
        )),
        [true, true]
    );
    assert_eq!(stamp, product.metadata().unwrap().modified().unwrap());
    let calls = || fs::read_to_string(p.join("calls")).unwrap();
    assert!(calls().ends_with("base:test\napp:test\n"));
    let before = calls();
    fs::write(&product, "modified").unwrap();
    let release = run(
        p,
        &[
            "release",
            "--only=app",
            "--reuse-build",
            "--no-archive",
            "--release-version=1",
        ],
        true,
    );
    assert_eq!(release["artifacts"].as_array().unwrap().len(), 2);
    assert!(!p.join("releases/v1/base").exists());
    assert_eq!(
        fs::read(p.join("releases/v1/app/web/index.html")).unwrap(),
        b"first"
    );
    assert_eq!(
        fs::read(p.join("releases/v1/app/web/LICENSE")).unwrap(),
        b"current license"
    );
    assert_eq!(hits(&run(p, &["build", "--only=app"], true)), [true, true]);
    assert_eq!(fs::read(&product).unwrap(), b"first");
    assert_eq!(calls(), before);
    write(p, "base/input", "other");
    run(
        p,
        &[
            "release",
            "--only=app",
            "--reuse-build",
            "--release-version=2",
        ],
        false,
    );
    assert_eq!(calls(), before);
    assert!(!p.join("releases/v2").exists());
    assert_eq!(hits(&run(p, &["build"], true)), [false, true, false]);
    assert_eq!(fs::read(&product).unwrap(), b"other");
    let saved = fs::read(p.join("build/build.json")).unwrap();
    write(p, "base/input", "fail");
    run(p, &["build", "--only=app"], false);
    assert!(calls().ends_with("base:build\n"));
    assert_eq!(fs::read(product).unwrap(), b"other");
    assert_eq!(fs::read(p.join("build/build.json")).unwrap(), saved);
}

#[test]
fn corrupt_snapshots_are_never_released_and_rebuilds_restore_missing_outputs() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    write(p, "package.json", r#"{"name":"server"}"#);
    write(p, "index.js", "console.log(1)");
    write(p, "netba.json", r#"{"node":{"kind":"server"}}"#);
    let build = || run(p, &["build", "--incremental"], true);
    run(p, &["release", "--reuse-build"], false);
    assert!(!p.join(".netba-cache").exists());
    let first = build();
    assert_eq!(hits(&first), [false]);
    let dir = p
        .join("build")
        .join(first["artifacts"][0]["path"].as_str().unwrap());
    let cache = p
        .join(".netba-cache/v1")
        .read_dir()
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    write(&cache, "files/index.js", "bad");
    run(p, &["release", "--reuse-build"], false);
    assert_eq!(hits(&build()), [false]);
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(hits(&build()), [true]);
    assert_eq!(fs::read(dir.join("index.js")).unwrap(), b"console.log(1)");
    write(&cache, "index.json", "{broken");
    run(p, &["release", "--reuse-build"], false);
    assert_eq!(hits(&build()), [false]);
    assert_eq!(hits(&run(p, &["build", "--no-cache"], true)), [false]);
    assert_eq!(hits(&run(p, &["build", "--rebuild"], true)), [false]);
    assert_eq!(
        hits(&run(p, &["build", "--incremental", "--debug"], true)),
        [false]
    );
    assert_eq!(hits(&build()), [true]);
    write(&dir, "extra", "unmanaged");
    run(p, &["build", "--incremental"], false);
    assert_eq!(fs::read(dir.join("extra")).unwrap(), b"unmanaged");
}

#[test]
fn rust_lockfile_creation_and_profile_are_accounted_for() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    write(
        p,
        "Cargo.toml",
        "[package]\nname='demo'\nversion='1.0.0'\nedition='2021'\n[workspace]",
    );
    write(p, "src/main.rs", "fn main(){}");
    let build = || run(p, &["build", "--incremental"], true);
    assert_eq!(hits(&build()), [false]);
    assert!(p.join("Cargo.lock").is_file());
    assert_eq!(hits(&build()), [true]);
    run(p, &["release", "--reuse-build", "--no-archive"], true);
    let exe = p
        .join("releases/v1.0.0")
        .join(format!("demo{}", std::env::consts::EXE_SUFFIX));
    assert!(Command::new(exe).status().unwrap().success());
    write(p, "src/main.rs", "fn main(){println!(\"new\")}");
    run(
        p,
        &["release", "--reuse-build", "--release-version=2"],
        false,
    );
    run(
        p,
        &["release", "--incremental", "--release-version=2"],
        true,
    );
    assert_eq!(hits(&build()), [true]);
}

#[test]
fn server_runtime_graph_shared_inputs_and_declared_environment_invalidate_cache() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    write(
        p,
        "netba.json",
        r#"{"projects":[{"name":"svc","path":"svc","node":{"kind":"server"},"inputs":["shared"],"cacheEnv":["RUN_LOG"]}]}"#,
    );
    write(p, "shared/value", "a");
    write(p, "svc/package.json", r#"{"dependencies":{"lib":"1"}}"#);
    write(p, "svc/index.js", "require('lib')");
    write(
        p,
        "node_modules/lib/package.json",
        r#"{"name":"lib","version":"1"}"#,
    );
    write(p, "node_modules/lib/index.js", "exports.v=1");
    let build = || run(p, &["build", "--incremental"], true);
    assert_eq!(hits(&build()), [false]);
    assert_eq!(hits(&build()), [true]);
    let diff = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(p)
        .args(["build", "--incremental", "--json"])
        .env("RUN_LOG", "different")
        .output()
        .unwrap();
    assert!(diff.status.success(), "{diff:?}");
    assert_eq!(
        hits(&serde_json::from_slice(&diff.stdout).unwrap()),
        [false]
    );
    write(p, "shared/value", "b");
    assert_eq!(hits(&build()), [false]);
    write(p, "node_modules/lib/index.js", "exports.v=2");
    run(p, &["release", "--reuse-build"], false);
    let result = build();
    assert_eq!(hits(&result), [false]);
    let path = p
        .join("build")
        .join(result["artifacts"][0]["path"].as_str().unwrap());
    assert_eq!(
        fs::read(path.join("node_modules/lib/index.js")).unwrap(),
        b"exports.v=2"
    );
}

#[test]
fn target_keys_ignore_parallelism_but_track_bound_go_versions() {
    if Command::new("go").arg("version").output().is_err() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    write(p, "go.mod", "module example.org/tool\ngo 1.20\n");
    write(
        p,
        "main.go",
        "package main\nvar version string\nfunc main(){println(version)}\n",
    );
    write(
        p,
        "netba.json",
        r#"{"version":"1","go":{"ldflags":["-X","main.version=${version}"]}}"#,
    );
    let build = |targets: &str| {
        run(
            p,
            &["build", "--incremental", "--target", targets, "--jobs=2"],
            true,
        )
    };
    assert_eq!(hits(&build("linux-amd64")), [false]);
    assert_eq!(hits(&build("linux-arm64,linux-x64")), [false, true]);
    assert_eq!(hits(&build("linux-arm64")), [true]);
    run(
        p,
        &[
            "release",
            "--target=linux-arm64",
            "--reuse-build",
            "--release-version=2",
        ],
        false,
    );
    run(
        p,
        &[
            "release",
            "--target=linux-arm64",
            "--reuse-build",
            "--release-version=1",
        ],
        true,
    );
}

#[cfg(unix)]
#[test]
fn cache_rejects_directory_and_file_links() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let external = tempfile::tempdir().unwrap();
    write(p, "package.json", r#"{"name":"app"}"#);
    write(p, "index.js", "original");
    write(p, "netba.json", r#"{"node":{"kind":"server"}}"#);
    symlink(external.path(), p.join(".netba-cache")).unwrap();
    run(p, &["build", "--incremental"], false);
    assert_eq!(external.path().read_dir().unwrap().count(), 0);
    fs::remove_file(p.join(".netba-cache")).unwrap();
    run(p, &["build", "--incremental"], true);
    let file = p
        .join(".netba-cache/v1")
        .read_dir()
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("files/index.js");
    fs::remove_file(&file).unwrap();
    write(external.path(), "other", "original");
    symlink(external.path().join("other"), &file).unwrap();
    run(p, &["release", "--reuse-build"], false);
    assert_eq!(hits(&run(p, &["build", "--incremental"], true)), [false]);
    assert!(!file.is_symlink());
    assert_eq!(
        fs::read(external.path().join("other")).unwrap(),
        b"original"
    );
}

#[test]
fn custom_output_and_mutable_products_are_not_sources_for_release() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    write(p, "package.json", r#"{"name":"srv"}"#);
    write(p, "server.js", "verified");
    write(p, "netba.json", r#"{"node":{"kind":"server"}}"#);
    let result = run(
        p,
        &["build", "--out-dir", "products", "--incremental"],
        true,
    );
    let product = p
        .join("products")
        .join(result["artifacts"][0]["path"].as_str().unwrap());
    write(&product, "server.js", "edited");
    run(p, &["release", "first", "--reuse-build"], true);
    run(p, &["release", "--no-archive", "--reuse-build"], true);
    assert_eq!(
        fs::read(p.join("releases/vdev/server.js")).unwrap(),
        b"verified"
    );
}

#[test]
fn workspace_rust_cache_tracks_legacy_cargo_config() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    write(
        p,
        "netba.json",
        r#"{"projects":[{"name":"app","path":"app"}]}"#,
    );
    write(
        p,
        "app/Cargo.toml",
        "[package]\nname='app'\nversion='1.0.0'\nedition='2021'\n[workspace]",
    );
    write(
        p,
        "app/src/main.rs",
        r#"fn main(){print!("{}",env!("NETBA_TEST_VALUE"))}"#,
    );
    let build = || run(p, &["build", "--incremental"], true);
    for value in ["first", "second"] {
        write(
            p,
            ".cargo/config",
            &format!("[env]\nNETBA_TEST_VALUE='{value}'\n"),
        );
        let result = build();
        assert_eq!(hits(&result), [false], "{value}");
        let app = p
            .join("build")
            .join(result["artifacts"][0]["path"].as_str().unwrap());
        assert_eq!(Command::new(app).output().unwrap().stdout, value.as_bytes());
        assert_eq!(hits(&build()), [true]);
    }
}

#[test]
fn rust_flags_invalidate_shared_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "Cargo.toml",
        "[package]\nname='flags'\nversion='1.0.0'\nedition='2021'\n[workspace]",
    );
    write(
        root,
        "src/main.rs",
        r#"fn main(){print!("{}", cfg!(feature="a"))}"#,
    );
    for (feature, expected) in [("a", "true"), ("b", "false")] {
        let result = Command::new(env!("CARGO_BIN_EXE_netba"))
            .current_dir(root)
            .args(["build", "--incremental", "--json"])
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_TARGET_DIR")
            .env(
                "CARGO_BUILD_RUSTFLAGS",
                format!(r#"--cfg=feature="{feature}""#),
            )
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let report = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(hits(&report), [false]);
        let path = root
            .join("build")
            .join(report["artifacts"][0]["path"].as_str().unwrap());
        assert_eq!(
            Command::new(path).output().unwrap().stdout,
            expected.as_bytes()
        );
    }
}

#[cfg(unix)]
#[test]
fn backslash_is_not_a_unix_directory_separator() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", r#"{"name":"svc"}"#);
    write(root, "netba.json", r#"{"node":{"kind":"server"}}"#);
    write(root, "index.js", "app");
    write(root, "assets/user.js", "content");
    let build = || run(root, &["build", "--incremental"], true);
    assert_eq!(hits(&build()), [false]);
    fs::rename(root.join("assets/user.js"), root.join(r"assets\user.js")).unwrap();
    assert_eq!(hits(&build()), [false]);
}
