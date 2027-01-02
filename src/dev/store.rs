//! User-private session storage. File locks, never a recorded PID, determine
//! ownership. Atomic snapshots avoid partial reads across terminals.
use netba_build::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn base() -> Result<PathBuf> {
    Ok(crate::manager::home()?.join("dev"))
}

pub fn id(name: Option<&str>, root: &Path) -> Result<String> {
    if let Some(name) = name {
        netba_build::component(name)?;
        if name.len() > 64 || name.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err("Use a lowercase session name of at most 64 bytes".into());
        }
        Ok(name.to_owned())
    } else {
        let digest = Sha256::digest(root.canonicalize()?.as_os_str().as_encoded_bytes());
        Ok(format!(
            "project-{:016x}",
            u64::from_be_bytes(digest[..8].try_into().unwrap())
        ))
    }
}

fn private(path: &Path, create: bool) -> Result<()> {
    if create {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(path)?;
    }
    let info = path.symlink_metadata()?;
    if !info.is_dir() {
        return Err(format!("Invalid session directory {}", path.display()).into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if info.mode() & 0o077 != 0 {
            return Err(format!(
                "Expected private session directory (0700): {}",
                path.display()
            )
            .into());
        }
    }
    Ok(())
}
pub fn directory(id: &str, create: bool) -> Result<PathBuf> {
    let base = base()?;
    private(&base, create)?;
    // A constant prefix also keeps Windows device names out of the path.
    let path = base.join(format!("session-{id}"));
    private(&path, create)?;
    Ok(path)
}

pub fn lock(dir: &Path, file: &str) -> Result<Option<File>> {
    let path = dir.join(file);
    if let Ok(meta) = path.symlink_metadata()
        && !meta.is_file()
    {
        return Err("Invalid session lock".into());
    }
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

pub fn put(dir: &Path, file: &str, data: &impl Serialize) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&serde_json::to_vec(data)?)?;
    tmp.persist(dir.join(file))?;
    Ok(())
}
pub fn get<T: serde::de::DeserializeOwned>(dir: &Path, file: &str) -> Result<T> {
    let path = dir.join(file);
    if !path.symlink_metadata()?.is_file() {
        return Err("Invalid session file".into());
    }
    let mut data = Vec::new();
    File::open(path)?
        .take(4 * 1024 * 1024)
        .read_to_end(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub run: String,
    pub serial: String,
    pub action: String,
    pub service: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub serial: String,
    pub error: Option<String>,
}
