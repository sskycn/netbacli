//! NetbaUI and Studio share their headless tools. Only an explicit Studio
//! session may open an editor. No command looks for other Netba binaries.
mod analyze;
mod embed;
mod native;
mod runtime;
mod serve;

use netba_tools::{
    Command, Development, Event, Message, ProjectOptions, ToolReport,
    cli::{self, Action},
    execute,
};
use netbaui_compiler::{BuildReport, UI_VERSION};
use std::{io, process::ExitCode};

const UI_HELP: &str = "netba ui <command> [options]

Project commands
  init [DIRECTORY] [--template minimal|shell|admin|workshop]
  build [--manifest] [--json]     Build production assets
  check [--deep] [--json]         Verify sources or compare published files
  test [--json]                   Check accessibility and obsolete markup
  watch                           Rebuild on source changes
  dev [--reload] [--host HOST] [--port PORT]   Preview without an editor

Generation and publishing
  openapi --help                  Discover, preview or sync API pages
  upgrade [--rollback ID] [--check | --write --expect HASH] [--json]
  content [--write] [--json]      Review or write content changes
  publish [--json]                Validate and publish the project

Compiler and release commands
  compile FILE [-o FILE]          Compile one page
  analyze | build --analyze       Report transfer sizes and build decisions
  serve | preview [--check]       Serve or verify a release
  release DIRECTORY [--ssr FILE]  Create a verified release
  deploy HOST:/ROOT [--check]     Deploy static files
  rollback HOST:/ROOT RELEASE_ID  Activate a prior static release
  dist [--manifest] | embed       Library and Cargo build tools

Project options
  --config FILE  --ui-root DIR  --src DIR  --pages DIR  --out-dir DIR  --base /path/
  --asset-mode auto|full  --html-mode readable|compact|minimal
  --css-mode full|shared|page  --js-mode modules|shared
  --[no-]manifest  --[no-]minify  --[no-]strict  --[no-]manual
  --[no-]optimize  --[no-]max-compress  --[no-]precompress
Use netba studio dev to open the editor, or netba studio projects DIRECTORY.";

#[derive(Clone, Copy, PartialEq)]
pub enum Group {
    Ui,
    Studio,
    UiAlias,
    StudioAlias,
    Shortcut,
}

fn help(group: Group) -> String {
    if group == Group::StudioAlias {
        cli::HELP.into()
    } else if group == Group::Studio {
        cli::HELP.replace("netbastudio", "netba studio")
    } else {
        UI_HELP.into()
    }
}

pub fn is_release(args: &[String]) -> bool {
    let args = if args.first().is_some_and(|s| s == "ui") {
        &args[1..]
    } else {
        args
    };
    matches!(
        native::command(args),
        Some("serve" | "preview" | "release" | "deploy" | "rollback")
    )
}

pub fn run(group: Group, args: &[String]) -> Result<ExitCode, String> {
    let studio = matches!(group, Group::Studio | Group::StudioAlias);
    let command = native::command(args);
    if !studio && let Some(name) = command {
        match name {
            "__node_api" | "__bridge" if args[0] == name => return bridge(args),
            "compile" | "analyze" | "serve" | "preview" | "release" | "deploy" | "rollback"
            | "dist" | "embed" => return native::run(name, args),
            "build"
                if args
                    .iter()
                    .take_while(|s| *s != "--")
                    .any(|s| s == "--analyze") =>
            {
                return native::run(name, args);
            }
            "init" | "build" | "check" | "test" | "watch" | "dev" | "openapi" | "content"
            | "upgrade" | "publish" | "projects" | "studio" => {}
            _ if group == Group::Shortcut => {
                return Err(format!("NB5002 Unknown command {name}. Run netba --help."));
            }
            _ => {}
        }
    }
    let request =
        if !studio && matches!(command, Some("build" | "check" | "test" | "watch" | "dev")) {
            native::parse_project(args.to_vec())
        } else {
            cli::parse(args.iter().cloned())
        }
        .map_err(|message| {
            if let Some(reason) = message.strip_suffix(cli::HELP) {
                format!("{reason}{}", help(group))
            } else {
                message
            }
        })?;
    // Keep the SDK default "." so diagnostics preserve relative source paths.
    let options = request.options;
    match request.action {
        Action::Help => println!("{}", help(group)),
        Action::Version if matches!(group, Group::Ui | Group::UiAlias) => println!("{UI_VERSION}"),
        Action::Version => println!("{}", env!("CARGO_PKG_VERSION")),
        Action::Projects(path) => crate::studio::projects(&path, options)?,
        Action::Develop {
            editor: true,
            reload,
            ..
        } if studio => crate::studio::dev(options, reload)?,
        Action::Develop { serve, reload, .. } => develop(options, serve, reload)?,
        // The standalone compiler can scaffold without an installed runtime.
        Action::Tool(Command::Init {
            directory,
            template,
        }) if group == Group::UiAlias => {
            netbaui_compiler::init::run(&directory, &template)?;
        }
        // Preserve custom component distributions in legacy compiler builds.
        // The unified commands always use Studio's exact runtime checks.
        Action::Tool(Command::Build) if group == Group::UiAlias && options.ui_root.is_some() => {
            let result = netbaui_compiler::Project::production(options)
                .and_then(|p| p.build_once(netbaui_compiler::BuildRequest::Full));
            match result {
                Ok(build) if request.json => println!("{}", serde_json::json!(build)),
                Ok(build) => report(&build),
                Err(error) if request.json => {
                    println!("{}", serde_json::json!({"error":error}));
                    return Ok(ExitCode::FAILURE);
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Action::Tool(command) => {
            let mut report = execute(options, command)?;
            // Only adapt usage text. Keep versioned reports and diagnostics intact.
            if group != Group::StudioAlias
                && let [line] = report.output.as_mut_slice()
                && line.starts_with("netbastudio openapi ")
            {
                *line = line.replacen(
                    "netbastudio",
                    if group == Group::Studio {
                        "netba studio"
                    } else {
                        "netba ui"
                    },
                    1,
                );
            }
            return write_report(report, request.json);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn write_report(report: ToolReport, json: bool) -> Result<ExitCode, String> {
    report
        .write_to(json, io::stdout().lock(), io::stderr().lock())
        .map_err(|e| e.to_string())?;
    Ok(ExitCode::from(report.status.exit_code()))
}

fn develop(mut options: ProjectOptions, serve: bool, reload: bool) -> Result<(), String> {
    let session = if serve {
        Development::dev(&mut options, reload)?
    } else {
        Development::watch(&mut options)?
    };
    let stop = session.sender();
    ctrlc::set_handler(move || {
        let _ = stop.send(Message::Stop);
    })
    .map_err(|e| e.to_string())?;
    session.run(|event, _, _| {
        // The SDK announces the actual preview URL and reports build errors.
        if let Event::Built(Ok(report)) = event {
            self::report(report);
        }
        Ok(())
    })
}

fn report(result: &BuildReport) {
    for warning in &result.warnings {
        eprintln!("{warning}");
    }
    println!(
        "Verified {} pages, compiled {}",
        result.manifest.pages.len(),
        result.rebuilt.len()
    );
}

// Preserve the versioned Node bridge used by the NetbaUI package.
fn bridge(args: &[String]) -> Result<ExitCode, String> {
    let api = format!("1@{UI_VERSION}");
    if args[0] == "__node_api" {
        println!("{api}");
    } else if args.get(1) == Some(&api) {
        netbaui_compiler::run_bridge()?;
    } else {
        return Err(format!("NB5003 Expected NetbaUI Node API {api}"));
    }
    Ok(ExitCode::SUCCESS)
}
