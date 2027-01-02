//! Ship only verified public assets. The manifest can contain private SSR
//! plans, so never copy the entire release directory.
use super::release::{Site, Variant, hex_digest};

use crate::deploy::{Options, Payload, Plan, pack, print_cluster, remaining};
use netbaui_compiler::ProjectOptions;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    time::Instant,
};

pub fn upload(
    options: ProjectOptions,
    targets: &[&str],
    check: bool,
    json: bool,
    deployment: &Options,
) -> Result<std::process::ExitCode, String> {
    let deadline = deployment.deadline();
    let plan = Plan::new(targets.iter().copied(), deployment)?;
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
    let dir = if check {
        None
    } else {
        Some(
            stage(&files, &sums, deadline)
                .map_err(|e| format!("NB8003 Cannot prepare static tar archive: {e}"))?,
        )
    };
    let archive = dir.as_ref().map(|d| d.path().join("transfer.tar"));
    let mut result = plan.run(&id, archive.as_deref().map(Payload::Static), deadline)?;
    result["files"] = json!(files.keys().collect::<Vec<_>>());
    if plan.cluster() {
        return Ok(print_cluster(&result, json));
    }
    let target = targets[0];
    if json {
        outln!("{result}");
    } else {
        outln!(
            "{} static release {id} ({} files) for {target}",
            if check { "Verified" } else { "Activated" },
            files.len()
        );
        if let Some(old) = result["previous"].as_str()
            && !old.is_empty()
        {
            outln!("Previous release {old}");
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn stage(
    files: &BTreeMap<String, &Variant>,
    sums: &str,
    deadline: Instant,
) -> io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    for (name, variant) in files {
        let path = dir.path().join("public").join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut dest = File::create_new(path)?;
        variant.copy_verified(&mut dest, Some(deadline))?;
    }
    fs::write(dir.path().join("sums"), sums)?;
    pack(dir.path(), &["sums", "public"], deadline)?;
    Ok(dir)
}
