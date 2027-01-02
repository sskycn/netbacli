use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    name: Option<String>,
    main: Option<PathBuf>,
    version: Option<String>,
    package_manager: Option<String>,
    #[serde(default)]
    scripts: BTreeMap<String, String>,
}

const MANAGERS: [(&str, &[&str]); 4] = [
    ("pnpm", &["pnpm-lock.yaml"]),
    ("yarn", &["yarn.lock"]),
    ("bun", &["bun.lock", "bun.lockb"]),
    ("npm", &["package-lock.json", "npm-shrinkwrap.json"]),
];

pub(super) fn prepare(
    root: &Path,
    cfg: &Config,
    test: bool,
    install: bool,
    profile: Profile,
) -> Result<(Metadata, Build)> {
    let package: Package = serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
    let defaults = Default::default();
    let settings = cfg.node.as_ref().unwrap_or(&defaults);
    let server = match settings.kind.as_deref().unwrap_or("static") {
        "static" => false,
        "server" | "service" => true,
        _ => return Err("Expected node.kind static or server".into()),
    };
    let script = settings
        .build_script
        .as_deref()
        .or_else(|| {
            (profile == Profile::Debug && package.scripts.contains_key("build:debug"))
                .then_some("build:debug")
        })
        .or_else(|| (!server || package.scripts.contains_key("build")).then_some("build"));
    let payload = if server {
        let directory = settings
            .output
            .clone()
            .or_else(|| script.map(|_| PathBuf::from("dist")));
        if let Some(dir) = &directory {
            crate::files::relative(dir)?;
        }
        let entry = settings.entry.clone().or(package.main).unwrap_or_else(|| {
            if let Some(dir) = &directory {
                dir.join("index.js")
            } else if root.join("server.js").is_file() {
                "server.js".into()
            } else {
                "index.js".into()
            }
        });
        crate::files::relative(&entry)?;
        if !matches!(
            entry.extension().and_then(|s| s.to_str()),
            Some("js" | "cjs" | "mjs")
        ) {
            return Err("Expected a runnable JS file for node.entry".into());
        }
        Payload::Server {
            entry,
            directory,
            build: script.is_some(),
        }
    } else {
        if settings.entry.is_some() {
            return Err("node.entry requires node.kind server".into());
        }
        let directory = settings.output.clone().unwrap_or_else(|| "dist".into());
        crate::files::relative(&directory)?;
        Payload::Static { directory }
    };
    let (manager, files) = manager(root, settings, package.package_manager.as_deref())?;
    let mut steps = vec![];
    if install {
        if !locked(root, files) {
            return Err(format!("--install requires a {manager} lockfile").into());
        }
        let args: &[&str] = match manager {
            "npm" => &["ci"],
            "yarn"
                if !package
                    .package_manager
                    .as_deref()
                    .is_some_and(|s| s.starts_with("yarn@1.")) =>
            {
                &["install", "--immutable"]
            }
            _ => &["install", "--frozen-lockfile"],
        };
        steps.push(Step::new(manager, args));
    }
    for script in test.then_some("test").into_iter().chain(script) {
        steps.push(script_step(&package.scripts, manager, script)?);
    }
    let name = package
        .name
        .map(|s| s.trim_start_matches('@').replace('/', "-"));
    Ok((
        Metadata {
            name,
            version: package.version,
        },
        Build { steps, payload },
    ))
}

fn locked(root: &Path, files: &[&str]) -> bool {
    files.iter().any(|s| root.join(s).is_file())
}

fn manager(
    root: &Path,
    settings: &crate::config::Node,
    package_manager: Option<&str>,
) -> Result<(&'static str, &'static [&'static str])> {
    let manager = if let Some(tool) = settings.package_manager.as_deref().or(package_manager) {
        tool.split('@').next().unwrap()
    } else {
        let tools: Vec<_> = MANAGERS
            .iter()
            .filter(|(_, files)| locked(root, files))
            .map(|(name, _)| *name)
            .collect();
        match tools.as_slice() {
            [] => "npm",
            [name] => name,
            _ => return Err("Conflicting lockfiles. Set node.packageManager".into()),
        }
    };

    MANAGERS
        .into_iter()
        .find(|(name, _)| *name == manager)
        .ok_or_else(|| "Expected npm, pnpm, yarn or bun".into())
}

fn script_step(scripts: &BTreeMap<String, String>, manager: &str, script: &str) -> Result<Step> {
    if script.is_empty()
        || !script
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":_./-".contains(&b))
        || script.starts_with('-')
        || !scripts.contains_key(script)
    {
        return Err(format!("Expected package.json script: {script}").into());
    }
    let mut run = Step::new(manager, &["run", script]);
    if manager == "pnpm" {
        // Keep installs in the explicit, locked --install step. Some pnpm
        // versions otherwise auto-install before even running a script.
        for key in [
            "pnpm_config_verify_deps_before_run",
            "npm_config_verify_deps_before_run",
        ] {
            run.env.insert(key.into(), "false".into());
        }
    }

    Ok(run)
}

pub(crate) fn development(
    root: &Path,
    cfg: &Config,
    script: Option<&str>,
) -> Result<(Option<String>, Step, Option<String>)> {
    let package: Package = serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
    let defaults = Default::default();
    let settings = cfg.node.as_ref().unwrap_or(&defaults);
    let name = package
        .name
        .map(|s| s.trim_start_matches('@').replace('/', "-"));
    let script = script.or_else(|| {
        ["dev", "start"]
            .into_iter()
            .find(|s| package.scripts.contains_key(*s))
    });
    if let Some(script) = script {
        let (manager, _) = manager(root, settings, package.package_manager.as_deref())?;
        let step = script_step(&package.scripts, manager, script)?;
        return Ok((name, step, Some(package.scripts[script].clone())));
    }
    let entry = settings
        .entry
        .clone()
        .or(package.main)
        .or_else(|| {
            ["server.js", "index.js", "index.mjs", "index.cjs"]
                .into_iter()
                .find(|s| root.join(s).is_file())
                .map(PathBuf::from)
        })
        .ok_or("Expected package.json dev or start script, or a JavaScript entry")?;
    if !matches!(
        entry.extension().and_then(|s| s.to_str()),
        Some("js" | "cjs" | "mjs")
    ) || !crate::checked(root, &entry)?.is_file()
    {
        return Err("Use a dev script for TypeScript or provide a runnable JS entry".into());
    }
    Ok((
        name,
        Step::new(
            "node",
            &["--", entry.to_str().ok_or("Expected UTF-8 entry")?],
        ),
        None,
    ))
}
