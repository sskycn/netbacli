//! Only reuse a verified representation if the opened file still has the
//! same identity and change time. Length and mtime alone miss restored edits.
use std::fs::File;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    device: u64,
    file: u64,
    size: u64,
    modified: SystemTime,
    changed: (i64, i64),
    single_link: bool,
}

impl Stamp {
    pub fn read(file: &File) -> Option<Self> {
        let info = file.metadata().ok()?;
        let (device, id, changed, single_link) = identity(file, &info)?;
        if !info.is_file() || id == 0 || changed.0 <= 0 {
            return None;
        }
        Some(Self {
            device,
            file: id,
            size: info.len(),
            modified: info.modified().ok()?,
            changed,
            single_link,
        })
    }

    // Same-tick stamps can detect a replacement during a read, but cannot
    // establish that two requests saw identical bytes on a coarse clock.
    pub fn reusable(&self) -> bool {
        self.single_link
            && SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .is_ok_and(|now| self.changed.0 < now.as_secs() as i64)
    }
}

// A hard-linked file still has an identity for in-flight checks. Its
// content always needs a fresh digest on the next request.
type Identity = (u64, u64, (i64, i64), bool);

#[cfg(unix)]
fn identity(_: &File, info: &std::fs::Metadata) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt;
    Some((
        info.dev(),
        info.ino(),
        (info.ctime(), info.ctime_nsec()),
        info.nlink() == 1,
    ))
}

#[cfg(windows)]
fn identity(file: &File, _: &std::fs::Metadata) -> Option<Identity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };
    let mut id = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    let handle = file.as_raw_handle();
    // SAFETY: The borrowed file stays open and both output buffers match
    // the requested information classes and sizes.
    let ok = unsafe {
        GetFileInformationByHandle(handle, &mut id) != 0
            && GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) != 0
    };
    if !ok || basic.ChangeTime <= 0 {
        return None;
    }
    // Windows file times count 100 ns intervals since 1601.
    let seconds = basic.ChangeTime / 10_000_000 - 11_644_473_600;
    Some((
        id.dwVolumeSerialNumber.into(),
        (u64::from(id.nFileIndexHigh) << 32) | u64::from(id.nFileIndexLow),
        (seconds, basic.ChangeTime % 10_000_000),
        id.nNumberOfLinks == 1,
    ))
}

#[cfg(not(any(unix, windows)))]
fn identity(_: &File, _: &std::fs::Metadata) -> Option<Identity> {
    None
}
