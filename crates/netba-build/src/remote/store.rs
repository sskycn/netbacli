use super::ssh;
use crate::{Result, cache::wire::MAX_BYTES};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

pub(crate) enum Store {
    Directory(PathBuf),
    Ssh(String),
    Http(Url, ureq::Agent),
}

fn url(base: &str) -> Result<Url> {
    let u = Url::parse(base).map_err(|_| "Invalid cache URL")?;
    let local =
        u.scheme() == "http" && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(u.scheme() == "https" || local)
        || u.host().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err("Expected credential-free HTTPS cache URL or loopback HTTP".into());
    }
    Ok(u)
}

fn is_ssh(base: &str) -> bool {
    base.contains(':') && !Path::new(base).is_absolute()
}

pub(super) fn validate(root: &Path, base: &str) -> Result<()> {
    if base.contains("://") {
        url(base)?;
    } else if is_ssh(base) {
        ssh::destination(base)?;
    } else {
        let path = Path::new(base);
        if !path.is_absolute()
            || path
                .components()
                .any(|p| matches!(p, std::path::Component::ParentDir))
        {
            return Err("Expected absolute shared cache path outside the workspace".into());
        }
        let ancestor = path
            .ancestors()
            .find(|p| p.exists())
            .ok_or("Missing cache parent")?;
        if ancestor.canonicalize()?.starts_with(root)
            || path.symlink_metadata().is_ok_and(|m| m.is_symlink())
        {
            return Err("Shared cache must be outside the workspace and not a symlink".into());
        }
    }
    Ok(())
}

impl Store {
    pub(crate) fn open(base: &str) -> Result<Self> {
        if base.contains("://") {
            let agent = ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(300)))
                .build()
                .new_agent();
            Ok(Self::Http(url(base)?, agent))
        } else if is_ssh(base) {
            Ok(Self::Ssh(base.into()))
        } else {
            Ok(Self::Directory(base.into()))
        }
    }

    fn endpoint(base: &Url, key: &str) -> Result<(Url, Option<String>)> {
        let mut url = base.clone();
        url.path_segments_mut().unwrap().pop_if_empty().push(key);
        let token = env::var("NETBA_CACHE_TOKEN").ok().filter(|v| !v.is_empty());
        if token.is_some() && url.scheme() != "https" {
            return Err("Cache token requires HTTPS".into());
        }
        Ok((url, token))
    }

    pub(crate) fn get(&self, key: &str, out: &mut File) -> Result<bool> {
        let copy = |source: &mut dyn Read, out: &mut File| -> Result<bool> {
            if io::copy(&mut source.take(MAX_BYTES + 1), out)? > MAX_BYTES {
                return Err("Cache object too large".into());
            }
            out.rewind()?;
            Ok(true)
        };
        match self {
            Self::Directory(dir) => {
                let path = dir.join(key);
                match path.symlink_metadata() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                    Ok(m) if !m.is_file() => return Err("Expected regular cache object".into()),
                    Err(e) => return Err(e.into()),
                    _ => {}
                }
                copy(&mut File::open(path)?, out)
            }
            Self::Ssh(spec) => {
                let (host, dir) = ssh::destination(spec)?;
                ssh::run(
                    host,
                    &format!(
                        "p={dir}/{key}; test ! -L \"$p\" || exit 1; test -e \"$p\" || exit 44; test -f \"$p\" && cat \"$p\""
                    ),
                    None,
                    out,
                    300,
                )
            }
            Self::Http(base, agent) => {
                let (url, token) = Self::endpoint(base, key)?;
                let mut req = agent.get(url.as_str());
                if let Some(t) = token {
                    req = req.header("Authorization", format!("Bearer {t}"));
                }
                let mut res = req.call()?;
                match res.status().as_u16() {
                    404 => Ok(false),
                    200 => copy(&mut res.body_mut().as_reader(), out),
                    code => Err(format!("Cache GET returned HTTP {code}").into()),
                }
            }
        }
    }

    pub(crate) fn put(&self, key: &str, mut data: File) -> Result<()> {
        data.rewind()?;
        match self {
            Self::Directory(dir) => {
                fs::create_dir_all(dir)?;
                let mut temp = tempfile::NamedTempFile::new_in(dir)?;
                io::copy(&mut data, &mut temp)?;
                temp.persist(dir.join(key))?;
            }
            Self::Ssh(spec) => {
                let (host, dir) = ssh::destination(spec)?;
                let cmd = format!(
                    "set -eu; umask 077; mkdir -p {dir}; f=$(mktemp {dir}/.upload.XXXXXXXX); trap 'rm -f \"$f\"' EXIT; cat > \"$f\"; test \"$(wc -c < \"$f\")\" -eq {}; mv -f \"$f\" {dir}/{key}",
                    data.metadata()?.len()
                );
                if !ssh::run(host, &cmd, Some(data), &mut tempfile::tempfile()?, 300)? {
                    return Err("Upload failed".into());
                }
            }
            Self::Http(base, agent) => {
                let (url, token) = Self::endpoint(base, key)?;
                let mut req = agent
                    .put(url.as_str())
                    .header("Content-Type", "application/octet-stream");
                if let Some(t) = token {
                    req = req.header("Authorization", format!("Bearer {t}"));
                }
                let res = req.send(data)?;
                if !res.status().is_success() {
                    return Err(format!("Cache PUT returned HTTP {}", res.status()).into());
                }
            }
        }
        Ok(())
    }
}
