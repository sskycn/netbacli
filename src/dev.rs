//! Adapt CLI flags, process signals and the existing NetbaUI host.
use crate::cli::{self, Action, Globals};
use netba_build::Kind;
use netba_dev::{Options, WatchMode};
use serde_json::json;
use std::{
    collections::HashSet,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const HELP: &str = "netba dev [options]

Develop one trusted project in the foreground. Stop with Ctrl+C.
  --project DIR            Project root (default current directory)
  --type rust|go|js|ts|netbaui   Resolve ambiguous projects
  --bin NAME               Select a Rust executable
  --script NAME            Select a package.json script (default dev, then start)
  --host HOST --port PORT  Preview address or HOST and PORT for the application
  --debounce MS            Merge file events for 1-60000 ms (default 150)
  --no-watch               Disable Netba watching. Scripts keep their own behavior
  --check                  Inspect the plan without launching tools
  --doctor                 Check the selected toolchain or UI runtime
  --json                   One report for checks, JSON Lines for live events
  --config FILE --ui-root DIR --reload   NetbaUI preview options

Use netba ui dev for explicit UI preview or netba studio dev for the editor.";

#[derive(PartialEq)]
enum Mode {
    Run,
    Check,
    Doctor,
}

fn parse(args: &[String]) -> Result<(Options, Mode, cli::Invocation), String> {
    let mut opts = Options {
        root: ".".into(),
        ..Default::default()
    };
    let mut rest = vec![];
    let mut args = args.iter().cloned().peekable();
    let mut seen = HashSet::new();
    let mut mode = Mode::Run;
    while let Some(arg) = args.next() {
        if arg == "--" {
            rest.push(arg);
            rest.extend(args);
            break;
        }
        let (key, inline) = cli::split_option(&arg);
        if !matches!(
            key,
            "--project"
                | "--type"
                | "--bin"
                | "--script"
                | "--debounce"
                | "--check"
                | "--doctor"
                | "--no-watch"
        ) {
            rest.push(arg);
            continue;
        }
        let unique = if matches!(key, "--check" | "--doctor") {
            "inspection"
        } else {
            key
        };
        if !seen.insert(unique.to_owned()) {
            return Err(format!("Duplicate or conflicting option {key}"));
        }
        let mut value = || cli::option_value(key, inline, &mut args, false);
        match key {
            "--project" => opts.root = value()?.into(),
            "--type" => {
                opts.kind = Some(
                    serde_json::from_value(value()?.into())
                        .map_err(|_| "Expected rust, go, js, ts or netbaui")?,
                )
            }
            "--bin" => opts.bin = Some(value()?),
            "--script" => opts.script = Some(value()?),
            "--debounce" => {
                opts.debounce = Some(
                    value()?
                        .parse()
                        .map_err(|_| "Expected debounce in milliseconds")?,
                )
            }
            _ if inline.is_some() => return Err(format!("Unexpected value for {key}")),
            "--check" => mode = Mode::Check,
            "--doctor" => mode = Mode::Doctor,
            "--no-watch" => opts.no_watch = true,
            _ => unreachable!(),
        }
    }
    let mut parsed = cli::parse(rest, true, None, false).map_err(|e| {
        e.trim_start_matches("NB5002 ")
            .lines()
            .next()
            .unwrap_or("")
            .to_owned()
    })?;
    let ui = &mut parsed.options;
    if ui.config.is_some() {
        opts.kind.get_or_insert(Kind::Netbaui);
    }
    opts.host = ui
        .overrides
        .remove("host")
        .and_then(|v| v.as_str().map(String::from));
    opts.port = ui
        .overrides
        .remove("port")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| e.to_string())?;
    Ok((opts, mode, parsed))
}

pub fn run(args: &[String], flags: Globals) -> Result<ExitCode, String> {
    if flags.help || flags.version {
        let (key, detail) = if flags.help {
            ("help", HELP)
        } else {
            ("version", env!("CARGO_PKG_VERSION"))
        };
        if flags.json {
            outln!("{}", json!({(key):detail}));
        } else {
            outln!("{detail}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let (opts, mode, parsed) = parse(args).map_err(|e| format!("NB5002 {e}"))?;
    let Action::Develop {
        serve: true,
        reload,
        ..
    } = parsed.action
    else {
        return Err("NB5002 Expected dev".into());
    };
    let plan = opts.plan().map_err(|e| format!("NB5002 {e}"))?;
    let mut ui = parsed.options;
    let embedded = plan.launcher.kind == Kind::Netbaui;
    if embedded {
        ui.cwd = plan.launcher.root.clone();
        if let Some(host) = &plan.host {
            ui.overrides.insert("host".into(), json!(host));
        }
        if let Some(port) = plan.port {
            ui.overrides.insert("port".into(), json!(port));
        }
        if reload && plan.mode == WatchMode::Off {
            return Err("NB5002 --reload requires watching".into());
        }
    } else if reload || ui.config.is_some() || ui.ui_root.is_some() || !ui.overrides.is_empty() {
        return Err("NB5002 UI options require NetbaUI".into());
    }
    if mode == Mode::Check {
        let mut value = plan.preview();
        if embedded {
            let (file, settings) = ui.read_settings().map_err(|e| e.to_string())?;
            value["config"] = json!(file);
            value["reload"] = json!(reload);
            for name in ["host", "port"] {
                if let Some(v) = settings.get(name) {
                    value[name] = v.clone();
                }
            }
        }
        if flags.json {
            outln!("{value}");
        } else {
            outln!("{value:#}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if mode == Mode::Doctor {
        let report = plan.launcher.doctor(|_| {
            ui.read_settings().map_err(|e| e.to_string())?;
            netba_tools::check_ui(&mut ui)?;
            Ok(netbaui_compiler::UI_VERSION.into())
        });
        return crate::build::doctor(report, flags.json);
    }
    if embedded {
        crate::ui::develop(ui, true, reload, flags.json, plan.mode != WatchMode::Off)?;
    } else {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
            .map_err(|e| e.to_string())?;
        plan.supervise(&stop, |event| {
            if flags.json {
                outln!("{event}");
            } else {
                let name = event["project"].as_str().unwrap_or_default();
                let kind = event["event"].as_str().unwrap_or_default();
                if let Some(message) = event["message"].as_str() {
                    errln!("[{name}] {message}");
                } else {
                    let detail = event["path"]
                        .as_str()
                        .map(|s| format!(" {s}"))
                        .or_else(|| event["pid"].as_u64().map(|id| format!(" pid={id}")))
                        .unwrap_or_default();
                    outln!("[{name}] {kind}{detail}");
                }
            }
            if crate::output::failed() {
                stop.store(true, Ordering::Relaxed);
            }
        })
        .map_err(|e| format!("NB5001 {e}"))?;
    }
    Ok(ExitCode::SUCCESS)
}
