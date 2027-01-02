//! Commit validated changes in order and roll back a failed install.
use super::{Change, Files, Phase};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

type Check<'a> = dyn Fn(Phase) -> io::Result<()> + 'a;

// An external edit may be the very reason verification failed. Leave it
// in place and keep any backup instead of overwriting it during rollback.
fn can_undo(dest: &Path, data: Option<&[u8]>) -> bool {
    match super::inspect(dest, &mut HashSet::new()) {
        Ok(None) => true,
        Ok(Some(_)) => data.is_some_and(|bytes| {
            fs::File::open(dest)
                .and_then(|file| super::paths::matches_bytes(file, bytes, &mut [0; 8192]))
                .unwrap_or(false)
        }),
        Err(_) => false,
    }
}

// Reverse path order visits children before parents. Only remove empty
// directories, leaving any concurrent additions in place.
fn prune(created: std::collections::BTreeSet<PathBuf>) -> bool {
    let mut failed = false;
    for folder in created.into_iter().rev() {
        if super::check_directory(&folder, &mut HashSet::new()).is_err() {
            failed = true;
            continue;
        }
        if let Err(e) = fs::remove_dir(folder)
            && !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            )
        {
            failed = true;
        }
    }
    failed
}

const BATCH_MIN: usize = 32;
pub(super) const LARGE_BATCH: usize = 256;

fn worker_count(len: usize) -> usize {
    if len < BATCH_MIN {
        return 1;
    }
    let max = if len >= LARGE_BATCH { 4 } else { 2 };
    std::thread::available_parallelism().map_or(1, |n| n.get().min(max))
}

// Large batches use the caller and up to three workers. Stop on the first
// error and join every worker before inspecting the per-path rollback steps.
pub(super) fn batch<T: Send>(
    items: &mut [T],
    work: impl Fn(usize, &mut T) -> io::Result<()> + Sync,
) -> io::Result<()> {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        thread,
    };
    let workers = worker_count(items.len());
    if workers == 1 {
        return items
            .iter_mut()
            .enumerate()
            .try_for_each(|(i, item)| work(i, item));
    }
    let stop = AtomicBool::new(false);
    let run = |start: usize, slice: &mut [T]| {
        for (i, item) in slice.iter_mut().enumerate() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if let Err(e) = work(start + i, item) {
                stop.store(true, Ordering::Relaxed);
                return Err(e);
            }
        }
        Ok(())
    };
    let size = items.len().div_ceil(workers);
    let mut jobs: Vec<_> = items
        .chunks_mut(size)
        .enumerate()
        .map(|(i, chunk)| (i * size, chunk, None))
        .collect();
    thread::scope(|scope| {
        let (first, rest) = jobs.split_first_mut().unwrap();
        for (start, slice, result) in rest {
            let _ =
                thread::Builder::new().spawn_scoped(scope, || *result = Some(run(*start, slice)));
        }
        first.2 = Some(run(0, first.1));
    });
    // A failed spawn leaves an unstarted chunk for the caller.
    jobs.into_iter()
        .try_for_each(|(start, slice, result)| result.unwrap_or_else(|| run(start, slice)))
}

pub(super) fn write_stage(mut writes: Vec<(PathBuf, &[u8])>) -> io::Result<()> {
    use std::io::Write;
    batch(&mut writes, |_, (path, bytes)| {
        fs::File::create_new(path)?.write_all(bytes)
    })
}

// A new site can be installed in two renames, independent of file count.
// Never replace a directory or an ownership file created by another writer.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn publish_new(
    out: &Path,
    files: &Files,
    state: &Path,
    data: &[u8],
    check: &Check<'_>,
) -> io::Result<bool> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    let parent = out.parent().unwrap();
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".netbaui-stage-")
        .tempdir_in(parent)?;
    let tree = stage.path().join("site");
    let record = stage.path().join("state");
    let mut dirs = HashSet::new();
    let mut writes = Vec::with_capacity(files.len());
    for (name, file) in files {
        let path = tree.join(name);
        let dir = path.parent().unwrap();
        if !dirs.contains(dir) {
            fs::create_dir_all(dir)?;
            dirs.insert(dir.to_owned());
        }
        writes.push((path, file.data.as_ref()));
    }
    write_stage(writes)?;
    fs::write(&record, data)?;
    let install = |a: &Path, b: &Path| {
        renameat_with(CWD, a, CWD, b, RenameFlags::NOREPLACE).map_err(io::Error::from)
    };
    check(Phase::Staged)?;
    checkpoint!("stage");
    if let Err(e) = install(&tree, out) {
        return match e.kind() {
            io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => Ok(false),
            _ => Err(e),
        };
    }
    checkpoint!("replace");
    let installed = install(&record, state);
    let owns_state = installed.is_ok();
    if let Err(e) = installed.and_then(|_| check(Phase::Installed)) {
        let remove = |dest: &Path, bytes: &[u8]| {
            can_undo(dest, Some(bytes))
                && match fs::remove_file(dest) {
                    Ok(()) => true,
                    Err(e) => e.kind() == io::ErrorKind::NotFound,
                }
        };
        let mut failed = owns_state && !remove(state, data);
        // The directory has been public. Never recursively remove files
        // another writer may have added while the final check was running.
        let mut folders = std::collections::BTreeSet::new();
        for (name, file) in files {
            let dest = out.join(name);
            failed |= !remove(&dest, &file.data);
            folders.extend(
                dest.ancestors()
                    .skip(1)
                    .take_while(|d| d.starts_with(out))
                    .map(Path::to_owned),
            );
        }
        failed |= prune(folders);
        if failed {
            return Err(io::Error::other(format!(
                "{e}. Rollback incomplete. Check {}",
                out.display()
            )));
        }
        return Err(e);
    }
    checkpoint!("metadata");
    Ok(true)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn publish_new(
    _: &Path,
    _: &Files,
    _: &Path,
    _: &[u8],
    _: &Check<'_>,
) -> io::Result<bool> {
    Ok(false)
}

pub(super) fn install(from: &Path, to: &Path, exchange: bool) -> io::Result<()> {
    if exchange {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use rustix::fs::{CWD, RenameFlags, renameat_with};
            return renameat_with(CWD, from, CWD, to, RenameFlags::EXCHANGE).map_err(Into::into);
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        return Err(io::ErrorKind::Unsupported.into());
    }
    netba_lock::install_new(from, to)
}

// Check the displaced bytes, including for a single edit or a retirement.
// A writer outside the project lock may have edited them during staging.
fn verify(c: &Change<'_>, original: &Path) -> io::Result<()> {
    if let Some(expected) = c.previous
        && (!original.symlink_metadata()?.is_file()
            || super::paths::file_digest(fs::File::open(original)?, &mut [0; 8192])? != expected)
    {
        return Err(io::Error::other(format!(
            "Output changed during publication: {}",
            c.dest.display()
        )));
    }
    Ok(())
}

// A small edit usually replaces only an HTML file, its encodings and the
// two manifests. Each exchange leaves the backup in the temporary file.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn replace_batch(
    parent: &Path,
    changes: &[Change<'_>],
    rename: &impl Fn(&Path, &Path, bool) -> io::Result<()>,
    check: &Check<'_>,
) -> io::Result<bool> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    let mut staged = Vec::with_capacity(changes.len());
    for change in changes {
        let mut file = tempfile::Builder::new()
            .prefix(".netbaui-stage-")
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(parent)?;
        file.write_all(change.data.unwrap())?;
        staged.push(file.into_temp_path());
    }
    check(Phase::Staged)?;
    checkpoint!("stage");
    let mut applied = 0;
    let result = (|| {
        for (i, change) in changes.iter().enumerate() {
            #[cfg(feature = "benchmark")]
            if i == changes.len() - 1 {
                checkpoint!("replace");
            }
            rename(&staged[i], &change.dest, true)?;
            applied += 1;
            verify(change, &staged[i])?;
        }
        check(Phase::Installed)
    })();
    if let Err(e) = result {
        let mut failed = vec![];
        for (mut backup, old) in staged.into_iter().zip(&changes[..applied]).rev() {
            if !can_undo(&old.dest, old.data) || fs::rename(&backup, &old.dest).is_err() {
                backup.disable_cleanup(true);
                failed.push(backup.to_path_buf());
            }
        }
        if !failed.is_empty() {
            return Err(io::Error::other(format!(
                "{e}. Rollback incomplete. Backups at {failed:?}"
            )));
        }
        return if applied == 0 { Ok(false) } else { Err(e) };
    }
    checkpoint!("metadata");
    Ok(true)
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Pending,
    Exchanged,
    BackedUp,
    Renamed,
}

pub(super) fn apply(
    parent: &Path,
    changes: &[Change<'_>],
    rename: impl Fn(&Path, &Path, bool) -> io::Result<()> + Sync,
    check: &Check<'_>,
) -> io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if changes.len() <= 8
        && changes.iter().all(|c| c.existed && c.data.is_some())
        && replace_batch(parent, changes, &rename, check)?
    {
        return Ok(());
    }
    fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".netbaui-stage-")
        .tempdir_in(parent)?;
    // On macOS, avoid contending on one directory when removing large
    // batches of exchanged files. Rollback uses the same index mapping.
    let mut dirs = Vec::new();
    if cfg!(target_os = "macos") && changes.len() >= LARGE_BATCH {
        let workers = worker_count(changes.len());
        if workers > 1 {
            for i in 0..workers {
                let dir = staging.path().join(i.to_string());
                fs::create_dir(&dir)?;
                dirs.push(dir);
            }
        }
    }
    let width = changes.len().div_ceil(dirs.len().max(1)).max(1);
    let stage = |i: usize| {
        let parent = dirs.get(i / width).map_or(staging.path(), PathBuf::as_path);
        parent.join(format!("next-{i}"))
    };
    let backup = |i: usize| staging.path().join(format!("old-{i}"));
    write_stage(
        changes
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.data.map(|data| (stage(i), data)))
            .collect(),
    )?;
    let mut steps = vec![Step::Pending; changes.len()];
    let mut created = std::collections::BTreeSet::new();
    let mut prepared = HashSet::new();
    check(Phase::Staged)?;
    checkpoint!("stage");
    let result = (|| {
        // Exchange independent managed replacements only. Publish the
        // manifest and ownership journal after every worker has finished.
        let count = changes.len().saturating_sub(1);
        let bulk = cfg!(any(target_os = "macos", target_os = "linux"))
            && count >= BATCH_MIN
            && changes[..count]
                .iter()
                .all(|c| c.previous.is_some() && c.data.is_some());
        if bulk {
            batch(&mut steps[..count], |i, step| {
                let c = &changes[i];
                if c.dest.ends_with("netbaui-manifest.json") {
                    return Ok(());
                }
                let original = stage(i);
                if let Err(e) = rename(&original, &c.dest, true) {
                    // The ordered path below handles filesystems without exchange.
                    return match e.kind() {
                        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => Ok(()),
                        _ => Err(e),
                    };
                }
                *step = Step::Exchanged;
                verify(c, &original)
            })?;
        }
        for (i, c) in changes.iter().enumerate() {
            #[cfg(feature = "benchmark")]
            if i == changes.len() - 1 {
                checkpoint!("replace");
            }
            if steps[i] == Step::Exchanged {
                continue;
            }
            let folder = c.dest.parent().unwrap();
            if prepared.insert(folder) && !folder.exists() {
                created.extend(
                    folder
                        .ancestors()
                        .take_while(|p| !p.exists())
                        .map(Path::to_path_buf),
                );
                fs::create_dir_all(folder)?;
            }
            if c.existed {
                // A successful exchange leaves the original in the staging
                // slot. Unsupported filesystems keep the two-rename path.
                if c.data.is_some() && rename(&stage(i), &c.dest, true).is_ok() {
                    steps[i] = Step::Exchanged;
                    verify(c, &stage(i))?;
                    continue;
                }
                rename(&c.dest, &backup(i), false)?;
                steps[i] = Step::BackedUp;
                verify(c, &backup(i))?;
            }
            if c.data.is_some() {
                rename(&stage(i), &c.dest, false)?;
                steps[i] = Step::Renamed;
            }
        }
        check(Phase::Installed)
    })();
    if let Err(error) = result {
        let mut failed = false;
        // A failed batch can leave non-contiguous exchanges in either half.
        for (i, c) in changes.iter().enumerate().rev() {
            if steps[i] == Step::Pending {
                continue;
            }
            if steps[i] == Step::BackedUp {
                failed |= netba_lock::install_new(&backup(i), &c.dest).is_err();
                continue;
            }
            if !can_undo(&c.dest, c.data) {
                failed = true;
                continue;
            }
            if steps[i] == Step::Exchanged {
                failed |= fs::rename(stage(i), &c.dest).is_err();
                continue;
            }
            if c.dest.exists() && fs::rename(&c.dest, stage(i)).is_err() {
                failed = true;
            }
            if c.existed {
                failed |= netba_lock::install_new(&backup(i), &c.dest).is_err();
            }
        }
        failed |= prune(created);
        if failed {
            return Err(io::Error::other(format!(
                "{error}. Rollback incomplete. Backups at {}",
                staging.keep().display()
            )));
        }
        return Err(error);
    }
    checkpoint!("metadata");
    // The backup names are already known. Avoid walking the staging tree
    // again on every edit. TempDir still cleans up if anything remains.
    batch(&mut steps, |i, step| {
        if changes[i].existed {
            let original = if *step == Step::Exchanged {
                stage(i)
            } else {
                backup(i)
            };
            let _ = fs::remove_file(original);
        }
        Ok(())
    })?;
    for dir in dirs {
        let _ = fs::remove_dir(dir);
    }
    if fs::remove_dir(staging.path()).is_ok() {
        let _ = staging.keep();
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn mixed_sizes_survive_batch_boundaries() {
        let large = vec![9; 96 * 1024];
        for count in [31, 32, 255, 256] {
            let dir = tempfile::tempdir().unwrap();
            let changes: Vec<_> = (0..count)
                .map(|i| {
                    let dest = dir.path().join(i.to_string());
                    fs::write(&dest, b"old").unwrap();
                    Change {
                        dest,
                        existed: true,
                        previous: None,
                        data: Some(if i % 13 == 0 {
                            large.as_slice()
                        } else {
                            b"small"
                        }),
                    }
                })
                .collect();
            apply(dir.path(), &changes, install, &|_| Ok(())).unwrap();
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), count);
            for change in changes {
                assert_eq!(fs::read(change.dest).unwrap(), change.data.unwrap());
            }
        }
    }

    #[test]
    fn large_replacements_restore_sparse_failures_and_commit_metadata_last() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let hash = super::super::digest(b"old");
        let changes: Vec<_> = (0..256)
            .map(|i| format!("page-{i}"))
            .chain(["netbaui-manifest.json".into(), "state".into()])
            .map(|name| {
                let dest = root.join(name);
                fs::write(&dest, b"old").unwrap();
                Change {
                    dest,
                    existed: true,
                    previous: Some(&hash),
                    data: Some(b"new"),
                }
            })
            .collect();
        let verify = |expected: &[u8]| {
            for change in &changes {
                assert_eq!(fs::read(&change.dest).unwrap(), expected);
            }
            assert_eq!(fs::read_dir(&root).unwrap().count(), changes.len());
        };
        for fault in ["page-5", "page-247", "state", "installed", "unsupported"] {
            let result = apply(
                &root,
                &changes,
                |from, to, exchange| {
                    if fault == "unsupported" && exchange {
                        return Err(io::ErrorKind::Unsupported.into());
                    }
                    if to.ends_with(fault) {
                        return Err(io::Error::other("injected failure"));
                    }
                    if to.ends_with("netbaui-manifest.json") {
                        for page in &changes[..256] {
                            assert_eq!(fs::read(&page.dest).unwrap(), b"new");
                        }
                        assert_eq!(fs::read(root.join("state")).unwrap(), b"old");
                    }
                    if to.ends_with("state") {
                        assert_eq!(
                            fs::read(root.join("netbaui-manifest.json")).unwrap(),
                            b"new"
                        );
                    }
                    install(from, to, exchange)
                },
                &|phase| {
                    if phase == Phase::Installed && fault == "installed" {
                        return Err(io::Error::other("late rejection"));
                    }
                    Ok(())
                },
            );
            if fault == "unsupported" {
                result.unwrap();
                verify(b"new");
            } else {
                assert!(result.is_err(), "{fault}");
                verify(b"old");
            }
        }
    }
}
