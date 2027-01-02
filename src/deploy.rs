//! Shared SSH transport and verified remote activation for UI and applications.
mod options;
mod rollout;
mod traffic;
pub use options::{HELP, Options, recognizes};
pub(crate) use rollout::Plan;
use serde_json::{Value, json};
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

#[derive(Clone, Copy)]
pub(crate) enum Payload<'a> {
    Static(&'a Path),
    Application(&'a Path),
    Rollback,
    Observe,
    Undo,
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

struct RemoteError {
    message: String,
    rejected: bool,
}

impl From<String> for RemoteError {
    fn from(message: String) -> Self {
        Self {
            message,
            rejected: false,
        }
    }
}

fn activate(
    (host, root): (&str, &str),
    id: &str,
    payload: Payload<'_>,
    token: Option<&str>,
    deployment: &Options,
    deadline: Instant,
) -> Result<String, RemoteError> {
    validate_id(id)?;
    let (mode, archive) = match payload {
        Payload::Static(file) => ("install", Some(file)),
        Payload::Application(file) => ("application", Some(file)),
        Payload::Rollback => ("rollback", None),
        Payload::Observe => ("observe", None),
        Payload::Undo => ("undo", None),
    };
    // Re-open per host. File::try_clone shares an offset across SSH workers.
    let archive = archive
        .map(File::open)
        .transpose()
        .map_err(|e| format!("NB8003 Cannot open transport archive: {e}"))?;
    let mut mode = mode.to_owned();
    if let Some(token) = token {
        validate_id(token)?;
        mode.push(':');
        mode.push_str(token);
    }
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
    let reply = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(RemoteError {
            rejected: token.is_some_and(|t| reply.trim() == format!("rejected:{t}")),
            message: format!(
                "NB8003 Remote activation failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }
    Ok(reply.trim().to_owned())
}

pub fn rollback(
    targets: &[&str],
    id: &str,
    check: bool,
    json: bool,
    deployment: &Options,
) -> Result<std::process::ExitCode, String> {
    validate_id(id)?;
    let plan = Plan::new(targets.iter().copied(), deployment)?;
    let result = plan.run(
        id,
        (!check).then_some(Payload::Rollback),
        deployment.deadline(),
    )?;
    if plan.cluster() {
        return Ok(print_cluster(&result, json));
    }
    if json {
        outln!("{result}");
    } else if let Some(previous) = result["previous"].as_str() {
        outln!("Activated {id} on {} (previous {previous})", targets[0]);
    } else {
        outln!("Would activate {id} on {}", targets[0]);
    }
    Ok(std::process::ExitCode::SUCCESS)
}

pub(crate) fn print_cluster(result: &Value, json: bool) -> std::process::ExitCode {
    if json {
        outln!("{result}");
    } else {
        outln!("{}", serde_json::to_string_pretty(result).unwrap());
    }
    if let Some(message) = result["error"]["message"].as_str() {
        errln!("{message}");
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

/// Application trees use their own store and retain a verified list of
/// executable files. The remote host never interprets an input archive.
pub(crate) fn deploy_bundle(
    targets: &[String],
    index: &netba_release::bundle::Index,
    item: &netba_release::Artifact,
    file: File,
    check: bool,
    deployment: &Options,
) -> netba_release::Result<serde_json::Value> {
    use netba_release::bundle::digest;
    let deadline = deployment.deadline();
    let plan = Plan::new(targets.iter().map(String::as_str), deployment)?;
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
    if !check {
        fs::write(root.join("identity"), identity)?;
        fs::write(root.join("execs"), inventory.executables)?;
        fs::write(root.join("sums"), inventory.sums)?;
        pack(root, &["sums", "execs", "identity", "app"], deadline)?;
    }
    let archive = root.join("transfer.tar");
    let mut result = plan.run(
        &id,
        (!check).then_some(Payload::Application(&archive)),
        deadline,
    )?;
    result["action"] = json!("deploy");
    result["version"] = json!(index.release.version);
    result["artifact"] = json!(item.file);
    Ok(result)
}

pub(crate) fn pack(root: &Path, entries: &[&str], deadline: Instant) -> io::Result<()> {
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
    Ok(())
}
