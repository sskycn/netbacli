//! Top-level release dispatch. The explicit UI commands retain their grammar.
use crate::{
    cli::{Action, Globals},
    ui,
};
use netba_release::Kind;
use std::{fs, process::ExitCode};

const HELP: &str = "netba release [DIRECTORY] [options]

Release trusted projects for one or more targets.
  --project DIR            Project root (default current directory)
  --type rust|go|js|ts|netbaui   Override automatic detection
  --release-config FILE    Relative to project (default netba.release.json)
  --release-version VALUE  Override the project or Git version
  --target OS-ARCH,...     Select native targets, e.g. linux-amd64,linux-arm64
  --project-target NAME=OS-ARCH,...   Override one native member (repeatable)
  --all                    Require and build all configured native targets
  --only NAME,...          Select members of a projects configuration
  --jobs N                 Concurrent tasks (1-64, default up to 4)
  --remote-cache STORE     Shared directory, HTTPS base URL or HOST:/path
  --cache-namespace NAME   Isolate products by project and toolchain
  --cache-read-only        Download only
  --cache-required         Fail on cache transport or integrity errors
  --worker HOST:/project   Dispatch tasks (repeatable, or local)
  --sync-source            Send task sources to an isolated worker directory
  --sync-incremental       Reuse source files by digest on trusted workers
  --worker-pool FILE       Load a named worker pool and balance dynamically
  --schedule MODE          round-robin (default), smart or dynamic
  --progress[=plain|json]  Live task events on stderr
  --progress-file FILE     New JSON Lines event log outside the project
  --cache-max-age DAYS     Prune old snapshots after successful builds
  --cache-max-size MIB     Limit retained cache size in MiB
  --cache-max-entries N    Limit retained snapshots or source blobs
  --worker-retries N       Extra remote attempts (0-5, default 1)
  --worker-fallback        Build locally after remote attempts fail
  --incremental            Reuse verified outputs and cache fresh builds
  --reuse-build            Require verified cache hits for every task
  --rebuild | --no-cache   Refresh or disable the shared build cache
  --check                  Show the plan without building or writing
  --test                   Run project tests before the external build
  --install                Install Node dependencies using a lockfile
  --archive auto|tar.gz|zip|none   Package format for external projects
  --no-archive             Emit loose files instead of an archive
  --json                   Write one structured result to stdout

netba release push DIR --github OWNER/REPO | --registry PATH_OR_URL
netba release pull NAME VERSION DIR --github OWNER/REPO | --registry PATH_OR_URL
See netba release push --help for installation, deployment and rollback.

Default directory: releases/v<VERSION>. Existing destinations are never replaced.
NetbaUI produces a verified site directly. See netba ui --help for UI options.
Builds can run project code. Use --check to inspect the plan first.";

pub fn run(args: &[String], flags: Globals) -> Result<ExitCode, String> {
    if flags.help || flags.version {
        let (key, text) = if flags.help {
            ("help", HELP)
        } else {
            ("version", env!("CARGO_PKG_VERSION"))
        };
        if flags.json {
            outln!("{}", serde_json::json!({(key):text}));
        } else {
            outln!("{text}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let (mut request, mode, parsed) =
        crate::build::parse(args, true).map_err(|e| format!("NB5002 {e}"))?;
    let check = mode == crate::build::Mode::Check;
    let Action::Native(mut native) = parsed.action else {
        unreachable!()
    };
    let mut options = parsed.options;
    let ui_options = options.config.is_some()
        || options.output.is_some()
        || !options.overrides.is_empty()
        || native.ssr.is_some();
    if let Some(config) = &options.config {
        request.kind.get_or_insert(Kind::Netbaui);
        if let (Some(parent), Some(output)) = (config.parent(), &request.output) {
            request.output = Some(parent.join(output));
        }
    }
    let test = request.test;
    let plan = netba_release::plan(request)
        .map_err(|e| format!("NB5002 {e}"))?
        .with_ui_fingerprint(netbaui_compiler::COMPILER_FINGERPRINT);
    if plan.kind() != Kind::Netbaui
        && (ui_options || options.ui_root.is_some() && plan.kind() != Kind::Workspace)
    {
        return Err("NB5002 UI options require --type netbaui".into());
    }
    if plan.kind() == Kind::Netbaui {
        options.cwd = plan.root().into();
        ui::native::validate_release(&options)?;
        if check {
            options.read_settings().map_err(|e| e.to_string())?;
        }
    }
    if check {
        let text = if flags.json {
            serde_json::to_string(&plan)
        } else {
            serde_json::to_string_pretty(&plan)
        };
        outln!("{}", text.map_err(|e| e.to_string())?);
    } else if plan.kind() == Kind::Netbaui {
        let dir = plan
            .output()
            .to_str()
            .ok_or("NB5002 Expected UTF-8 output")?;
        native.words = vec!["release".into(), dir.into()];
        if let Some(parent) = plan.output().parent() {
            fs::create_dir_all(parent).map_err(|e| format!("NB5001 {e}"))?;
        }
        return crate::build::monitor_ui(plan.build_plan(), || {
            ui::native::run(native, options, flags.json, false)
        });
    } else {
        let ui_root = options.ui_root.map(|p| plan.root().join(p));
        let member = |root: &std::path::Path| netba_tools::ProjectOptions {
            cwd: root.into(),
            ui_root: ui_root.clone(),
            ..Default::default()
        };
        let report = plan
            .execute_with_ui(
                |root| crate::build::prepare_ui(member(root), test),
                |root, out| crate::build::publish_ui(member(root), out),
            )
            .map_err(|e| format!("NB5001 {e}"))?;
        if flags.json {
            outln!(
                "{}",
                serde_json::to_string(&report).map_err(|e| e.to_string())?
            );
        } else {
            outln!(
                "Released {} file(s) at {}",
                report.artifacts.len(),
                plan.output().display()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
