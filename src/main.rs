//! Process boundary for Netba CLI. Each product owns its argument grammar.
// Output policy belongs to this process, never to the reusable libraries.
static QUIET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
fn quiet() -> bool {
    QUIET.get().copied().unwrap_or(false)
}
macro_rules! outln {
    ($($arg:tt)*) => {{ if !crate::quiet(){std::println!($($arg)*);} }};
}
mod cli;
mod manager;
mod openapi;
mod studio;
mod ui;

use netba_tools::{ToolReport, diagnostic};
use std::{env, io, path::Path, process::ExitCode};

const HELP: &str = "Netba CLI · development tools for Netba projects

Usage: netba [ui | studio] <command> [options]

  new | init [DIR]       Create a project (--template minimal|shell|admin|workshop)
  dev | run | watch      Preview, or rebuild on edits without a listener
  build | check | test   Build, verify or audit the project
  clean [--check]        Retire unchanged managed outputs, or preview the plan
  generate | openapi     Generate or sync pages from OpenAPI
  content | upgrade      Review content or generator changes
  package DIR | publish  Create a verified release or publish project outputs
  doctor | version       Check local assets and configuration, or show versions

Local product registrations
  install FILE | update FILE   Register an existing product from a local JSON file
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

fn run(args: &[String]) -> Result<ExitCode, String> {
    use ui::Group;
    // Hard links or renamed copies can replace legacy entry points without
    // installing, locating or launching a second program.
    if let Some(bin) = env::args_os().next() {
        match Path::new(&bin).file_stem().and_then(|s| s.to_str()) {
            Some("netbastudio") => return ui::run(Group::StudioAlias, args),
            Some("netbaui-rs") => return ui::run(Group::UiAlias, args),
            _ => {}
        }
    }
    let json = cli::structured(args);
    let command = args.first().map(String::as_str);
    if command == Some("help")
        && (args.len() == 2 || args.len() == 3 && json)
        && !args[1].starts_with('-')
    {
        let mut subject = vec![args[1].clone(), "--help".into()];
        if json {
            subject.push("--json".into());
        }
        return run(&subject);
    }
    if let Some(name) = command
        && manager::registered_command(name)
    {
        if args.get(1).is_some_and(|v| v == "--help" || v == "-h") {
            if json {
                outln!("{}", serde_json::json!({"help":HELP}));
            } else {
                outln!("{HELP}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        return manager::run(args).map_err(|e| format!("NB5002 {name}: {e}"));
    }
    if matches!(
        command,
        Some("version" | "--version" | "-v" | "help" | "--help" | "-h")
    ) && args.len() == 2
        && json
    {
        if matches!(command, Some("help" | "--help" | "-h")) {
            outln!("{}", serde_json::json!({"help":HELP}));
        } else {
            outln!(
                "{}",
                serde_json::json!({"version":env!("CARGO_PKG_VERSION"),"ui":netbaui_compiler::UI_VERSION})
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    match command {
        None | Some("-h" | "--help" | "help") if args.len() <= 1 => {
            outln!("{HELP}");
        }
        Some("version" | "-v" | "--version") if args.len() == 1 => {
            outln!("{}", env!("CARGO_PKG_VERSION"))
        }
        Some("ui") => return ui::run(Group::Ui, &args[1..]),
        Some("studio")
            if args.len() == 1 || args[1].starts_with("--config") || args[1] == "--reload" =>
        {
            let mut session = vec!["dev".into()];
            session.extend_from_slice(&args[1..]);
            return ui::run(Group::Studio, &session);
        }
        Some("studio") => return ui::run(Group::Studio, &args[1..]),
        _ => return ui::run(Group::Shortcut, args),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args = env::args_os()
        .skip(1)
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>();
    let Ok(args) = args else {
        eprintln!("NB5002 Expected UTF-8 arguments");
        return ExitCode::FAILURE;
    };
    let mut quiet = false;
    let mut verbose = false;
    let mut literal = false;
    let mut args = args;
    args.retain(|arg| {
        if literal {
            return true;
        }
        match arg.as_str() {
            "--" => literal = true,
            "--quiet" => {
                quiet = true;
                return false;
            }
            "--verbose" => {
                verbose = true;
                return false;
            }
            _ => (),
        }
        true
    });
    // Keep forwarded arguments literal. Leading JSON must stay on our side
    // of the terminator, including when dispatching to the OpenAPI parser.
    if args.first().is_some_and(|s| s == "--json") && args.len() > 1 {
        let end = args.iter().position(|s| s == "--").unwrap_or(args.len());
        args[..end].rotate_left(1);
    }
    let _ = QUIET.set(quiet && !cli::structured(&args));
    let result = if quiet && verbose {
        Err("NB5002 Choose --quiet or --verbose".into())
    } else {
        if verbose {
            eprintln!(
                "netba {} · {} · {}",
                env!("CARGO_PKG_VERSION"),
                args.first().map_or("help", String::as_str),
                env::current_dir().unwrap_or_default().display()
            );
        }
        run(&args)
    };
    result.unwrap_or_else(|message| {
        let mut error = ToolReport::failure(message.clone());
        if cli::structured(&args) {
            if ui::is_release(&args) {
                error.data = serde_json::json!({"error": diagnostic::Issue::new(message, "error", "NB8003")});
            }
            let _ = error.write_to(true, io::stdout().lock(), io::sink());
        }
        let _ = error.write_to(false, io::sink(), io::stderr().lock());
        ExitCode::from(error.status.exit_code())
    })
}
