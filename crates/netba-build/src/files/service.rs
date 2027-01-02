//! Materialize only the installed production graph. Resolve package-directory
//! links (including pnpm's virtual store) inside node_modules, never file links.
use super::{Files, checked, relative};
use crate::Result;
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::{Path, PathBuf},
};

fn dependencies(manifest: &Value) -> Result<BTreeMap<&str, bool>> {
    let mut names = BTreeMap::new();
    for key in ["peerDependencies", "dependencies", "optionalDependencies"] {
        let Some(items) = manifest.get(key) else {
            continue;
        };
        for name in items
            .as_object()
            .ok_or_else(|| format!("Invalid {key}"))?
            .keys()
        {
            let parts = name.split('/').collect::<Vec<_>>();
            if !matches!(parts.as_slice(),[n] if !n.starts_with('@'))
                && !matches!(parts.as_slice(),[scope,_] if scope.starts_with('@') && scope.len()>1)
            {
                return Err(format!("Invalid dependency name {name}").into());
            }
            if parts.iter().any(|s| s.is_empty() || s.starts_with('.')) {
                return Err("Invalid dependency path".into());
            }
            relative(Path::new(name))?;
            let optional = key == "optionalDependencies"
                || key == "peerDependencies"
                    && manifest["peerDependenciesMeta"][name]["optional"] == true;
            names.insert(name.as_str(), optional);
        }
    }
    Ok(names)
}

fn resolve(source: &Path, workspace: &Path, name: &str) -> Result<Option<PathBuf>> {
    for base in source.ancestors().take_while(|p| p.starts_with(workspace)) {
        if base.ends_with("node_modules") {
            continue;
        }
        let dir = base.join("node_modules").join(name);
        if !dir.try_exists()? {
            continue;
        }
        let actual = dir.canonicalize()?;
        if !actual.strip_prefix(workspace).is_ok_and(|rel| {
            rel.components()
                .any(|part| part.as_os_str() == "node_modules")
        }) || !actual.is_dir()
        {
            return Err(format!("Dependency outside workspace node_modules: {name}").into());
        }
        return Ok(Some(actual));
    }
    Ok(None)
}

pub(super) fn graph(
    files: &mut Files,
    workspace: &Path,
    root: &Path,
    package: Value,
) -> Result<()> {
    let mut queue = VecDeque::from([(root.to_owned(), PathBuf::new(), package)]);
    let mut installed = BTreeMap::new();
    while let Some((source, dest, manifest)) = queue.pop_front() {
        for (name, optional) in dependencies(&manifest)? {
            let Some(actual) = resolve(&source, workspace, name)? else {
                if optional {
                    continue;
                }
                return Err(format!("Missing production dependency {name} for {}. Install dependencies before packaging",source.display()).into());
            };
            // Reuse an ancestor only when Node would find the same package
            // there. Conflicting versions stay nested under their consumers.
            let existing = dest
                .ancestors()
                .filter(|p| !p.ends_with("node_modules"))
                .find_map(|p| installed.get(&p.join("node_modules").join(name)));
            if existing == Some(&actual) {
                continue;
            }
            let path = if existing.is_none() {
                Path::new("node_modules").join(name)
            } else {
                dest.join("node_modules").join(name)
            };
            if path.components().count() > 128 {
                return Err("Cannot materialize cyclic Node dependency graph".into());
            }
            let json = checked(&actual, Path::new("package.json"))?;
            let child = serde_json::from_slice(&fs::read(json)?)?;
            files.walk(&actual, &path, true)?;
            installed.insert(path.clone(), actual.clone());
            queue.push_back((actual, path, child));
        }
    }
    Ok(())
}

pub(super) fn collect(
    files: &mut Files,
    workspace: &Path,
    root: &Path,
    work: &Path,
    entry: &Path,
    directory: Option<&Path>,
) -> Result<()> {
    let source =
        checked(root, entry).map_err(|e| format!("Node entry {}: {e}", entry.display()))?;
    if !source.is_file() {
        return Err("Expected a regular Node entry".into());
    }
    if let Some(dir) = directory {
        let output = checked(root, dir)?;
        if !output.is_dir() {
            return Err("Expected a Node build directory".into());
        }
        files.tree(&output, dir)?;
    }
    if !directory.is_some_and(|dir| entry.starts_with(dir)) {
        files.add(&source, entry)?;
    }
    let mut package: Value =
        serde_json::from_slice(&fs::read(checked(root, Path::new("package.json"))?)?)?;
    let obj = package.as_object_mut().ok_or("Invalid package.json")?;
    obj.remove("devDependencies");
    let main = entry
        .to_str()
        .ok_or("Invalid Node entry")?
        .replace('\\', "/");
    obj.insert("main".into(), main.clone().into());
    obj.remove("scripts");
    if main
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"_./-".contains(&c))
    {
        obj.insert(
            "scripts".into(),
            serde_json::json!({"start":format!("node ./{main}")}),
        );
    }
    let runtime = work.join("package.json");
    fs::write(&runtime, serde_json::to_vec_pretty(&package)?)?;
    files.add(&runtime, Path::new("package.json"))?;
    graph(files, workspace, root, package)
}
