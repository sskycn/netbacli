//! Offline plans must work without any of the selected tools on PATH.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str], ok: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_netba"))
        .arg("dev")
        .arg("--json")
        .arg("--project")
        .arg(root)
        .args(args)
        .env("PATH", "")
        .env("NETBA_REMOTE_CACHE", "invalid")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        output.status.success(),
        ok,
        "{args:?} {text} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(&text).unwrap()
}

#[test]
fn native_debug_plan_reuses_providers_and_ignores_release_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='sample'\nversion='1.0.0'",
    )
    .unwrap();
    fs::write(root.join("netba.json"),r#"{"build":{"targets":["wasm32-wasi"],"profile":"release"},"dev":{"port":9000,"debounce":345},"rust":{"features":["api"]}}"#).unwrap();
    let p = run(root, &["--check", "--bin", "server", "--port=9001"], true);
    assert_eq!(p["type"], "rust");
    assert_eq!(p["debounce"], 345);
    assert_eq!(p["port"], 9001);
    let args = p["steps"][0]["args"].to_string();
    for flag in ["--features=api", "--bin=server", "--target=host-tuple"] {
        assert!(args.contains(flag));
    }
    assert!(!args.contains("--release"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    let doctor = run(root, &["--doctor"], false);
    assert_eq!(doctor["success"], false);
    fs::remove_file(root.join("netba.json")).unwrap();
    fs::write(root.join("go.mod"), "module example.com/api\n").unwrap();
    run(root, &["--check"], false);
    fs::create_dir_all(root.join("cmd/web")).unwrap();
    fs::write(root.join("cmd/web/main.go"), "package main").unwrap();
    let go = run(root, &["--type=go", "--check"], true);
    let args = go["steps"][0]["args"].to_string();
    assert!(args.contains("./cmd/web") && args.contains("-gcflags=all=-N -l"));
    assert_eq!(go["type"], "go");
    assert!(!root.join(".netba-release.lock").exists());
}

#[test]
fn package_scripts_do_not_need_a_production_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("package.json"),
        r#"{"name":"@org/web","scripts":{"dev":"vite","api":"node server.cjs"}}"#,
    )
    .unwrap();
    fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
    let p = run(root, &["--check"], true);
    assert_eq!(p["type"], "js");
    assert_eq!(p["name"], "org-web");
    assert_eq!(p["watchMode"], "delegate");
    assert_eq!(p["steps"][0]["program"], "pnpm");
    fs::write(root.join("tsconfig.json"), "{}").unwrap();
    fs::write(
        root.join("netba.json"),
        r#"{"dev":{"script":"api","host":"localhost","watch":["views/**/*.html"]}}"#,
    )
    .unwrap();
    let p = run(root, &["--check"], true);
    assert_eq!(p["type"], "ts");
    assert_eq!(p["watchMode"], "restart");
    assert_eq!(p["host"], "localhost");
    assert_eq!(p["steps"][0]["args"][1], "api");
    assert_eq!(
        run(root, &["--check", "--script", "dev", "--no-watch"], true)["watchMode"],
        "off"
    );
    fs::write(root.join("yarn.lock"), "").unwrap();
    run(root, &["--check"], false);
    assert!(!root.join("node_modules").exists());
}

#[test]
fn rejects_invalid_plans_before_startup() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("package.json"), r#"{"main":"index.js"}"#).unwrap();
    fs::write(root.join("index.js"), "").unwrap();
    let p = run(root, &["--check"], true);
    assert_eq!(p["steps"][0]["program"], "node");
    for args in [
        &["--doctor"][..],
        &["--check"],
        &["--port", "0"],
        &["--debounce", "0"],
        &["--reload"],
        &["--type", "workspace"],
        &["--bin", "demo"],
        &["--script", "missing"],
        &["--type", "go"],
        &["--no-watch=false"],
    ] {
        run(root, &[&["--check"][..], args].concat(), false);
    }
    for config in [
        r#"{"projects":[]}"#,
        r#"{"dev":{"watch":["../**"]}}"#,
        r#"{"dev":{"unknown":1}}"#,
        r#"{"dev":{"watchMode":"delegate"}}"#,
    ] {
        fs::write(root.join("netba.json"), config).unwrap();
        run(root, &["--check"], false);
    }
    fs::remove_file(root.join("netba.json")).unwrap();
    fs::write(root.join("netbaui.config.json"), "{}").unwrap();
    let ui = run(
        root,
        &["--config", "netbaui.config.json", "--check", "--reload"],
        true,
    );
    assert_eq!(ui["type"], "netbaui");
    assert_eq!(ui["watchMode"], "delegate");
    assert!(!root.join("dist").exists());
}
