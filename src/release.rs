//! Top-level release dispatch. The explicit UI commands retain their grammar.
use crate::{
    cli::{self, Action, Globals},
    ui,
};
use netba_release::{Archive, Kind, Options};
use std::{collections::HashSet, fs, path::PathBuf, process::ExitCode};

const HELP: &str = "netba release [DIRECTORY] [options]

Release trusted projects for one or more targets.
  --project DIR            Project root (default current directory)
  --type rust|go|js|ts|netbaui   Override automatic detection
  --release-config FILE    Relative to project (default netba.release.json)
  --release-version VALUE  Override the project or Git version
  --target OS-ARCH,...     Select native targets, e.g. linux-amd64,linux-arm64
  --all                    Require and build all configured native targets
  --only NAME,...          Select members of a projects configuration
  --jobs N                 Concurrent tasks (1-64, default up to 4)
  --check                  Show the plan without building or writing
  --test                   Run project tests before the external build
  --install                Install Node dependencies using a lockfile
  --archive auto|tar.gz|zip|none   Package format for external projects
  --no-archive             Emit loose files instead of an archive
  --json                   Write one structured result to stdout

netba release push DIR --github OWNER/REPO | --registry PATH_OR_URL
netba release pull NAME VERSION DIR --github OWNER/REPO | --registry PATH_OR_URL
See netba release push --help for installation, deployment and rollback.

Default directory: releases/v<VERSION>. Existing destinations are never replaced.
NetbaUI produces a verified site directly. See netba ui --help for UI options.
Builds can run project code. Use --check to inspect the plan first.";

fn parse(args: &[String]) -> Result<(Options, bool, cli::Invocation), String> {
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
        if !matches!(
            key,
            "--type"
                | "--project"
                | "--release-config"
                | "--jobs"
                | "--all"
                | "--target"
                | "--only"
                | "--release-version"
                | "--archive"
                | "--no-archive"
                | "--check"
                | "--test"
                | "--install"
        ) {
            rest.push(arg);
            continue;
        }
        let canonical = if key == "--no-archive" {
            "--archive"
        } else {
            key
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
            "--release-config" => request.config = Some(value()?.into()),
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
            "--all" => request.all = true,
            "--no-archive" => request.archive = Some(Archive::None),
            "--test" => request.test = true,
            "--install" => request.install = true,
            "--check" => check = true,
            _ => unreachable!(),
        }
    }
    let parsed = cli::parse(rest, true, Some("release"), false).map_err(|e| {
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
        [dir] if !dir.is_empty() => request.output = Some(PathBuf::from(dir)),
        _ => return Err("Expected at most one output directory".into()),
    }
    Ok((request, check, parsed))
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
    let (mut request, check, parsed) = parse(args).map_err(|e| format!("NB5002 {e}"))?;
    let Action::Native(mut native) = parsed.action else {
        unreachable!()
    };
    let mut options = parsed.options;
    let ui_options = options.config.is_some()
        || options.output.is_some()
        || !options.overrides.is_empty()
        || native.ssr.is_some();
    if let Some(config) = &options.config {
        request.kind.get_or_insert(Kind::Netbaui);
        if let (Some(parent), Some(output)) = (config.parent(), &request.output) {
            request.output = Some(parent.join(output));
        }
    }
    let plan = netba_release::plan(request).map_err(|e| format!("NB5002 {e}"))?;
    if plan.kind() != Kind::Netbaui
        && (ui_options || options.ui_root.is_some() && plan.kind() != Kind::Workspace)
    {
        return Err("NB5002 UI options require --type netbaui".into());
    }
    if plan.kind() == Kind::Netbaui {
        options.cwd = plan.root().into();
        ui::native::validate_release(&options)?;
        if check {
            options.read_settings().map_err(|e| e.to_string())?;
        }
    }
    if check {
        let text = if flags.json {
            serde_json::to_string(&plan)
        } else {
            serde_json::to_string_pretty(&plan)
        };
        outln!("{}", text.map_err(|e| e.to_string())?);
    } else if plan.kind() == Kind::Netbaui {
        let dir = plan
            .output()
            .to_str()
            .ok_or("NB5002 Expected UTF-8 output")?;
        native.words = vec!["release".into(), dir.into()];
        if let Some(parent) = plan.output().parent() {
            fs::create_dir_all(parent).map_err(|e| format!("NB5001 {e}"))?;
        }
        return ui::native::run(native, options, flags.json, false);
    } else {
        let ui_root = options.ui_root.map(|p| plan.root().join(p));
        let report = plan
            .execute_with_ui(|root, out| {
                let mut opts = netba_tools::ProjectOptions {
                    cwd: root.into(),
                    ui_root: ui_root.clone(),
                    ..Default::default()
                };
                netba_tools::check_ui(&mut opts)?;
                ui::publish_member(opts, out.to_str().ok_or("Expected UTF-8 path")?, None)?;
                Ok(())
            })
            .map_err(|e| format!("NB5001 {e}"))?;
        if flags.json {
            outln!(
                "{}",
                serde_json::to_string(&report).map_err(|e| e.to_string())?
            );
        } else {
            outln!(
                "Released {} file(s) at {}",
                report.artifacts.len(),
                plan.output().display()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
