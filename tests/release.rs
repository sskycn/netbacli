//! End-to-end builds use dependency-free temporary projects.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn release(root: &Path, args: &[&str], ok: bool) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(root)
        .args(["release", "--json"])
        .args(args)
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_NET_OFFLINE", "true")
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .env("CI", "true")
        .env("NO_UPDATE_NOTIFIER", "1")
        .env("pnpm_config_offline", "true")
        .env("npm_config_offline", "true")
        .env("npm_config_update_notifier", "false")
        .output()
        .unwrap();
    assert_eq!(result.status.success(), ok, "{args:?}: {result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

fn verify(out: &Path, report: &Value) {
    let saved: Value =
        serde_json::from_slice(&fs::read(out.join("release.json")).unwrap()).unwrap();
    assert_eq!(&saved, report);
    let mut sums = String::new();
    for a in report["artifacts"].as_array().unwrap() {
        let file = a["file"].as_str().unwrap();
        let bytes = fs::read(out.join(file)).unwrap();
        let hex = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join("");
        assert_eq!(a["sha256"], hex);
        assert_eq!(a["size"], bytes.len());
        sums.push_str(&format!("{hex}  {file}\n"));
    }
    assert_eq!(
        fs::read_to_string(out.join("checksums.sha256")).unwrap(),
        sums
    );
}

#[test]
fn planning_is_read_only_explicit_and_strict() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("go.mod"), "module example.org/service\n").unwrap();
    fs::write(p.join("package.json"), r#"{"scripts":{"build":"exit 1"}}"#).unwrap();
    assert_eq!(release(p, &["--check"], false)["error"]["code"], "NB5002");
    let plan = release(
        p,
        &[
            "--type=go",
            "--check",
            "--release-version",
            "1.2.0",
            "--test",
        ],
        true,
    );
    assert_eq!(plan["name"], "service");
    assert_eq!(plan["steps"][0]["args"][0], "test");
    assert_eq!(plan["version"], "1.2.0");
    assert_eq!(fs::read_dir(p).unwrap().count(), 2);
    for args in [
        &["--archive", "zip", "--no-archive"][..],
        &["--type", "go", "--type=js"],
        &["--type", "go", "--release-version=../escape"],
        &["--type=go", "--port", "1234"],
        &["--type=js", "--install"],
        &["--project="],
    ] {
        assert_eq!(release(p, args, false)["error"]["code"], "NB5002");
    }
    for invalid in [
        json!({"schemaVersion":2}),
        json!({"unknown":1}),
        json!({"type":"js","node":{"output":"../other"}}),
        json!({"type":"go","targets":["linux-amd64","darwin-arm64"]}),
        json!({"type":"go","include":[".env"]}),
        json!({"projects":[]}),
    ] {
        fs::write(p.join("netba.release.json"), invalid.to_string()).unwrap();
        release(p, &["--check"], false);
    }
    assert!(!p.join("releases").exists());
}

#[test]
fn rust_collects_cargo_artifacts_and_preserves_existing_versions() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::create_dir(p.join("src")).unwrap();
    fs::write(
        p.join("Cargo.toml"),
        "[package]\nname='hello'\nversion='2.3.4'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    fs::write(p.join("src/main.rs"), r#"fn main(){println!("hello");}"#).unwrap();
    fs::write(p.join("LICENSE"), "sample").unwrap();
    fs::write(
        p.join("netba.release.json"),
        r#"{"include":["LICENSE"],"rust":{"bins":["hello"]}}"#,
    )
    .unwrap();
    let report = release(p, &["--test", "--no-archive"], true);
    let out = p.join("releases/v2.3.4");
    verify(&out, &report);
    let binary = out.join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(Command::new(&binary).output().unwrap().stdout, b"hello\n");
    assert_eq!(release(p, &[], false)["error"]["code"], "NB5001");
    verify(&out, &report);
    let archive = release(p, &["packed", "--archive=tar.gz"], true);
    verify(&p.join("packed"), &archive);
    assert!(
        archive["artifacts"][0]["file"]
            .as_str()
            .unwrap()
            .ends_with(".tar.gz")
    );
}

#[test]
fn go_command_injects_version_and_runs() {
    if Command::new("go").arg("version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::create_dir_all(p.join("cmd/agent")).unwrap();
    fs::write(p.join("go.mod"), "module example.org/service\n\ngo 1.22\n").unwrap();
    fs::write(
        p.join("cmd/agent/main.go"),
        r#"package main
import "fmt"
var version string
func main(){fmt.Print(version)}
"#,
    )
    .unwrap();
    fs::write(
        p.join("custom.json"),
        r#"{"go":{"cgo":false,"ldflags":["-X","main.version=${version}"]}}"#,
    )
    .unwrap();
    let result = release(
        p,
        &[
            "out",
            "--release-version=3.2.1",
            "--release-config",
            "custom.json",
            "--no-archive",
        ],
        true,
    );
    verify(&p.join("out"), &result);
    assert_eq!(result["name"], "agent");
    let binary = p.join(format!("out/agent{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(Command::new(binary).output().unwrap().stdout, b"3.2.1");
}

#[test]
fn javascript_and_typescript_build_static_files_and_clean_up_failures() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let manager = if cfg!(windows) || Command::new("npm").arg("--version").output().is_ok() {
        "npm"
    } else {
        "pnpm"
    };
    let pkg = json!({"name":"@acme/app","version":"1.0.0","scripts":{"build":"node build.cjs","test":"node --version"}});
    fs::write(p.join("package.json"), pkg.to_string()).unwrap();
    fs::write(
        p.join("netba.release.json"),
        json!({"node":{"packageManager":manager,"output":"web"}}).to_string(),
    )
    .unwrap();
    fs::write(
        p.join("build.cjs"),
        r#"const fs=require('node:fs')
console.log('build log')
fs.mkdirSync('web',{recursive:true})
fs.writeFileSync('web/index.html','hello')
fs.writeFileSync('web/.env.local','private')
fs.writeFileSync('web/sign.key','private')
"#,
    )
    .unwrap();
    release(p, &["web/bad", "--check"], false);
    let first = release(p, &["--test", "--no-archive"], true);
    assert_eq!(first["type"], "js");
    assert_eq!(first["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(first["artifacts"][0]["file"], "index.html");
    verify(&p.join("releases/v1.0.0"), &first);
    fs::write(p.join("tsconfig.json"), "{}").unwrap();
    let zip = release(p, &["packed", "--archive=zip"], true);
    assert_eq!(zip["type"], "ts");
    assert_eq!(zip["artifacts"][0]["file"], "acme-app-1.0.0-web.zip");
    verify(&p.join("packed"), &zip);
    fs::write(p.join("build.cjs"), "process.exit(1)").unwrap();
    release(p, &["broken"], false);
    assert!(!p.join("broken").exists());
    assert!(!fs::read_dir(p).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".netba-release-")
    }));
}

#[test]
fn node_scripts_and_install_flags_are_planned_without_running_tools() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(
        p.join("package.json"),
        r#"{"version":"2.0.0","scripts":{"bundle":"exit 1"}}"#,
    )
    .unwrap();
    fs::write(
        p.join("netba.release.json"),
        r#"{"version":"3.0.0","node":{"buildScript":"bundle"}}"#,
    )
    .unwrap();
    for (name, lock, install) in [
        ("npm", "package-lock.json", "ci"),
        ("pnpm", "pnpm-lock.yaml", "install"),
        ("yarn", "yarn.lock", "install"),
        ("bun", "bun.lock", "install"),
    ] {
        fs::write(p.join(lock), "").unwrap();
        let plan = release(p, &["--check", "--install"], true);
        assert_eq!(plan["version"], "3.0.0");
        assert_eq!(plan["steps"][0]["program"], name);
        assert_eq!(plan["steps"][0]["args"][0], install);
        assert_eq!(plan["steps"][1]["args"], json!(["run", "bundle"]));
        fs::remove_file(p.join(lock)).unwrap();
    }
    fs::write(p.join("yarn.lock"), "").unwrap();
    fs::write(p.join("pnpm-lock.yaml"), "").unwrap();
    release(p, &["--check"], false);
    fs::write(
        p.join("package.json"),
        r#"{"packageManager":"pnpm@10.0.0","scripts":{"bundle":"exit 1"}}"#,
    )
    .unwrap();
    let plan = release(p, &["--check", "--release-version=4.0.0"], true);
    assert_eq!(plan["steps"][0]["program"], "pnpm");
    assert_eq!(plan["version"], "4.0.0");
    assert!(!p.join(".netba-release.lock").exists());
}

#[test]
fn git_version_uses_the_exact_tag_then_a_commit_id() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("go.mod"), "module sample").unwrap();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(p)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", p.join("empty"))
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    git(&["init"]);
    git(&["commit", "--allow-empty", "-m", "test"]);
    let first = release(p, &["--check"], true);
    assert_eq!(
        first["version"],
        format!("dev-{}", &first["commit"].as_str().unwrap()[..8])
    );
    git(&["tag", "v1.2.3"]);
    assert_eq!(release(p, &["--check"], true)["version"], "1.2.3");
}
