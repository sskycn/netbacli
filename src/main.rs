//! Process boundary for Netba CLI. Each product owns its argument grammar.
// Output policy belongs to this process, never to the reusable libraries.
static QUIET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
fn quiet() -> bool {
    QUIET.get().copied().unwrap_or(false)
}
macro_rules! outln {
    ($($arg:tt)*) => {{
        if !crate::quiet() && !crate::output::failed() {
            use std::io::Write as _;
            let _ = writeln!(crate::output::stdout(), $($arg)*);
        }
    }};
}
macro_rules! errln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr().lock(), $($arg)*);
    }};
}
mod build;
mod cli;
mod deploy;
mod dev;
mod distribution;
mod manager;
mod openapi;
mod output;
mod release;
mod studio;
mod ui;

use netba_tools::{ToolReport, diagnostic};
use std::{env, io, path::Path, process::ExitCode};

const HELP: &str = "Netba CLI · development tools for Netba projects

Usage: netba [ui | studio] <command> [options]

  new | init [DIR]       Create a project (--template minimal|shell|admin|workshop)
  dev                    Develop one project or a workspace with an HTTP/WebSocket gateway
  run | watch            Preview NetbaUI, or rebuild on edits without a listener
  build                  Build Rust, Go, JS, TS or NetbaUI projects
    --target OS-ARCH,... --jobs N --only NAME,... --debug | --release
    --incremental          Cache outputs for builds and release --reuse-build
    --list-targets | --doctor   List platforms or inspect build tools
  check | test           Verify or audit a NetbaUI project
  clean [--check]        Retire unchanged managed outputs, or preview the plan
  generate | openapi     Generate or sync pages from OpenAPI
  content | upgrade      Review content or generator changes
  release [DIR]          Release Rust, Go, JS, TS or NetbaUI projects
  release push|pull       Transfer archives through GitHub or a registry
  deploy HOST:/ROOT... --release DIR   Activate verified application files over SSH
    --hosts FILE --batch-size N --canary N|P%   Roll out to an ordered fleet
    --lb FILE --traffic-steps 5,20,50          HAProxy draining and weighted canaries
    --service UNIT [--health-url URL]   Restart, check health and roll back on failure
  rollback HOST:/ROOT ID | rollback NAME VERSION   Restore a remote or local release
  package DIR | publish  Package a NetbaUI site or publish project outputs
  doctor | version       Check local assets and configuration, or show versions

Local product registrations
  install FILE | update FILE   Register an existing product from a local JSON file
  install|update --release DIR   Install a verified local archive
  install|update NAME --release-version VERSION --registry PATH_OR_URL | --github OWNER/REPO
  list | info NAME | uninstall NAME   Inspect or remove a registration
  start | stop | restart | status | logs NAME [-- ARGS...]   Delegate to a product

  --config FILE   Select project configuration
  --json          Structured results (JSON lines for watch and preview)
  --quiet         Suppress normal text output
  --verbose       Print execution details to stderr

  ui       Create, build, preview and publish NetbaUI projects
  studio   Open Netba Studio or manage a directory of projects

  netba ui init demo --template shell
  netba ui dev --reload
  netba studio dev --reload
  netba studio projects DIRECTORY

Use netba ui --help or netba studio --help for commands.
Unprefixed project commands such as netba build and netba check are also supported.
  -h, --help      Show help
  -v, --version   Print the CLI version";

fn run(args: &[String], mut flags: cli::Globals) -> Result<ExitCode, String> {
    use ui::Group;
    let json = flags.json;
    if flags.duplicate_json {
        let sub = match args.first().map(String::as_str) {
            Some("ui" | "studio") => &args[1..],
            _ => args,
        };
        if cli::command_index(sub)
            .is_some_and(|i| matches!(sub[i].as_str(), "openapi" | "generate"))
        {
            return ui::write_report(
                netba_tools::openapi_failure("Duplicate --json".into())?,
                true,
            );
        }
        return Err("NB5002 Duplicate or conflicting option --json".into());
    }
    // Hard links or renamed copies can replace legacy entry points without
    // installing, locating or launching a second program.
    if let Some(bin) = env::args_os().next() {
        match Path::new(&bin).file_stem().and_then(|s| s.to_str()) {
            Some("netbastudio") => return ui::run(Group::StudioAlias, args, flags),
            Some("netbaui-rs") => return ui::run(Group::UiAlias, args, flags),
            _ => {}
        }
    }
    let command = args.first().map(String::as_str);
    if command == Some("help") && args.len() == 2 && !args[1].starts_with('-') {
        flags.help = true;
        return run(&args[1..], flags);
    }
    if distribution::matches(args) {
        return distribution::run(args, flags);
    }
    let manager = command.is_some_and(manager::registered_command);
    if manager
        || command.is_none()
        || matches!(command, Some("help" | "version")) && args.len() == 1
    {
        if flags.help || command == Some("help") || command.is_none() && !flags.version && !json {
            if json {
                outln!("{}", serde_json::json!({"help":HELP}));
            } else {
                outln!("{HELP}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        if flags.version || command == Some("version") {
            if json {
                outln!(
                    "{}",
                    serde_json::json!({"version":env!("CARGO_PKG_VERSION"),"ui":netbaui_compiler::UI_VERSION})
                );
            } else {
                outln!("{}", env!("CARGO_PKG_VERSION"));
            }
            return Ok(ExitCode::SUCCESS);
        }
        if let Some(name) = command {
            return manager::run(args, json).map_err(|e| format!("NB5002 {name}: {e}"));
        }
    }
    match command {
        Some("ui") => ui::run(Group::Ui, &args[1..], flags),
        Some("studio")
            if args.len() == 1 || args[1].starts_with("--config") || args[1] == "--reload" =>
        {
            let mut session = vec!["dev".into()];
            session.extend_from_slice(&args[1..]);
            ui::run(Group::Studio, &session, flags)
        }
        Some("studio") => ui::run(Group::Studio, &args[1..], flags),
        _ if cli::command_index(args).is_some_and(|i| args[i] == "dev") => dev::run(args, flags),
        _ if cli::command_index(args).is_some_and(|i| args[i] == "build") => {
            build::run(args, flags)
        }
        _ if cli::command_index(args).is_some_and(|i| args[i] == "release") => {
            release::run(args, flags)
        }
        _ => ui::run(Group::Shortcut, args, flags),
    }
}

fn main() -> ExitCode {
    let args = env::args_os()
        .skip(1)
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>();
    let Ok(mut args) = args else {
        errln!("NB5002 Expected UTF-8 arguments");
        return ExitCode::FAILURE;
    };
    let flags = cli::Globals::take(&mut args);
    let cli::Globals {
        quiet,
        verbose,
        json,
        ..
    } = flags;
    let _ = QUIET.set(quiet && !json);
    let result = if quiet && verbose {
        Err("NB5002 Choose --quiet or --verbose".into())
    } else {
        if verbose {
            errln!(
                "netba {} · {} · {}",
                env!("CARGO_PKG_VERSION"),
                args.first().map_or("help", String::as_str),
                env::current_dir().unwrap_or_default().display()
            );
        }
        run(&args, flags)
    };
    let code = result.unwrap_or_else(|message| {
        let mut error = ToolReport::failure(message.clone());
        if json && !output::failed() {
            if ui::is_release(&args) {
                error.data = serde_json::json!({"error": diagnostic::Issue::new(message, "error", "NB8003")});
            }
            let _ = error.write_to(true, output::stdout(), io::sink());
        }
        let _ = error.write_to(false, io::sink(), io::stderr().lock());
        ExitCode::from(error.status.exit_code())
    });
    output::finish(code)
}
