//! NetbaUI and Studio share their headless tools. Only an explicit Studio
//! session may open an editor. The editor runs in a separate process.
mod analyze;
mod embed;
pub(crate) mod native;
mod serve;
pub(crate) use serve::publish_member;

use crate::cli::{self, Action};
use netba_tools::{Command, Development, Event, Message, ProjectOptions, ToolReport};
use netbaui_compiler::{BuildReport, UI_VERSION};
use std::{io, process::ExitCode};

const UI_HELP: &str = "netba ui <command> [options]

Project commands
  new | init [DIRECTORY] [--template minimal|shell|admin|workshop]
  build [--manifest] [--json]     Build production assets
  check [--deep] [--json]         Verify sources or compare published files
  test [--json]                   Check accessibility and obsolete markup
  clean [--check] | doctor          Verify managed outputs or environment
  watch                           Rebuild on source changes
  run | dev [--reload] [--host HOST] [--port PORT]   Preview without an editor

Generation and publishing
  generate | openapi --help                  Discover, preview or sync API pages
  upgrade [--rollback ID] [--check | --write --expect HASH] [--json]
  content [--write] [--json]      Review or write content changes
  publish [--json]                Validate and publish the project

Compiler and release commands
  compile FILE [-o FILE]          Compile one page
  analyze | build --analyze       Report transfer sizes and build decisions
  serve | preview [--check]       Serve or verify a release
  package | release DIRECTORY [--ssr FILE]  Create a verified release
  deploy HOST:/ROOT... [--check]     Deploy static files
  rollback HOST:/ROOT RELEASE_ID  Activate a prior static release
    --service UNIT --health-url URL  Optional restart and health checks with rollback
    --connect-timeout SECONDS     SSH connection limit (default 15)
    --timeout SECONDS             Single-host or per-SSH limit (default 300)
    --hosts FILE --batch-size N --canary N|P%  Rolling and canary deployments
    --lb FILE --traffic-steps 5,20,50          HAProxy draining and weighted canaries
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
        cli::command_index(args).map(|index| args[index].as_str()),
        Some("serve" | "preview" | "package" | "release" | "deploy" | "rollback")
    )
}

pub fn run(group: Group, args: &[String], globals: cli::Globals) -> Result<ExitCode, String> {
    let json = globals.json;
    let studio = matches!(group, Group::Studio | Group::StudioAlias);
    let mut args = std::borrow::Cow::Borrowed(args);
    let index = cli::command_index(&args);
    if !studio && let Some(i) = index {
        let alias = match args[i].as_str() {
            "new" => Some("init"),
            "run" => Some("dev"),
            "generate" => {
                if args.get(i + 1).is_some_and(|s| s == "openapi") {
                    args.to_mut().remove(i + 1);
                }
                Some("openapi")
            }
            "package" => Some("release"),
            _ => None,
        };
        if let Some(alias) = alias {
            args.to_mut()[i] = alias.into();
        }
    }
    let command = index.map(|i| args[i].as_str());
    let flags = || args.iter().take_while(|v| *v != "--");
    if globals.help {
        let text = match command {
            Some("openapi" | "generate") => crate::openapi::HELP.replacen(
                "netbastudio",
                match group {
                    Group::StudioAlias => "netbastudio",
                    Group::Studio => "netba studio",
                    _ => "netba ui",
                },
                1,
            ),
            Some("serve" | "preview") if !studio => serve::HELP.to_owned(),
            Some("deploy" | "rollback") if !studio => crate::deploy::HELP.to_owned(),
            _ => help(group),
        };
        if json {
            outln!("{}", serde_json::json!({"help":text}));
        } else {
            outln!("{text}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut native_command = None;
    if !studio && let Some(name) = command {
        match name {
            "__node_api" | "__bridge" if args[0] == name => return bridge(&args),
            "compile" | "analyze" | "serve" | "preview" | "release" | "deploy" | "rollback"
            | "dist" | "embed" => native_command = Some(name),
            "build" if flags().any(|s| s == "--analyze") => native_command = Some(name),
            "clean" | "doctor" | "init" | "build" | "check" | "test" | "watch" | "dev"
            | "openapi" | "content" | "upgrade" | "publish" | "projects" | "studio" => {}
            _ if group == Group::Shortcut => {
                return Err(format!("NB5002 Unknown command {name}. Run netba --help."));
            }
            _ => {}
        }
    }
    if globals.version {
        let version = if native_command.is_some() || matches!(group, Group::Ui | Group::UiAlias) {
            UI_VERSION
        } else {
            env!("CARGO_PKG_VERSION")
        };
        if json {
            outln!("{}", serde_json::json!({"version":version}));
        } else {
            outln!("{version}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let allow_empty_base = native_command.is_some()
        || !studio && matches!(command, Some("build" | "check" | "test" | "watch" | "dev"));
    let request = cli::parse(args.iter().cloned(), allow_empty_base, native_command, json)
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
        Action::Native(native) => {
            return native::run(native, options, json, group == Group::UiAlias);
        }
        Action::Help => outln!("{}", help(group)),
        Action::Projects(path) => return crate::studio::open(options, Some(path), false),
        Action::Develop {
            editor: true,
            reload,
            ..
        } if studio => {
            if json {
                return Err(
                    "NB5002 An interactive editor cannot stream JSON. Use netba dev --json".into(),
                );
            }
            return crate::studio::open(options, None, reload);
        }
        Action::Develop { serve, reload, .. } => develop(options, serve, reload, json, true)?,
        // The standalone compiler can scaffold without an installed runtime.
        Action::Tool(Command::Init {
            directory,
            template,
        }) if group == Group::UiAlias => {
            if let Some(line) = netbaui_compiler::init::run(&directory, &template)? {
                outln!("{line}");
            }
        }
        // Preserve custom component distributions in legacy compiler builds.
        // The unified commands always use Studio's exact runtime checks.
        Action::Tool(Command::Build) if group == Group::UiAlias && options.ui_root.is_some() => {
            let result = netbaui_compiler::Project::production(options)
                .and_then(|p| p.build_once(netbaui_compiler::BuildRequest::Full));
            match result {
                Ok(build) if json => outln!("{}", serde_json::json!(build)),
                Ok(build) => report(&build),
                Err(error) if json => {
                    outln!("{}", serde_json::json!({"error":error}));
                    return Ok(ExitCode::FAILURE);
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Action::Tool(command) => return run_tool(options, command, json),
        Action::Report(report) => return write_report(report, json),
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn run_tool(
    options: ProjectOptions,
    command: Command,
    json: bool,
) -> Result<ExitCode, String> {
    let report = netba_tools::tools::execute_for_output(options, command, json)?;
    write_report(report, json)
}

pub(super) fn write_report(report: ToolReport, json: bool) -> Result<ExitCode, String> {
    let result = if crate::quiet() {
        report.write_to(false, io::sink(), io::stderr().lock())
    } else {
        report.write_to(json, crate::output::stdout(), io::stderr().lock())
    };
    if let Err(error) = result {
        if !crate::output::failed() {
            return Err(error.to_string());
        }
        if !json {
            for line in &report.diagnostics {
                errln!("{line}");
            }
        }
    }
    Ok(ExitCode::from(report.status.exit_code()))
}

pub(crate) fn develop(
    mut options: ProjectOptions,
    serve: bool,
    reload: bool,
    json: bool,
    watch: bool,
) -> Result<(), String> {
    let session = if serve {
        Development::dev(&mut options, reload)?
    } else {
        Development::watch(&mut options)?
    };
    let stop = session.sender();
    let closed = stop.clone();
    ctrlc::set_handler(move || {
        let _ = stop.send(Message::Stop);
    })
    .map_err(|e| e.to_string())?;
    session.run_with_watch(watch, |event, _, _| {
        if json {
            use serde_json::json;
            let line = match event {
                Event::Ready => json!({"event":"ready"}),
                Event::Preview(url) => json!({"event":"preview","url":url}),
                Event::Built(Ok(report)) => json!({"event":"built","report":report}),
                Event::Built(Err(error)) => json!({"event":"error","error":error}),
                Event::Warning(message) => json!({"event":"warning","message":message}),
                Event::Request(()) => return Ok(()),
            };
            outln!("{line}");
        } else {
            match event {
                Event::Preview(url) => outln!("{url}"),
                Event::Warning(message) => errln!("{message}"),
                Event::Built(Ok(report)) => self::report(report),
                Event::Built(Err(error)) => errln!("{error}"),
                _ => (),
            }
        }
        if crate::output::failed() {
            let _ = closed.send(Message::Stop);
        }
        Ok(())
    })
}

fn report(result: &BuildReport) {
    for warning in &result.warnings {
        errln!("{warning}");
    }
    outln!(
        "Verified {} pages, compiled {}",
        result.manifest.pages.len(),
        result.rebuilt.len()
    );
}

// Preserve the versioned Node bridge used by the NetbaUI package.
fn bridge(args: &[String]) -> Result<ExitCode, String> {
    let api = format!("1@{UI_VERSION}");
    if args[0] == "__node_api" {
        outln!("{api}");
    } else if args.get(1) == Some(&api) {
        let result = netbaui_compiler::run_bridge(io::stdin().lock(), crate::output::stdout());
        if !crate::output::failed() {
            result?;
        }
    } else {
        return Err(format!("NB5003 Expected NetbaUI Node API {api}"));
    }
    Ok(ExitCode::SUCCESS)
}
