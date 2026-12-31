//! Export the pinned SDK's runtime during packaging. Never read a checkout at runtime.
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env::args_os().nth(1).ok_or("Expected a new UI directory")?);
    let assets = netbaui_compiler::runtime_assets()?;
    fs::create_dir(&root)?;
    for (name, bytes) in assets {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, bytes)?;
    }
    Ok(())
}
