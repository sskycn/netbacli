//! Ship only verified public assets. The manifest can contain private SSR
//! plans, so never copy the entire release directory.
use super::release::{Site, Variant, hex_digest};
use crate::cli::Timeouts;
use netbaui_compiler::ProjectOptions;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek},
    process::{Child, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

impl Timeouts {
    fn deadline(&self) -> Instant {
        Instant::now() + Duration::from_secs(self.total.map_or(300, |s| s.get() as u64))
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "Deployment timed out"))
}

fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        thread::sleep(remaining(deadline)?.min(Duration::from_millis(20)));
    }
}

// A blocked stdin transfer or a full stderr pipe must not prevent timeout.
// Child output goes to anonymous files, and only a bounded diagnostic is read.
fn run_until(command: &mut Command, deadline: Instant) -> io::Result<Output> {
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    remaining(deadline)?;
    let mut child = command.spawn()?;
    let status = wait_until(&mut child, deadline).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let read = |mut file: File| -> io::Result<Vec<u8>> {
        file.rewind()?;
        let mut bytes = Vec::new();
        file.take(65536).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(Output {
        status,
        stdout: read(stdout)?,
        stderr: read(stderr)?,
    })
}

fn destination(target: &str) -> Result<(&str, &str), String> {
    let invalid = "NB5002 Expected deployment target [user@]host:/absolute/path";
    let (host, root) = target.split_once(':').ok_or(invalid)?;
    let safe = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    if host.starts_with('-')
        || host.matches('@').count() > 1
        || !host.split('@').all(safe)
        || !root
            .strip_prefix('/')
            .is_some_and(|s| s.split('/').all(safe))
    {
        return Err(invalid.into());
    }
    Ok((host, root))
}

fn activate(
    (host, root): (&str, &str),
    id: &str,
    archive: Option<File>,
    timeouts: Timeouts,
    deadline: Instant,
) -> Result<String, String> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err("NB5002 Expected a lowercase SHA-256 release ID".into());
    }
    // Only validated path segments and a digest enter the remote command.
    // File names and data travel over stdin.
    let mode = if archive.is_some() {
        "install"
    } else {
        "rollback"
    };
    let script = include_str!("deploy.sh").replace('\'', "'\\''");
    let cmd = format!("sh -c '{script}' netbaui {root} {id} {mode}");
    let connect = timeouts.connect.map_or(15, |s| s.get());
    let output = run_until(
        Command::new("ssh")
            .args([
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                &format!("-oConnectTimeout={connect}"),
                "--",
                host,
                &cmd,
            ])
            .stdin(archive.map_or_else(Stdio::null, Stdio::from)),
        deadline,
    )
    .map_err(|e| {
        if e.kind() == io::ErrorKind::TimedOut {
            "NB8003 Deployment timed out during SSH. Check the remote release before retrying."
                .to_owned()
        } else {
            format!("NB8003 Cannot run ssh: {e}")
        }
    })?;
    if !output.status.success() {
        return Err(format!(
            "NB8003 Remote activation failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub fn rollback(target: &str, id: &str, json: bool, timeouts: Timeouts) -> Result<(), String> {
    let deadline = timeouts.deadline();
    let previous = activate(destination(target)?, id, None, timeouts, deadline)?;
    if json {
        outln!(
            "{}",
            json!({"release":id,"previous":previous,"activated":true})
        );
    } else {
        outln!("Activated {id} on {target} (previous {previous})");
    }
    Ok(())
}

pub fn upload(
    options: ProjectOptions,
    target: &str,
    check: bool,
    json: bool,
    timeouts: Timeouts,
) -> Result<(), String> {
    let deadline = timeouts.deadline();
    let remote = destination(target)?;
    let site = Site::load(options, None, true, Some(deadline))?;
    let mut files = BTreeMap::new();
    for (name, asset) in &site.files {
        for (suffix, variant) in [
            ("", Some(&asset.original)),
            (".br", asset.br.as_ref()),
            (".gz", asset.gzip.as_ref()),
        ] {
            if let Some(file) = variant {
                let path = format!("{name}{suffix}");
                if path.chars().any(char::is_control) || files.insert(path, file).is_some() {
                    return Err("NB8003 Unsupported or duplicate static output path".into());
                }
            }
        }
    }
    if files.is_empty() {
        return Err("NB8003 No public files to deploy".into());
    }
    let mut sums = String::new();
    for (name, variant) in &files {
        sums.push_str(&format!(
            "{}  public/{name}\n",
            variant.etag.trim_matches('"')
        ));
    }
    let id = hex_digest(&Sha256::digest(&sums));
    remaining(deadline).map_err(|e| format!("NB8003 {e}"))?;
    let previous = if check {
        None
    } else {
        let archive = stage(&files, &sums, deadline)
            .map_err(|e| format!("NB8003 Cannot prepare static tar archive: {e}"))?;
        Some(activate(remote, &id, Some(archive), timeouts, deadline)?)
    };
    if json {
        outln!(
            "{}",
            json!({"release":id,"previous":previous,"activated":!check,"files":files.keys().collect::<Vec<_>>()})
        );
    } else {
        outln!(
            "{} static release {id} ({} files) for {target}",
            if check { "Verified" } else { "Activated" },
            files.len()
        );
        if let Some(old) = previous
            && !old.is_empty()
        {
            outln!("Previous release {old}");
        }
    }
    Ok(())
}

fn stage(files: &BTreeMap<String, &Variant>, sums: &str, deadline: Instant) -> io::Result<File> {
    let dir = tempfile::tempdir()?;
    for (name, variant) in files {
        let path = dir.path().join("public").join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut dest = File::create_new(path)?;
        variant.copy_verified(&mut dest, Some(deadline))?;
    }
    fs::write(dir.path().join("sums"), sums)?;
    let output = run_until(
        Command::new("tar")
            .current_dir(dir.path())
            .env("COPYFILE_DISABLE", "1")
            .args(["-cf", "site.tar", "sums", "public"])
            .stdin(Stdio::null()),
        deadline,
    )?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "tar failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    File::open(dir.path().join("site.tar"))
}
