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

    fn invoke(&self, name: &str, args: &[&str], expected: i32) -> Output {
        let output = Command::new(self.root.path().join(exe(name)))
            .args(args)
            .env("PATH", "")
            .env_remove("NETBA_STUDIO_BIN")
            .env("NETBA_HOME", self.file(".test-products"))
            .env("NETBAUI_RS", "unused")
            .current_dir(self.file(""))
            .output()
            .unwrap();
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

#[test]
fn content_review_protects_user_edits() {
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
