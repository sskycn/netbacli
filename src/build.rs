//! Shared build/release arguments and dispatch to the embedded UI adapter.
use crate::{
    cli::{self, Action, Globals},
    ui,
};
use netba_build::{Archive, Kind, Options, Profile};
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
  --all                    Require configured targets for selected native projects
  --only NAME,...          Select workspace members
  --jobs N                 Concurrent tasks (1-64, default up to 4)
  --install                Install locked Node dependencies before building
  --test                   Run tests once per project
  --check                  Preview the plan without running builds or writing
  --json                   Write a structured result to stdout

Standalone NetbaUI supports --manifest and --analyze. See netba ui --help.
Use netba release for versioned archives and checksums.";

pub(crate) fn parse(
    args: &[String],
    release: bool,
) -> Result<(Options, bool, cli::Invocation), String> {
    let mut request = Options::default();
    let mut check = false;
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
                | "--only"
                | "--check"
                | "--test"
                | "--install"
        );
        let specific = if release {
            matches!(
                key,
                "--release-config" | "--release-version" | "--archive" | "--no-archive"
            )
        } else {
            matches!(
                key,
                "--debug" | "--release" | "--profile" | "--build-config"
            )
        };
        if !shared && !specific {
            rest.push(arg);
            continue;
        }
        let canonical = match key {
            "--no-archive" => "--archive",
            "--debug" | "--release" => "--profile",
            _ => key,
        };
        if !seen.insert(canonical.to_owned()) {
            return Err(format!("Duplicate or conflicting option {key}"));
        }
        let mut value = || cli::option_value(key, inline, &mut args, false);
        match key {
            "--project" => request.project = Some(value()?.into()),
            "--jobs" => {
                request.jobs = Some(
                    value()?
                        .parse()
                        .map_err(|_| "Expected positive job count")?,
                )
            }
            "--target" => request.targets = value()?.split(',').map(String::from).collect(),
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
            "--all" => request.all = true,
            "--no-archive" => request.archive = Some(Archive::None),
            "--test" => request.test = true,
            "--install" => request.install = true,
            "--check" => check = true,
            _ => unreachable!(),
        }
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
    Ok((request, check, parsed))
}

fn apply_profile(options: &mut ProjectOptions, profile: Profile) {
    if profile == Profile::Debug {
        for k in ["minify", "optimize", "precompress"] {
            options.overrides.entry(k).or_insert(false.into());
        }
    }
}

pub(crate) fn publish_ui(
    mut opts: ProjectOptions,
    out: &std::path::Path,
) -> netba_build::Result<()> {
    netba_tools::check_ui(&mut opts)?;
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
    let (mut request, check, parsed) = parse(args, false).map_err(|e| format!("NB5002 {e}"))?;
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
    let mut plan = netba_build::plan(request).map_err(|e| format!("NB5002 {e}"))?;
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
        } else {
            if test {
                test_ui(options.clone())?;
            }
            if native.analyze {
                return ui::native::run(native, options, flags.json, false);
            }
            return ui::run_tool(options, Command::Build, flags.json);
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
    if !standalone && (check || test) {
        for task in plan.tasks().iter().filter(|t| t.kind == Kind::Netbaui) {
            let opts = member(&task.root);
            if check {
                opts.read_settings().map_err(|e| e.to_string())?;
            } else {
                test_ui(opts)?;
            }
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
        .execute_with_ui(|root, out| publish_ui(member(root), out))
        .map_err(|e| format!("NB5001 {e}"))?;
    if flags.json {
        outln!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
    } else {
        for item in &report.artifacts {
            outln!("  {} ({} bytes)", item.path, item.size);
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
