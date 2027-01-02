//! Advisory locks for stable, single-link files. Callers own directory creation.
mod install;
pub use install::install_new;

use std::{
    fs::{self, File},
    io,
    path::Path,
};

pub struct Lock {
    pub file: File,
    pub waited: bool,
}

pub fn exclusive(path: &Path) -> io::Result<Lock> {
    acquire(path, false)
}

/// Read-only commands also work in older directories without lock files.
pub fn shared(path: &Path) -> io::Result<Option<Lock>> {
    match acquire(path, true) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

fn acquire(path: &Path, shared: bool) -> io::Result<Lock> {
    let mut options = File::options();
    options.read(true).write(!shared).create(!shared);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE. Deny rename/unlink while open.
        options.share_mode(3);
    }
    let file = options.open(path)?;
    // A hard link can alias a lock we already own. Check before blocking.
    verify(&file, path)?;
    let attempt = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    let waited = match attempt {
        Ok(()) => false,
        Err(fs::TryLockError::WouldBlock) => {
            if shared {
                file.lock_shared()?
            } else {
                file.lock()?
            }
            true
        }
        Err(fs::TryLockError::Error(e)) => return Err(e),
    };
    if waited {
        verify(&file, path)?;
    }
    Ok(Lock { file, waited })
}

/// Reject a lock detached from its name while waiting or preparing a commit.
pub fn verify(file: &File, path: &Path) -> io::Result<()> {
    let invalid = || io::Error::other(format!("Invalid or replaced lock file: {}", path.display()));
    let current = path.symlink_metadata().map_err(|_| invalid())?;
    if !current.is_file() {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let info = file.metadata()?;
        if current.nlink() != 1 || current.ino() != info.ino() || current.dev() != info.dev() {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    if winapi_util::file::information(file)?.number_of_links() != 1 {
        return Err(invalid());
    }
    Ok(())
}
