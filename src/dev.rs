//! Adapt CLI flags, process signals and the existing NetbaUI host.
mod commands;
mod host;
mod logs;
mod status;
mod store;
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

Develop a trusted project or workspace. Ctrl+C stops a foreground session.
  -d, --background          Start a managed background session (also: dev start)
  --session NAME            Use a named session instead of the project directory
  dev list [--all]          List sessions, optionally including stopped sessions
  dev status [NAME] [--watch]   Inspect services and readiness
  dev logs [NAME] [-f] [--tail N]   Read or follow aggregated service logs
  dev start NAME | restart NAME     Start or restart a selected service
  dev stop [NAME]           Stop one service or the entire session
  --remote HOST:/DIR       Run external applications over SSH with incremental sync
  --remote-only NAMES      Run only these selected workspace applications remotely
  --remote-bin PATH        Absolute remote netba path (default netba on PATH)
  --remote-env KEYS        Send only named, configured variables (comma separated)
  --forward LOCAL:REMOTE   Extra loopback forward, e.g. for a debugger (repeatable)
  --reverse LOCAL:REMOTE   Expose a local service on remote loopback (repeatable)
  --env NAME               Select dev.environments.NAME
  --env-file FILE          Override application variables from a project file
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
                | "--env"
                | "--env-file"
                | "--remote"
                | "--remote-only"
                | "--remote-bin"
                | "--remote-env"
                | "--forward"
                | "--reverse"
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
        if !matches!(key, "--forward" | "--reverse") && !seen.insert(unique.to_owned()) {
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
            "--remote" => opts.remote.destination = Some(value()?),
            "--remote-only" => opts.remote.only = value()?.split(',').map(str::to_owned).collect(),
            "--remote-bin" => opts.remote.bin = Some(value()?),
            "--remote-env" => opts.remote.env = value()?.split(',').map(str::to_owned).collect(),
            "--forward" => opts.remote.forward.push(value()?),
            "--reverse" => opts.remote.reverse.push(value()?),
            "--env" => opts.environment = Some(value()?),
            "--env-file" => opts.env_file = Some(value()?),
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
    if let [cmd, mode] = args
        && cmd == "dev"
    {
        if mode == "__remote-v1" {
            netba_dev::serve_remote().map_err(|e| format!("NB5001 {e}"))?;
            return Ok(ExitCode::SUCCESS);
        }
        if mode == "__probe-v1" {
            outln!("netba {} dev-v1", env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
    }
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
    let (args, owner) =
        match commands::dispatch(args, flags.json).map_err(|e| format!("NB5002 {e}"))? {
            commands::Dispatch::Done => return Ok(ExitCode::SUCCESS),
            commands::Dispatch::Run(args, owner) => (args, owner),
        };
    let (opts, selection, mode, parsed) = parse(&args).map_err(|e| format!("NB5002 {e}"))?;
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
    let wait = opts.wait;
    let plan = match opts.plan(selection).map_err(|e| format!("NB5002 {e}"))? {
        Development::Single(plan) => *plan,
        Development::Workspace(group) => {
            if let Some(path) = ui.ui_root.take() {
                ui.ui_root = Some(root.canonicalize().map_err(|e| e.to_string())?.join(path));
            }
            return workspace(group, mode, ui, reload, flags.json, owner);
        }
    };
    let embedded = plan.embedded();
    if embedded {
        ui.cwd = plan.root().to_owned();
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
        if let Some(report) = plan.remote_doctor() {
            return crate::build::doctor(report, flags.json);
        }
        let report = plan.app().expect("standalone application").doctor(|_| {
            ui.read_settings().map_err(|e| e.to_string())?;
            netba_tools::check_ui(&mut ui)?;
            Ok(netbaui_compiler::UI_VERSION.into())
        });
        return crate::build::doctor(report, flags.json);
    }
    if let Some(owner) = owner {
        return managed(Workspace::single(plan, wait), owner, |_| ui.clone(), reload);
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
        if kind == "synced" {
            outln!(
                "[{name}] synced {} changed {} removed {} bytes",
                event["changed"],
                event["removed"],
                event["bytes"]
            );
        } else if let Some(message) = event["message"].as_str() {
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
    owner: Option<host::Owner>,
) -> Result<ExitCode, String> {
    let embedded = group
        .members
        .iter()
        .filter(|m| m.plan.embedded())
        .collect::<Vec<_>>();
    if !ui.overrides.is_empty()
        || ui.config.is_some()
        || (reload || ui.ui_root.is_some()) && embedded.is_empty()
    {
        return Err("NB5002 Use member settings for workspace UI options and select a NetbaUI project for --reload or --ui-root".into());
    }
    let options = |plan: &Plan| {
        let mut opts = ui.clone();
        opts.cwd = plan.root().to_owned();
        if let Some(host) = &plan.host {
            opts.overrides.insert("host".into(), json!(host));
        }
        if let Some(port) = plan.port {
            opts.overrides.insert("port".into(), json!(port));
        }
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
            .filter_map(|m| m.plan.app().map(|app| (m, app)))
            .flat_map(|(m, app)| {
                if let Some(report) = m.plan.remote_doctor() {
                    return report.projects;
                }
                app.doctor(|_| {
                    let mut opts = options(&m.plan);
                    opts.read_settings().map_err(|e| e.to_string())?;
                    netba_tools::check_ui(&mut opts)?;
                    Ok(netbaui_compiler::UI_VERSION.into())
                })
                .projects
            })
            .collect();
        let mut report = netba_build::DoctorReport::new(projects);
        if let Some(container) = group.members.iter().find(|m| m.plan.app().is_none()) {
            report.workspace_tool(
                container.plan.root(),
                "docker",
                &["version", "--format", "{{.Server.Version}}"],
            );
        }
        return crate::build::doctor(report, json);
    }
    if let Some(owner) = owner {
        return managed(group, owner, options, reload);
    }
    let session = signals()?;
    // Output can be larger than one write for an embedded build report.
    let lock = Mutex::new(());
    let emit = |event| {
        let _guard = lock.lock().unwrap();
        output(event, json, &session);
    };
    group
        .run(
            &session,
            emit,
            |plan, ready, local| preview(plan, ready, local, &emit, options(plan), reload),
            None,
        )
        .map_err(|e| format!("NB5001 {e}"))?;
    Ok(ExitCode::SUCCESS)
}

fn managed(
    group: Workspace,
    owner: host::Owner,
    options: impl Fn(&Plan) -> ProjectOptions + Sync,
    reload: bool,
) -> Result<ExitCode, String> {
    #[cfg(unix)]
    let session = signals()?;
    #[cfg(not(unix))]
    let session = Session::default();
    owner
        .serve(group, &session, |plan, ready, local, emit| {
            preview(plan, ready, local, emit, options(plan), reload)
        })
        .map_err(|e| format!("NB5001 {e}"))?;
    Ok(ExitCode::SUCCESS)
}

fn preview(
    plan: &Plan,
    ready: &dyn Fn(),
    local: &Session,
    emit: &dyn Fn(Value),
    mut ui: ProjectOptions,
    reload: bool,
) -> netba_build::Result<()> {
    let mut published = false;
    let dev = netba_tools::Development::dev(&mut ui, reload)?;
    let stop = dev.sender();
    local.on_stop(move || {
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
        data["project"] = json!(plan.name());
        data["type"] = plan.kind();
        let first_build = !published && data["event"] == "built";
        emit(data);
        if first_build {
            published = true;
            emit(json!({"event":"ready","project":plan.name(),"type":plan.kind()}));
            ready();
        }
        Ok(())
    })?;
    Ok(())
}
