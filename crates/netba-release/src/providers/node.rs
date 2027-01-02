use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    name: Option<String>,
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
) -> Result<(Metadata, Build)> {
    let package: Package = serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
    let defaults = Default::default();
    let settings = cfg.node.as_ref().unwrap_or(&defaults);
    if settings.kind.as_deref().unwrap_or("static") != "static" {
        return Err("Only static Node outputs are supported".into());
    }
    let directory = settings.output.clone().unwrap_or_else(|| "dist".into());
    crate::artifact::relative(&directory)?;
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
    for script in test
        .then_some("test")
        .into_iter()
        .chain([settings.build_script.as_deref().unwrap_or("build")])
    {
        if script.is_empty()
            || !script
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":_./-".contains(&b))
            || script.starts_with('-')
            || !package.scripts.contains_key(script)
        {
            return Err(format!("Expected package.json script: {script}").into());
        }
        steps.push(Step::new(manager, &["run", script]));
    }
    let name = package
        .name
        .map(|s| s.trim_start_matches('@').replace('/', "-"));
    Ok((
        Metadata {
            name,
            version: package.version,
        },
        Build {
            steps,
            payload: Payload::Static { directory },
        },
    ))
}
