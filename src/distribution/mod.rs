//! Explicit artifact operations. Ordinary builds never publish or install.
mod install;
mod store;

use crate::{
    cli::{self, Globals},
    deploy,
};
use netba_release::{
    Result,
    bundle::{Index, regular},
    component, host,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, process::ExitCode};
use store::Store;

const HELP: &str = "netba release push DIR --github OWNER/REPO | --registry PATH_OR_URL
netba release pull NAME VERSION DIR --github OWNER/REPO | --registry PATH_OR_URL
netba install|update --release DIR [--only MEMBER] [--bin FILE | --node ABSOLUTE_PATH]
netba install|update NAME --release-version VERSION --registry PATH_OR_URL | --github OWNER/REPO
netba deploy HOST:/ROOT... --release DIR [--only MEMBER] [--target linux-amd64]
netba rollback HOST:/ROOT... RELEASE_ID
  --hosts FILE --batch-size N --canary N|P%   Rolling and canary deployments
  --lb FILE --traffic-steps 5,20,50          HAProxy draining and weighted canaries
  --service UNIT [--health-url URL]   Restart and verify with automatic rollback
  See netba deploy --help for service scope, probe intervals and timeouts.
netba rollback NAME VERSION
  --sha256 HEX   Pin the expected release.json SHA-256
  --tag TAG      GitHub tag (default vVERSION)
  --draft | --prerelease   GitHub publication flags
  --token-env VAR          HTTPS registry bearer token environment variable
  --name PRODUCT           Local product identifier for install/update
  --check                  Validate without publishing, registering or contacting remotes
  --json                   Print one structured result";

pub fn matches(args: &[String]) -> bool {
    let flag = |key: &str| {
        args.iter()
            .skip(1)
            .take_while(|s| s.as_str() != "--")
            .any(|s| cli::split_option(s).0 == key)
    };
    match args.first().map(String::as_str) {
        Some("release") => matches!(args.get(1).map(String::as_str), Some("push" | "pull")),
        Some("deploy") => flag("--release"),
        Some("rollback") => {
            !flag("--hosts")
                && args
                    .get(1)
                    .is_some_and(|name| !name.starts_with('-') && !name.contains(':'))
        }
        Some("install" | "update") => {
            flag("--release")
                || flag("--registry")
                || flag("--github")
                || args
                    .get(1)
                    .is_some_and(|p| !p.starts_with('-') && Path::new(p).is_dir())
        }
        _ => false,
    }
}

#[derive(Default)]
struct Args {
    options: BTreeMap<String, String>,
    words: Vec<String>,
    deployment: deploy::Options,
}
impl Args {
    fn has(&self, k: &str) -> bool {
        self.options.contains_key(k)
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.options.get(k).map(String::as_str)
    }
    fn check(&self) -> bool {
        self.has("--check")
    }
    fn parse(action: &str, rest: &[String]) -> Result<Self> {
        let mut args = Self::default();
        let mut rest = rest.iter().cloned().peekable();
        while let Some(arg) = rest.next() {
            if arg == "--" {
                args.words.extend(rest);
                break;
            }
            if !arg.starts_with('-') {
                args.words.push(arg);
                continue;
            }
            let (key, inline) = cli::split_option(&arg);
            let allowed = match key {
                "--check" => true,
                "--github" | "--registry" | "--tag" | "--token-env" => {
                    matches!(action, "push" | "pull" | "install" | "update")
                }
                "--draft" | "--prerelease" => action == "push",
                "--release" | "--only" | "--target" => {
                    matches!(action, "install" | "update" | "deploy")
                }
                "--bin" | "--node" | "--name" | "--release-version" => {
                    matches!(action, "install" | "update")
                }
                "--sha256" => action != "rollback",
                _ if deploy::recognizes(key) => action == "deploy",
                _ => false,
            };
            if !allowed || args.has(key) {
                return Err(format!("Invalid or duplicate option {key}").into());
            }
            let value = if matches!(key, "--check" | "--draft" | "--prerelease") {
                if inline.is_some() {
                    return Err(format!("Unexpected value for {key}").into());
                }
                String::new()
            } else {
                cli::option_value(key, inline, &mut rest, false)?
            };
            if deploy::recognizes(key) {
                args.deployment.set(key, &value)?;
            }
            args.options.insert(key.into(), value);
        }
        if let Some(pin) = args.get("--sha256")
            && (pin.len() != 64
                || !pin
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        {
            return Err("Expected lowercase SHA-256 for release.json".into());
        }
        args.deployment.validate()?;
        Ok(args)
    }
}

fn perform(action: &str, args: &Args) -> Result<Value> {
    let pin = args.get("--sha256");
    let check = args.check();
    let member = args.get("--only");
    let target = args.get("--target");
    let remote = args.has("--registry") || args.has("--github");
    let words = args.words.as_slice();
    match (action, words) {
        ("push", [dir]) => {
            let index = Index::open(Path::new(dir), pin)?;
            Store::new(args)?.push(&index, Path::new(dir), args)?;
            Ok(
                json!({"action":action,"name":index.release.name,"version":index.release.version,"published":!check,"sha256":index.sha256,"files":index.release.artifacts.len()}),
            )
        }
        ("pull", [name, version, out]) => {
            let store = Store::new(args)?;
            component(name)?;
            component(version)?;
            if Path::new(out).try_exists()? {
                return Err("Expected new destination".into());
            }
            if check {
                return Ok(
                    json!({"action":action,"name":name,"version":version,"destination":out,"downloaded":false}),
                );
            }
            let index = store.index(name, version, pin)?;
            store.pull(&index, Path::new(out))?;
            Ok(
                json!({"action":action,"name":name,"version":version,"destination":out,"downloaded":true,"sha256":index.sha256}),
            )
        }
        ("rollback", [name, version]) => install::rollback(name, version, check),
        ("deploy", destinations) => {
            let dir = Path::new(args.get("--release").ok_or("Missing --release")?);
            let index = Index::open(dir, pin)?;
            let item = index.select(member, target)?;
            if item.target != "web" && !item.target.starts_with("linux-") {
                return Err("Deploy a Linux or web target".into());
            }
            deploy::deploy_bundle(
                destinations,
                &index,
                item,
                regular(dir, &item.file)?,
                check,
                &args.deployment,
            )
        }
        ("install" | "update", _) => {
            let machine = host();
            let chosen = target.unwrap_or(&machine);
            install::validate_options(args, chosen)?;
            if let Some(name) = member {
                component(name)?;
            }
            if remote {
                let [name] = words else {
                    return Err("Expected release name".into());
                };
                if args.has("--release") {
                    return Err("Choose a local or remote release".into());
                }
                let version = args
                    .get("--release-version")
                    .ok_or("Specify --release-version")?;
                component(name)?;
                component(version)?;
                let store = Store::new(args)?;
                if check {
                    return Ok(
                        json!({"action":action,"name":name,"version":version,"target":chosen,"activated":false,"downloaded":false}),
                    );
                }
                let index = store.index(name, version, pin)?;
                let item = index.select(member, Some(chosen))?;
                install::install(action, args, &index, item, || store.download(&index, item))
            } else {
                if args.has("--release-version") || args.has("--token-env") || args.has("--tag") {
                    return Err("Unexpected remote options".into());
                }
                let dir = match (words, args.get("--release")) {
                    ([], Some(path)) => Path::new(path),
                    ([path], None) => Path::new(path),
                    _ => return Err("Specify one release directory".into()),
                };
                let index = Index::open(dir, pin)?;
                let item = index.select(member, Some(chosen))?;
                install::install(action, args, &index, item, || {
                    item.verified(regular(dir, &item.file)?)
                })
            }
        }
        _ => Err(format!("Invalid arguments. {HELP}").into()),
    }
}

pub fn run(args: &[String], flags: Globals) -> std::result::Result<ExitCode, String> {
    if flags.help || flags.version {
        let (key, value) = if flags.help {
            (
                "help",
                if args[0] == "deploy" {
                    deploy::HELP
                } else {
                    HELP
                },
            )
        } else {
            ("version", env!("CARGO_PKG_VERSION"))
        };
        if flags.json {
            outln!("{}", json!({(key):value}));
        } else {
            outln!("{value}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let i = usize::from(args[0] == "release");
    let action = &args[i];
    let args = Args::parse(action, &args[i + 1..]).map_err(|e| format!("NB5002 {e}"))?;
    let result = perform(action, &args).map_err(|e| {
        let message = e.to_string();
        if message.starts_with("NB8003 ") || message.starts_with("NB5002 ") {
            message
        } else {
            format!("NB5001 {action}: {message}")
        }
    })?;
    if action == "deploy" && result.get("nodes").is_some() {
        return Ok(deploy::print_cluster(&result, flags.json));
    }
    if flags.json {
        outln!("{result}");
    } else {
        outln!("{}", serde_json::to_string_pretty(&result).unwrap());
    }
    Ok(ExitCode::SUCCESS)
}
