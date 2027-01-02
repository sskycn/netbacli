//! Resolve a snapshot once per session. Never modify the supervisor's environment.
use crate::{Options, docker};
use netba_build::Result;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(crate) type Vars = BTreeMap<String, String>;
#[derive(Default)]
pub(crate) struct Environment {
    pub private: Vec<PathBuf>,
    pub root: PathBuf,
    pub name: Option<String>,
    shared: Vars,
    overrides: Vars,
    pub services: BTreeMap<String, docker::Config>,
}

fn merge(base: &mut Value, patch: Value) {
    if let (Value::Object(map), Value::Object(fields)) = (&mut *base, &patch) {
        for (key, value) in fields {
            if value.is_null() {
                map.remove(key);
            } else {
                merge(map.entry(key).or_insert(Value::Null), value.clone());
            }
        }
    } else {
        *base = patch;
    }
}

fn profile(value: &mut Value, name: Option<&str>, required: bool) -> Result<()> {
    let profiles = value
        .as_object_mut()
        .ok_or("Expected dev object")?
        .remove("environments")
        .unwrap_or_else(|| json!({}));
    let profiles = profiles
        .as_object()
        .ok_or("Expected dev.environments object")?;
    for (key, patch) in profiles {
        netba_build::component(key)?;
        if !patch.is_object() {
            return Err("Expected environment object".into());
        }
    }
    if let Some(name) = name {
        if let Some(patch) = profiles.get(name) {
            merge(value, patch.clone());
        } else if required {
            return Err(format!("Unknown development environment {name}").into());
        }
    }
    Ok(())
}

// Protect explicitly named dotenv files too, including nonstandard extensions
// and files referenced only by a different environment or container.
fn private_files(root: &Path, settings: &Value, paths: &mut Vec<PathBuf>) {
    if let Some(file) = settings.get("envFile").and_then(Value::as_str) {
        let path = root.join(file);
        if let Ok(real) = path.canonicalize()
            && real != path
        {
            paths.push(real);
        }
        paths.push(path);
    }
    for key in ["services", "environments"] {
        if let Some(map) = settings.get(key).and_then(Value::as_object) {
            for value in map.values() {
                private_files(root, value, paths);
            }
        }
    }
}
impl Environment {
    pub fn read(opts: &Options, settings: &mut Option<Value>) -> Result<Self> {
        let root = opts.root.clone();
        let value = settings.get_or_insert_with(|| json!({}));
        let mut private = Vec::new();
        if opts.remote.destination.is_some() {
            private_files(&root, value, &mut private);
            if let Some(path) = opts.env_file.as_ref() {
                private.push(root.join(path).canonicalize()?);
            }
        }
        let default = value
            .as_object_mut()
            .ok_or("Expected dev object")?
            .remove("defaultEnvironment")
            .map(serde_json::from_value::<String>)
            .transpose()?;
        let name = opts.environment.clone().or(default);
        if let Some(name) = &name {
            netba_build::component(name)?;
        }
        profile(value, name.as_deref(), true)?;
        let map = value.as_object_mut().unwrap();
        let services = map
            .remove("services")
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let mut shared = Vars::new();
        if let Some(file) = map.remove("envFile") {
            shared = read(&root, file.as_str().ok_or("Expected dev.envFile path")?)?;
        }
        let overrides = opts
            .env_file
            .as_deref()
            .map(|p| read(&root, p))
            .transpose()?
            .unwrap_or_default();
        if let Some(env) = map.remove("env") {
            let mut scope = shared.clone();
            scope.extend(overrides.clone());
            shared.extend(resolve(env, &scope)?);
        }
        Ok(Self {
            private,
            root,
            name,
            shared,
            overrides,
            services,
        })
    }

    pub fn member(
        &mut self,
        root: &Path,
        remote: bool,
        settings: &mut Option<Value>,
    ) -> Result<()> {
        if let Some(value) = settings {
            if remote {
                private_files(root, value, &mut self.private);
            }
            profile(value, self.name.as_deref(), false)?;
        }
        Ok(())
    }

    pub fn vars(
        &self,
        root: &Path,
        file: Option<&str>,
        env: Option<Value>,
        container: bool,
    ) -> Result<Vars> {
        let mut vars = if container {
            Vars::new()
        } else {
            self.shared.clone()
        };
        if let Some(file) = file {
            vars.extend(read(root, file)?);
        }
        if let Some(env) = env {
            let mut scope = self.shared.clone();
            scope.extend(vars.clone());
            scope.extend(self.overrides.clone());
            vars.extend(resolve(env, &scope)?);
        }
        if !container {
            vars.extend(self.overrides.clone());
            if let Some(name) = &self.name {
                vars.insert("NETBA_ENV".into(), name.clone());
            }
        }
        Ok(vars)
    }
}

fn key_valid(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
        && !matches!(
            key.to_ascii_uppercase().as_str(),
            "NETBA_CACHE_TOKEN"
                | "NETBA_DEPS_DIR"
                | "NETBA_HOST"
                | "NETBA_PORT"
                | "NETBA_PROJECT"
                | "NETBA_DEV"
                | "NETBA_ENV"
        )
}

// Only explicit JSON references expand. Dotenv text, including passwords
// containing dollar signs, is literal. Never evaluate a shell expression.
fn resolve(env: Value, scope: &Vars) -> Result<Vars> {
    let mut vars = Vars::new();
    for (key, raw) in env.as_object().ok_or("Expected env object")? {
        if !key_valid(key) {
            return Err("Invalid or reserved environment key".into());
        }
        let mut rest = raw.as_str().ok_or("Expected string environment value")?;
        let mut value = String::new();
        while let Some((prefix, tail)) = rest.split_once("${") {
            let (name, suffix) = tail
                .split_once('}')
                .ok_or("Unclosed environment reference")?;
            if !key_valid(name) {
                return Err("Invalid environment reference".into());
            }
            value.push_str(prefix);
            if let Some(v) = scope.get(name) {
                value.push_str(v);
            } else {
                value.push_str(
                    &std::env::var(name)
                        .map_err(|_| format!("Missing environment variable {name}"))?,
                );
            }
            if value.len() > 131072 {
                return Err("Environment value too long".into());
            }
            rest = suffix;
        }
        value.push_str(rest);
        if value.contains(['\0', '\n', '\r']) || value.len() > 131072 {
            return Err("Invalid environment value".into());
        }
        vars.insert(key.clone(), value);
    }
    Ok(vars)
}

fn read(root: &Path, path: &str) -> Result<Vars> {
    let file = root
        .join(path)
        .canonicalize()
        .map_err(|e| format!("Cannot open env file {path}: {e}"))?;
    if !file.starts_with(root) || !file.is_file() {
        return Err("Expected env file inside project".into());
    }
    let mut text = String::new();
    File::open(file)?.take(1048577).read_to_string(&mut text)?;
    if text.len() > 1048576 {
        return Err("Environment file exceeds 1 MiB".into());
    }
    let mut vars = Vars::new();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let invalid = || format!("Invalid env file {path} line {}", i + 1);
        let (key, val) = line
            .strip_prefix("export ")
            .unwrap_or(line)
            .split_once('=')
            .ok_or_else(invalid)?;
        let (key, mut val) = (key.trim(), val.trim());
        if !key_valid(key) || val.contains(['\0', '\r']) {
            return Err(invalid().into());
        }
        if let Some(quote @ ('\'' | '"')) = val.chars().next() {
            val = val[1..].strip_suffix(quote).ok_or_else(invalid)?;
        }
        vars.insert(key.into(), val.into());
    }
    Ok(vars)
}
