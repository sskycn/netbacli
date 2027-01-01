//! Project operations are independent of the command-line adapter and editor host.
use crate::{
    ProjectOptions, Status, ToolReport, Upgrade,
    build::publish,
    designer::{openapi, review},
    runtime,
    workspace::store::upgrade,
};
use netbaui_compiler::{BuildReport, BuildRequest, Project, init};
use serde_json::json;
use std::path::PathBuf;

mod development;
pub use development::Development;

/// One synchronous project operation. Use Development for long-lived watch and dev sessions.
pub enum Command {
    Init {
        directory: PathBuf,
        template: String,
    },
    Build,
    Clean {
        dry_run: bool,
    },
    Doctor,
    Check {
        deep: bool,
    },
    Test,
    OpenApi(openapi::Args),
    Upgrade {
        options: Upgrade,
        check: bool,
    },
    Content {
        write: bool,
    },
    Publish,
}

pub fn build_lines(report: &BuildReport) -> (String, Vec<String>) {
    (
        format!(
            "Verified {} pages, compiled {}",
            report.manifest.pages.len(),
            report.rebuilt.len()
        ),
        report.warnings.iter().map(ToString::to_string).collect(),
    )
}

/// Run one operation against SDK project options. Construction and validation
/// failures are returned to the host. A completed check can report pending
/// changes or diagnostics even when no files were written.
pub fn execute(options: ProjectOptions, command: Command) -> Result<ToolReport, String> {
    execute_for_output(options, command, true)
}

/// Text-only hosts can skip constructing a second copy of the build graph
/// as JSON. Only request structured output when consuming ToolReport::data.
pub fn execute_for_output(
    mut options: ProjectOptions,
    command: Command,
    structured: bool,
) -> Result<ToolReport, String> {
    if let Command::OpenApi(args) = command {
        // Discovery does not require an installed runtime.
        return openapi::run(args, options);
    }
    runtime::check_ui(&mut options)?;
    let result = match command {
        Command::Init {
            directory,
            template,
        } => {
            let message = init::run(&options.cwd.join(&directory), &template)?;
            return Ok(ToolReport {
                data: json!({"created":directory,"template":template}),
                output: message.into_iter().collect(),
                ..Default::default()
            });
        }
        Command::Doctor => {
            let project =
                options.config.is_some() || options.cwd.join("netbaui.config.json").is_file();
            if project {
                Project::production(options.clone()).map_err(|e| e.to_string())?;
            }
            let version = netbaui_compiler::UI_VERSION;
            return Ok(ToolReport {
                data: json!({"ok":true,"ui":version,"runtime":options.ui_root,"project":project}),
                output: vec![format!(
                    "NetbaUI {version} runtime verified (project configuration: {project})"
                )],
                ..Default::default()
            });
        }
        Command::Clean { dry_run } => {
            let files = Project::production(options)
                .and_then(|p| p.clean(dry_run).map_err(|e| *e))
                .map_err(|e| e.to_string())?;
            let verb = if dry_run { "Would clean" } else { "Cleaned" };
            return Ok(ToolReport {
                data: json!({"dryRun":dry_run,"files":files}),
                output: vec![format!("{verb} {} managed paths", files.len())],
                ..Default::default()
            });
        }
        Command::Content { write } => return publish::run(options, write, false),
        Command::Publish => return publish::run(options, true, true),
        Command::Upgrade {
            options: args,
            check,
        } => return upgrade::run(options, args, check, review::migrate),
        Command::OpenApi(_) => unreachable!(),
        Command::Build | Command::Check { .. } | Command::Test => Project::production(options)
            .and_then(|project| match command {
                Command::Test => project.test(),
                Command::Check { deep: true } => project.verify(),
                Command::Check { deep: false } => project.build_once(BuildRequest::Check),
                _ => project.build_once(BuildRequest::Full),
            }),
    };
    match result {
        Ok(report) => {
            let status = if matches!(command, Command::Test)
                && report.warnings.iter().any(|w| w.code.starts_with("NB7"))
            {
                Status::Failure
            } else {
                Status::Success
            };
            let (line, diagnostics) = build_lines(&report);
            Ok(ToolReport {
                data: if structured {
                    serde_json::to_value(report).map_err(|e| e.to_string())?
                } else {
                    serde_json::Value::Null
                },
                output: vec![line],
                diagnostics,
                status,
            })
        }
        Err(error) => Ok(ToolReport {
            data: json!({"error":error}),
            diagnostics: vec![error.to_string()],
            status: Status::Failure,
            ..Default::default()
        }),
    }
}
