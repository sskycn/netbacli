//! Shared SSH transport and verified remote activation for UI and applications.
mod options;
pub use options::{HELP, Options, recognizes};
use serde_json::json;
use std::{
    fs::{self, File},
    io::{self, Read, Seek},
    path::Path,
    process::{Child, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(crate) fn remaining(deadline: Instant) -> io::Result<Duration> {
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

pub(crate) fn destination(target: &str) -> Result<(&str, &str), String> {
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

pub(crate) enum Payload {
    Static(File),
    Application(File),
    Rollback,
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err("NB5002 Expected a lowercase SHA-256 release ID".into());
    }
    Ok(())
}

pub(crate) fn activate(
    (host, root): (&str, &str),
    id: &str,
    payload: Payload,
    deployment: &Options,
    deadline: Instant,
) -> Result<String, String> {
    validate_id(id)?;
    let (mode, archive) = match payload {
        Payload::Static(file) => ("install", Some(file)),
        Payload::Application(file) => ("application", Some(file)),
        Payload::Rollback => ("rollback", None),
    };
    // All remote arguments are constrained tokens or POSIX-quoted strings.
    let script = options::quote(include_str!("deploy.sh"));
    let cmd = format!(
        "sh -c {script} netbaui {root} {id} {mode}{}",
        deployment.arguments()
    );
    let connect = deployment.connect();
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

pub fn rollback(
    target: &str,
    id: &str,
    check: bool,
    json: bool,
    deployment: &Options,
) -> Result<(), String> {
    let remote = destination(target)?;
    let previous = if check {
        validate_id(id)?;
        None
    } else {
        Some(activate(
            remote,
            id,
            Payload::Rollback,
            deployment,
            deployment.deadline(),
        )?)
    };
    if json {
        outln!(
            "{}",
            deployment.report(json!({"release":id,"previous":previous,"activated":!check}))
        );
    } else if let Some(previous) = previous {
        outln!("Activated {id} on {target} (previous {previous})");
    } else {
        outln!("Would activate {id} on {target}");
    }
    Ok(())
}

/// Application trees use their own store and retain a verified list of
/// executable files. The remote host never interprets an input archive.
pub(crate) fn deploy_bundle(
    target: &str,
    index: &netba_release::bundle::Index,
    item: &netba_release::Artifact,
    file: File,
    check: bool,
    deployment: &Options,
) -> netba_release::Result<serde_json::Value> {
    use netba_release::bundle::digest;
    let deadline = deployment.deadline();
    let remote = destination(target)?;
    let stage = tempfile::tempdir()?;
    let root = stage.path();
    let app = root.join("app");
    let mut inventory = item.verified(file)?.extract(&app)?;
    if app.join("netbaui-manifest.json").exists() {
        return Err("Use netba ui deploy for NetbaUI public assets".into());
    }
    let identity = serde_json::to_vec(
        &json!({"name":index.release.name,"version":index.release.version,"artifact":item}),
    )?;
    inventory
        .sums
        .push_str(&format!("{}  identity\n", digest(&identity)));
    let id = inventory.id();
    remaining(deadline)?;
    let previous = if check {
        None
    } else {
        fs::write(root.join("identity"), identity)?;
        fs::write(root.join("execs"), inventory.executables)?;
        fs::write(root.join("sums"), inventory.sums)?;
        let archive = pack(root, &["sums", "execs", "identity", "app"], deadline)?;
        Some(activate(
            remote,
            &id,
            Payload::Application(archive),
            deployment,
            deadline,
        )?)
    };
    Ok(
        deployment.report(json!({"action":"deploy","release":id,"version":index.release.version,"artifact":item.file,"previous":previous,"activated":!check})),
    )
}

pub(crate) fn pack(root: &Path, entries: &[&str], deadline: Instant) -> io::Result<File> {
    let mut tar = Command::new("tar");
    // Exclude macOS extended attributes from the Linux transport archive.
    #[cfg(target_os = "macos")]
    tar.arg("--no-xattrs");
    let output = run_until(
        tar.current_dir(root)
            .env("COPYFILE_DISABLE", "1")
            .args(["-cf", "transfer.tar"])
            .args(entries)
            .stdin(Stdio::null()),
        deadline,
    )?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "tar failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    File::open(root.join("transfer.tar"))
}
