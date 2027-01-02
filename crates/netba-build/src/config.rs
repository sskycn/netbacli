use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Rust,
    Go,
    Js,
    Ts,
    #[serde(alias = "ui")]
    Netbaui,
    Workspace,
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Archive {
    #[default]
    Auto,
    #[serde(rename = "tar.gz")]
    TarGz,
    Zip,
    None,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    Debug,
    #[default]
    Release,
}
impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Settings {
    pub jobs: Option<usize>,
    pub targets: Option<Vec<String>>,
    pub profile: Option<Profile>,
    pub incremental: bool,
    pub out_dir: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Config {
    // Owned by the development engine. Build and release never execute dev scripts.
    pub dev: Option<serde_json::Value>,
    pub build: Option<Settings>,
    pub schema_version: Option<u32>,
    pub path: Option<PathBuf>,
    pub jobs: Option<usize>,
    pub projects: Option<Vec<Config>>,
    pub name: Option<String>,
    pub version: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<Kind>,
    pub targets: Vec<String>,
    pub archive: Option<Archive>,
    pub checksum: Option<bool>,
    pub include: Vec<PathBuf>,
    pub depends_on: Vec<String>,
    pub inputs: Vec<PathBuf>,
    pub cache_env: Vec<String>,
    pub rust: Option<Rust>,
    pub go: Option<Go>,
    pub node: Option<Node>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Rust {
    pub package: Option<String>,
    pub bins: Vec<String>,
    pub features: Vec<String>,
    pub locked: Option<bool>,
    pub linkers: BTreeMap<String, String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Go {
    pub main: Option<String>,
    pub cgo: Option<bool>,
    pub compilers: BTreeMap<String, String>,
    pub trimpath: Option<bool>,
    pub tags: Vec<String>,
    pub ldflags: Option<Vec<String>>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Node {
    pub kind: Option<String>,
    pub package_manager: Option<String>,
    pub build_script: Option<String>,
    pub entry: Option<PathBuf>,
    pub output: Option<PathBuf>,
}

impl Config {
    pub(crate) fn default_file(root: &Path, release: bool) -> Result<&'static Path> {
        // Read exactly one file. A dedicated release config retains precedence
        // for release, while builds prefer the shared project description.
        let default = if (release && root.join("netba.release.json").try_exists()?)
            || !root.join("netba.json").try_exists()?
        {
            "netba.release.json"
        } else {
            "netba.json"
        };
        Ok(Path::new(default))
    }
    pub fn read(root: &Path, file: Option<&Path>, release: bool) -> Result<Self> {
        let path = root.join(match file {
            Some(file) => file,
            None => Self::default_file(root, release)?,
        });
        if file.is_none() && !path.try_exists()? {
            return Ok(Self::default());
        }
        let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut cfg: Self =
            serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display()))?;
        if cfg.schema_version.unwrap_or(1) != 1 {
            return Err("Expected schemaVersion 1".into());
        }
        if let Some(settings) = &mut cfg.build {
            if let Some(targets) = settings.targets.take() {
                if !cfg.targets.is_empty() {
                    return Err("Choose targets or build.targets".into());
                }
                cfg.targets = targets;
            }
            if let Some(jobs) = settings.jobs
                && cfg.jobs.replace(jobs).is_some()
            {
                return Err("Choose jobs or build.jobs".into());
            }
        }
        Ok(cfg)
    }

    pub fn tools(&self, kind: Kind) -> Result<BTreeMap<String, &str>> {
        use crate::target;
        let mut tools = BTreeMap::new();
        let map = if let Some(rust) = &self.rust {
            &rust.linkers
        } else if let Some(go) = &self.go {
            if go.cgo == Some(false) && !go.compilers.is_empty() {
                return Err("go.compilers conflicts with cgo=false".into());
            }
            &go.compilers
        } else {
            return Ok(tools);
        };
        for (name, tool) in map {
            let key = target::normalize(name);
            target::validate(kind, &key, false)?;
            if tool.trim().is_empty()
                || tool.starts_with('-')
                || tool.chars().any(char::is_control)
                || tools.insert(key, tool.as_str()).is_some()
            {
                return Err(format!("Invalid tool or duplicate target for {name}").into());
            }
        }
        Ok(tools)
    }

    pub fn validate(&self, kind: Kind) -> Result<()> {
        if kind == Kind::Workspace
            || (self.rust.is_some() && kind != Kind::Rust)
            || (self.go.is_some() && kind != Kind::Go)
            || (self.node.is_some() && !matches!(kind, Kind::Js | Kind::Ts))
        {
            return Err("Provider settings conflict with project type".into());
        }
        Ok(())
    }
}

pub(crate) fn detect(root: &Path) -> Result<Kind> {
    let mut found = Vec::new();
    for (file, kind) in [
        ("Cargo.toml", Kind::Rust),
        ("go.mod", Kind::Go),
        ("package.json", Kind::Js),
        ("netbaui.config.json", Kind::Netbaui),
    ] {
        if root.join(file).is_file() {
            found.push(kind);
        }
    }
    match found.as_slice() {
        [Kind::Js] if root.join("tsconfig.json").is_file() => Ok(Kind::Ts),
        [kind] => Ok(*kind),
        [] => Err("No supported project found. Use --project DIR or --type".into()),
        _ => Err(format!("Multiple project types {found:?}. Specify --type").into()),
    }
}

/// Values used as filenames, version substitutions and tool selectors.
pub fn component(value: &str) -> Result<()> {
    if value.is_empty()
        || value.starts_with(['.', '-'])
        || value.ends_with('.')
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
    {
        return Err(format!("Invalid name or version: {value:?}").into());
    }
    Ok(())
}
