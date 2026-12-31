//! Parse OpenAPI flags into the SDK request.
use netba_tools::{OpenApi, OpenApiMode as Mode, ProjectOptions};
use std::collections::HashSet;

pub(crate) const HELP: &str =
    "netbastudio openapi [SOURCE... | --batch FILE] [--list | --write | --check]
  SOURCE         UTF-8 OpenAPI 3.0/3.1 or Swagger 2.0 JSON/YAML file or HTTP(S) URL
  --batch FILE   Page and operation selections (default netbaui.openapi.json beside config)
  --menu         Add missing navigation links for direct inputs
  --list         Discover resources without a project
  --write        Validate and apply all source changes together (default preview)
  --expect HASH  Require the reviewed plan hash with --write
  --check        Exit 2 for pending changes, 1 for errors, 0 when clean
  --json         Print one machine-readable report
  --config FILE  Project configuration       --ui-root DIR  UI distribution root";

pub fn parse(args: Vec<String>, options: &mut ProjectOptions) -> Result<OpenApi, String> {
    if options.output.is_some() || !options.overrides.is_empty() {
        return Err("Unsupported project flags for openapi".into());
    }
    let mut parsed = OpenApi::default();
    let mut args = args.into_iter().peekable();
    let mut seen = HashSet::new();
    if options.config.is_some() {
        seen.insert("--config".to_owned());
    }
    if options.ui_root.is_some() {
        seen.insert("--ui-root".to_owned());
    }
    while let Some(arg) = args.next() {
        if arg == "--" {
            parsed.inputs.extend(args);
            break;
        }
        if !arg.starts_with('-') {
            parsed.inputs.push(arg);
            continue;
        }
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, v)| (key, Some(v)));
        if !seen.insert(flag.to_string()) {
            return Err(format!("Duplicate {flag}"));
        }
        let mut value = || {
            inline
                .map(str::to_owned)
                .or_else(|| args.next_if(|v| !v.starts_with('-')))
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("Missing value for {flag}"))
        };
        match flag {
            "--batch" => parsed.batch = Some(value()?.into()),
            "--config" => options.config = Some(value()?.into()),
            "--ui-root" => options.ui_root = Some(value()?.into()),
            "--expect" => parsed.expect = Some(value()?),
            _ if inline.is_some() => return Err(format!("Invalid option {flag}")),
            "--json" => (),
            "--menu" => parsed.menu = true,
            "--list" | "--check" | "--write" => {
                if parsed.mode != Mode::Preview {
                    return Err("Choose only one of --list, --write and --check".into());
                }
                parsed.mode = match flag {
                    "--list" => Mode::List,
                    "--write" => Mode::Write,
                    _ => Mode::Check,
                };
            }
            _ => return Err(format!("Unknown openapi option {flag}")),
        }
    }
    Ok(parsed)
}
