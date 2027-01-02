//! Tool probes use local fixtures so no test changes the installed toolchains.
#![cfg(unix)]
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn program(p: &Path, name: &str, body: &str) {
    let path = p.join(name);
    fs::write(
        &path,
        format!("#!/bin/sh\necho \"{name} $*\" >> probes\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn run(p: &Path, args: &[&str], success: bool) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(p)
        .env("PATH", p)
        .env_remove("CC")
        .env_remove("RUSTC")
        .env_remove("CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_GNU_LINKER")
        .args(["build", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

#[test]
fn per_project_probes_collect_errors_without_building_or_installing() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    for dir in ["api", "web", "server"] {
        fs::create_dir(p.join(dir)).unwrap();
    }
    fs::write(
        p.join("netba.json"),
        r#"{"projects":[
        {"name":"api","path":"api","targets":["linux-armv7","wasm32-web","android-386"],
         "go":{"compilers":{"linux-armv7":"cross-cc"}}},
        {"name":"web","path":"web"},
        {"name":"server","path":"server","node":{"kind":"server"}}
    ]}"#,
    )
    .unwrap();
    fs::write(p.join("api/go.mod"), "module api").unwrap();
    fs::write(
        p.join("web/package.json"),
        r#"{"packageManager":"pnpm@10","scripts":{"build":"exit 1","test":"exit 1"}}"#,
    )
    .unwrap();
    fs::write(p.join("web/tsconfig.json"), "{}").unwrap();
    fs::write(p.join("web/pnpm-lock.yaml"), "").unwrap();
    fs::write(p.join("server/package.json"), "{}").unwrap();
    program(
        p,
        "go",
        r#"case "$*" in
        version) echo 'go version go1.test' ;;
        "tool dist list -json") echo '[{"GOOS":"linux","GOARCH":"arm","CgoSupported":true},{"GOOS":"android","GOARCH":"386","CgoSupported":true}]' ;;
        *) exit 1 ;;
    esac"#,
    );
    program(p, "cross-cc", "exit 1");
    for name in ["node", "pnpm"] {
        program(p, name, r#"[ "$*" = --version ] && echo 1.0"#);
    }
    run(p, &["--check"], true);
    assert!(!p.join("api/probes").exists());
    let report = run(p, &["--doctor", "--jobs=3"], false);
    assert_eq!(report["success"], false);
    let projects = &report["projects"];
    let checks = &projects[0]["targets"];
    assert_eq!(checks[0]["status"], "ok");
    assert!(checks[0]["detail"].as_str().unwrap().contains("GOARM=7"));
    assert_eq!(checks[1]["status"], "error");
    assert!(
        checks[2]["detail"]
            .as_str()
            .unwrap()
            .contains("go.compilers")
    );
    assert_eq!(
        fs::read_to_string(p.join("api/probes")).unwrap(),
        "go version\ngo tool dist list -json\n"
    );
    assert_eq!(projects[1]["tools"]["pnpm"], "1.0");
    assert_eq!(projects[2]["tools"].as_object().unwrap().len(), 1);
    assert_eq!(projects[2]["tools"]["node"], "1.0");
    run(p, &["--doctor", "--only=web", "--test", "--install"], true);
    assert_eq!(
        fs::read_to_string(p.join("web/probes")).unwrap(),
        "node --version\npnpm --version\n".repeat(2)
    );
    assert!(!p.join("build").exists());
    assert!(!p.join(".netba-release.lock").exists());
}

#[test]
fn rust_probes_distinguish_missing_tools_std_and_linkers() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    fs::write(
        p.join("Cargo.toml"),
        "[package]\nname='cli'\nversion='1.0.0'",
    )
    .unwrap();
    fs::write(p.join("netba.json"),r#"{"targets":["linux-riscv64","wasm32-wasi","windows-386-gnu"],"rust":{"linkers":{"windows-386-gnu":"cross-ld"}}}"#).unwrap();
    let missing = run(p, &["--doctor"], false);
    assert_eq!(
        missing["projects"][0]["errors"].as_array().unwrap().len(),
        2
    );
    program(p, "cargo", "echo cargo");
    program(
        p,
        "rustc",
        r#"case "$*" in
        -vV) echo rustc; echo 'host: x86_64-unknown-linux-gnu' ;;
        "--print sysroot") pwd ;;
        *) exit 1 ;;
    esac"#,
    );
    for triple in ["riscv64gc-unknown-linux-gnu", "i686-pc-windows-gnu"] {
        let lib = p.join("lib/rustlib").join(triple).join("lib");
        fs::create_dir_all(&lib).unwrap();
        fs::write(lib.join("libstd-demo.rlib"), "").unwrap();
    }
    let report = run(p, &["--doctor"], false);
    let checks = &report["projects"][0]["targets"];
    assert_eq!(checks[0]["status"], "warning");
    assert!(
        checks[1]["detail"]
            .as_str()
            .unwrap()
            .contains("rustup target add wasm32-wasip1")
    );
    assert!(checks[2]["detail"].as_str().unwrap().contains("not found"));
    program(p, "cross-ld", "exit 1");
    let ok = run(
        p,
        &["--doctor", "--target=linux-riscv64,windows-386-gnu"],
        true,
    );
    assert_eq!(ok["projects"][0]["targets"][1]["status"], "ok");
    assert!(
        !fs::read_to_string(p.join("probes"))
            .unwrap()
            .contains("cross-ld")
    );
}
