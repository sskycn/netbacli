//! File-level deltas. Retain only metadata locally, stage incoming files before
//! publishing and remove only paths from this checkout's last manifest.
use super::{Remote, receive, send, transfer};
use crate::{Plan, WatchMode, watch};
use netba_build::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};
use walkdir::WalkDir;

const SOURCES: &[&str] = &[
    "**/*.{rs,go,c,h,s,cc,cpp,js,mjs,cjs,jsx,ts,mts,cts,tsx,vue,svelte,html,css,scss,sass,less,svg,png,jpg,jpeg,gif,webp,ico,woff,woff2,wasm,proto,sql,graphql}",
    "**/{Cargo.toml,Cargo.lock,go.mod,go.sum,go.work,go.work.sum,package.json,package-lock.json,pnpm-lock.yaml,yarn.lock,bun.lock,tsconfig*.json,jsconfig*.json}",
];
pub fn patterns(extra: &[String], ignore: &[String]) -> Result<watch::Filter> {
    watch::filter(SOURCES, extra, ignore)
}

fn permitted(path: &str) -> bool {
    !watch::ignored(Path::new(path))
        && transfer::validate_name(path, false).is_ok()
        && path.split('/').all(|part| {
            let name = part.to_ascii_lowercase();
            !name.starts_with('.')
                && !name.ends_with(".env")
                && !name.contains(".env.")
                && !matches!(name.as_str(), "netba.json" | "netba.release.json")
        })
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
pub(super) struct Signature {
    hash: String,
    bytes: u64,
    executable: bool,
}
impl Signature {
    fn read(path: &Path) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() {
            return Err("Expected regular source".into());
        }
        #[cfg(unix)]
        let executable = {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let executable = false;
        Ok(Self {
            hash: transfer::hash(path)?,
            bytes: meta.len(),
            executable,
        })
    }
}
pub(super) type Index = BTreeMap<String, Signature>;
#[derive(Serialize, Deserialize)]
struct Delta {
    changed: Index,
    removed: Vec<String>,
}

#[derive(PartialEq)]
struct Stamp {
    modified: SystemTime,
    bytes: u64,
    #[cfg(unix)]
    change: (i64, i64),
}
impl Stamp {
    fn new(m: &fs::Metadata) -> Result<Self> {
        Ok(Self {
            modified: m.modified()?,
            bytes: m.len(),
            #[cfg(unix)]
            change: {
                use std::os::unix::fs::MetadataExt;
                (m.ctime(), m.ctime_nsec())
            },
        })
    }
}

#[derive(Default)]
struct Scan {
    stamps: BTreeMap<String, Stamp>,
    index: Index,
}
impl Scan {
    fn update(&mut self, root: &Path, remote: &Remote, force: &Path) -> Result<Delta> {
        let mut next = Scan::default();
        let mut changed = Index::new();
        let mut bytes = 0u64;
        for entry in WalkDir::new(root)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let path = entry.path().strip_prefix(root).unwrap();
                let name = path
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                permitted(&name) && !remote.filter.exclude.is_match(path)
            })
        {
            let entry = entry?;
            let full = entry.path();
            let path = full.strip_prefix(root)?;
            if !entry.file_type().is_file()
                || !remote.filter.include.is_match(path)
                || remote.private.iter().any(|p| p == full)
            {
                continue;
            }
            let name = path
                .to_str()
                .ok_or("Expected UTF-8 source path")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            let stamp = Stamp::new(&full.symlink_metadata()?)?;
            bytes = bytes.saturating_add(stamp.bytes);
            if bytes > 2 * 1024 * 1024 * 1024 || next.index.len() >= 100000 {
                return Err("Remote dev source limit exceeded".into());
            }
            let cached =
                force != Path::new(".") && force != path && self.stamps.get(&name) == Some(&stamp);
            let sig = if cached {
                self.index[&name].clone()
            } else {
                Signature::read(full)?
            };
            if self.index.remove(&name).as_ref() != Some(&sig) {
                changed.insert(name.clone(), sig.clone());
            }
            next.stamps.insert(name.clone(), stamp);
            next.index.insert(name, sig);
        }
        let removed = std::mem::replace(self, next).index.into_keys().collect();
        Ok(Delta { changed, removed })
    }
}

pub(super) fn upload(
    remote: &Remote,
    plan: &Plan,
    inventory: std::sync::mpsc::Receiver<Index>,
    mut out: impl Write,
    done: &AtomicBool,
) -> Result<()> {
    let mut watcher = (plan.mode != WatchMode::Off)
        .then(|| {
            watch::Monitor::start(
                plan.root(),
                remote.filter.clone(),
                Duration::from_millis(plan.debounce),
            )
        })
        .transpose()?;
    send(&mut out, &remote.launch)?;
    let mut scan = Scan {
        index: inventory.recv()?,
        ..Default::default()
    };
    let mut edit = Some(PathBuf::from("."));
    let mut first = true;
    while !done.load(Ordering::Acquire) {
        if let Some(path) = edit.take() {
            let delta = scan.update(plan.root(), remote, &path)?;
            if first || !delta.changed.is_empty() || !delta.removed.is_empty() {
                send(&mut out, &delta)?;
                if !delta.changed.is_empty() {
                    transfer::write_files(
                        &mut out,
                        delta
                            .changed
                            .keys()
                            .map(|s| (s.as_str(), plan.root().join(s))),
                        0,
                    )?;
                    out.flush()?;
                }
                first = false;
            }
        }
        std::thread::park_timeout(Duration::from_millis(100));
        if let Some(w) = &mut watcher {
            edit = w.take()?;
        }
    }
    Ok(())
}

pub(super) struct Checkout {
    pub root: PathBuf,
    pub lock: File,
    manifest: PathBuf,
    index: Index,
}

fn directory(path: &Path) -> Result<()> {
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    if !path.symlink_metadata()?.is_dir() {
        return Err("Invalid remote dev directory".into());
    }
    Ok(())
}

impl Checkout {
    pub fn open(base: &Path, scope: &str, out: &mut impl Write) -> Result<Self> {
        if scope.len() != 16 || !scope.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid remote scope".into());
        }
        let parent = base.join(".netba-dev");
        directory(&parent)?;
        let dir = parent.join(scope);
        directory(&dir)?;
        let path = dir.join("owner");
        if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err("Invalid remote lock".into());
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        lock.try_lock()
            .map_err(|_| "Remote checkout already in use")?;
        let root = dir.join("src");
        directory(&root)?;
        let manifest = dir.join("index");
        let mut this = Self {
            root,
            manifest,
            index: Index::new(),
            lock,
        };
        if this.manifest.try_exists()? {
            if !this.manifest.symlink_metadata()?.is_file() {
                return Err("Invalid remote manifest".into());
            }
            let names: Vec<String> = receive(&mut File::open(&this.manifest)?)?;
            if names.len() > 100000 {
                return Err("Remote manifest limit exceeded".into());
            }
            for name in names {
                let path = this.path(&name, false)?;
                if path.try_exists()? {
                    this.index.insert(name, Signature::read(&path)?);
                }
            }
        }
        send(out, &this.index)?;
        Ok(this)
    }

    fn path(&self, name: &str, create: bool) -> Result<PathBuf> {
        if !permitted(name) {
            return Err("Invalid remote source path".into());
        }
        if !self.root.symlink_metadata()?.is_dir() {
            return Err("Invalid remote checkout".into());
        }
        let mut path = self.root.clone();
        for part in name.split('/') {
            path.push(part);
            if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
                return Err("Remote source symlink".into());
            }
            if create && path != self.root.join(name) {
                directory(&path)?;
            }
        }
        Ok(path)
    }

    pub fn apply(&mut self, input: &mut impl Read) -> Result<serde_json::Value> {
        let delta: Delta = receive(input)?;
        let base = self.manifest.parent().unwrap();
        let stage = tempfile::tempdir_in(base)?;
        let bytes = delta
            .changed
            .values()
            .fold(0u64, |n, f| n.saturating_add(f.bytes));
        if bytes > 2 * 1024 * 1024 * 1024 || delta.changed.len() + delta.removed.len() > 200000 {
            return Err("Remote delta limit exceeded".into());
        }
        if !delta.changed.is_empty() {
            transfer::read_files(
                &mut input.take(bytes + delta.changed.len() as u64 * 4120),
                stage.path(),
                false,
            )?;
            for (name, expected) in &delta.changed {
                if !permitted(name) || &Signature::read(&stage.path().join(name))? != expected {
                    return Err("Invalid or unstable remote source".into());
                }
            }
        }
        // Reject out-of-scope deletions and conflicting local files before
        // publishing any part of this batch.
        let removed = delta
            .removed
            .iter()
            .collect::<std::collections::BTreeSet<_>>();
        if removed.len() != delta.removed.len()
            || removed
                .iter()
                .any(|key| !self.index.contains_key(*key) || delta.changed.contains_key(*key))
        {
            return Err("Unmanaged remote deletion".into());
        }
        for name in delta.changed.keys() {
            let dest = self.path(name, false)?;
            if !self.index.contains_key(name)
                && dest.is_file()
                && Signature::read(&dest)? != delta.changed[name]
            {
                return Err(format!("Remote file is not managed: {name}").into());
            }
        }
        for name in &delta.removed {
            self.index.remove(name);
            let path = self.path(name, false)?;
            if path.try_exists()? {
                fs::remove_file(&path)?;
            }
            for dir in path.ancestors().skip(1) {
                if dir == self.root || fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
        for (name, sig) in &delta.changed {
            let dest = self.path(name, true)?;
            fs::rename(stage.path().join(name), dest)?;
            self.index.insert(name.clone(), sig.clone());
        }
        let mut temp = tempfile::NamedTempFile::new_in(base)?;
        send(&mut temp, &self.index.keys().collect::<Vec<_>>())?;
        temp.persist(&self.manifest)?;
        Ok(
            serde_json::json!({"event":"synced","files":self.index.len(),"changed":delta.changed.len(),"removed":delta.removed.len(),"bytes":bytes}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "0123456789abcdef";

    #[test]
    fn protected_paths_and_unowned_files_are_preserved() {
        for name in [
            ".env",
            "abc/.ssh/id_rsa",
            "config/key.pem",
            "../escape.js",
            "src/.env.test",
            "netba.json",
            "src/key.env",
            "/absolute",
            "target/out",
            "a\\b",
            "data/credentials.json",
        ] {
            assert!(!permitted(name), "{name}");
        }
        let tmp = tempfile::tempdir().unwrap();
        let mut checkout = Checkout::open(tmp.path(), ID, &mut io::sink()).unwrap();
        assert!(Checkout::open(tmp.path(), ID, &mut io::sink()).is_err());
        let user = checkout.root.join("user.js");
        fs::write(&user, b"local").unwrap();
        let mut packet = Vec::new();
        send(
            &mut packet,
            &Delta {
                changed: Index::new(),
                removed: vec!["user.js".into()],
            },
        )
        .unwrap();
        assert!(checkout.apply(&mut &packet[..]).is_err());
        assert_eq!(fs::read(user).unwrap(), b"local");
        drop(checkout);
        Checkout::open(tmp.path(), ID, &mut io::sink()).unwrap();
    }

    #[test]
    fn malformed_payload_never_replaces_running_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let mut checkout = Checkout::open(tmp.path(), ID, &mut io::sink()).unwrap();
        let path = tmp.path().join("src.js");
        fs::write(&path, b"valid").unwrap();
        let expected = Signature::read(&path).unwrap();
        let mut packet = Vec::new();
        send(
            &mut packet,
            &Delta {
                changed: Index::from([("src.js".into(), expected)]),
                removed: vec![],
            },
        )
        .unwrap();
        fs::write(&path, b"wrong").unwrap();
        transfer::write_files(&mut packet, std::iter::once(("src.js", path)), 0).unwrap();
        assert!(checkout.apply(&mut &packet[..]).is_err());
        assert!(!checkout.root.join("src.js").exists());
    }

    #[cfg(unix)]
    #[test]
    fn checkout_never_follows_remote_links() {
        let tmp = tempfile::tempdir().unwrap();
        let checkout = Checkout::open(tmp.path(), ID, &mut io::sink()).unwrap();
        std::os::unix::fs::symlink(tmp.path(), checkout.root.join("out")).unwrap();
        assert!(checkout.path("out/file.js", true).is_err());
    }
}
