use std::{io, path::Path};

// The early existence check is only a fast path. Another publisher may
// create the destination during the build, even an empty directory.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn install_release(site: &Path, target: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, site, CWD, target, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(windows)]
pub fn install_release(site: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        units.push(0);
        Ok(units)
    };
    let (from, to) = (wide(site)?, wide(target)?);
    // SAFETY: Both paths are NUL-terminated and live through the call.
    // Zero flags disallow both replacement and cross-volume copying.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn install_release(site: &Path, target: &Path) -> io::Result<()> {
    std::fs::rename(site, target)
}

#[cfg(test)]
mod tests {
    use super::install_release;
    use std::fs;

    #[test]
    fn release_commit_never_replaces_a_late_destination() {
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("site");
        let target = root.path().join("发布");
        fs::create_dir(&site).unwrap();
        fs::write(site.join("index.html"), "new").unwrap();
        fs::create_dir(&target).unwrap();
        assert!(install_release(&site, &target).is_err());
        assert!(target.read_dir().unwrap().next().is_none());
        fs::remove_dir(&target).unwrap();
        fs::write(&target, "existing").unwrap();
        assert!(install_release(&site, &target).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "existing");
        fs::remove_file(&target).unwrap();
        install_release(&site, &target).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("index.html")).unwrap(),
            "new"
        );
    }
}
