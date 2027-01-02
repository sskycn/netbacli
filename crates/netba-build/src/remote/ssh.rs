//! Non-interactive OpenSSH, fixed command templates and validated arguments.
use crate::Result;
use std::{
    fs::File,
    io::{Read, Seek},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn token(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn absolute(path: &str) -> bool {
    path.strip_prefix('/')
        .is_some_and(|s| s.split('/').all(token))
}

pub(crate) fn destination(spec: &str) -> Result<(&str, &str)> {
    let error = "Expected [user@]host:/absolute/path";
    let (host, path) = spec.split_once(':').ok_or(error)?;
    if host.starts_with('-')
        || host.matches('@').count() > 1
        || !host.split('@').all(token)
        || !absolute(path)
    {
        return Err(error.into());
    }
    Ok((host, path))
}

// File-backed streams make it possible to limit both runtime and output size
// without pipe deadlocks or buffering a binary artifact in RAM.
pub(crate) fn run(
    host: &str,
    cmd: &str,
    input: Option<File>,
    out: &mut File,
    timeout: u64,
) -> Result<bool> {
    let err = tempfile::tempfile()?;
    let mut child = Command::new("ssh")
        .args([
            "-T",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=10",
            "-oServerAliveInterval=15",
            "-oServerAliveCountMax=3",
            "--",
            host,
            cmd,
        ])
        .env_remove("NETBA_CACHE_TOKEN")
        .stdin(input.map_or_else(Stdio::null, Stdio::from))
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(timeout)
            || out.metadata()?.len() > crate::cache::wire::MAX_BYTES
            || err.metadata()?.len() > 64 * 1024 * 1024
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err("SSH operation exceeded timeout or size limit".into());
        }
        thread::sleep(Duration::from_millis(20));
    };
    if status.code() == Some(44) {
        return Ok(false);
    }
    if !status.success() {
        let mut err = err;
        err.rewind()?;
        let mut message = Vec::new();
        err.take(4096).read_to_end(&mut message)?;
        return Err(format!(
            "SSH task on {host} failed ({status}): {}",
            String::from_utf8_lossy(&message).trim()
        )
        .into());
    }
    out.rewind()?;
    Ok(true)
}
