//! Expand configuration into an ordered list of independent build tasks.
use crate::{
    Archive, Kind, Options, Profile, Result,
    config::{self, Config, component},
    files, providers, target,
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
    #[serde(skip)]
    pub profile: Profile,
    #[serde(skip)]
    pub(crate) release: bool,
    #[serde(skip)]
    pub custom_output: bool,
    pub version: String,
    pub commit: Option<String>,
    pub output: PathBuf,
    pub jobs: usize,
    pub checksum: bool,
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
pub struct Task {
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
    pub fn name(&self) -> &str {
        match &self.layout {
            Layout::Single(t) => &t.name,
            Layout::Batch { name, .. } => name,
        }
    }
    pub fn tasks(&self) -> &[Task] {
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
        if !options.only.is_empty() && !options.only.iter().any(|s| s == name) {
            continue;
        }
        let dir = files::checked(root, path)?.canonicalize()?;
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

fn expand(
    root: &Path,
    cfg: &Config,
    options: &Options,
    profile: Profile,
    release: bool,
) -> Result<(Vec<Task>, Option<String>)> {
    let workspace = cfg.projects.is_some();
    let mut tasks = vec![];
    let mut package_version = None;
    let mut has_node = false;
    let mut has_native = false;
    let mut scoped = options.project_targets.keys().collect::<BTreeSet<_>>();
    for (dir, member) in members(root, cfg, options)? {
        let kind = match options.kind.or(member.kind) {
            Some(k) => k,
            None => config::detect(&dir)?,
        };
        member.validate(kind)?;
        let tools = member.tools(kind)?;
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
            profile,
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
        let targets = if let Some(targets) = options.project_targets.get(&name) {
            if !workspace || !native || targets.is_empty() {
                return Err(
                    format!("--project-target requires a native workspace member: {name}").into(),
                );
            }
            scoped.remove(&name);
            targets.as_slice()
        } else if !options.targets.is_empty() && (!workspace || native) {
            options.targets.as_slice()
        } else if !configured.is_empty() {
            configured.as_slice()
        } else if options.all && native {
            return Err(format!("--all requires targets for {name}").into());
        } else {
            std::slice::from_ref(&default)
        };
        for target in targets {
            target::validate(kind, target, server).map_err(|e| format!("{name}: {e}"))?;
            let mut build = build.clone();
            if let Some(tool) = tools.get(target) {
                build.tool(target, tool)?;
            }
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
                && release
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
                include: if release || server {
                    member.include.clone()
                } else {
                    vec![]
                },
                build,
            });
        }
    }
    if let Some(name) = scoped.first() {
        return Err(format!("Unknown or unselected --project-target member: {name}").into());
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
            files::relative(path)?;
            let source = self.root.join(path);
            if output.starts_with(&source) || source.starts_with(output) {
                return Err(format!("Output directory overlaps input {}", path.display()).into());
            }
        }
        Ok(())
    }
}

// Resolve aliases of existing parents before checking a future managed
// output against a script directory. Never follow a link at the leaf.
fn managed_output(output: PathBuf) -> Result<PathBuf> {
    let name = output.file_name().ok_or("Expected a build directory")?;
    let parent = output.parent().ok_or("Missing build parent")?;
    for ancestor in parent.ancestors() {
        if ancestor.try_exists()? {
            let suffix = parent.strip_prefix(ancestor)?;
            if suffix
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            {
                return Err("Cannot resolve build directory through a missing parent".into());
            }
            let path = ancestor.canonicalize()?.join(suffix).join(name);
            if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
                return Err("Build output cannot be a symlink".into());
            }
            return Ok(path);
        }
    }
    Err("No existing ancestor of build directory".into())
}

pub fn plan(options: Options) -> Result<Plan> {
    create(options, false)
}
pub fn release_plan(options: Options) -> Result<Plan> {
    create(options, true)
}

fn create(mut options: Options, release: bool) -> Result<Plan> {
    let root = options
        .project
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let mut cfg = Config::read(&root, options.config.as_deref(), release)?;
    let settings = cfg.build.take().unwrap_or_default();
    let profile = if release {
        Profile::Release
    } else {
        options.profile.or(settings.profile).unwrap_or_default()
    };
    let normalize = |list: &mut Vec<String>| {
        for target in list {
            *target = target::normalize(target);
        }
    };
    normalize(&mut options.targets);
    for (project, targets) in &mut options.project_targets {
        component(project)?;
        normalize(targets);
        unique(targets)?;
    }
    normalize(&mut cfg.targets);
    for project in cfg.projects.iter_mut().flatten() {
        normalize(&mut project.targets);
    }

    let workspace = cfg.projects.is_some();
    if options.all && (!options.targets.is_empty() || !options.project_targets.is_empty()) {
        return Err("Choose --all or target overrides".into());
    }
    unique(&options.targets)?;
    if workspace {
        for name in &options.targets {
            if target::lookup(name).is_none() && *name != target::host() {
                return Err(format!("Unsupported workspace target: {name}").into());
            }
        }
    }
    unique(&cfg.targets)?;
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let jobs = options.jobs.or(cfg.jobs).unwrap_or(cpus.min(4));
    if !(1..=64).contains(&jobs) {
        return Err("Expected 1 to 64 jobs".into());
    }
    let (mut tasks, package_version) = expand(&root, &cfg, &options, profile, release)?;
    let (version, commit) =
        resolve_version(&root, options.version.or(cfg.version), package_version)?;
    let custom_output = options.output.is_some() || settings.out_dir.is_some();
    let output = root.join(options.output.unwrap_or_else(|| {
        if release {
            PathBuf::from("releases").join(format!("v{version}"))
        } else if !workspace && tasks[0].kind == Kind::Netbaui {
            settings.out_dir.unwrap_or_else(|| "dist".into())
        } else {
            settings.out_dir.unwrap_or_else(|| "build".into())
        }
    }));
    if output.file_name().is_none() {
        return Err("Expected new output directory".into());
    }
    let output = if release || !workspace && tasks[0].kind == Kind::Netbaui {
        output
    } else {
        managed_output(output)?
    };
    let jobs = jobs.min(tasks.len());
    let threads = (jobs > 1).then(|| (cpus / jobs).max(1).to_string());
    let mut seen = BTreeSet::new();
    for task in &mut tasks {
        if !release
            && (task.name.eq_ignore_ascii_case("build.json") || task.root.starts_with(&output))
        {
            return Err("Build output conflicts with the project or manifest".into());
        }
        task.check_sources(&output)?;
        task.build
            .configure(
                &task.target,
                seen.insert(task.root.clone()),
                threads.as_deref(),
                &task.name,
            )
            .map_err(|e| format!("{} [{}]: {e}", task.name, task.target))?;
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
        profile,
        custom_output,
        release,
        version,
        commit,
        output,
        jobs,
        checksum: cfg.checksum.unwrap_or(kind != Kind::Netbaui),
        layout,
    })
}
