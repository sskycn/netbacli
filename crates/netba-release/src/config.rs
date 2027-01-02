use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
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
    #[serde(skip_deserializing)]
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

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Config {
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
    pub rust: Option<Rust>,
    pub go: Option<Go>,
    pub node: Option<Node>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Rust {
    pub package: Option<String>,
    pub bins: Vec<String>,
    pub features: Vec<String>,
    pub locked: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Go {
    pub main: Option<String>,
    pub cgo: Option<bool>,
    pub trimpath: Option<bool>,
    pub ldflags: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Node {
    pub kind: Option<String>,
    pub package_manager: Option<String>,
    pub build_script: Option<String>,
    pub entry: Option<PathBuf>,
    pub output: Option<PathBuf>,
}

impl Config {
    pub fn read(root: &Path, file: Option<&Path>) -> Result<Self> {
        let path = root.join(file.unwrap_or(Path::new("netba.release.json")));
        if file.is_none() && !path.try_exists()? {
            return Ok(Self::default());
        }
        let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let cfg: Self =
            serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display()))?;
        if cfg.schema_version.unwrap_or(1) != 1 {
            return Err("Expected schemaVersion 1".into());
        }
        Ok(cfg)
    }

    pub fn validate(&self, kind: Kind) -> Result<()> {
        if (self.rust.is_some() && kind != Kind::Rust)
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
pub(crate) fn component(value: &str) -> Result<()> {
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
