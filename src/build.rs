//! Shared build/release arguments and dispatch to the embedded UI adapter.
use crate::{
    cli::{self, Action, Globals},
    ui,
};
use netba_build::{Archive, CacheMode, Kind, Options, Profile};
use netba_tools::{Command, ProjectOptions};
use std::{collections::HashSet, path::PathBuf, process::ExitCode};

const HELP: &str = "netba build [options]

Build trusted Rust, Go, JS, TS and NetbaUI projects.
  --project DIR            Project root (default current directory)
  --type rust|go|js|ts|netbaui   Resolve ambiguous projects
  --build-config FILE      Relative to project (netba.json or netba.release.json)
  --debug | --release      Select a profile (default release)
  --profile debug|release  Equivalent named profile
  --out-dir DIR            Output root (build, or the standalone UI site directory)
  --target OS-ARCH,...     Override native targets, e.g. linux-amd64,linux-arm64
  --project-target NAME=OS-ARCH,...   Override one native member (repeatable)
  --all                    Require configured targets for selected native projects
  --only NAME,...          Select workspace members
  --jobs N                 Concurrent tasks (1-64, default up to 4)
  --install                Install locked Node dependencies before building
  --test                   Run tests once per project
  --remote-cache STORE     Shared directory, HTTPS base URL or HOST:/path
  --cache-namespace NAME   Isolate products by project and toolchain
  --cache-read-only        Download only
  --cache-required         Fail on cache transport or integrity errors
  --worker HOST:/project   Dispatch tasks (repeatable, or local)
  --sync-source            Send task sources to an isolated worker directory
  --sync-incremental       Reuse source files by digest on trusted workers
  --worker-pool FILE       Load a named worker pool and balance dynamically
  --schedule MODE          round-robin (default), smart or dynamic
  --progress[=plain|json]  Live task events on stderr
  --progress-file FILE     New JSON Lines event log outside the project
  --cache-max-age DAYS     Prune old snapshots after successful builds
  --cache-max-size MIB     Limit retained cache size in MiB
  --cache-max-entries N    Limit retained snapshots or source blobs
  --worker-retries N       Extra remote attempts (0-5, default 1)
  --worker-fallback        Build locally after remote attempts fail
  --shard I/N              Build one CI partition (1-based) with dependencies
  --incremental            Reuse verified outputs and cache fresh builds
  --rebuild                Refresh cache entries without reading them
  --no-cache               Disable the shared build cache
  --list-targets           List supported platforms (optional --type, no project)
  --doctor                 Inspect selected tools and targets without building
  --check                  Preview the plan without running builds or writing
  --json                   Write a structured result to stdout

netba build pool FILE list
netba build pool FILE add NAME ADDRESS [SLOTS [WEIGHT]]
netba build pool FILE set NAME SLOTS WEIGHT
netba build pool FILE enable|disable|remove NAME

Standalone NetbaUI supports --manifest and --analyze. See netba ui --help.
Use netba release for versioned archives and checksums.";

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Run,
    Check,
    List,
    Doctor,
}

pub(crate) fn parse(
    args: &[String],
    release: bool,
) -> Result<(Options, Mode, cli::Invocation), String> {
    let mut request = Options::default();
    let mut mode = Mode::Run;
    let mut seen = HashSet::new();
    let mut rest = vec![];
    let mut args = args.iter().cloned().peekable();
    while let Some(arg) = args.next() {
        if arg == "--" {
            rest.push(arg);
            rest.extend(args);
            break;
        }
        let (key, inline) = cli::split_option(&arg);
        let shared = matches!(
            key,
            "--type"
                | "--project"
                | "--jobs"
                | "--all"
                | "--target"
                | "--project-target"
                | "--only"
                | "--check"
                | "--remote-cache"
                | "--cache-namespace"
                | "--cache-read-only"
                | "--cache-required"
                | "--worker"
                | "--worker-fallback"
                | "--sync-source"
                | "--sync-incremental"
                | "--progress"
                | "--progress-file"
                | "--worker-pool"
                | "--cache-max-age"
                | "--cache-max-size"
                | "--cache-max-entries"
                | "--schedule"
                | "--worker-retries"
                | "--incremental"
                | "--no-cache"
                | "--rebuild"
                | "--test"
                | "--install"
        );
        let specific = if release {
            matches!(
                key,
                "--release-config"
                    | "--release-version"
                    | "--archive"
                    | "--no-archive"
                    | "--reuse-build"
            )
        } else {
            matches!(
                key,
                "--debug"
                    | "--release"
                    | "--profile"
                    | "--build-config"
                    | "--list-targets"
                    | "--shard"
                    | "--doctor"
            )
        };
        if !shared && !specific {
            rest.push(arg);
            continue;
        }
        let canonical = match key {
            "--no-archive" => "--archive",
            "--incremental" | "--no-cache" | "--rebuild" | "--reuse-build" => "cache",
            "--doctor" | "--check" | "--list-targets" => "inspection",
            "--debug" | "--release" => "--profile",
            _ => key,
        };
        if !seen.insert(canonical.to_owned()) && !matches!(key, "--project-target" | "--worker") {
            return Err(format!("Duplicate or conflicting option {key}"));
        }
        let mut value = || cli::option_value(key, inline, &mut args, false);
        match key {
            "--remote-cache" => request.distribution.remote_cache = Some(value()?),
            "--cache-namespace" => request.distribution.namespace = Some(value()?),
            "--worker" => request.distribution.workers.push(value()?),
            "--worker-pool" => {
                request.distribution.pool = Some(
                    netba_build::Pool::read(std::path::Path::new(&value()?))
                        .map_err(|e| format!("Worker pool: {e}"))?,
                )
            }
            "--progress" => {
                request.distribution.progress = match inline.unwrap_or("plain") {
                    "plain" => netba_build::ProgressFormat::Plain,
                    "json" => netba_build::ProgressFormat::Json,
                    _ => return Err("Expected --progress=plain or --progress=json".into()),
                }
            }
            "--progress-file" => request.distribution.progress_file = Some(value()?.into()),
            "--cache-max-age" => {
                request.distribution.limits.days =
                    Some(value()?.parse().map_err(|_| "Expected cache age in days")?)
            }
            "--cache-max-size" => {
                request.distribution.limits.bytes = Some(
                    value()?
                        .parse::<u64>()
                        .ok()
                        .and_then(|mib| mib.checked_mul(1024 * 1024))
                        .ok_or("Expected cache size in MiB")?,
                )
            }
            "--cache-max-entries" => {
                request.distribution.limits.entries =
                    Some(value()?.parse().map_err(|_| "Expected cache entry count")?)
            }
            "--schedule" => {
                request.distribution.schedule = serde_json::from_value(value()?.into())
                    .map_err(|_| "Expected --schedule smart, dynamic or round-robin")?
            }
            "--worker-retries" => {
                request.distribution.retries = Some(
                    value()?
                        .parse()
                        .map_err(|_| "Expected 0 to 5 worker retries")?,
                )
            }
            "--shard" => request.distribution.shard = Some(value()?),
            "--project" => request.project = Some(value()?.into()),
            "--jobs" => {
                request.jobs = Some(
                    value()?
                        .parse()
                        .map_err(|_| "Expected positive job count")?,
                )
            }
            "--target" => request.targets = value()?.split(',').map(String::from).collect(),
            "--project-target" => {
                let spec = value()?;
                let (project, targets) = spec
                    .split_once('=')
                    .ok_or("Expected --project-target NAME=OS-ARCH,...")?;
                if request
                    .project_targets
                    .insert(
                        project.into(),
                        targets.split(',').map(String::from).collect(),
                    )
                    .is_some()
                {
                    return Err(format!("Duplicate --project-target for {project}"));
                }
            }
            "--only" => request.only = value()?.split(',').map(String::from).collect(),
            "--profile" => {
                request.profile = Some(
                    serde_json::from_value(value()?.into())
                        .map_err(|_| "Expected --profile debug or release")?,
                )
            }
            "--release-config" | "--build-config" => request.config = Some(value()?.into()),
            "--release-version" => request.version = Some(value()?),
            "--type" => {
                request.kind = Some(
                    serde_json::from_value(value()?.into())
                        .map_err(|_| "Expected rust, go, js, ts or netbaui")?,
                )
            }
            "--archive" => {
                request.archive = Some(
                    serde_json::from_value(value()?.into())
                        .map_err(|_| "Expected auto, tar.gz, zip or none")?,
                )
            }
            _ if inline.is_some() => return Err(format!("Unexpected value for {key}")),
            "--debug" => request.profile = Some(Profile::Debug),
            "--release" => request.profile = Some(Profile::Release),
            "--cache-read-only" => request.distribution.read_only = true,
            "--cache-required" => request.distribution.required = true,
            "--sync-incremental" => request.distribution.sync_incremental = true,
            "--sync-source" => request.distribution.sync_source = true,
            "--worker-fallback" => request.distribution.fallback = true,
            "--incremental" => request.cache = Some(CacheMode::Incremental),
            "--no-cache" => request.cache = Some(CacheMode::Off),
            "--rebuild" => request.cache = Some(CacheMode::Rebuild),
            "--reuse-build" => request.cache = Some(CacheMode::Reuse),
            "--all" => request.all = true,
            "--no-archive" => request.archive = Some(Archive::None),
            "--test" => request.test = true,
            "--install" => request.install = true,
            "--check" => mode = Mode::Check,
            "--doctor" => mode = Mode::Doctor,
            "--list-targets" => mode = Mode::List,
            _ => unreachable!(),
        }
    }
    if request.distribution.pool.is_some()
        && seen.contains("--schedule")
        && request.distribution.schedule != netba_build::Schedule::Dynamic
    {
        return Err("Worker pools require --schedule dynamic".into());
    }
    let parsed = cli::parse(
        rest,
        true,
        Some(if release { "release" } else { "build" }),
        false,
    )
    .map_err(|e| {
        e.trim_start_matches("NB5002 ")
            .split('\n')
            .next()
            .unwrap_or("")
            .to_string()
    })?;
    let Action::Native(native) = &parsed.action else {
        return Err("Expected release".into());
    };
    match &native.words[1..] {
        [] => {}
        _ if !release => return Err("Use --project DIR to select a build root".into()),
        [dir] if !dir.is_empty() => request.output = Some(PathBuf::from(dir)),
        _ => return Err("Expected at most one output directory".into()),
    }
    if mode == Mode::List
        && (seen
            .iter()
            .any(|k| !matches!(k.as_str(), "inspection" | "--type"))
            || native.analyze
            || parsed.options.config.is_some()
            || parsed.options.ui_root.is_some()
            || !parsed.options.overrides.is_empty()
            || parsed.options.output.is_some()
            || request.kind == Some(Kind::Workspace))
    {
        return Err("--list-targets only accepts --type and global flags".into());
    }
    if matches!(mode, Mode::Run | Mode::Check) && request.cache != Some(CacheMode::Off) {
        let dist = &mut request.distribution;
        if dist.remote_cache.is_none() {
            dist.remote_cache = std::env::var("NETBA_REMOTE_CACHE").ok();
        }
        if dist.namespace.is_none() {
            dist.namespace = std::env::var("NETBA_CACHE_NAMESPACE").ok();
        }
    }
    Ok((request, mode, parsed))
}

fn apply_profile(options: &mut ProjectOptions, profile: Profile) {
    if profile == Profile::Debug {
        for k in ["minify", "optimize", "precompress"] {
            options.overrides.entry(k).or_insert(false.into());
        }
    }
}

pub(crate) fn prepare_ui(mut opts: ProjectOptions, test: bool) -> netba_build::Result<()> {
    netba_tools::check_ui(&mut opts)?;
    if test {
        test_ui(opts)?;
    }
    Ok(())
}

pub(crate) fn publish_ui(opts: ProjectOptions, out: &std::path::Path) -> netba_build::Result<()> {
    ui::publish_member(opts, out.to_str().ok_or("Expected UTF-8 path")?, None)?;
    Ok(())
}

fn test_ui(options: ProjectOptions) -> Result<(), String> {
    let report = netba_tools::tools::execute_for_output(options, Command::Test, false)?;
    for diagnostic in report.diagnostics {
        errln!("{diagnostic}");
    }
    if report.status.exit_code() != 0 {
        return Err("NB5001 NetbaUI tests failed".into());
    }
    Ok(())
}

pub fn run(args: &[String], flags: Globals) -> Result<ExitCode, String> {
    if flags.help || flags.version {
        let (key, text) = if flags.help {
            ("help", HELP)
        } else {
            ("version", env!("CARGO_PKG_VERSION"))
        };
        if flags.json {
            outln!("{}", serde_json::json!({(key):text}));
        } else {
            outln!("{text}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if args.first().is_some_and(|s| s == "build") && args.get(1).is_some_and(|s| s == "pool") {
        let [file, action, values @ ..] = &args[2..] else {
            return Err("NB5002 Expected build pool FILE ACTION".into());
        };
        let pool = netba_build::Pool::manage(std::path::Path::new(file), action, values)
            .map_err(|e| format!("NB5002 {e}"))?;
        if flags.json {
            outln!(
                "{}",
                serde_json::to_string(&pool).map_err(|e| e.to_string())?
            );
        } else {
            for w in pool.workers {
                outln!(
                    "{}  {}  slots={} weight={} {}",
                    w.name,
                    w.address,
                    w.slots,
                    w.weight,
                    if w.enabled { "enabled" } else { "disabled" }
                );
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    if args == ["build", "--worker-missing"] {
        netba_build::serve_missing().map_err(|e| format!("NB5001 {e}"))?;
        return Ok(ExitCode::SUCCESS);
    }
    if args == ["build", "--worker-probe"] {
        netba_build::serve_probe(netbaui_compiler::UI_VERSION)
            .map_err(|e| format!("NB5001 {e}"))?;
        return Ok(ExitCode::SUCCESS);
    }
    if args == ["build", "--worker-stdio"] {
        netba_build::serve_worker_with_ui_fingerprint(
            netbaui_compiler::COMPILER_FINGERPRINT,
            |root, out, profile| {
                let mut opts = ProjectOptions {
                    cwd: root.into(),
                    ..Default::default()
                };
                apply_profile(&mut opts, profile);
                prepare_ui(opts.clone(), false)?;
                publish_ui(opts, out)
            },
        )
        .map_err(|e| format!("NB5001 {e}"))?;
        return Ok(ExitCode::SUCCESS);
    }
    let (mut request, mode, parsed) = parse(args, false).map_err(|e| format!("NB5002 {e}"))?;
    if mode == Mode::List {
        return Ok(list(request.kind, flags.json));
    }
    let check = mode == Mode::Check;
    let Action::Native(native) = parsed.action else {
        unreachable!()
    };
    let mut options = parsed.options;
    if options.output.is_some() {
        return Err("NB5002 Use --out-dir DIR for build".into());
    }
    let out = options.overrides.remove("outDir");
    request.output = out.as_ref().and_then(|v| v.as_str()).map(PathBuf::from);
    if options.config.is_some() {
        request.kind.get_or_insert(Kind::Netbaui);
    }
    let test = request.test;
    let mut plan = netba_build::plan(request)
        .map_err(|e| format!("NB5002 {e}"))?
        .with_ui_fingerprint(netbaui_compiler::COMPILER_FINGERPRINT);
    let standalone = plan.kind() == Kind::Netbaui;
    if !standalone
        && (native.analyze
            || options.config.is_some()
            || !options.overrides.is_empty()
            || options.ui_root.is_some() && plan.kind() != Kind::Workspace)
    {
        return Err("NB5002 UI options require a standalone NetbaUI project".into());
    }
    if standalone {
        options.cwd = plan.root().into();
        if let Some(value) = out {
            options.overrides.insert("outDir".into(), value);
        } else if plan.custom_output {
            options
                .overrides
                .insert("outDir".into(), serde_json::json!(plan.output()));
        }
        apply_profile(&mut options, plan.profile);
        if check {
            let (file, settings) = options.read_settings().map_err(|e| e.to_string())?;
            plan.output = file.parent().unwrap().join(
                settings
                    .get("outDir")
                    .and_then(|v| v.as_str())
                    .unwrap_or("dist"),
            );
        } else if mode == Mode::Run {
            return monitor_ui(&plan, || {
                if test {
                    test_ui(options.clone())?;
                }
                if native.analyze {
                    return ui::native::run(native, options, flags.json, false);
                }
                ui::run_tool(options, Command::Build, flags.json)
            });
        }
    }
    let member = |root: &std::path::Path| {
        let mut opts = ProjectOptions {
            cwd: root.into(),
            ui_root: options.ui_root.as_ref().map(|p| plan.root().join(p)),
            ..Default::default()
        };
        apply_profile(&mut opts, plan.profile);
        opts
    };
    if mode == Mode::Doctor && !plan.distribution.workers.is_empty() {
        let report = plan.worker_report().map_err(|e| format!("NB5001 {e}"))?;
        if flags.json {
            outln!(
                "{}",
                serde_json::to_string(&report).map_err(|e| e.to_string())?
            );
        } else {
            outln!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
        }
        return Ok(if report.success {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if mode == Mode::Doctor {
        let report = plan
            .doctor(|root| {
                let mut opts = if standalone {
                    options.clone()
                } else {
                    member(root)
                };
                opts.read_settings().map_err(|e| e.to_string())?;
                netba_tools::check_ui(&mut opts)?;
                Ok(netbaui_compiler::UI_VERSION.into())
            })
            .map_err(|e| format!("NB5001 {e}"))?;
        return doctor(report, flags.json);
    }
    if !standalone && check {
        for task in plan.tasks().iter().filter(|t| t.kind == Kind::Netbaui) {
            let opts = member(&task.root);
            opts.read_settings().map_err(|e| e.to_string())?;
        }
    }
    if check {
        let mut preview = plan.preview();
        preview["test"] = test.into();
        if flags.json {
            outln!("{preview}");
        } else {
            outln!("{preview:#}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let report = plan
        .execute_with_ui(
            |root| prepare_ui(member(root), test),
            |root, out| publish_ui(member(root), out),
        )
        .map_err(|e| format!("NB5001 {e}"))?;
    if flags.json {
        outln!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
    } else {
        for item in &report.artifacts {
            outln!(
                "  {} ({} bytes){}",
                item.path,
                item.size,
                match item.source {
                    "cache" => " [cached]",
                    "remote" => " [remote cache]",
                    "worker" => " [worker]",
                    _ => "",
                }
            );
        }
        outln!(
            "Built {} artifact(s) at {} in {} ms",
            report.artifacts.len(),
            report.output.display(),
            report.duration_ms
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn list(kind: Option<Kind>, json: bool) -> ExitCode {
    use serde_json::json;
    let host = netba_build::host();
    let mut targets = vec![];
    for t in netba_build::TARGETS {
        let mut types = vec![];
        if t.rust.is_some() {
            types.push(Kind::Rust)
        }
        if t.go.is_some() {
            types.push(Kind::Go)
        }
        if t.name == host {
            types.extend([Kind::Js, Kind::Ts]);
        }
        if kind.is_some_and(|k| !types.contains(&k)) {
            continue;
        }
        let mut value = json!(t);
        value["types"] = json!(types);
        targets.push(value);
    }
    if matches!(kind, None | Some(Kind::Js | Kind::Ts | Kind::Netbaui)) {
        targets.push(json!({"name":"web","types":["js","ts","netbaui"]}));
    }
    if json {
        outln!("{}", json!({"host":host,"targets":targets}));
    } else {
        outln!("{:<23} {:<38} {:<20} Types", "Target", "Rust", "Go");
        for t in targets {
            let mut go = t["go"].as_str().unwrap_or("-").to_owned();
            if let Some(arm) = t["goArm"].as_str() {
                go.push_str(&format!(" GOARM={arm}"))
            }
            let types = t["types"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(",");
            outln!(
                "{:<23} {:<38} {:<20} {types}",
                t["name"].as_str().unwrap(),
                t["rust"].as_str().unwrap_or("-"),
                go
            );
        }
    }
    ExitCode::SUCCESS
}

pub(crate) fn doctor(report: netba_build::DoctorReport, json: bool) -> Result<ExitCode, String> {
    if json {
        outln!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
    } else {
        outln!("Host  {}", report.host);
        for project in &report.projects {
            outln!("{}", project.name);
            for (tool, version) in &project.tools {
                outln!("  {tool}  {version}");
            }
            for message in &project.errors {
                errln!("  {message}");
            }
            for target in &project.targets {
                outln!(
                    "  {:<8} {}  {}",
                    target.status,
                    target.target,
                    target.detail
                );
            }
        }
    }
    if report.success {
        Ok(ExitCode::SUCCESS)
    } else {
        errln!("NB5001 Toolchain checks failed");
        Ok(ExitCode::FAILURE)
    }
}

pub(crate) fn monitor_ui(
    plan: &netba_build::Plan,
    work: impl FnOnce() -> Result<ExitCode, String>,
) -> Result<ExitCode, String> {
    if plan.distribution.progress == netba_build::ProgressFormat::Off
        && plan.distribution.progress_file.is_none()
    {
        return work();
    }
    plan.with_progress(|progress| {
        let task = &plan.tasks()[0];
        progress.event(
            "building",
            Some(task),
            || serde_json::json!({"worker":"local"}),
        );
        let result = work();
        if matches!(result,Ok(code) if code==ExitCode::SUCCESS) {
            progress.event(
                "completed",
                Some(task),
                || serde_json::json!({"source":"local"}),
            );
            Ok(ExitCode::SUCCESS)
        } else {
            progress.event("taskFailed", Some(task), || serde_json::json!({}));
            Err(result
                .err()
                .unwrap_or_else(|| "NB5001 UI build failed".into())
                .into())
        }
    })
    .map_err(|e| e.to_string())
}
