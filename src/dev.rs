//! Adapt CLI flags, process signals and the existing NetbaUI host.
use crate::cli::{self, Action, Globals};
use netba_build::Kind;
use netba_dev::{Development, Options, Plan, Role, Selection, Session, WatchMode, Workspace};
use netba_tools::{Event, Message, ProjectOptions};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    process::ExitCode,
    sync::{Arc, Mutex},
};

const HELP: &str = "netba dev [options]

Develop a trusted project or workspace in the foreground. Stop with Ctrl+C.
  --project DIR            Project root (default current directory)
  --only NAMES --exclude NAMES   Comma-separated workspace members
  --frontend | --backend    Select workspace members by role
  --jobs N                  Maximum concurrent native compilers (1-64)
  --wait                    Wait for all selected services (TCP by default)
  --ready-timeout MS        Deadline for each service readiness check sequence
  --no-restart              Disable failure retries, keeping file watching
  --no-gateway              Start workspace members without the HTTP/WS gateway
  --type rust|go|js|ts|netbaui   Resolve ambiguous projects
  --bin NAME               Select a Rust executable
  --script NAME            Select a package.json script (default dev, then start)
  --host HOST --port PORT  Gateway address or single application host and port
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

fn parse(args: &[String]) -> Result<(Options, Selection, Mode, cli::Invocation), String> {
    let mut opts = Options {
        root: ".".into(),
        ..Default::default()
    };
    let mut selection = Selection::default();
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
                | "--frontend"
                | "--backend"
                | "--only"
                | "--exclude"
                | "--jobs"
                | "--no-gateway"
                | "--wait"
                | "--ready-timeout"
                | "--no-restart"
        ) {
            rest.push(arg);
            continue;
        }
        let unique = if matches!(key, "--check" | "--doctor") {
            "inspection"
        } else if matches!(key, "--frontend" | "--backend") {
            "role"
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
            "--only" => selection.only = value()?.split(',').map(str::to_owned).collect(),
            "--exclude" => selection.exclude = value()?.split(',').map(str::to_owned).collect(),
            "--jobs" => selection.jobs = Some(value()?.parse().map_err(|_| "Expected job count")?),
            "--ready-timeout" => {
                opts.ready_timeout = Some(
                    value()?
                        .parse()
                        .map_err(|_| "Expected readiness timeout in milliseconds")?,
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
            "--frontend" => selection.role = Some(Role::Frontend),
            "--backend" => selection.role = Some(Role::Backend),
            "--wait" => opts.wait = true,
            "--no-restart" => opts.no_restart = true,
            "--no-gateway" => selection.no_gateway = true,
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
    Ok((opts, selection, mode, parsed))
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
    let (opts, selection, mode, parsed) = parse(args).map_err(|e| format!("NB5002 {e}"))?;
    let Action::Develop {
        serve: true,
        reload,
        ..
    } = parsed.action
    else {
        return Err("NB5002 Expected dev".into());
    };
    let mut ui = parsed.options;
    let root = opts.root.clone();
    let plan = match opts.plan(selection).map_err(|e| format!("NB5002 {e}"))? {
        Development::Single(plan) => *plan,
        Development::Workspace(group) => {
            if let Some(path) = ui.ui_root.take() {
                ui.ui_root = Some(root.canonicalize().map_err(|e| e.to_string())?.join(path));
            }
            return workspace(group, mode, ui, reload, flags.json);
        }
    };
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
        let session = signals()?;
        plan.supervise(&session.stopped, |event| {
            output(event, flags.json, &session)
        })
        .map_err(|e| format!("NB5001 {e}"))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn signals() -> Result<Arc<Session>, String> {
    let session = Arc::new(Session::default());
    let signal = session.clone();
    ctrlc::set_handler(move || signal.stop()).map_err(|e| e.to_string())?;
    Ok(session)
}

fn output(event: Value, json: bool, session: &Session) {
    if json {
        outln!("{event}");
    } else {
        let name = event["project"].as_str().unwrap_or("dev");
        let kind = event["event"].as_str().unwrap_or_default();
        if let Some(message) = event["message"].as_str() {
            errln!("[{name}] {message}");
        } else {
            let detail = event["path"]
                .as_str()
                .or_else(|| event["url"].as_str())
                .map(|s| format!(" {s}"))
                .or_else(|| event["pid"].as_u64().map(|id| format!(" pid={id}")))
                .unwrap_or_default();
            outln!("[{name}] {kind}{detail}");
        }
    }
    if crate::output::failed() {
        session.stop();
    }
}

fn workspace(
    group: Workspace,
    mode: Mode,
    ui: ProjectOptions,
    reload: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let embedded = group
        .members
        .iter()
        .filter(|m| m.plan.launcher.kind == Kind::Netbaui)
        .collect::<Vec<_>>();
    if !ui.overrides.is_empty()
        || ui.config.is_some()
        || (reload || ui.ui_root.is_some()) && embedded.is_empty()
    {
        return Err("NB5002 Use member settings for workspace UI options and select a NetbaUI project for --reload or --ui-root".into());
    }
    let options = |plan: &Plan| {
        let mut opts = ui.clone();
        opts.cwd = plan.launcher.root.clone();
        opts.overrides.insert("host".into(), json!(plan.host));
        opts.overrides.insert("port".into(), json!(plan.port));
        opts
    };
    if reload && embedded.iter().any(|m| m.plan.mode == WatchMode::Off) {
        return Err("NB5002 --reload requires watching".into());
    }
    if mode == Mode::Check {
        for member in embedded {
            options(&member.plan)
                .read_settings()
                .map_err(|e| e.to_string())?;
        }
        let value = group.preview();
        if json {
            outln!("{value}");
        } else {
            outln!("{value:#}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if mode == Mode::Doctor {
        let projects = group
            .members
            .iter()
            .flat_map(|m| {
                m.plan
                    .launcher
                    .doctor(|_| {
                        let mut opts = options(&m.plan);
                        opts.read_settings().map_err(|e| e.to_string())?;
                        netba_tools::check_ui(&mut opts)?;
                        Ok(netbaui_compiler::UI_VERSION.into())
                    })
                    .projects
            })
            .collect();
        return crate::build::doctor(netba_build::DoctorReport::new(projects), json);
    }
    let session = signals()?;
    // Output can be larger than one write for an embedded build report.
    let lock = Mutex::new(());
    let emit = |event| {
        let _guard = lock.lock().unwrap();
        output(event, json, &session);
    };
    group
        .run(&session, emit, |plan, ready| {
            let mut published = false;
            let dev = netba_tools::Development::dev(&mut options(plan), reload)?;
            let stop = dev.sender();
            session.on_stop(move || {
                let _ = stop.send(Message::Stop);
            });
            dev.run_with_watch(plan.mode != WatchMode::Off, |event, _, _| {
                let mut data = match event {
                    Event::Ready => json!({"event":"started"}),
                    Event::Preview(url) => json!({"event":"preview","url":url}),
                    Event::Built(Ok(report)) => json!({"event":"built","report":report}),
                    Event::Built(Err(e)) => {
                        json!({"event":"error","message":e.to_string(),"error":e})
                    }
                    Event::Warning(message) => json!({"event":"warning","message":message}),
                    Event::Request(()) => return Ok(()),
                };
                data["project"] = json!(plan.launcher.name);
                data["type"] = json!(plan.launcher.kind);
                let first_build = !published && data["event"] == "built";
                emit(data);
                if first_build {
                    published = true;
                    emit(json!({"event":"ready","project":plan.launcher.name,"type":plan.launcher.kind}));
                    ready();
                }
                Ok(())
            })?;
            Ok(())
        })
        .map_err(|e| format!("NB5001 {e}"))?;
    Ok(ExitCode::SUCCESS)
}
