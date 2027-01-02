//! Offline plans must work without any of the selected tools on PATH.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str], ok: bool) -> Value {
    let (success, report) = invoke(root, args);
    assert_eq!(success, ok, "{args:?} {report}");
    report
}

fn invoke(root: &Path, args: &[&str]) -> (bool, Value) {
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
    let report = serde_json::from_str(&text).unwrap_or_else(|e| {
        panic!(
            "{args:?} {e} {text} {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), report)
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

#[test]
fn workspace_plans_select_roles_and_ignore_build_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["api", "web"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(
            root.join(name).join("package.json"),
            r#"{"scripts":{"dev":"node app.js"}}"#,
        )
        .unwrap();
    }
    fs::write(root.join("netba.json"),r#"{
      "dev":{"port":8900,"jobs":2,"debounce":250},
      "projects":[{"name":"api","path":"api","node":{"kind":"server"},"dependsOn":["web"],"dev":{"port":8800}},
                  {"name":"web","path":"web","dev":{"role":"frontend","debounce":200}}]
    }"#).unwrap();
    let full = run(root, &["--check", "--jobs", "1", "--port", "9101"], true);
    assert_eq!(full["jobs"], 1);
    assert_eq!(full["gateway"]["address"], "127.0.0.1:9101");
    assert_eq!(full["gateway"]["routes"][0]["target"], "api");
    assert_eq!(full["gateway"]["routes"][1]["target"], "web");
    assert_eq!(full["projects"][0]["debounce"], 250);
    assert_eq!(full["projects"][1]["debounce"], 200);
    for flags in [
        &["--backend"][..],
        &["--only", "api"],
        &["--exclude", "web"],
    ] {
        let plan = run(root, &[&["--check"][..], flags].concat(), true);
        assert_eq!(plan["projects"].as_array().unwrap().len(), 1);
        assert_eq!(plan["projects"][0]["name"], "api");
        assert_eq!(plan["projects"][0]["role"], "backend");
        assert!(plan["gateway"]["routes"][1]["address"].is_null());
    }
    let web = run(root, &["--frontend", "--no-gateway", "--check"], true);
    assert!(web["gateway"].is_null());
    assert_eq!(web["projects"][0]["name"], "web");
    for flags in [
        &["--only", "web,web"][..],
        &["--only", "api", "--exclude", "api"],
        &["--only", "missing"],
        &["--frontend", "--backend"],
        &["--jobs", "0"],
        &["--port", "8800"],
    ] {
        run(root, &[&["--check"][..], flags].concat(), false);
    }
    for proxy in [
        r#"{"/":"http://example.com"}"#,
        r#"{"bad":"api"}"#,
        r#"{"/a/../b":"api"}"#,
        r#"{"/":{"target":"web","unknown":true}}"#,
    ] {
        fs::write(
            root.join("netba.json"),
            format!(r#"{{"dev":{{"proxy":{proxy}}},"projects":[{{"name":"api","path":"api"}}]}}"#),
        )
        .unwrap();
        run(root, &["--check"], false);
    }
    assert!(!root.join(".netba-release.lock").exists());
}

#[test]
fn workspace_assigns_vite_a_stable_port_even_when_an_earlier_member_is_excluded() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["docs", "web"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(
            root.join(name).join("package.json"),
            r#"{"scripts":{"dev":"vite"}}"#,
        )
        .unwrap();
    }
    fs::write(
        root.join("netba.json"),
        r#"{
          "dev":{"proxy":{},"port":5174},
          "projects":[{"name":"docs","path":"docs"},{"name":"web","path":"web"}]
        }"#,
    )
    .unwrap();
    let plan = run(root, &["--only", "web", "--check"], true);
    assert!(plan["gateway"].is_null());
    let web = &plan["projects"][0];
    assert_eq!(web["port"], 5174);
    assert_eq!(web["watchMode"], "delegate");
    assert_eq!(
        web["steps"][0]["args"],
        serde_json::json!([
            "run",
            "dev",
            "--",
            "--host",
            "127.0.0.1",
            "--port",
            "5174",
            "--strictPort"
        ])
    );
}

#[test]
fn development_graph_expands_selection_and_validates_before_launch() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["web", "api", "db", "other"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(
            root.join(name).join("package.json"),
            r#"{"scripts":{"dev":"node app.js"}}"#,
        )
        .unwrap();
    }
    let config = json!({
        "dev":{"restart":{"maxRetries":5},"readyTimeoutMs":8000},
        "projects":[
            {"name":"web","path":"web","dev":{"dependsOn":["api","db"]}},
            {"name":"api","path":"api","dev":{"role":"backend","dependsOn":["db"],"health":{"type":"http","path":"/ready"},"restart":{"maxRetries":1}}},
            {"name":"db","path":"db","dev":{"role":"backend","readyTimeoutMs":6000}},
            {"name":"other","path":"other","dev":{"role":"worker"}}
        ]
    });
    let save = |c: &Value| fs::write(root.join("netba.json"), c.to_string()).unwrap();
    save(&config);
    for selector in [&["--frontend"][..], &["--only", "web"]] {
        let p = run(root, &[&["--check"][..], selector].concat(), true);
        let projects = p["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 3);
        assert_eq!(
            projects
                .iter()
                .map(|v| v["level"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [2, 1, 0]
        );
        assert_eq!(projects[0]["dependsOn"], json!(["api", "db"]));
        assert_eq!(projects[1]["health"]["type"], "http");
        assert_eq!(projects[2]["health"]["type"], "tcp");
        assert_eq!(projects[1]["readyTimeoutMs"], 8000);
        assert_eq!(projects[2]["readyTimeoutMs"], 6000);
        assert_eq!(projects[1]["restart"]["maxRetries"], 1);
        assert_eq!(projects[2]["restart"]["maxRetries"], 5);
    }
    let all = run(root, &["--wait", "--check"], true);
    assert_eq!(all["wait"], true);
    assert_eq!(all["projects"][0]["health"]["type"], "tcp");
    assert_eq!(all["projects"][1]["health"]["type"], "http");
    assert!(all["projects"][3]["health"].is_null());
    let p = run(
        root,
        &["--check", "--ready-timeout", "999", "--no-restart"],
        true,
    );
    assert_eq!(p["projects"][2]["readyTimeoutMs"], 999);
    assert_eq!(p["projects"][1]["restart"]["maxRetries"], 0);
    for flags in [
        &["--frontend", "--exclude", "db"][..],
        &["--ready-timeout", "0"],
        &["--no-restart=false"],
    ] {
        run(root, &[&["--check"][..], flags].concat(), false);
    }
    for dev in [
        json!({"dependsOn":["web"]}),
        json!({"dependsOn":["db"]}),
        json!({"dependsOn":["unknown"]}),
        json!({"dependsOn":["api","api"]}),
        json!({"health":{"type":"http","path":"http://example.com/"}}),
        json!({"health":{"type":"tcp","path":"/"}}),
        json!({"health":{"type":"http","path":"//other"}}),
        json!({"health":{"intervalMs":0}}),
        json!({"health":{"failures":0}}),
        json!({"health":{"timeoutMs":0}}),
        json!({"restart":{"maxRetries":101}}),
        json!({"restart":{"delayMs":200,"maxDelayMs":100}}),
        json!({"role":"worker","health":{"type":"tcp"}}),
    ] {
        let mut invalid = config.clone();
        invalid["projects"][2]["dev"] = dev;
        save(&invalid);
        run(root, &["--check"], false);
    }
}

#[test]
fn profiles_select_and_redact_service_plans_without_docker() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(root.join("index.js"), "").unwrap();
    fs::write(root.join(".env"), "export DB_SECRET='a-private-value'\n").unwrap();
    fs::write(root.join("netba.json"),r#"{
      "name":"app",
      "dev":{"defaultEnvironment":"local","envFile":".env","env":{"BASE":"hidden-value"},
        "services":{
           "db":{"type":"mysql","env":{"MYSQL_ROOT_PASSWORD":"${DB_SECRET}"}},
           "cache":{"type":"redis","persist":false},
           "other":{"type":"docker","image":"test/image:1","containerPort":8000,"command":["hidden-flag"],"dependsOn":["cache"]}
        },
        "environments":{"local":{},"ci":{"port":9012,"services":{"db":{"port":13306},"other":null}}}
      }
    }"#).unwrap();
    let local = run(root, &["--check"], true);
    let projects = local["projects"].as_array().unwrap();
    assert_eq!(local["environment"], "local");
    assert_eq!(projects.len(), 4);
    assert_eq!(projects[0]["level"], 2);
    assert_eq!(projects[1]["health"]["type"], "redis");
    assert!(projects[1]["container"]["volume"].is_null());
    assert_eq!(projects[2]["container"]["image"], "mysql:8.4");
    assert_eq!(projects[2]["health"]["type"], "mysql");
    assert_eq!(projects[3]["container"]["publish"], "127.0.0.1:8000:8000");
    for secret in ["a-private-value", "hidden-value", "hidden-flag"] {
        assert!(!local.to_string().contains(secret));
    }
    let ci = run(root, &["--check", "--env=ci", "--port", "9001"], true);
    assert_eq!(ci["projects"][0]["port"], 9001);
    assert_eq!(
        ci["projects"][2]["container"]["publish"],
        "127.0.0.1:13306:3306"
    );
    assert_ne!(
        ci["projects"][2]["container"]["volume"],
        projects[2]["container"]["volume"]
    );
    assert_eq!(ci["projects"].as_array().unwrap().len(), 3);
    let only = run(root, &["--check", "--only", "other"], true);
    assert_eq!(only["projects"].as_array().unwrap().len(), 2);
    // Windows can resolve docker.exe even with an empty child PATH.
    let (success, doctor) = invoke(root, &["--doctor", "--only", "db"]);
    assert_eq!(doctor["success"], success);
    let tool = &doctor["projects"][0];
    assert_eq!(tool["name"], "docker");
    if success {
        assert!(
            tool["tools"]["docker"]
                .as_str()
                .is_some_and(|v| !v.is_empty())
        );
    } else {
        assert!(
            tool["errors"][0]
                .as_str()
                .is_some_and(|e| e.contains("docker"))
        );
    }
    for flags in [
        &["--env", "unknown"][..],
        &["--env", "local", "--env", "ci"],
        &["--exclude", "db"],
        &["--port", "3306"],
    ] {
        run(root, &[&["--check"][..], flags].concat(), false);
    }
}

#[test]
fn invalid_service_settings_and_environment_values_fail_before_start() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(root.join("index.js"), "").unwrap();
    fs::write(root.join(".bad"), "TOKEN='sensitive\n").unwrap();
    for dev in [
        r#"{"envFile":".bad"}"#,
        r#"{"env":{"NETBA_CACHE_TOKEN":"sensitive"}}"#,
        r#"{"env":{"KEY":123}}"#,
        r#"{"env":{"KEY":"${NO_SUCH_NETBA_TEST_VARIABLE}"}}"#,
        r#"{"services":{"db":{"type":"mysql"}}}"#,
        r#"{"services":{"app":{"type":"redis"}}}"#,
        r#"{"services":{"db":{"type":"redis","dependsOn":["app"]}}}"#,
        r#"{"services":{"db":{"type":"docker","image":"--privileged","containerPort":80}}}"#,
        r#"{"services":{"db":{"type":"docker","image":"demo","containerPort":80,"persist":true}}}"#,
        r#"{"services":{"db":{"type":"redis","host":"0.0.0.0"}}}"#,
        r#"{"services":{"db":{"type":"redis","dataDir":"/data,src=/etc"}}}"#,
    ] {
        fs::write(
            root.join("netba.json"),
            format!(r#"{{"name":"app","dev":{dev}}}"#),
        )
        .unwrap();
        let err = run(root, &["--check"], false);
        assert!(!err.to_string().contains("sensitive"));
    }
}

#[test]
fn workspace_filters_transitive_containers_before_loading_their_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for member in ["api", "web"] {
        fs::create_dir(root.join(member)).unwrap();
        fs::write(root.join(member).join("package.json"), "{}").unwrap();
        fs::write(root.join(member).join("index.js"), "").unwrap();
    }
    fs::write(root.join("netba.json"),r#"{
      "dev":{"services":{"db":{"type":"mysql","envFile":"mysql.env"},"cache":{"type":"redis","dependsOn":["db"]}}},
      "projects":[{"name":"api","path":"api","dev":{"role":"backend","dependsOn":["cache"]}},{"name":"web","path":"web"}]
    }"#).unwrap();
    let web = run(root, &["--check", "--frontend"], true);
    assert_eq!(web["projects"].as_array().unwrap().len(), 1);
    run(root, &["--check", "--backend"], false);
    fs::write(root.join("mysql.env"), "MYSQL_ROOT_PASSWORD=secret").unwrap();
    let api = run(root, &["--check", "--only", "api"], true);
    assert_eq!(api["projects"][0]["level"], 2);
    assert_eq!(api["projects"].as_array().unwrap().len(), 3);
    assert_eq!(
        api["projects"][0]["envKeys"],
        serde_json::json!(["NETBA_SERVICE_CACHE_HOST", "NETBA_SERVICE_CACHE_PORT"])
    );
    run(root, &["--check", "--backend", "--exclude", "db"], false);
}

#[test]
fn ssh_development_is_explicit_validated_and_offline_during_planning() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(root.join("index.js"), "").unwrap();
    fs::write(root.join("netba.json"),r#"{"name":"api","dev":{"port":9030,"env":{"PUBLIC":"example-only","KEY":"secret-value"},"remote":{"port":9031,"forward":["9230:9229"]}}}"#).unwrap();
    assert!(run(root, &["--check"], true).get("remote").is_none());
    let plan = run(
        root,
        &[
            "--remote",
            "user@dev:/srv/dev",
            "--check",
            "--forward",
            "3000:3001",
            "--reverse",
            "6300:6301",
            "--remote-env",
            "PUBLIC",
        ],
        true,
    );
    let remote = &plan["remote"];
    assert_eq!(remote["host"], "user@dev");
    assert_eq!(remote["envKeys"], serde_json::json!(["PUBLIC"]));
    assert_eq!(
        remote["forward"][0],
        serde_json::json!({"local":9030,"remote":9031})
    );
    assert_eq!(remote["forward"].as_array().unwrap().len(), 3);
    assert_eq!(remote["reverse"][0]["remote"], 6301);
    assert_eq!(plan["health"]["type"], "tcp");
    assert!(!plan.to_string().contains("secret-value"));
    assert!(!plan.to_string().contains("example-only"));
    for args in [
        &["--forward", "1111:2222"][..],
        &["--remote", "-bad:/srv"],
        &["--remote", "dev:/srv/../root"],
        &["--remote", "dev:/srv;echo"],
        &["--remote", "dev:relative"],
        &["--remote", "dev:/srv", "--remote-bin", "netba other"],
        &["--remote", "dev:/srv", "--remote-env", "PATH"],
        &["--remote", "dev:/srv", "--remote-only", "missing"],
        &["--remote", "dev:/srv", "--forward", "9230:9000"],
        &["--remote", "dev:/srv", "--reverse", "9000:9031"],
        &["--remote", "dev:/srv", "--forward", "0:9000"],
        &["--remote", "dev:/srv", "--host", "0.0.0.0"],
    ] {
        run(root, &[&["--check"][..], args].concat(), false);
    }
}

#[test]
fn ssh_workspace_checks_local_and_remote_ports_before_startup() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for name in ["api", "web"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("package.json"), "{}").unwrap();
        fs::write(root.join(name).join("index.js"), "").unwrap();
    }
    fs::write(root.join("netba.json"),r#"{
      "dev":{"services":{"db":{"type":"redis"}}},
      "projects":[{"name":"api","path":"api","dev":{"dependsOn":["db"],"role":"backend","remote":{"port":3001}}},
                  {"name":"web","path":"web","dev":{"remote":{"port":3001}}}]
    }"#).unwrap();
    let args = ["--check", "--remote", "dev:/srv"];
    run(root, &args, false);
    let api = [&args[..], &["--remote-only", "api"]].concat();
    for port in ["8080:8000", "5173:8000", "6379:8000"] {
        run(
            root,
            &[api.as_slice(), &["--forward", port]].concat(),
            false,
        );
    }
    let p = run(
        root,
        &[api.as_slice(), &["--reverse", "6379:16379"]].concat(),
        true,
    );
    assert_eq!(
        p["projects"][0]["remote"]["envKeys"],
        serde_json::json!(["NETBA_SERVICE_DB_HOST", "NETBA_SERVICE_DB_PORT"])
    );
    assert!(p["projects"][1].get("remote").is_none());
    assert!(p["projects"][2].get("remote").is_none());
}
