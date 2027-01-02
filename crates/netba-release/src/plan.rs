//! Expand configuration into an ordered list of independent build tasks.
use crate::{
    Archive, Kind, Options, Result, artifact,
    config::{self, Config, component},
    providers, target,
};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Command,
};

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let result = Command::new("git")
        .current_dir(root)
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

#[derive(Serialize)]
pub struct Plan {
    pub(super) version: String,
    pub(super) commit: Option<String>,
    pub(super) output: PathBuf,
    pub(super) jobs: usize,
    pub(super) checksum: bool,
    #[serde(flatten)]
    layout: Layout,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Layout {
    Single(Box<Task>),
    Batch {
        root: PathBuf,
        name: String,
        #[serde(rename = "type")]
        kind: Kind,
        tasks: Vec<Task>,
    },
}

#[derive(Serialize)]
pub(crate) struct Task {
    pub root: PathBuf,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub target: String,
    pub archive: Archive,
    pub include: Vec<PathBuf>,
    #[serde(flatten)]
    pub build: providers::Build,
}

impl Plan {
    pub fn root(&self) -> &Path {
        match &self.layout {
            Layout::Single(t) => &t.root,
            Layout::Batch { root, .. } => root,
        }
    }
    pub fn output(&self) -> &Path {
        &self.output
    }
    pub fn kind(&self) -> Kind {
        match &self.layout {
            Layout::Single(t) => t.kind,
            Layout::Batch { kind, .. } => *kind,
        }
    }
    pub(super) fn name(&self) -> &str {
        match &self.layout {
            Layout::Single(t) => &t.name,
            Layout::Batch { name, .. } => name,
        }
    }
    pub(super) fn tasks(&self) -> &[Task] {
        match &self.layout {
            Layout::Single(t) => std::slice::from_ref(t),
            Layout::Batch { tasks, .. } => tasks,
        }
    }
}

fn unique(names: &[String]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        component(name)?;
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(format!("Duplicate selection: {name}").into());
        }
    }
    Ok(())
}

fn default_name(root: &Path) -> String {
    root.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| component(s).is_ok())
        .unwrap_or("project")
        .into()
}

fn archive(value: Archive, target: &str, ui: bool) -> Archive {
    match value {
        Archive::Auto if ui => Archive::None,
        Archive::Auto if target.starts_with("windows-") => Archive::Zip,
        Archive::Auto => Archive::TarGz,
        other => other,
    }
}

fn members<'a>(
    root: &Path,
    cfg: &'a Config,
    options: &Options,
) -> Result<Vec<(PathBuf, &'a Config)>> {
    if cfg.path.is_some() {
        return Err("path is only valid in projects".into());
    }
    let Some(projects) = &cfg.projects else {
        if !options.only.is_empty() {
            return Err("--only requires projects".into());
        }
        return Ok(vec![(root.to_owned(), cfg)]);
    };
    if projects.is_empty()
        || cfg.kind.is_some()
        || options.kind.is_some()
        || cfg.rust.is_some()
        || cfg.go.is_some()
        || cfg.node.is_some()
        || !cfg.include.is_empty()
    {
        return Err("Expected nonempty projects and no root provider, type or include".into());
    }
    unique(&options.only)?;
    let mut names = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    let mut selected = vec![];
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
        if member.projects.is_some()
            || member.jobs.is_some()
            || member.schema_version.is_some()
            || member.version.is_some()
            || member.checksum.is_some()
        {
            return Err(
                "Set projects, jobs, schemaVersion, version and checksum on the root only".into(),
            );
        }
        let path = member.path.as_deref().ok_or("Missing project path")?;
        artifact::relative(path)?;
        if !options.only.is_empty() && !options.only.iter().any(|s| s == name) {
            continue;
        }
        let dir = artifact::checked(root, path)?.canonicalize()?;
        if !dir.is_dir() || !dir.starts_with(root) || !dirs.insert(dir.clone()) {
            return Err(format!("Invalid or duplicate project path: {}", path.display()).into());
        }
        selected.push((dir, member));
    }
    if !options.only.is_empty() && selected.len() != options.only.len() {
        return Err("Unknown project in --only".into());
    }
    Ok(selected)
}

fn expand(root: &Path, cfg: &Config, options: &Options) -> Result<(Vec<Task>, Option<String>)> {
    let workspace = cfg.projects.is_some();
    let mut tasks = vec![];
    let mut package_version = None;
    let mut has_node = false;
    let mut has_native = false;
    for (dir, member) in members(root, cfg, options)? {
        let kind = match options.kind.or(member.kind) {
            Some(k) => k,
            None => config::detect(&dir)?,
        };
        member.validate(kind)?;
        let ui = kind == Kind::Netbaui;
        let node = matches!(kind, Kind::Js | Kind::Ts);
        let native = matches!(kind, Kind::Rust | Kind::Go);
        has_node |= node;
        has_native |= native;
        let (meta, build) = providers::prepare(
            &dir,
            kind,
            member,
            options.test && !ui,
            options.install && node,
        )?;
        let name = member
            .name
            .clone()
            .or(meta.name)
            .unwrap_or_else(|| default_name(&dir));
        component(&name)?;
        if !workspace {
            package_version = meta.version;
        }
        let server = matches!(build.payload, providers::Payload::Server { .. });
        let default = if native || server {
            target::host()
        } else {
            "web".into()
        };
        let configured = if member.targets.is_empty() && native {
            &cfg.targets
        } else {
            &member.targets
        };
        unique(configured)?;
        let targets = if !options.targets.is_empty() && (!workspace || native) {
            options.targets.as_slice()
        } else if !configured.is_empty() {
            configured.as_slice()
        } else if options.all && native {
            return Err(format!("--all requires targets for {name}").into());
        } else {
            std::slice::from_ref(&default)
        };
        for target in targets {
            target::validate(kind, target, server)?;
            let archive = archive(
                options
                    .archive
                    .or(member.archive)
                    .or(cfg.archive)
                    .unwrap_or_default(),
                target,
                ui && !workspace,
            );
            if ui
                && (!member.include.is_empty()
                    || !workspace
                        && (archive != Archive::None || options.test || cfg.checksum.is_some()))
            {
                return Err("NetbaUI uses its own site manifest and output layout".into());
            }
            tasks.push(Task {
                root: dir.clone(),
                name: name.clone(),
                kind,
                target: target.clone(),
                archive,
                include: member.include.clone(),
                build: build.clone(),
            });
        }
    }
    if options.install && !has_node {
        return Err("--install requires js or ts".into());
    }
    if !has_native && (options.all || workspace && !options.targets.is_empty()) {
        return Err("Select a Rust or Go project to override native targets".into());
    }
    Ok((tasks, package_version))
}

fn resolve_version(
    root: &Path,
    requested: Option<String>,
    package_version: Option<String>,
) -> Result<(String, Option<String>)> {
    let commit = root
        .ancestors()
        .any(|p| p.join(".git").exists())
        .then(|| git(root, &["rev-parse", "--verify", "HEAD"]))
        .flatten();
    let version = requested
        .filter(|v| v != "auto")
        .or(package_version)
        .or_else(|| {
            let id = commit.as_deref()?;
            git(root, &["describe", "--exact-match", "--tags", id])
                .map(|v| v.strip_prefix('v').unwrap_or(&v).to_owned())
                .filter(|s| component(s).is_ok())
                .or_else(|| Some(format!("dev-{}", id.get(..8)?)))
        })
        .unwrap_or_else(|| "dev".into());
    component(&version)?;
    Ok((version, commit))
}

impl Task {
    fn check_sources(&self, output: &Path) -> Result<()> {
        let mut sources: Vec<&PathBuf> = self.include.iter().collect();
        match &self.build.payload {
            providers::Payload::Static { directory } => sources.push(directory),
            providers::Payload::Server {
                entry, directory, ..
            } => {
                sources.push(entry);
                sources.extend(directory);
            }
            _ => {}
        }
        for path in sources {
            artifact::relative(path)?;
            let source = self.root.join(path);
            if output.starts_with(&source) || source.starts_with(output) {
                return Err(format!("Release directory overlaps input {}", path.display()).into());
            }
        }
        Ok(())
    }
}

pub fn plan(options: Options) -> Result<Plan> {
    let root = options
        .project
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let cfg = Config::read(&root, options.config.as_deref())?;
    let workspace = cfg.projects.is_some();
    if options.all && !options.targets.is_empty() {
        return Err("Choose --all or --target".into());
    }
    unique(&options.targets)?;
    unique(&cfg.targets)?;
    let jobs = options.jobs.or(cfg.jobs).unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
    });
    if !(1..=64).contains(&jobs) {
        return Err("Expected 1 to 64 jobs".into());
    }
    let (mut tasks, package_version) = expand(&root, &cfg, &options)?;
    let (version, commit) =
        resolve_version(&root, options.version.or(cfg.version), package_version)?;
    let output = root.join(
        options
            .output
            .unwrap_or_else(|| PathBuf::from("releases").join(format!("v{version}"))),
    );
    if output.file_name().is_none() {
        return Err("Expected new output directory".into());
    }
    let jobs = jobs.min(tasks.len());
    let mut seen = BTreeSet::new();
    for task in &mut tasks {
        task.check_sources(&output)?;
        task.build
            .configure(&task.target, seen.insert(task.root.clone()), jobs)?;
        task.build.bind(&task.name, &version);
    }
    let kind = if workspace {
        Kind::Workspace
    } else {
        tasks[0].kind
    };
    let layout = if !workspace && tasks.len() == 1 {
        Layout::Single(Box::new(tasks.pop().unwrap()))
    } else {
        let name = if workspace {
            cfg.name.unwrap_or_else(|| default_name(&root))
        } else {
            tasks[0].name.clone()
        };
        component(&name)?;
        Layout::Batch {
            root,
            name,
            kind,
            tasks,
        }
    };
    Ok(Plan {
        version,
        commit,
        output,
        jobs,
        checksum: cfg.checksum.unwrap_or(kind != Kind::Netbaui),
        layout,
    })
}
