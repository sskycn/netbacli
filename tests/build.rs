//! End-to-end shared build plans and publication, using local toolchains only.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn run(dir: &Path, args: &[&str], success: bool) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(dir)
        .args(args)
        .arg("--json")
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_NET_OFFLINE", "true")
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .env("pnpm_config_offline", "true")
        .env("npm_config_offline", "true")
        .env("npm_config_update_notifier", "false")
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{args:?}: {result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn offline_multi_language_plans_share_targets_and_validate_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(p, "api/go.mod", "module example.net/api");
    write(
        p,
        "cli/Cargo.toml",
        "[package]\nname='tool'\nversion='1.0.0'",
    );
    write(
        p,
        "web/package.json",
        r#"{"scripts":{"build":"exit 1","test":"exit 1"}}"#,
    );
    write(p, "web/tsconfig.json", "{}");
    write(
        p,
        "netba.json",
        r#"{
        "schemaVersion":1,
        "build":{"jobs":3,"targets":["linux-x86_64","linux-aarch64"],"profile":"debug","outDir":"products"},
        "projects":[
            {"name":"api","path":"api","go":{"tags":["demo"]}},
            {"name":"cli","path":"cli","targets":["windows-amd64-gnu"]},
            {"name":"web","path":"web"}
        ]
    }"#,
    );
    let result = run(p, &["build", "--check", "--all", "--test"], true);
    assert_eq!(result["jobs"], 3);
    assert_eq!(result["profile"], "debug");
    let tasks = result["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 4);
    assert_eq!(tasks[0]["target"], "linux-amd64");
    assert_eq!(tasks[1]["target"], "linux-arm64");
    assert_eq!(tasks[0]["steps"][0]["args"][0], "test");
    assert_eq!(tasks[1]["steps"].as_array().unwrap().len(), 1);
    let go = &tasks[1]["steps"][0];
    assert_eq!(go["env"]["GOARCH"], "arm64");
    assert!(
        go["args"]
            .as_array()
            .unwrap()
            .contains(&json!("-tags=demo"))
    );
    assert!(
        go["args"]
            .as_array()
            .unwrap()
            .contains(&json!("-gcflags=all=-N -l"))
    );
    let rust = tasks[2]["steps"][1]["args"].as_array().unwrap();
    assert!(rust.contains(&json!("--target=x86_64-pc-windows-gnu")));
    assert!(!rust.contains(&json!("--release")));
    assert_eq!(tasks[3]["type"], "ts");
    assert_eq!(tasks[3]["target"], "web");
    let release = run(p, &["release", "--check", "--only", "cli"], true);
    assert!(
        release["tasks"][0]["steps"][0]["args"]
            .as_array()
            .unwrap()
            .contains(&json!("--release"))
    );
    assert!(Path::new(release["output"].as_str().unwrap()).ends_with("releases/vdev"));
    let selected = run(
        p,
        &[
            "--profile",
            "release",
            "build",
            "--only=cli",
            "--target=macos-aarch64",
            "--jobs=2",
            "--check",
        ],
        true,
    );
    assert_eq!(selected["jobs"], 1);
    assert_eq!(selected["tasks"][0]["target"], "darwin-arm64");
    assert!(
        Path::new(selected["tasks"][0]["output"].as_str().unwrap())
            .ends_with("products/cli/darwin-arm64/release")
    );
    for args in [
        &["--only=missing"][..],
        &["--jobs=0"],
        &["--jobs=65"],
        &["--target=abc"],
        &["--target=linux-x64,linux-amd64"],
        &["--all", "--target=host"],
        &["--debug", "--release"],
        &["--profile=release", "--release"],
        &["--profile=other"],
        &["--no-archive"],
        &["--manifest"],
        &["--out-dir=web/dist"],
        &["--out-dir=api"],
        &["--only=web", "--target=linux-arm64"],
    ] {
        let r = run(p, &[&["build", "--check"][..], args].concat(), false);
        assert_eq!(r["error"]["code"], "NB5002", "{args:?}");
    }
    assert_eq!(fs::read_dir(p).unwrap().count(), 4);
    assert!(!p.join("web/.netba-release.lock").exists());
}

#[test]
fn rust_profiles_are_runnable_repeatable_and_protect_unmanaged_files() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(
        p,
        "app/Cargo.toml",
        "[package]\nname='hi'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    );
    write(
        p,
        "app/src/main.rs",
        r#"fn main(){println!("{}",cfg!(debug_assertions));}"#,
    );
    write(
        p,
        "app/netba.release.json",
        r#"{"name":"cli","include":["release-only"],"rust":{"bins":["hi"]}}"#,
    );
    let base = ["build", "--project", "app", "--out-dir", "products"];
    for (flag, value) in [
        ("--debug", "true"),
        ("--release", "false"),
        ("--debug", "true"),
    ] {
        let result = run(p, &[base.as_slice(), &[flag, "--test"]].concat(), true);
        let out = p.join("app/products");
        let manifest: Value =
            serde_json::from_slice(&fs::read(out.join("build.json")).unwrap()).unwrap();
        assert_eq!(manifest, result);
        let a = &result["artifacts"][0];
        assert_eq!(a["name"], "cli");
        assert_eq!(a["type"], "rust");
        let path = out.join(a["path"].as_str().unwrap());
        assert_eq!(a["size"], path.metadata().unwrap().len());
        let exec = Command::new(&path).output().unwrap();
        assert_eq!(String::from_utf8(exec.stdout).unwrap().trim(), value);
        assert!(!out.join("release.json").exists());
    }
    let root = p.join("app/products/cli").join(netba_build::host());
    assert!(root.join("release").is_dir() && root.join("debug").is_dir());
    write(&root, "debug/keep", "user file");
    run(p, &[base.as_slice(), &["--debug"]].concat(), false);
    assert_eq!(fs::read(root.join("debug/keep")).unwrap(), b"user file");
}

#[test]
fn go_parallel_cross_build_outputs_match_cpu_and_os() {
    if Command::new("go").arg("version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(p, "go.mod", "module example.org/api\ngo 1.20\n");
    write(p, "main.go", "package main\nfunc main(){}\n");
    let result = run(
        p,
        &[
            "build",
            "--target=linux-amd64,linux-arm64,windows-amd64,linux-armv7,linux-riscv64,wasm32-web",
            "--jobs=3",
        ],
        true,
    );
    for (i, (target, machine)) in [
        ("linux-amd64", 62),
        ("linux-arm64", 183),
        ("windows-amd64", 0),
        ("linux-armv7", 40),
        ("linux-riscv64", 243),
        ("wasm32-web", 0),
    ]
    .iter()
    .enumerate()
    {
        let item = &result["artifacts"][i];
        assert_eq!(item["target"], *target);
        let file = p.join("build").join(item["path"].as_str().unwrap());
        let bytes = fs::read(&file).unwrap();
        if *target == "wasm32-web" {
            assert!(file.ends_with("api.wasm") && bytes.starts_with(b"\0asm"));
        } else if *machine == 0 {
            assert!(file.ends_with("api.exe") && bytes.starts_with(b"MZ"));
        } else {
            assert!(bytes.starts_with(b"\x7fELF"));
            assert_eq!(bytes[18], *machine);
        }
    }
}

#[test]
fn mixed_node_workspace_replaces_only_selected_outputs_and_preserves_last_success() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    if !cfg!(windows) && Command::new("npm").arg("--version").output().is_err() {
        write(p, "web/pnpm-lock.yaml", "");
    }
    write(
        p,
        "netba.json",
        r#"{"projects":[{"name":"site","path":"web"},{"name":"api","path":"server","type":"js","node":{"kind":"server"}}]}"#,
    );
    write(
        p,
        "web/package.json",
        r#"{"scripts":{"build":"node build.cjs","build:debug":"node build.cjs debug"}}"#,
    );
    write(p, "web/tsconfig.json", "{}");
    write(
        p,
        "web/build.cjs",
        r#"const fs=require("fs");
    fs.mkdirSync("dist",{recursive:true});
    fs.writeFileSync("dist/index.html",process.argv[2]||fs.readFileSync("input"));
    fs.writeFileSync("dist/.env","secret");
    console.log("build log");"#,
    );
    write(p, "web/input", "first");
    write(p, "server/package.json", r#"{"main":"app.js"}"#);
    write(p, "server/app.js", r#"console.log("ready")"#);
    let result = run(p, &["build", "--jobs=2"], true);
    let out = p.join("build");
    let web = out.join("site/web/release");
    assert_eq!(result["artifacts"][0]["type"], "ts");
    assert_eq!(fs::read(web.join("index.html")).unwrap(), b"first");
    assert!(!web.join(".env").exists());
    let api = out.join(result["artifacts"][1]["path"].as_str().unwrap());
    let output = Command::new("node")
        .arg(".")
        .current_dir(&api)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ready");
    write(p, "web/input", "second");
    write(p, "server/package.json", r#"{"main":"missing.js"}"#);
    run(p, &["build", "--jobs=2"], false);
    assert_eq!(fs::read(web.join("index.html")).unwrap(), b"first");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(out.join("build.json")).unwrap()).unwrap(),
        result
    );
    let selected = run(p, &["build", "--only=site"], true);
    assert_eq!(selected["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read(web.join("index.html")).unwrap(), b"second");
    assert!(api.join("app.js").is_file());
    run(p, &["build", "--only=site", "--debug"], true);
    assert_eq!(
        fs::read(out.join("site/web/debug/index.html")).unwrap(),
        b"debug"
    );
    assert!(!p.read_dir().unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".netba-build-")
    }));
}

#[test]
fn configuration_selection_is_explicit_and_does_not_merge_files() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(p, "go.mod", "module app");
    write(p, "package.json", r#"{"scripts":{"build":"exit 1"}}"#);
    run(p, &["build", "--check"], false);
    let selected = run(p, &["build", "--check", "--type=go"], true);
    assert_eq!(selected["type"], "go");
    write(
        p,
        "netba.json",
        r#"{"type":"go","build":{"profile":"debug","targets":["win-x64"]}}"#,
    );
    write(p, "netba.release.json", r#"{"type":"js","name":"site"}"#);
    let built = run(p, &["build", "--check"], true);
    assert_eq!(built["tasks"][0]["target"], "windows-amd64");
    assert_eq!(built["profile"], "debug");
    assert_eq!(run(p, &["release", "--check"], true)["name"], "site");
    let custom = run(
        p,
        &["build", "--build-config=netba.release.json", "--check"],
        true,
    );
    assert_eq!(custom["type"], "js");
    assert_eq!(custom["profile"], "release");
    assert_eq!(custom["tasks"][0]["target"], "web");
    for cfg in [
        r#"{"build":{"jobs":1},"jobs":2}"#,
        r#"{"build":{"profile":"oops"}}"#,
        r#"{"build":{"unknown":true}}"#,
    ] {
        write(p, "netba.json", cfg);
        run(p, &["build", "--type=go", "--check"], false);
    }
    assert!(!p.join("build").exists());
    assert!(!p.join(".netba-release.lock").exists());
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_outputs_and_input_aliases_before_build() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(p, "package.json", r#"{"scripts":{"build":"exit 1"}}"#);
    write(p, "dist/index.html", "keep");
    symlink("dist", p.join("alias")).unwrap();
    for out in ["alias", "alias/sub", "dist/sub"] {
        run(p, &["build", "--out-dir", out, "--check"], false);
    }
    assert_eq!(fs::read(p.join("dist/index.html")).unwrap(), b"keep");
    assert!(!p.join(".netba-release.lock").exists());
}

#[test]
fn list_targets_needs_no_project_and_filters_by_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    for kind in ["go", "rust", "js", "ts", "netbaui"] {
        let report = run(p, &["build", "--list-targets", "--type", kind], true);
        let entries = report["targets"].as_array().unwrap();
        assert!(!entries.is_empty());
        for item in entries {
            assert!(item["types"].as_array().unwrap().contains(&json!(kind)));
        }
        let has = |name: &str| entries.iter().any(|item| item["name"] == name);
        assert_eq!(has("web"), matches!(kind, "js" | "ts" | "netbaui"));
        assert_eq!(has("linux-mipsle"), kind == "go");
        assert_eq!(has("windows-386-gnu"), kind == "rust");
        assert_eq!(has("wasm32-wasi"), matches!(kind, "rust" | "go"));
    }
    for flag in [
        "--doctor",
        "--check",
        "--type=workspace",
        "--target=host",
        "--jobs=1",
    ] {
        run(p, &["build", "--list-targets", flag], false);
    }
    assert_eq!(fs::read_dir(p).unwrap().count(), 0);
}

#[test]
fn workspace_overrides_match_release_and_isolate_target_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(p, "api/go.mod", "module example.net/api");
    for member in ["worker", "client"] {
        write(
            p,
            &format!("{member}/Cargo.toml"),
            "[package]\nname='tool'\nversion='1.0.0'",
        );
    }
    write(
        p,
        "web/package.json",
        r#"{"scripts":{"build":"exit 1","test":"exit 1"}}"#,
    );
    write(
        p,
        "netba.json",
        r#"{
      "targets":["linux-arm64"],
      "projects":[
        {"name":"api","path":"api","go":{"compilers":{"linux-armhf":"cross-cc"}}},
        {"name":"worker","path":"worker","targets":["host"],"rust":{"linkers":{"linux-riscv64-musl":"cross-ld"}}},
        {"name":"client","path":"client"},
        {"name":"web","path":"web"}
      ]
    }"#,
    );
    for cmd in ["build", "release"] {
        let report = run(
            p,
            &[
                cmd,
                "--check",
                "--test",
                "--jobs=3",
                "--target=linux-riscv64gc-musl",
                "--project-target",
                "api=linux-armv5,linux-armv6l,linux-armv7l,wasip1-wasm,win-i686",
                "--project-target=worker=linux-riscv64-musl,wasm32-unknown-unknown",
            ],
            true,
        );
        let tasks = report["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 9);
        let step = |i: usize| tasks[i]["steps"].as_array().unwrap().last().unwrap();
        for (i, version) in ["5", "6", "7"].iter().enumerate() {
            assert_eq!(step(i)["env"]["GOARCH"], "arm");
            assert_eq!(step(i)["env"]["GOARM"], *version);
            assert!(step(i)["env"]["GOMAXPROCS"].is_string());
        }
        assert_eq!(tasks[0]["steps"][0]["args"][0], "test");
        assert_eq!(tasks[1]["steps"].as_array().unwrap().len(), 1);
        assert_eq!(step(2)["env"]["CC"], "cross-cc");
        assert_eq!(step(2)["env"]["CGO_ENABLED"], "1");
        assert!(step(3)["env"].get("CC").is_none());
        assert_eq!(step(3)["env"]["GOOS"], "wasip1");
        assert_eq!(step(3)["env"]["GOARCH"], "wasm");
        assert_eq!(step(4)["env"]["GOARCH"], "386");
        let key = "CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_LINKER";
        assert_eq!(step(5)["env"][key], "cross-ld");
        assert!(step(6)["env"].get(key).is_none());
        assert!(
            step(6)["args"]
                .as_array()
                .unwrap()
                .contains(&json!("--target=wasm32-unknown-unknown"))
        );
        assert_eq!(tasks[7]["target"], "linux-riscv64-musl");
        assert!(step(7)["env"].get(key).is_none());
        assert_ne!(
            step(5)["env"]["CARGO_TARGET_DIR"],
            step(7)["env"]["CARGO_TARGET_DIR"]
        );
        assert_eq!(tasks[8]["target"], "web");
    }
    for flags in [
        &["--project-target=api=linux-386,linux-x86"][..],
        &["--project-target=api=linux-armv5-musl"],
        &["--project-target=client=linux-mipsle"],
        &[
            "--project-target=api=host",
            "--project-target=api=linux-386",
        ],
        &["--project-target=web=host"],
        &["--project-target=none=host"],
        &["--only=client", "--project-target=api=host"],
        &["--project-target=api=host", "--all"],
        &["--project-target=api"],
        &["--project-target=api="],
        &["--doctor"],
    ] {
        let report = run(p, &[&["build", "--check"][..], flags].concat(), false);
        assert_eq!(report["error"]["code"], "NB5002");
    }
}

#[test]
fn go_rejects_incompatible_cross_compilers_and_cgo() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(p, "go.mod", "module api");
    for (target, go) in [
        ("android-armv7", json!({"cgo":false})),
        ("wasm32-web", json!({"cgo":true})),
        (
            "linux-arm64",
            json!({"compilers":{"linux-arm64":"cc"},"cgo":false}),
        ),
        (
            "linux-arm64",
            json!({"compilers":{"linux-arm64":"cc","linux-aarch64":"cc"}}),
        ),
        ("linux-arm64", json!({"compilers":{"linux-arm64":""}})),
    ] {
        write(p, "netba.json", &json!({"go":go}).to_string());
        run(p, &["build", "--target", target, "--check"], false);
    }
}

#[test]
#[ignore = "requires rustup target add wasm32-wasip1"]
fn rust_wasi_and_host_build_together() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    write(
        p,
        "Cargo.toml",
        "[package]\nname='tool'\nversion='1.0.0'\nedition='2021'",
    );
    write(p, "src/main.rs", "fn main() {}");
    write(
        p,
        "netba.json",
        r#"{"targets":["host","wasm32-wasi"],"rust":{"bins":["tool"]}}"#,
    );
    let report = run(p, &["build", "--doctor"], true);
    assert_eq!(report["projects"][0]["targets"][1]["status"], "ok");
    let result = run(p, &["build", "--jobs=2"], true);
    let file = p
        .join("build")
        .join(result["artifacts"][1]["path"].as_str().unwrap());
    assert!(file.ends_with("tool.wasm") && fs::read(file).unwrap().starts_with(b"\0asm"));
}
