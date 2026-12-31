//! The interactive host is linked only in full kits. Shared commands work
//! with either feature set and never need an editor process.
use netba_tools::ProjectOptions;
use std::path::Path;

pub fn projects(path: &Path, options: ProjectOptions) -> Result<(), String> {
    #[cfg(feature = "studio")]
    return netba_tools::core::projects(path, options);
    #[cfg(not(feature = "studio"))]
    {
        let _ = (path, options);
        Err("NB5002 Project management requires the full Netba CLI".into())
    }
}

pub fn dev(options: ProjectOptions, reload: bool) -> Result<(), String> {
    #[cfg(feature = "studio")]
    return netba_tools::core::run(options, true, reload, true);
    #[cfg(not(feature = "studio"))]
    {
        let _ = (options, reload);
        Err("NB5002 Install the full CLI or use netba ui dev for preview only".into())
    }
}
