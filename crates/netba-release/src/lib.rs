//! Local releases. A plan describes one project and one target. External
//! tools run only in execute(), except for optional read-only Git metadata.
mod artifact;
mod config;
mod install;
mod providers;

pub use artifact::Artifact;
pub use config::{Archive, Kind};
use config::{Config, component};
pub use install::install_release;
use serde::Serialize;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Default)]
pub struct Options {
    pub project: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub kind: Option<Kind>,
    pub version: Option<String>,
    pub output: Option<PathBuf>,
    pub archive: Option<Archive>,
    pub test: bool,
    pub install: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    root: PathBuf,
    #[serde(rename = "type")]
    kind: Kind,
    name: String,
    version: String,
    commit: Option<String>,
    target: String,
    output: PathBuf,
    archive: Archive,
    checksum: bool,
    include: Vec<PathBuf>,
    #[serde(flatten)]
    build: providers::Build,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Release<'a> {
    schema_version: u32,
    #[serde(rename = "type")]
    kind: Kind,
    name: &'a str,
    version: &'a str,
    commit: Option<&'a str>,
    pub artifacts: Vec<Artifact>,
}

fn host_os() -> &'static str {
    match env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}
fn host_arch() -> &'static str {
    match env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        arch => arch,
    }
}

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

pub fn plan(options: Options) -> Result<Plan> {
    let root = options
        .project
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let cfg = Config::read(&root, options.config.as_deref())?;
    let kind = match options.kind.or(cfg.kind) {
        Some(k) => k,
        None => config::detect(&root)?,
    };
    cfg.validate(kind)?;
    let ui = kind == Kind::Netbaui;
    let target = if matches!(kind, Kind::Rust | Kind::Go) {
        format!("{}-{}", host_os(), host_arch())
    } else {
        "web".into()
    };
    if !cfg.targets.is_empty() && cfg.targets != [target.as_str()] {
        return Err(format!("Only one native target ({target}) is currently supported").into());
    }
    let archive = match options.archive.unwrap_or(cfg.archive) {
        Archive::Auto if ui => Archive::None,
        Archive::Auto if target.starts_with("windows-") => Archive::Zip,
        Archive::Auto => Archive::TarGz,
        other => other,
    };
    if ui
        && (archive != Archive::None
            || options.test
            || !cfg.include.is_empty()
            || cfg.checksum.is_some())
    {
        return Err("NetbaUI uses its own site manifest and output layout".into());
    }
    let (meta, mut build) = providers::prepare(&root, kind, &cfg, options.test, options.install)?;
    let name = cfg.name.or(meta.name).unwrap_or_else(|| {
        root.file_name()
            .and_then(|s| s.to_str())
            .filter(|s| component(s).is_ok())
            .unwrap_or("project")
            .into()
    });
    component(&name)?;
    let commit = root
        .ancestors()
        .any(|p| p.join(".git").exists())
        .then(|| git(&root, &["rev-parse", "--verify", "HEAD"]))
        .flatten();
    let version = options
        .version
        .or(cfg.version)
        .filter(|v| v != "auto")
        .or(meta.version)
        .or_else(|| {
            let id = commit.as_deref()?;
            git(&root, &["describe", "--exact-match", "--tags", id])
                .map(|v| v.strip_prefix('v').unwrap_or(&v).to_owned())
                .filter(|s| component(s).is_ok())
                .or_else(|| Some(format!("dev-{}", id.get(..8)?)))
        })
        .unwrap_or_else(|| "dev".into());
    component(&version)?;
    let output = root.join(
        options
            .output
            .unwrap_or_else(|| PathBuf::from("releases").join(format!("v{version}"))),
    );
    if output.file_name().is_none() {
        return Err("Expected new output directory".into());
    }
    let mut sources = cfg.include.clone();
    if let providers::Payload::Static { directory } = &build.payload {
        sources.push(directory.clone());
    }
    for path in sources {
        artifact::relative(&path)?;
        let source = root.join(&path);
        if output.starts_with(&source) || source.starts_with(&output) {
            return Err(format!("Release directory overlaps input {}", path.display()).into());
        }
    }
    build.bind(&name, &version);
    Ok(Plan {
        root,
        kind,
        name,
        version,
        commit,
        target,
        output,
        archive,
        checksum: cfg.checksum.unwrap_or(!ui),
        include: cfg.include,
        build,
    })
}

impl Plan {
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn output(&self) -> &Path {
        &self.output
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The caller handles NetbaUI using the compiler's existing guarded publish.
    pub fn execute(&self) -> Result<Release<'_>> {
        if self.kind == Kind::Netbaui {
            return Err("Use the UI adapter".into());
        }
        let parent = self.output.parent().ok_or("Missing output parent")?;
        if self.output.try_exists()? {
            return Err(format!("Refusing to replace {}", self.output.display()).into());
        }
        fs::create_dir_all(parent)?;
        let lock_path = self.root.join(".netba-release.lock");
        let lock = netba_lock::exclusive(&lock_path)?;
        if self.output.try_exists()? {
            return Err(format!("Refusing to replace {}", self.output.display()).into());
        }
        let stage = tempfile::Builder::new()
            .prefix(".netba-release-")
            .tempdir_in(parent)?;
        let out = stage.path().join("release");
        let built = self.build.run(&self.root, stage.path(), &self.name)?;
        let artifacts = artifact::package(self, &out, &built)?;
        if self.checksum {
            let mut sums = fs::File::create_new(out.join("checksums.sha256"))?;
            for artifact in &artifacts {
                writeln!(sums, "{}  {}", artifact.sha256, artifact.file)?;
            }
        }
        let report = Release {
            schema_version: 1,
            kind: self.kind,
            name: &self.name,
            version: &self.version,
            commit: self.commit.as_deref(),
            artifacts,
        };
        fs::File::create_new(out.join("release.json"))?
            .write_all(&serde_json::to_vec_pretty(&report)?)?;
        netba_lock::verify(&lock.file, &lock_path)?;
        install_release(&out, &self.output)?;
        Ok(report)
    }
}
