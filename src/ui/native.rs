//! Compiler and release commands that are not part of Studio's tool API.
//! Parse their operands here and let the shared parser validate project flags.
use super::{UI_HELP, analyze, embed, serve};
use crate::cli::{self, Action};
use netba_tools::{Command, execute};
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
    command_index(args).map(|i| args[i].as_str())
}

pub fn command_index(args: &[String]) -> Option<usize> {
    let mut args = args.iter().enumerate();
    while let Some((i, arg)) = args.next() {
        if arg == "--" {
            return args.next().map(|(i, _)| i);
        }
        if !arg.starts_with('-') {
            return Some(i);
        }
        if takes_value(arg) {
            args.next()?;
        }
    }
    None
}

pub fn run(name: &str, args: &[String], legacy_ui: bool) -> Result<ExitCode, String> {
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
    let request = cli::parse(flags, true).map_err(|e| e.replace(cli::HELP, UI_HELP))?;
    match request.action {
        Action::Help => {
            outln!("{}", if serving { serve::HELP } else { UI_HELP });
            return Ok(ExitCode::SUCCESS);
        }
        Action::Version => {
            outln!("{UI_VERSION}");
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
            for line in netbaui_compiler::build_distribution(
                settings.get("manifest").and_then(|v| v.as_bool()) == Some(true),
            )
            .map_err(|e| e.to_string())?
            {
                outln!("{line}");
            }
        }
        ["embed"] => {
            netba_tools::check_ui(&mut options)?;
            embed::run(options)?;
        }
        ["compile", input] => {
            options.input = Some(input.into());
            return super::write_report(execute(options, Command::Build)?, json);
        }
        ["analyze"] | ["build"] => {
            // Match the legacy build path for custom component distributions.
            if !legacy_ui || options.ui_root.is_none() {
                netba_tools::check_ui(&mut options)?;
            }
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
            netba_tools::check_ui(&mut options)?;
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
