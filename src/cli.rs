//! Project arguments shared by UI and Studio. Parsing never starts a server or
//! touches project files. OpenAPI retains its own versioned diagnostic report.
use crate::openapi;
use netba_tools::{Command, ProjectOptions, ToolReport, Upgrade};
use serde_json::Value;
use std::{collections::HashSet, path::PathBuf};

pub const HELP: &str = "Netba Studio · local development environment
  netbastudio dev [--config FILE] [--reload] [--no-studio] [--host HOST] [--port NUMBER] [--base /path/]
  netbastudio watch [--config FILE]
  netbastudio projects DIRECTORY
  netbastudio init [directory] [--template minimal|shell|admin|workshop]
  netbastudio build | check [--deep] | test [--json]
  netbastudio openapi --help
  netbastudio upgrade [--rollback ID] [--check | --write --expect HASH] [--json]
  netbastudio content [--write] [--json]
  netbastudio publish [--json]
  --ui-root DIR   Select matching NetbaUI runtime assets
  --help  --version";

/// A host decides how to dispatch interactive requests.
pub enum Action {
    Tool(Command),
    Report(ToolReport),
    Develop {
        serve: bool,
        reload: bool,
        editor: bool,
    },
    Projects(PathBuf),
    Help,
    Version,
}

pub struct Invocation {
    pub options: ProjectOptions,
    pub action: Action,
    pub json: bool,
}

/// Ignore literal positional values after the option terminator.
pub fn structured(args: &[String]) -> bool {
    args.iter()
        .take_while(|s| s.as_str() != "--")
        .any(|s| s == "--json")
}

/// Parse arguments excluding the executable name. Set options.cwd explicitly
/// before dispatch when embedding the tools outside the working directory.
pub fn parse(
    args: impl IntoIterator<Item = String>,
    allow_empty_base: bool,
) -> Result<Invocation, String> {
    let mut args = args.into_iter().peekable();
    let mut options = ProjectOptions::default();
    let mut positional = vec![];
    let mut template = None;
    let mut no_studio = false;
    let mut reload = false;
    let mut check = false;
    let mut deep = false;
    let mut upgrade = Upgrade::default();
    let mut json = false;
    let mut seen = HashSet::new();
    let mut insert = |name: &str, value: Value| {
        options.overrides.insert(name.into(), value);
    };
    while let Some(arg) = args.next() {
        if arg == "--" {
            positional.extend(args);
            break;
        }
        if arg == "openapi" && positional.is_empty() {
            if json || reload || no_studio || template.is_some() || check {
                return Err("NB5002 Invalid openapi options".into());
            }
            let args: Vec<_> = args.collect();
            let flags = || args.iter().take_while(|v| *v != "--");
            let structured =
                structured(&args) && !flags().any(|v| matches!(v.as_str(), "-h" | "--help"));
            let action = if flags().any(|v| matches!(v.as_str(), "-h" | "--help")) {
                Action::Report(ToolReport {
                    output: vec![openapi::HELP.into()],
                    ..Default::default()
                })
            } else {
                match openapi::parse(args, &mut options) {
                    Ok(request) => Action::Tool(Command::OpenApi(request)),
                    Err(message) => Action::Report(netba_tools::openapi_failure(message)?),
                }
            };
            return Ok(Invocation {
                options,
                action,
                json: structured,
            });
        }
        if !arg.starts_with('-') {
            positional.push(arg);
            continue;
        }
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, v)| (key, Some(v.to_string())));
        let canonical = match key {
            "-o" => "--output".to_owned(),
            _ if key.starts_with("--no-") && key != "--no-studio" => format!("--{}", &key[5..]),
            _ => key.to_owned(),
        };
        if !seen.insert(canonical) {
            return Err(format!("NB5002 Duplicate or conflicting option {key}"));
        }
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next_if(|v| !v.starts_with('-')))
                // NetbaUI accepts an empty base to restore relative URLs.
                .filter(|v| !v.is_empty() || (allow_empty_base && key == "--base"))
                .ok_or_else(|| format!("NB5002 Missing value for {key}"))
        };
        match key {
            "-h" | "--help" if inline.is_none() => {
                return Ok(Invocation {
                    options,
                    action: Action::Help,
                    json: false,
                });
            }
            "-v" | "--version" if inline.is_none() => {
                return Ok(Invocation {
                    options,
                    action: Action::Version,
                    json: false,
                });
            }
            "--reload" if inline.is_none() => reload = true,
            "--no-studio" if inline.is_none() => no_studio = true,
            "--json" if inline.is_none() => json = true,
            "--write"
                if inline.is_none()
                    && positional
                        .first()
                        .is_some_and(|v| v == "upgrade" || v == "content") =>
            {
                upgrade.write = true
            }
            "--expect" if positional.first().is_some_and(|v| v == "upgrade") => {
                upgrade.expect = Some(value()?)
            }
            "--rollback" if positional.first().is_some_and(|v| v == "upgrade") => {
                upgrade.rollback = Some(value()?)
            }
            "--deep" if inline.is_none() && positional.first().is_some_and(|v| v == "check") => {
                deep = true
            }
            "--check" if inline.is_none() => check = true,
            "--template" => template = Some(value()?),
            "--config" => options.config = Some(value()?.into()),
            "--ui-root" => options.ui_root = Some(value()?.into()),
            "-o" | "--output" => options.output = Some(value()?.into()),
            "--src" | "--pages" | "--base" | "--host" => insert(&key[2..], value()?.into()),
            "--port" => insert(
                "port",
                value()?
                    .parse::<std::num::NonZeroU16>()
                    .map_err(|_| "NB5002 Invalid port")?
                    .get()
                    .into(),
            ),
            "--out-dir" => insert("outDir", value()?.into()),
            "--asset-mode" => insert("assetMode", value()?.into()),
            "--html-mode" => insert("htmlMode", value()?.into()),
            "--css-mode" => insert("cssMode", value()?.into()),
            "--js-mode" => insert("jsMode", value()?.into()),
            _ => {
                let flag = key.strip_prefix("--").unwrap_or("");
                let name = flag.strip_prefix("no-").unwrap_or(flag);
                if inline.is_some()
                    || !matches!(
                        name,
                        "manifest"
                            | "manual"
                            | "strict"
                            | "minify"
                            | "optimize"
                            | "max-compress"
                            | "precompress"
                    )
                {
                    return Err(format!("NB5002 Unknown option {arg}\n{HELP}"));
                }
                let enabled = name == flag;
                insert(
                    if name == "max-compress" {
                        "maxCompress"
                    } else {
                        name
                    },
                    Value::Bool(enabled),
                );
            }
        }
    }
    if options.output.is_some() && options.overrides.contains_key("outDir") {
        return Err("NB5002 Choose either --output or --out-dir".into());
    }
    if no_studio && positional.first().map(String::as_str) != Some("dev") {
        return Err("NB5002 --no-studio is only valid with dev".into());
    }
    let mode = positional.first().map(String::as_str);
    if reload && mode != Some("dev") {
        return Err("NB5002 --reload is only valid with dev".into());
    }
    if let Some(name @ ("content" | "publish" | "upgrade")) = mode {
        if positional.len() != 1
            || template.is_some()
            || options.output.is_some()
            || !options.overrides.is_empty()
            || (name != "upgrade" && check)
        {
            return Err(format!("NB5002 Invalid {name} options"));
        }
        let task = match name {
            "publish" => Command::Publish,
            "content" => Command::Content {
                write: upgrade.write,
            },
            _ => {
                upgrade.validate(check)?;
                Command::Upgrade {
                    options: upgrade,
                    check,
                }
            }
        };
        return Ok(Invocation {
            options,
            action: Action::Tool(task),
            json,
        });
    }
    if matches!(mode, Some("clean" | "doctor"))
        && positional.len() == 1
        && template.is_none()
        && options.output.is_none()
    {
        let task = if mode == Some("clean") {
            Command::Clean { dry_run: check }
        } else if !check {
            Command::Doctor
        } else {
            return Err("NB5002 Unsupported doctor options".into());
        };
        return Ok(Invocation {
            options,
            action: Action::Tool(task),
            json,
        });
    }
    if check {
        return Err("NB5002 --check requires clean, upgrade or openapi".into());
    }
    if template.is_some() && positional.first().map(String::as_str) != Some("init") {
        return Err("NB5002 --template is only valid with init".into());
    }
    let Some(command) = positional.first().map(String::as_str) else {
        if !seen.is_empty() {
            return Err("NB5002 Missing command".into());
        }
        return Ok(Invocation {
            options,
            action: Action::Help,
            json: false,
        });
    };
    if json
        && !matches!(
            command,
            "build" | "check" | "test" | "init" | "dev" | "watch"
        )
    {
        return Err("NB5002 Invalid --json command".into());
    }
    let request = match command {
        "init"
            if positional.len() <= 2
                && options.output.is_none()
                && options.config.is_none()
                && options.overrides.is_empty() =>
        {
            let dir = positional.get(1).map(String::as_str).unwrap_or(".");
            Command::Init {
                directory: dir.into(),
                template: template.unwrap_or_else(|| "minimal".into()),
            }
        }
        "projects" | "studio"
            if positional.len() == 2
                && options.output.is_none()
                && options.config.is_none()
                && options.overrides.is_empty() =>
        {
            return Ok(Invocation {
                options,
                action: Action::Projects(positional[1].clone().into()),
                json,
            });
        }
        "watch" | "dev" if positional.len() == 1 && options.output.is_none() => {
            let serve = command == "dev";
            return Ok(Invocation {
                options,
                action: Action::Develop {
                    serve,
                    reload,
                    editor: serve && !no_studio,
                },
                json,
            });
        }
        "build" if positional.len() == 1 => Command::Build,
        "check" if positional.len() == 1 => Command::Check { deep },
        "test" if positional.len() == 1 => Command::Test,
        _ => return Err(format!("NB5002 Unsupported command or arguments\n{HELP}")),
    };
    Ok(Invocation {
        options,
        action: Action::Tool(request),
        json,
    })
}
