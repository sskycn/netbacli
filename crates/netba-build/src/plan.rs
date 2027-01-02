//! Expand configuration into an ordered list of independent build tasks.
use crate::{
    Archive, CacheMode, Kind, Options, Profile, Result,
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
        .env_remove("NETBA_CACHE_TOKEN")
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
    pub(crate) ui_fingerprint: &'static str,
    #[serde(skip)]
    pub profile: Profile,
    #[serde(skip)]
    pub(crate) release: bool,
    #[serde(skip)]
    pub(crate) install: bool,
    #[serde(skip)]
    pub custom_output: bool,
    pub cache: CacheMode,
    pub distribution: crate::Distribution,
    #[serde(skip)]
    pub(crate) config: Option<PathBuf>,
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
    #[serde(rename = "dependsOn")]
    pub depends_on: Vec<String>,
    pub level: usize,
    pub selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(skip)]
    pub(crate) inputs: Vec<PathBuf>,
    #[serde(skip)]
    pub(crate) cache_env: Vec<String>,
    #[serde(flatten)]
    pub build: providers::Build,
}

impl Plan {
    /// Bind UI snapshots to the host's compiler without linking it into the build engine.
    pub fn with_ui_fingerprint(mut self, fingerprint: &'static str) -> Self {
        self.ui_fingerprint = fingerprint;
        self
    }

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

pub(crate) fn unique(names: &[String]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        component(name)?;
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(format!("Duplicate selection: {name}").into());
        }
    }
    Ok(())
}

pub(crate) fn default_name(root: &Path) -> String {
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

pub(crate) fn expand(
    root: &Path,
    cfg: &Config,
    options: &Options,
    profile: Profile,
    release: bool,
    isolated: bool,
) -> Result<(Vec<Task>, Option<String>)> {
    let workspace = cfg.projects.is_some();
    let mut tasks = vec![];
    let mut package_version = None;
    let mut has_node = false;
    let mut has_native = false;
    let mut scoped = options.project_targets.keys().collect::<BTreeSet<_>>();
    for (dir, member, level) in crate::graph::members(root, cfg, options, isolated)? {
        let kind = match options.kind.or(member.kind) {
            Some(k) => k,
            None => config::detect(&dir)?,
        };
        member.validate(kind)?;
        for path in &member.inputs {
            files::relative(path)?;
        }
        unique(&member.cache_env)?;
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
        let selected = options.only.is_empty() || options.only.contains(&name);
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
                depends_on: member.depends_on.clone(),
                selected,
                worker: None,
                level,
                inputs: member.inputs.clone(),
                cache_env: member.cache_env.clone(),
                root: dir.clone(),
                name: name.clone(),
                kind,
                target: target.clone(),
                archive,
                include: if (release && selected) || server {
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
    create(options, false, None)
}
pub fn release_plan(options: Options) -> Result<Plan> {
    create(options, true, None)
}

/// A dispatched task consumes staged dependencies instead of expanding them.
pub(crate) struct WorkerContext {
    pub cross_go: bool,
}

pub(crate) fn create(
    mut options: Options,
    release: bool,
    worker: Option<WorkerContext>,
) -> Result<Plan> {
    let root = options
        .project
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let mut cfg = Config::read(&root, options.config.as_deref(), release)?;
    options.distribution.resolve()?;
    let settings = cfg.build.take().unwrap_or_default();
    let cache =
        options
            .cache
            .unwrap_or(if settings.incremental || options.distribution.enabled() {
                CacheMode::Incremental
            } else {
                CacheMode::Off
            });
    if cache == CacheMode::Reuse && (!release || options.test || options.install) {
        return Err("--reuse-build requires release without --install or --test".into());
    }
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
    let (mut tasks, package_version) =
        expand(&root, &cfg, &options, profile, release, worker.is_some())?;
    options
        .distribution
        .configure(&root, &mut tasks, cache, release, options.config.as_deref())?;
    if tasks[0].kind == Kind::Netbaui && !workspace && cache != CacheMode::Off {
        return Err("Standalone NetbaUI uses its own build cache".into());
    }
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
    let cache_dir = root.join(".netba-cache");
    if output.starts_with(&cache_dir) || tasks.iter().any(|t| t.root.starts_with(&cache_dir)) {
        return Err("Reserved .netba-cache directory".into());
    }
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
        // A cross build on the coordinator may be native on the worker.
        // Preserve the coordinator's default without overriding explicit CGO.
        if worker.as_ref().is_some_and(|w| w.cross_go) && task.kind == Kind::Go {
            task.build
                .steps
                .last_mut()
                .unwrap()
                .env
                .entry("CGO_ENABLED".into())
                .or_insert_with(|| "0".into());
        }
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
        ui_fingerprint: "",
        cache,
        distribution: options.distribution,
        config: options.config,
        profile,
        custom_output,
        install: options.install,
        release,
        version,
        commit,
        output,
        jobs,
        checksum: cfg.checksum.unwrap_or(kind != Kind::Netbaui),
        layout,
    })
}
