//! Validate the packaged runtime before opening a workspace.

use netbaui_compiler::{ProjectOptions, UI_VERSION, dev_support::file_digest};
use std::{collections::BTreeMap, env, fs, path::Path};

fn open_runtime_file(dist: &Path, name: &str) -> Result<fs::File, Box<dyn std::error::Error>> {
    let file = dist.join(name);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some((input, _)) = netbaui_compiler::dev_support::try_open_regular(&file) {
        return Ok(input);
    }
    if file.canonicalize()? != file || !file.is_file() {
        return Err(format!("Invalid UI file {name}").into());
    }
    Ok(fs::File::open(file)?)
}

/// Check the exact SDK runtime before any command can change a project.
/// An explicit UI root may be a full NetbaUI package with additional files.
pub fn check_ui(options: &mut ProjectOptions) -> Result<(), String> {
    let path = match &options.ui_root {
        Some(path) => options.cwd.join(path),
        None => env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("ui"),
    };
    let verify = || -> Result<_, Box<dyn std::error::Error>> {
        let root = path.canonicalize()?;
        let package: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
        if package["version"] != UI_VERSION {
            return Err(format!("expected {UI_VERSION}, found {}", package["version"]).into());
        }
        let dist = root.join("dist");
        let lock: BTreeMap<&str, &str> = serde_json::from_str(include_str!("../runtime.json"))?;
        let mut scratch = vec![0; 64 * 1024];
        for (name, expected) in lock {
            let actual = if name == "exports" {
                file_digest(
                    serde_json::to_vec(&package["exports"])?.as_slice(),
                    &mut scratch,
                )?
            } else {
                file_digest(open_runtime_file(&dist, name)?, &mut scratch)?
            };
            if actual != expected {
                return Err(format!("Mismatched {name}").into());
            }
        }
        Ok(root)
    };
    options.ui_root = Some(verify().map_err(|e| {
        format!(
            "Invalid NetbaUI runtime at {} ({e}). Restore the matching ui directory or pass --ui-root.",
            path.display()
        )
    })?);
    Ok(())
}
