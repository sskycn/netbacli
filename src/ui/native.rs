//! Execute compiler and release commands outside Studio's shared tool API.
use super::{UI_HELP, analyze, embed, serve};
use crate::cli::Native;
use netba_tools::{Command, ProjectOptions};
use std::process::ExitCode;

pub fn run(
    native: Native,
    mut options: ProjectOptions,
    json: bool,
    legacy_ui: bool,
) -> Result<ExitCode, String> {
    let words: Vec<_> = native.words.iter().map(String::as_str).collect();
    let name = words[0];
    let serving = matches!(name, "serve" | "preview");
    let check = native.check;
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
            return super::run_tool(options, Command::Build, json);
        }
        ["analyze"] | ["build"] => {
            // Match the legacy build path for custom component distributions.
            if !legacy_ui || options.ui_root.is_none() {
                netba_tools::check_ui(&mut options)?;
            }
            return analyze::run(options, native.analyze, json);
        }
        ["serve" | "preview"] => {
            if !settings
                .keys()
                .all(|k| matches!(k.as_str(), "outDir" | "base" | "host" | "port"))
            {
                return Err("NB5002 serve accepts only published site and listener options".into());
            }
            serve::run(options, native.ssr, check, json)?;
        }
        ["release", directory] => {
            validate_release(&options)?;
            netba_tools::check_ui(&mut options)?;
            serve::publish(options, directory, native.ssr, json)?;
        }
        ["deploy", targets @ ..]
            if settings
                .keys()
                .all(|k| matches!(k.as_str(), "outDir" | "base")) =>
        {
            return serve::deploy::upload(options, targets, check, json, &native.deployment);
        }
        ["rollback", targets @ .., id] if options.config.is_none() && settings.is_empty() => {
            return crate::deploy::rollback(targets, id, check, json, &native.deployment);
        }
        _ => return Err(format!("NB5002 Unsupported {name} arguments\n{UI_HELP}")),
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn validate_release(options: &ProjectOptions) -> Result<(), String> {
    let settings = &options.overrides;
    if options.output.is_some()
        || settings.contains_key("outDir")
        || settings.contains_key("host")
        || settings.contains_key("port")
        || settings.get("manifest").and_then(|v| v.as_bool()) == Some(false)
    {
        return Err(
            "NB5002 release requires a new directory and a manifest, without listener options"
                .into(),
        );
    }
    Ok(())
}
