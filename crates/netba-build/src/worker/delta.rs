//! File-level source synchronization. A manifest always describes the complete
//! tree. Deletions and renames never require editing an existing checkout.
use super::{invoke, wire};
use crate::{Limits, Result, cache::retention::digest_name, component};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

const LIMIT: usize = 32 * 1024 * 1024;
const FILES: usize = 100_000;

#[derive(Serialize, Deserialize)]
struct Entry {
    path: String,
    digest: String,
    bytes: u64,
    mode: u32,
}

#[derive(Serialize, Deserialize)]
struct Query {
    namespace: String,
    blobs: BTreeMap<String, u64>,
}

#[derive(Serialize, Deserialize)]
struct Manifest<T = Vec<Entry>> {
    files: T,
    receipt: Receipt,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    changed: BTreeSet<String>,
    lease: Option<String>,
}

pub(crate) struct Sources {
    files: Vec<Entry>,
    query: Vec<u8>,
    paths: BTreeMap<String, PathBuf>,
}

fn hash(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    use std::fmt::Write as _;
    let mut hash = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(hash, "{byte:02x}")?;
    }
    Ok(hash)
}

impl Sources {
    pub fn new(files: BTreeMap<String, PathBuf>, namespace: Option<&str>) -> Result<Self> {
        let mut query = Query {
            namespace: namespace.unwrap_or("default").into(),
            blobs: BTreeMap::new(),
        };
        let mut entries = Vec::with_capacity(files.len());
        let mut paths = BTreeMap::new();
        let mut total = 0u64;
        if files.len() > FILES {
            return Err("Too many source files".into());
        }
        for (name, path) in files {
            let meta = path.symlink_metadata()?;
            total = total.saturating_add(meta.len());
            if !meta.is_file() || total > wire::MAX_BYTES {
                return Err("Invalid or oversized source tree".into());
            }
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let mode = 0o644;
            let digest = hash(&path)?;
            query.blobs.insert(digest.clone(), meta.len());
            paths.insert(digest.clone(), path);
            entries.push(Entry {
                path: name,
                digest,
                bytes: meta.len(),
                mode,
            });
        }
        Ok(Self {
            files: entries,
            paths,
            query: serde_json::to_vec(&query)?,
        })
    }

    pub fn write(
        &self,
        worker: &str,
        out: &mut (impl Write + Seek),
    ) -> Result<(usize, usize, u64)> {
        let mut query = tempfile::tempfile()?;
        wire::field(&mut query, &self.query, LIMIT)?;
        let mut response = invoke(worker, "--worker-missing", &query, 300)?;
        let receipt: Receipt = serde_json::from_slice(&wire::bytes(&mut response, LIMIT)?)?;
        let mut payload = vec![];
        let mut total = 0;
        for digest in &receipt.changed {
            let (digest, path) = self
                .paths
                .get_key_value(digest)
                .ok_or("Worker requested an unknown source")?;
            total += path.symlink_metadata()?.len();
            payload.push((digest.as_str(), path.clone()));
        }
        let count = receipt.changed.len();
        let data = serde_json::to_vec(&Manifest {
            files: &self.files,
            receipt,
        })?;
        wire::field(out, &data, LIMIT)?;
        let offset = out.stream_position()?;
        if !payload.is_empty() {
            wire::write_files(out, payload.into_iter(), offset)?;
        }
        Ok((self.files.len(), count, total))
    }
}

fn store(namespace: &str) -> Result<(PathBuf, netba_lock::Lock)> {
    component(namespace)?;
    let mut base = PathBuf::from(".");
    for segment in [".netba-cache", "sources-v1", namespace] {
        base.push(segment);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&base) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
        if !base.symlink_metadata()?.is_dir() {
            return Err("Unsafe source cache directory".into());
        }
    }
    let lock = netba_lock::exclusive(&base.join(".lock"))?;
    Ok((base, lock))
}

pub fn serve_missing() -> Result<()> {
    let mut input = io::stdin().lock();
    let query: Query = serde_json::from_slice(&wire::bytes(&mut input, LIMIT)?)?;
    if query.blobs.len() > FILES || input.read(&mut [0])? != 0 {
        return Err("Invalid source query".into());
    }
    let (base, _lock) = store(&query.namespace)?;
    let mut missing = BTreeSet::new();
    let mut hits = vec![];
    for (digest, size) in query.blobs {
        if !digest_name(&digest) || size > wire::MAX_BYTES {
            return Err("Bad source digest or size".into());
        }
        let path = base.join(&digest);
        match path.symlink_metadata() {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
            Ok(meta) if !meta.is_file() => return Err("Unsafe source object".into()),
            Ok(meta) if meta.len() == size && hash(&path)? == digest => {
                hits.push(digest);
                continue;
            }
            Ok(_) => {}
        }
        missing.insert(digest);
    }
    // Pin hits across the gap between the two SSH sessions. A cancelled
    // upload leaves only a short-lived metadata file, never a private checkout.
    let lease = if hits.is_empty() {
        None
    } else {
        let mut file = tempfile::Builder::new()
            .prefix(".lease-")
            .rand_bytes(12)
            .tempfile_in(&base)?;
        serde_json::to_writer(&mut file, &hits)?;
        let (_, path) = file.keep()?;
        Some(path.file_name().unwrap().to_str().unwrap().to_owned())
    };
    wire::field(
        &mut io::stdout().lock(),
        &serde_json::to_vec(&Receipt {
            changed: missing,
            lease,
        })?,
        LIMIT,
    )
}

fn pin_leases(base: &Path, own: Option<&str>, keep: &mut BTreeSet<String>) -> Result<()> {
    for item in fs::read_dir(base)? {
        let entry = item?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|n| {
            n.strip_prefix(".lease-")
                .is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        }) else {
            continue;
        };
        if !entry.file_type()?.is_file() {
            continue;
        }
        if Some(name) == own
            || entry
                .metadata()?
                .modified()?
                .elapsed()
                .is_ok_and(|t| t.as_secs() > 3600)
        {
            fs::remove_file(entry.path())?;
        } else {
            let blobs: Vec<String> =
                serde_json::from_reader(File::open(entry.path())?.take(LIMIT as u64))?;
            keep.extend(blobs);
        }
    }
    Ok(())
}

pub(super) fn materialize(
    input: &mut impl Read,
    project: &Path,
    stage: &Path,
    namespace: &str,
    limits: Limits,
) -> Result<()> {
    let manifest: Manifest = serde_json::from_slice(&wire::bytes(input, LIMIT)?)?;
    if manifest.files.is_empty() || manifest.files.len() > FILES {
        return Err("Invalid source file count".into());
    }
    let mut total = 0u64;
    let mut keep = BTreeSet::new();
    for f in &manifest.files {
        wire::validate_name(&f.path, false)?;
        total = total.saturating_add(f.bytes);
        if !digest_name(&f.digest) || f.mode > 0o777 || total > wire::MAX_BYTES {
            return Err("Invalid source manifest".into());
        }
        keep.insert(f.digest.clone());
    }
    if !manifest.receipt.changed.is_subset(&keep) {
        return Err("Unexpected source objects".into());
    }
    let incoming = stage.join("incoming");
    if !manifest.receipt.changed.is_empty() {
        wire::read_files(input, &incoming, false)?;
        for digest in &manifest.receipt.changed {
            if hash(&incoming.join(digest))? != *digest {
                return Err("Source checksum mismatch".into());
            }
        }
    }
    let (base, _lock) = store(namespace)?;
    for digest in &manifest.receipt.changed {
        let path = base.join(digest);
        if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err("Unsafe source object".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(incoming.join(digest), fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(incoming.join(digest), path)?;
    }
    for f in &manifest.files {
        let path = base.join(&f.digest);
        let dest = project.join(&f.path);
        if !path.symlink_metadata()?.is_file() {
            return Err("Invalid source object".into());
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        let mut output = File::create_new(dest)?;
        if io::copy(&mut File::open(path)?.take(f.bytes + 1), &mut output)? != f.bytes {
            return Err("Source length mismatch".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            output.set_permissions(fs::Permissions::from_mode(f.mode))?;
        }
    }
    let policy = if limits.active() {
        limits
    } else {
        Limits {
            days: Some(7),
            bytes: Some(wire::MAX_BYTES),
            entries: None,
        }
    };
    if let Err(e) = pin_leases(&base, manifest.receipt.lease.as_deref(), &mut keep)
        .and_then(|_| policy.prune(&base, &keep, true))
    {
        eprintln!("Source cache pruning skipped: {e}")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn in_flight_requests_pin_hits_and_abandoned_leases_expire() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let lease = ".lease-abcdefghijkl";
        let key = "a".repeat(64);
        fs::write(dir.join(&key), "old").unwrap();
        fs::write(dir.join("b".repeat(64)), "new").unwrap();
        fs::write(dir.join(lease), serde_json::to_vec(&[&key]).unwrap()).unwrap();
        let mut keep = BTreeSet::from(["b".repeat(64)]);
        pin_leases(dir, None, &mut keep).unwrap();
        let limits = Limits {
            entries: Some(1),
            ..Default::default()
        };
        assert_eq!(limits.prune(dir, &keep, true).unwrap().removed, 0);
        fs::File::options()
            .write(true)
            .open(dir.join(lease))
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86400))
            .unwrap();
        keep.remove(&key);
        pin_leases(dir, None, &mut keep).unwrap();
        assert!(!keep.contains(&key));
        assert!(!dir.join(lease).exists());
        assert_eq!(limits.prune(dir, &keep, true).unwrap().removed, 1);
    }
}
