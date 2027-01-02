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
        json!({"type":"go","targets":["linux-amd64","linux-amd64"]}),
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
    let product = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_netba"))
            .env("NETBA_HOME", p.join("home"))
            .current_dir(p)
            .args(args)
            .output()
            .unwrap()
    };
    let installed = product(&["install", "--release", "packed"]);
    assert!(installed.status.success(), "{installed:?}");
    assert_eq!(product(&["start", "hello"]).stdout, b"hello\n");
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

#[test]
fn target_plans_limit_workers_and_select_native_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("worker")).unwrap();
    fs::create_dir(root.join("api")).unwrap();
    fs::write(
        root.join("worker/Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n",
    )
    .unwrap();
    fs::write(root.join("api/go.mod"), "module example.org/app").unwrap();
    let config = json!({"name":"suite","version":"1.5.0","targets":["linux-arm64","windows-amd64"],"projects":[
        {"name":"worker","path":"worker","type":"rust","rust":{"bins":["demo"]}},
        {"name":"server","path":"api","go":{"cgo":false}}
    ]});
    fs::write(root.join("netba.release.json"), config.to_string()).unwrap();
    let plan = release(root, &["--all", "--check", "--jobs=3", "--test"], true);
    let tasks = plan["tasks"].as_array().unwrap();
    assert_eq!(plan["jobs"], 3);
    assert_eq!(tasks.len(), 4);
    assert_eq!(tasks[0]["steps"][0]["args"][0], "test");
    assert_eq!(tasks[1]["steps"].as_array().unwrap().len(), 1);
    assert_ne!(
        tasks[0]["steps"][1]["env"]["CARGO_TARGET_DIR"],
        tasks[1]["steps"][0]["env"]["CARGO_TARGET_DIR"]
    );
    assert_eq!(tasks[2]["steps"][1]["env"]["GOARCH"], "arm64");
    assert_eq!(tasks[3]["steps"][0]["env"]["GOOS"], "windows");
    assert_eq!(tasks[3]["archive"], "zip");
    let one = release(
        root,
        &["--check", "--only=worker", "--target=linux-amd64-musl"],
        true,
    );
    assert_eq!(one["tasks"].as_array().unwrap().len(), 1);
    assert!(
        one["tasks"][0]["steps"][0]["args"]
            .as_array()
            .unwrap()
            .contains(&json!("--target=x86_64-unknown-linux-musl"))
    );
    for args in [
        &["--only=absent"][..],
        &["--jobs=0"],
        &["--jobs=999"],
        &["--only=worker,worker"],
        &["--target=bad"],
        &["--target=linux-amd64", "--all"],
        &["--target=linux-amd64,"],
    ] {
        release(root, args, false);
    }
    assert!(!root.join(".netba-release.lock").exists());
    assert!(!root.join("releases").exists());
}

#[test]
fn go_cross_compiles_real_binaries_in_target_order() {
    if Command::new("go").arg("version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("go.mod"), "module example.org/demo\ngo 1.22\n").unwrap();
    fs::write(p.join("main.go"), "package main\nfunc main(){}\n").unwrap();
    let report = release(
        p,
        &[
            "cross",
            "--jobs",
            "2",
            "--target",
            "windows-arm64,linux-amd64",
            "--no-archive",
        ],
        true,
    );
    let out = p.join("cross");
    verify(&out, &report);
    assert_eq!(report["artifacts"][0]["file"], "windows-arm64/demo.exe");
    let windows = fs::read(out.join("windows-arm64/demo.exe")).unwrap();
    assert_eq!(&windows[..2], b"MZ");
    let pe = u32::from_le_bytes(windows[60..64].try_into().unwrap()) as usize;
    assert_eq!(&windows[pe..pe + 6], b"PE\0\0\x64\xaa");
    let linux = fs::read(out.join("linux-amd64/demo")).unwrap();
    assert_eq!(&linux[..4], b"\x7fELF");
    assert_eq!(&linux[18..20], &[62, 0]);

    // Linux executability must survive packaging even on a Windows runner.
    for format in ["zip", "tar.gz"] {
        let report = release(
            p,
            &[format, "--target", "linux-amd64", "--archive", format],
            true,
        );
        let archive: netba_release::Artifact =
            serde_json::from_value(report["artifacts"][0].clone()).unwrap();
        let file = fs::File::open(p.join(format).join(&archive.file)).unwrap();
        let inventory = archive
            .verified(file)
            .unwrap()
            .extract(&p.join(format!("app-{format}")))
            .unwrap();
        assert_eq!(inventory.executables, "demo\n");
    }
}

fn write_package(root: &Path, data: Value, code: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("package.json"), data.to_string()).unwrap();
    fs::write(root.join("index.js"), code).unwrap();
}

#[test]
fn service_runs_in_isolation_with_only_production_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let deployment = tempfile::tempdir().unwrap();
    let out = deployment.path().join("isolated");
    write_package(
        p,
        json!({"name":"app","version":"1.0.0","main":"index.js",
        "dependencies":{"@app/core":"1","lib":"1"},"devDependencies":{"unused":"1"},
        "optionalDependencies":{"missing":"1"},"scripts":{"postinstall":"exit 1"}}),
        "console.log(require('@app/core') + require('lib'))",
    );
    fs::write(
        p.join("netba.release.json"),
        r#"{"node":{"kind":"server"}}"#,
    )
    .unwrap();
    let modules = p.join("node_modules");
    write_package(
        &modules.join("@app/core"),
        json!({"name":"@app/core","dependencies":{"lib":"2","shared":"1"}}),
        "module.exports=require('lib')+require('shared')",
    );
    write_package(
        &modules.join("@app/core/node_modules/lib"),
        json!({"name":"lib","version":"2.0.0"}),
        "module.exports='nested-'",
    );
    write_package(
        &modules.join("lib"),
        json!({"name":"lib","version":"1.0.0"}),
        "module.exports='root'",
    );
    write_package(
        &modules.join("unused"),
        json!({"name":"unused"}),
        "module.exports=0",
    );
    let failed = release(p, &["failed", "--no-archive"], false);
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("shared")
    );
    assert!(!p.join("failed").exists());
    write_package(
        &modules.join("shared"),
        json!({"name":"shared"}),
        "module.exports='shared-'",
    );
    fs::write(modules.join("shared/.env.local"), "excluded").unwrap();
    let report = release(p, &[out.to_str().unwrap(), "--no-archive"], true);
    verify(&out, &report);
    assert!(!out.join("node_modules/unused").exists());
    assert!(!out.join("node_modules/shared/.env.local").exists());
    let pkg: Value = serde_json::from_slice(&fs::read(out.join("package.json")).unwrap()).unwrap();
    assert!(pkg.get("devDependencies").is_none());
    assert_eq!(pkg["scripts"], json!({"start":"node ./index.js"}));
    let run = Command::new("node")
        .arg(".")
        .current_dir(out)
        .env_remove("NODE_PATH")
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().trim(),
        "nested-shared-root"
    );
}

#[test]
fn joint_release_is_atomic_and_only_skips_unselected_builds() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["alpha", "beta"] {
        write_package(&root.join(name), json!({"name":name}), "console.log('ok')");
    }
    fs::write(
        root.join("netba.release.json"),
        json!({"name":"suite","projects":[
            {"name":"alpha","path":"alpha","node":{"kind":"server"}},
            {"name":"beta","path":"beta","node":{"kind":"server","entry":"missing.js"}}
        ]})
        .to_string(),
    )
    .unwrap();
    release(root, &["out", "--jobs=2"], false);
    assert!(!root.join("out").exists());
    let part = release(root, &["part", "--only", "alpha", "--no-archive"], true);
    verify(&root.join("part"), &part);
    assert!(!root.join("part/beta").exists());
    fs::write(root.join("beta/missing.js"), "console.log('ok')").unwrap();
    let full = release(
        root,
        &[
            "out",
            "--jobs=2",
            "--only=beta,alpha",
            "--release-version=2.0.0",
        ],
        true,
    );
    assert_eq!(full["type"], "workspace");
    assert_eq!(full["version"], "2.0.0");
    assert_eq!(full["artifacts"][0]["project"], "alpha");
    assert_eq!(full["artifacts"][1]["project"], "beta");
    verify(&root.join("out"), &full);
    release(root, &["out"], false);
    verify(&root.join("out"), &full);
}

#[test]
fn typescript_service_keeps_compiled_tree_and_workspace_production_modules() {
    let workspace = tempfile::tempdir().unwrap();
    let p = workspace.path();
    let api = p.join("api");
    fs::create_dir(&api).unwrap();
    let manager = if cfg!(windows) || Command::new("npm").arg("--version").output().is_ok() {
        "npm"
    } else {
        "pnpm"
    };
    fs::write(api.join("tsconfig.json"), "{}").unwrap();
    fs::write(api.join("package.json"),json!({"type":"module","name":"api","dependencies":{"greeting":"1"},"scripts":{"compile":"node build.cjs"}}).to_string()).unwrap();
    fs::write(api.join("build.cjs"),r#"const fs=require('node:fs')
fs.mkdirSync('dist')
fs.writeFileSync('dist/api.js',"import message from 'greeting'; import {name} from './config.js'; console.log(message+name)")
fs.writeFileSync('dist/config.js',"export const name='Netba'")
"#).unwrap();
    write_package(
        &p.join("node_modules/greeting"),
        json!({"name":"greeting"}),
        "module.exports='hello '",
    );
    fs::write(p.join("netba.release.json"),json!({"projects":[{"path":"api","name":"api","node":{"kind":"server","packageManager":manager,"buildScript":"compile","output":"dist","entry":"dist/api.js"}}]}).to_string()).unwrap();
    let isolated = tempfile::tempdir().unwrap();
    let out = isolated.path().join("out");
    let report = release(p, &[out.to_str().unwrap(), "--no-archive"], true);
    verify(&out, &report);
    let target = report["artifacts"][0]["target"].as_str().unwrap();
    let app = out.join("api").join(target);
    assert!(app.join("dist/config.js").is_file());
    assert!(!app.join("build.cjs").exists());
    let run = Command::new("node")
        .arg(".")
        .current_dir(app)
        .env_remove("NODE_PATH")
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), "hello Netba");
}

#[cfg(unix)]
#[test]
fn installed_package_links_must_stay_in_the_dependency_store() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_package(
        root,
        json!({"name":"service","dependencies":{"linked":"1"}}),
        "console.log(require('linked'))",
    );
    fs::write(
        root.join("netba.release.json"),
        r#"{"node":{"kind":"server"}}"#,
    )
    .unwrap();
    let modules = root.join("node_modules");
    let store = modules.join(".pnpm/linked@1/node_modules/linked");
    write_package(&store, json!({"name":"linked"}), "module.exports='linked'");
    symlink(&store, modules.join("linked")).unwrap();
    release(root, &["valid", "--no-archive"], true);
    let result = root.join("valid/node_modules/linked");
    assert!(!result.is_symlink());
    assert!(result.join("index.js").is_file());
    fs::remove_file(modules.join("linked")).unwrap();
    symlink(root, modules.join("linked")).unwrap();
    let report = release(root, &["bad"], false);
    assert!(
        report["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outside workspace")
    );
    assert!(!root.join("bad").exists());
}

#[test]
fn rejects_conflicting_or_out_of_tree_members_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("api")).unwrap();
    fs::write(root.join("api/go.mod"), "module api").unwrap();
    for members in [
        json!([{"name":"api","path":"api"},{"name":"API","path":"other"}]),
        json!([{"name":"api","path":"api"},{"name":"other","path":"./api"}]),
        json!([{"name":"api","path":"../api"}]),
        json!([{"name":"api","path":"api","projects":[]}]),
        json!([{"name":"api","path":"api","version":"1"}]),
        json!([{"name":"api","path":"api","targets":["linux-amd64","web"]}]),
    ] {
        fs::write(
            root.join("netba.release.json"),
            json!({"projects":members}).to_string(),
        )
        .unwrap();
        assert_eq!(release(root, &["bad"], false)["error"]["code"], "NB5002");
    }
    assert!(!root.join(".netba-release.lock").exists());
    assert!(!root.join("bad").exists());
}
