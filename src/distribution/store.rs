//! Transport adapters. Paths are derived from validated manifest fields.
//! Publish the manifest last on HTTP stores, only after uploading all archives.
use super::Args;
use netba_release::{
    Artifact, Result,
    bundle::{INDEX_LIMIT, Index, VerifiedArchive, regular},
    component, install_release,
};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use url::Url;

pub enum Store {
    Directory(PathBuf),
    Http {
        url: Url,
        agent: ureq::Agent,
        token_env: Option<String>,
    },
    Github {
        repo: String,
        tag: Option<String>,
    },
}

fn github(repo: &str) -> Command {
    let mut cmd = Command::new("gh");
    cmd.arg("release")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_REPO", repo)
        .stdin(Stdio::null());
    cmd
}

fn folder(root: &Path, name: &str, version: &str) -> PathBuf {
    root.join(name).join(version)
}

impl Store {
    pub fn new(args: &Args) -> Result<Self> {
        match (args.get("--registry"), args.get("--github")) {
            (Some(base), None) => {
                if args.has("--tag") || args.has("--draft") || args.has("--prerelease") {
                    return Err("Tag and release flags require --github".into());
                }
                if !base.contains("://") {
                    if args.has("--token-env") {
                        return Err("Use --token-env with HTTPS only".into());
                    }
                    return Ok(Self::Directory(base.into()));
                }
                let url = Url::parse(base)?;
                let local = url.scheme() == "http"
                    && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
                if !(url.scheme() == "https" || local)
                    || url.host().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(
                        "Expected a credential-free HTTPS registry URL or HTTP loopback".into(),
                    );
                }
                if local && args.has("--token-env") {
                    return Err("Use --token-env with HTTPS only".into());
                }
                let agent = ureq::Agent::config_builder()
                    .proxy(None)
                    .max_redirects(0)
                    .timeout_global(Some(Duration::from_secs(300)))
                    .build()
                    .new_agent();
                Ok(Self::Http {
                    url,
                    agent,
                    token_env: args.get("--token-env").map(String::from),
                })
            }
            (None, Some(repo)) => {
                if args.has("--token-env") {
                    return Err("Use gh authentication with --github".into());
                }
                if repo.split('/').count() != 2 || repo.split('/').any(|s| component(s).is_err()) {
                    return Err("Expected GitHub OWNER/REPO".into());
                }
                if let Some(tag) = args.get("--tag") {
                    component(tag)?;
                }
                Ok(Self::Github {
                    repo: repo.into(),
                    tag: args.get("--tag").map(String::from),
                })
            }
            _ => Err("Select exactly one --registry PATH|URL or --github OWNER/REPO".into()),
        }
    }

    fn http(
        &self,
        name: &str,
        version: &str,
        file: &str,
        upload: Option<File>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let Self::Http {
            url,
            agent,
            token_env,
        } = self
        else {
            unreachable!()
        };
        let mut path = url.clone();
        path.path_segments_mut()
            .unwrap()
            .pop_if_empty()
            .push(name)
            .push(version)
            .extend(file.split('/'));
        let token = token_env
            .as_ref()
            .map(|key| {
                std::env::var(key).map_err(|_| format!("Missing registry token variable {key}"))
            })
            .transpose()?;
        let response = if let Some(input) = upload {
            let mut req = agent
                .put(path.as_str())
                .header("If-None-Match", "*")
                .header("Content-Type", "application/octet-stream");
            if let Some(token) = token {
                req = req.header("Authorization", format!("Bearer {token}"));
            }
            req.send(input)?
        } else {
            let mut req = agent.get(path.as_str());
            if let Some(token) = token {
                req = req.header("Authorization", format!("Bearer {token}"));
            }
            req.call()?
        };
        if !response.status().is_success() {
            return Err(format!("Registry HTTP status {}", response.status()).into());
        }
        Ok(response)
    }

    fn fetch<T>(
        &self,
        name: &str,
        version: &str,
        file: &str,
        copy: impl FnOnce(&mut dyn Read) -> Result<T>,
    ) -> Result<T> {
        match self {
            Self::Directory(base) => copy(&mut regular(base, &format!("{name}/{version}/{file}"))?),
            Self::Http { .. } => {
                copy(&mut self.http(name, version, file, None)?.body_mut().as_reader())
            }
            Self::Github { repo, tag } => {
                let mut child = github(repo)
                    .arg("download")
                    .arg(tag.clone().unwrap_or_else(|| format!("v{version}")))
                    .args([
                        "--repo",
                        repo,
                        "--pattern",
                        file.rsplit('/').next().unwrap(),
                        "--output",
                        "-",
                    ])
                    .stdout(Stdio::piped())
                    .spawn()?;
                let result = copy(&mut child.stdout.take().unwrap());
                if result.is_err() {
                    let _ = child.kill();
                }
                let status = child.wait()?;
                let value = result?;
                if !status.success() {
                    return Err(format!("gh release download failed for {file} ({status})").into());
                }
                Ok(value)
            }
        }
    }

    pub fn index(&self, name: &str, version: &str, pin: Option<&str>) -> Result<Index> {
        component(name)?;
        component(version)?;
        let mut bytes = Vec::new();
        self.fetch(name, version, "release.json", |reader| {
            reader.take(INDEX_LIMIT + 1).read_to_end(&mut bytes)?;
            Ok(())
        })?;
        let index = Index::parse(bytes, pin)?;
        if index.release.name != name || index.release.version != version {
            return Err("Release name or version mismatch".into());
        }
        Ok(index)
    }

    pub fn download(&self, index: &Index, item: &Artifact) -> Result<VerifiedArchive> {
        self.fetch(
            &index.release.name,
            &index.release.version,
            &item.file,
            |reader| item.verified(reader),
        )
    }

    pub fn pull(&self, index: &Index, out: &Path) -> Result<()> {
        staged(out, |stage| {
            for item in &index.release.artifacts {
                let path = stage.join(&item.file);
                fs::create_dir_all(path.parent().unwrap())?;
                self.fetch(
                    &index.release.name,
                    &index.release.version,
                    &item.file,
                    |reader| item.copy_verified(reader, File::create_new(path)?),
                )?;
            }
            index.write(stage, false)
        })
    }

    pub fn push(&self, index: &Index, dir: &Path, args: &Args) -> Result<()> {
        let release = &index.release;
        let (name, version) = (&release.name, &release.version);
        let flat = matches!(self, Self::Github { .. });
        let snapshot = |stage: &Path| -> Result<()> {
            for item in &release.artifacts {
                let path = stage.join(if flat { item.asset() } else { &item.file });
                fs::create_dir_all(path.parent().unwrap())?;
                item.copy_verified(regular(dir, &item.file)?, File::create_new(path)?)?;
            }
            index.write(stage, flat)
        };
        if args.check() {
            for item in &release.artifacts {
                item.copy_verified(regular(dir, &item.file)?, io::sink())?;
            }
            return Ok(());
        }
        if let Self::Directory(base) = self {
            if base.join(name).is_symlink() {
                return Err("Refusing symlink in registry".into());
            }
            return staged(&folder(base, name, version), snapshot);
        }
        let stage = tempfile::tempdir()?;
        snapshot(stage.path())?;
        match self {
            Self::Http { .. } => {
                for file in release
                    .artifacts
                    .iter()
                    .map(|a| a.file.as_str())
                    .chain(["checksums.sha256", "release.json"])
                {
                    self.http(
                        name,
                        version,
                        file,
                        Some(File::open(stage.path().join(file))?),
                    )?;
                }
            }
            Self::Github { repo, tag } => {
                let mut cmd = github(repo);
                cmd.current_dir(stage.path())
                    .arg("create")
                    .arg(tag.clone().unwrap_or_else(|| format!("v{version}")))
                    .args([
                        "--repo",
                        repo,
                        "--title",
                        &format!("{name} {version}"),
                        "--generate-notes",
                    ]);
                if let Some(id) = &release.commit
                    && id.len() == 40
                    && id.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    cmd.args(["--target", id]);
                } else {
                    cmd.arg("--verify-tag");
                }
                for flag in ["--draft", "--prerelease"] {
                    if args.has(flag) {
                        cmd.arg(flag);
                    }
                }
                let status = cmd
                    .args(release.artifacts.iter().map(|a| a.asset()))
                    .args(["checksums.sha256", "release.json"])
                    .stdout(io::stderr())
                    .status()?;
                if !status.success() {
                    return Err(format!("gh release create failed ({status}). Inspect the remote release before retrying").into());
                }
            }
            Self::Directory(_) => unreachable!(),
        }
        Ok(())
    }
}

fn staged(out: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    if out.try_exists()? || out.file_name().is_none() {
        return Err(format!("Expected new destination {}", out.display()).into());
    }
    let absolute = std::path::absolute(out)?;
    let parent = absolute.parent().ok_or("Missing destination parent")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::tempdir_in(parent)?;
    let dir = temp.path().join("release");
    fs::create_dir(&dir)?;
    write(&dir)?;
    install_release(&dir, &absolute)?;
    Ok(())
}
