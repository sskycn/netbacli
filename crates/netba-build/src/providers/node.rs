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
    let locked = |files: &&[&str]| files.iter().any(|s| root.join(s).is_file());
    let manager = if let Some(tool) = settings
        .package_manager
        .as_deref()
        .or(package.package_manager.as_deref())
    {
        tool.split('@').next().unwrap()
    } else {
        let tools: Vec<_> = MANAGERS
            .iter()
            .filter(|(_, files)| locked(files))
            .map(|(name, _)| *name)
            .collect();
        match tools.as_slice() {
            [] => "npm",
            [name] => name,
            _ => return Err("Conflicting lockfiles. Set node.packageManager".into()),
        }
    };
    let (_, files) = MANAGERS
        .iter()
        .find(|(name, _)| manager == *name)
        .ok_or("Expected npm, pnpm, yarn or bun")?;
    let mut steps = vec![];
    if install {
        if !locked(files) {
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
        if script.is_empty()
            || !script
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":_./-".contains(&b))
            || script.starts_with('-')
            || !package.scripts.contains_key(script)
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
        steps.push(run);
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
