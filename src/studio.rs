//! Only the versioned editor protocol crosses this boundary. The CLI neither
//! links Studio nor searches project directories for executable programs.
use netba_tools::{EditorSession, ProjectOptions};
use std::{
    env,
    path::PathBuf,
    process::{Command, ExitCode},
};

pub fn executable() -> Option<PathBuf> {
    if let Some(path) = env::var_os("NETBA_STUDIO_BIN") {
        return Some(PathBuf::from(path)).filter(|p| p.is_absolute() && p.is_file());
    }
    let sibling = env::current_exe()
        .ok()?
        .with_file_name(format!("netba-studio-host{}", env::consts::EXE_SUFFIX));
    if sibling.is_file() {
        return Some(sibling);
    }
    crate::manager::registry()
        .ok()?
        .get("studio")
        .ok()
        .map(|p| p.executable)
        .filter(|p| p.is_file())
}

pub fn open(
    mut options: ProjectOptions,
    projects: Option<PathBuf>,
    reload: bool,
) -> Result<ExitCode, String> {
    let host = executable()
        .ok_or("NB5002 Install Netba Studio or set NETBA_STUDIO_BIN to its absolute host path")?;
    netba_tools::check_ui(&mut options)?;
    let request = serde_json::to_string(&EditorSession {
        options,
        projects,
        reload,
    })
    .map_err(|e| e.to_string())?;
    let mut command = Command::new(host);
    command.arg("--netba-session-v1").arg(request);
    // Windows has no exec. A private pipe closes when the launcher is
    // terminated so the host can drain requests and stop the watcher.
    #[cfg(windows)]
    let result = (|| -> std::io::Result<ExitCode> {
        use std::process::Stdio;
        command
            .stdin(Stdio::piped())
            .env("NETBA_STUDIO_PARENT_PIPE", "1");
        if crate::quiet() {
            command.stdout(Stdio::null());
        }
        let mut host = command.spawn()?;
        let _parent = host.stdin.take();
        Ok(ExitCode::from(if host.wait()?.success() { 0 } else { 1 }))
    })();
    #[cfg(not(windows))]
    let result = crate::manager::launch(command);
    result.map_err(|e| format!("NB5002 Could not launch Studio: {e}"))
}
