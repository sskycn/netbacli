use super::*;
use crate::config::component;
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn prepare(
    root: &Path,
    cfg: &Config,
    test: bool,
    profile: Profile,
) -> Result<(Metadata, Build)> {
    let manifest: toml::Table = toml::from_str(&fs::read_to_string(root.join("Cargo.toml"))?)?;
    let defaults = Default::default();
    let settings = cfg.rust.as_ref().unwrap_or(&defaults);
    let package = manifest.get("package");
    let root_name = package.and_then(|p| p.get("name")).and_then(|v| v.as_str());
    let name = settings.package.as_deref().or(root_name);
    let version = if name == root_name {
        let declared = package.and_then(|p| p.get("version"));
        if declared
            .and_then(|v| v.get("workspace"))
            .and_then(|v| v.as_bool())
            == Some(true)
            || package.is_none()
        {
            manifest
                .get("workspace")
                .and_then(|w| w.get("package"))
                .and_then(|p| p.get("version"))
                .and_then(|v| v.as_str())
        } else {
            declared.and_then(|v| v.as_str())
        }
    } else {
        None
    };
    let meta = Metadata {
        name: name.map(String::from),
        version: version.map(String::from),
    };
    let mut common = vec![];
    if profile == Profile::Release {
        common.push("--release".to_owned());
    }
    if settings
        .locked
        .unwrap_or_else(|| root.join("Cargo.lock").is_file())
    {
        common.push("--locked".into());
    }
    if let Some(package) = &settings.package {
        component(package)?;
        common.extend(["-p".into(), package.clone()]);
    }
    if !settings.features.is_empty() {
        common.push(format!("--features={}", settings.features.join(",")));
    }
    let mut steps = vec![];
    if test {
        let mut step = Step::new("cargo", &["test", "--target=host-tuple"]);
        step.args.extend(common.clone());
        steps.push(step);
    }
    let mut build = Step::new(
        "cargo",
        &["build", "--message-format=json-render-diagnostics"],
    );
    build.args.extend(common);
    if settings.bins.is_empty() {
        build.args.push("--bins".into());
    }
    for bin in &settings.bins {
        component(bin)?;
        build.args.push(format!("--bin={bin}"));
    }
    steps.push(build);
    Ok((
        meta,
        Build {
            steps,
            payload: Payload::Cargo {
                bins: settings.bins.clone(),
            },
        },
    ))
}

/// Cargo knows the actual target directory, target triple and filename.
pub(super) fn build(mut cmd: Command, bins: &[String], target: &str) -> Result<Vec<PathBuf>> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot run cargo: {e}"))?;
    let paths = artifacts(io::BufReader::new(child.stdout.take().unwrap()));
    let status = child.wait()?;
    let paths = paths?;
    if !status.success() {
        return Err(format!(
            "cargo build failed ({status}). Check the installed Rust target and linker for {target}"
        )
        .into());
    }
    if paths.is_empty()
        || bins.iter().any(|name| {
            !paths.iter().any(|p| {
                p.file_name()
                    == Some(std::ffi::OsStr::new(&format!(
                        "{name}{}",
                        crate::target::suffix(target)
                    )))
            })
        })
    {
        return Err("Cargo did not produce the requested binary targets".into());
    }
    Ok(paths)
}

pub(crate) fn artifacts(output: impl BufRead) -> Result<Vec<PathBuf>> {
    let mut paths = BTreeSet::new();

    for line in output.lines() {
        let event: Value = serde_json::from_str(&line?)?;
        if event["reason"] == "compiler-artifact"
            && event["target"]["kind"] == serde_json::json!(["bin"])
            && let Some(file) = event["executable"].as_str()
        {
            paths.insert(PathBuf::from(file));
        }
    }
    Ok(paths.into_iter().collect())
}
