//! Validate the graph before opening project manifests. Kahn rounds preserve
//! declaration order among peers and avoid recursion on long dependency chains.
use crate::{Options, Result, component, config::Config, files, plan::unique};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(crate) fn members<'a>(
    root: &Path,
    cfg: &'a Config,
    options: &Options,
    isolated: bool,
) -> Result<Vec<(PathBuf, &'a Config, usize)>> {
    if !cfg.depends_on.is_empty() {
        return Err("dependsOn is only valid on workspace members".into());
    }
    if cfg.path.is_some() {
        return Err("path is only valid in projects".into());
    }
    let Some(projects) = &cfg.projects else {
        if !options.only.is_empty() {
            return Err("--only requires projects".into());
        }
        return Ok(vec![(root.to_owned(), cfg, 0)]);
    };
    if projects.is_empty()
        || cfg.kind.is_some()
        || options.kind.is_some()
        || cfg.rust.is_some()
        || cfg.go.is_some()
        || cfg.node.is_some()
        || !cfg.include.is_empty()
        || !cfg.inputs.is_empty()
        || !cfg.cache_env.is_empty()
    {
        return Err("Expected nonempty projects and no root provider, type or include".into());
    }
    unique(&options.only)?;
    let mut names = BTreeSet::new();
    let mut nodes = Vec::with_capacity(projects.len());
    let mut needed = Vec::with_capacity(projects.len());
    let mut only: BTreeSet<_> = options.only.iter().map(String::as_str).collect();
    for member in projects {
        let name = member.name.as_deref().ok_or("Missing project name")?;
        component(name)?;
        if matches!(
            name.to_ascii_lowercase().as_str(),
            "checksums.sha256" | "release.json"
        ) {
            return Err(format!("Reserved project name {name}").into());
        }
        if !names.insert(name.to_ascii_lowercase()) {
            return Err(format!("Duplicate project {name}").into());
        }
        if member.build.is_some()
            || member.projects.is_some()
            || member.jobs.is_some()
            || member.schema_version.is_some()
            || member.version.is_some()
            || member.checksum.is_some()
        {
            return Err(
                "Set build, projects, jobs, schemaVersion, version and checksum on the root only"
                    .into(),
            );
        }
        let path = member.path.as_deref().ok_or("Missing project path")?;
        files::relative(path)?;
        nodes.push((name, member.depends_on.as_slice()));
        needed.push(options.only.is_empty() || only.remove(name));
    }
    if !only.is_empty() {
        return Err("Unknown project in --only".into());
    }
    let order = dependency_order(&nodes, &mut needed, isolated)?;
    let mut dirs = BTreeSet::new();
    let mut selected = vec![];
    for (i, level) in order {
        if !needed[i] {
            continue;
        }
        let member = &projects[i];
        let path = member.path.as_deref().unwrap();
        let dir = files::checked(root, path)?.canonicalize()?;
        if !dir.is_dir() || !dir.starts_with(root) || !dirs.insert(dir.clone()) {
            return Err(format!("Invalid or duplicate project path: {}", path.display()).into());
        }
        selected.push((dir, member, level));
    }
    Ok(selected)
}

/// Validate dependencies, return stable topological levels and optionally
/// expand the selected roots in place. Callers supply unique project names.
pub fn dependency_order(
    projects: &[(&str, &[String])],
    needed: &mut [bool],
    isolated: bool,
) -> Result<Vec<(usize, usize)>> {
    if projects.len() != needed.len() {
        return Err("Invalid project selection length".into());
    }
    let mut index = BTreeMap::new();
    for (i, &(name, deps)) in projects.iter().enumerate() {
        unique(deps)?;
        if index.insert(name, i).is_some() {
            return Err(format!("Duplicate project {name}").into());
        }
    }
    let mut children = vec![vec![]; projects.len()];
    let mut degree = Vec::with_capacity(projects.len());
    let mut ready = vec![];
    for (i, &(_, deps)) in projects.iter().enumerate() {
        degree.push(deps.len());
        if degree[i] == 0 {
            ready.push(i);
        }
        for name in deps {
            let parent = *index
                .get(name.as_str())
                .ok_or_else(|| format!("Unknown dependency {name}"))?;
            children[parent].push(i);
        }
    }
    let mut order = Vec::with_capacity(projects.len());
    let mut level = 0;
    while !ready.is_empty() {
        ready.sort_unstable();
        for i in std::mem::take(&mut ready) {
            order.push((i, level));
            for &child in &children[i] {
                degree[child] -= 1;
                if degree[child] == 0 {
                    ready.push(child);
                }
            }
        }
        level += 1;
    }
    if order.len() != projects.len() {
        let blocked: Vec<_> = projects
            .iter()
            .enumerate()
            .filter(|(i, _)| degree[*i] > 0)
            .map(|(_, p)| p.0)
            .collect();
        return Err(format!("Dependency cycle blocks {}", blocked.join(", ")).into());
    }
    // Mark the transitive closure in a single reverse traversal.
    for &(i, _) in order.iter().rev() {
        if needed[i] && !isolated {
            for dep in projects[i].1 {
                needed[index[dep.as_str()]] = true;
            }
        }
    }
    Ok(order)
}
