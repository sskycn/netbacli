//! Validate the packaged runtime before opening a workspace.

use netbaui_compiler::{ProjectOptions, UI_VERSION};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env, fs, path::Path};

/// Check the exact SDK runtime before any command can change a project.
/// An explicit UI root may be a full NetbaUI package with additional files.
pub(crate) fn check_ui(options: &mut ProjectOptions) -> Result<(), String> {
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
        let lock: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../runtime.json"))?;
        for (name, expected) in lock {
            let data = if name == "exports" {
                serde_json::to_vec(&package["exports"])?
            } else {
                let file = root.join("dist").join(Path::new(&name));
                if file.canonicalize()? != file || !file.is_file() {
                    return Err(format!("Invalid UI file {name}").into());
                }
                fs::read(file)?
            };
            let actual: String = Sha256::digest(data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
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
