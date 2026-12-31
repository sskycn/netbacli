//! Compiler and release commands that are not part of Studio's tool API.
//! Parse their operands here and let the shared parser validate project flags.
use super::{UI_HELP, analyze, embed, runtime, serve};
use netba_tools::{
    Command,
    cli::{self, Action},
    execute,
};
use netbaui_compiler::UI_VERSION;
use std::process::ExitCode;

fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--ui-root"
            | "--config"
            | "--output"
            | "-o"
            | "--src"
            | "--pages"
            | "--base"
            | "--host"
            | "--port"
            | "--out-dir"
            | "--asset-mode"
            | "--html-mode"
            | "--css-mode"
            | "--js-mode"
            | "--template"
            | "--ssr"
    )
}

/// Locate the verb without mistaking an option's value for a command.
pub fn command(args: &[String]) -> Option<&str> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            return args.next().map(String::as_str);
        }
        if !arg.starts_with('-') {
            return Some(arg);
        }
        if takes_value(arg) {
            args.next()?;
        }
    }
    None
}

/// NetbaUI uses an explicit empty base to override an absolute prefix in
/// the config. Let the shared parser check duplicates and flag placement
/// before restoring this one permitted empty string.
pub fn parse_project(mut args: Vec<String>) -> Result<cli::Invocation, String> {
    let mut relative = false;
    for i in 0..args.len() {
        match args[i].as_str() {
            "--" => break,
            "--base=" => {
                args[i].push('/');
                relative = true;
            }
            "--base" if args.get(i + 1).is_some_and(String::is_empty) => {
                args[i + 1].push('/');
                relative = true;
            }
            _ => {}
        }
    }
    let mut request = cli::parse(args)?;
    if relative && let Some(base) = request.options.overrides.get_mut("base") {
        *base = "".into();
    }
    Ok(request)
}

pub fn run(name: &str, args: &[String]) -> Result<ExitCode, String> {
    let serving = matches!(name, "serve" | "preview");
    let mut flags = vec![String::from("build")];
    let mut words = Vec::new();
    let mut ssr = None;
    let mut check = false;
    let mut explain = false;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        if arg == "--" {
            words.extend(args.map(String::as_str));
            break;
        }
        if !arg.starts_with('-') {
            words.push(arg.as_str());
            continue;
        }
        let mut value = || {
            args.next_if(|v| !v.starts_with('-') && (!v.is_empty() || arg == "--base"))
                .ok_or_else(|| format!("NB5002 Missing value for {arg}"))
        };
        match arg.as_str() {
            "--check" if !check && (serving || name == "deploy") => check = true,
            "--analyze" if !explain && name == "build" => explain = true,
            "--ssr" if ssr.is_none() && (serving || name == "release") => {
                ssr = Some(value()?.into())
            }
            _ if arg.starts_with("--ssr=")
                && arg.len() > 6
                && ssr.is_none()
                && (serving || name == "release") =>
            {
                ssr = Some(arg[6..].into());
            }
            _ => {
                flags.push(arg.clone());
                if takes_value(arg) {
                    flags.push(value()?.clone());
                }
            }
        }
    }
    let request = parse_project(flags).map_err(|e| e.replace(cli::HELP, UI_HELP))?;
    match request.action {
        Action::Help => {
            println!("{}", if serving { serve::HELP } else { UI_HELP });
            return Ok(ExitCode::SUCCESS);
        }
        Action::Version => {
            println!("{UI_VERSION}");
            return Ok(ExitCode::SUCCESS);
        }
        Action::Tool(Command::Build) => {}
        _ => return Err("NB5002 Invalid compiler options".into()),
    }
    let mut options = request.options;
    let json = request.json;
    if json && (matches!(name, "dist" | "embed") || serving && !check) {
        return Err(format!(
            "NB5002 Invalid --json for {name}. Use serve --check for verification"
        ));
    }
    if options.output.is_some() && name != "compile" {
        return Err("NB5002 Use --output with compile only".into());
    }
    let settings = &options.overrides;
    match words.as_slice() {
        ["dist"] if options.config.is_none() && settings.keys().all(|k| k == "manifest") => {
            netbaui_compiler::build_distribution(
                settings.get("manifest").and_then(|v| v.as_bool()) == Some(true),
            )
            .map_err(|e| e.to_string())?;
        }
        ["embed"] => {
            runtime::check_ui(&mut options)?;
            embed::run(options)?;
        }
        ["compile", input] => {
            options.input = Some(input.into());
            return super::write_report(execute(options, Command::Build)?, json);
        }
        ["analyze"] | ["build"] => {
            runtime::check_ui(&mut options)?;
            return analyze::run(options, explain, json);
        }
        ["serve" | "preview"] => {
            if !settings
                .keys()
                .all(|k| matches!(k.as_str(), "outDir" | "base" | "host" | "port"))
            {
                return Err("NB5002 serve accepts only published site and listener options".into());
            }
            serve::run(options, ssr, check, json)?;
        }
        ["release", directory] => {
            if settings.contains_key("outDir")
                || settings.contains_key("host")
                || settings.contains_key("port")
                || settings.get("manifest").and_then(|v| v.as_bool()) == Some(false)
            {
                return Err("NB5002 release requires a new directory and a manifest, without listener options".into());
            }
            runtime::check_ui(&mut options)?;
            serve::publish(options, directory, ssr, json)?;
        }
        ["deploy", target]
            if settings
                .keys()
                .all(|k| matches!(k.as_str(), "outDir" | "base")) =>
        {
            serve::deploy::upload(options, target, check, json)?;
        }
        ["rollback", target, id] if options.config.is_none() && settings.is_empty() => {
            serve::deploy::rollback(target, id, json)?;
        }
        _ => return Err(format!("NB5002 Unsupported {name} arguments\n{UI_HELP}")),
    }
    Ok(ExitCode::SUCCESS)
}
