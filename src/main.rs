//! Process boundary for Netba CLI. Each product owns its argument grammar.
mod cli;
mod openapi;
mod studio;
mod ui;

use netba_tools::{ToolReport, diagnostic};
use std::{env, io, path::Path, process::ExitCode};

const HELP: &str = "Netba CLI · development tools for Netba projects

Usage: netba <group> <command> [options]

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
    match args.first().map(String::as_str) {
        None | Some("-h" | "--help" | "help") if args.len() <= 1 => {
            println!("{HELP}");
            if !cfg!(feature = "studio") {
                println!("Headless build: the editor and project manager require the full kit.");
            }
        }
        Some("-v" | "--version") if args.len() == 1 => println!("{}", env!("CARGO_PKG_VERSION")),
        Some("ui") => return ui::run(Group::Ui, &args[1..]),
        Some("studio") => return ui::run(Group::Studio, &args[1..]),
        Some("help") if args.len() == 2 => match args[1].as_str() {
            "ui" => return ui::run(Group::Ui, &[]),
            "studio" => return ui::run(Group::Studio, &[]),
            other => return Err(format!("NB5002 Unknown group {other}")),
        },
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
    run(&args).unwrap_or_else(|message| {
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
