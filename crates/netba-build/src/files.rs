//! Collect regular files and runnable Node dependency trees without archiving.
mod service;
use crate::{Result, Task, providers::Payload};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};
use walkdir::WalkDir;

fn excluded(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".ssh"
            | ".aws"
            | ".npmrc"
            | ".netrc"
            | "credentials"
            | "credentials.json"
            | "id_rsa"
            | "id_ed25519"
            | "node_modules"
            | ".netba-release.lock"
            | ".netba-cache"
    ) || name == ".env"
        || name.starts_with(".env.")
        || name.starts_with(".netba-release-")
        || name.starts_with(".netba-build-")
        || [".key", ".pem", ".p12", ".pfx"]
            .iter()
            .any(|ext| name.ends_with(ext))
}

pub(crate) fn relative(path: &Path) -> Result<()> {
    validate(path, false)
}
pub(crate) fn validate(path: &Path, dependencies: bool) -> Result<()> {
    if path.file_name().is_none()
        || path.components().any(|c| match c {
            Component::Normal(s) => s.to_str().is_none_or(|s| {
                (excluded(s) && !(dependencies && s == "node_modules"))
                    || s.contains(['\\', ':', '\r', '\n'])
            }),
            Component::CurDir => false,
            _ => true,
        })
    {
        return Err(format!("Expected a safe relative path: {}", path.display()).into());
    }
    Ok(())
}

pub fn checked(root: &Path, path: &Path) -> Result<PathBuf> {
    relative(path)?;
    let mut full = root.to_owned();
    for part in path.components() {
        full.push(part);
        if full.symlink_metadata()?.is_symlink() {
            return Err(format!("Refusing symlink: {}", full.display()).into());
        }
    }
    Ok(full)
}

#[derive(Default)]
pub struct Files {
    pub entries: BTreeMap<String, PathBuf>,
    // Cross builds on Windows cannot infer executable bits from metadata.
    pub binaries: std::collections::BTreeSet<PathBuf>,
}

impl Files {
    fn add(&mut self, source: &Path, dest: &Path) -> Result<()> {
        self.insert(source, dest, false)
    }

    pub(crate) fn insert(&mut self, source: &Path, dest: &Path, dependencies: bool) -> Result<()> {
        validate(dest, dependencies)?;
        if !source.symlink_metadata()?.is_file() {
            return Err(format!("Expected regular file: {}", source.display()).into());
        }
        let file = dest
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => s.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        if matches!(file.as_str(), "release.json" | "checksums.sha256")
            || self
                .entries
                .insert(file.clone(), source.to_owned())
                .is_some()
        {
            return Err(format!("Duplicate or reserved artifact: {file}").into());
        }
        Ok(())
    }

    pub fn tree(&mut self, dir: &Path, prefix: &Path) -> Result<()> {
        self.walk(dir, prefix, false)
    }

    fn walk(&mut self, dir: &Path, prefix: &Path, dependencies: bool) -> Result<()> {
        for entry in WalkDir::new(dir)
            .min_depth(1)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|e| !excluded(&e.file_name().to_string_lossy()))
        {
            let entry = entry?;
            if !entry.file_type().is_dir() {
                self.insert(
                    entry.path(),
                    &prefix.join(entry.path().strip_prefix(dir)?),
                    dependencies,
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn collect(
        plan: &Task,
        workspace: &Path,
        work: &Path,
        built: &[PathBuf],
    ) -> Result<Self> {
        let mut files = Self::default();
        if let Payload::Server {
            entry, directory, ..
        } = &plan.build.payload
        {
            service::collect(
                &mut files,
                workspace,
                &plan.root,
                work,
                entry,
                directory.as_deref(),
            )?;
        } else if matches!(plan.build.payload, Payload::Ui) {
            files.tree(&work.join("site"), Path::new(""))?;
        } else if let Payload::Static { directory } = &plan.build.payload {
            let dir = checked(&plan.root, directory)?;
            if !dir.is_dir() {
                return Err("Expected a build output directory".into());
            }
            files.tree(&dir, Path::new(""))?;
        } else {
            for binary in built {
                let mut header = [0; 8];
                File::open(binary)?.read_exact(&mut header)?;
                if &header == b"!<arch>\n" {
                    return Err("Expected an executable. Check go.main".into());
                }
                files.binaries.insert(binary.clone());
                files.add(
                    binary,
                    Path::new(binary.file_name().ok_or("Invalid binary")?),
                )?;
            }
        }
        if files.entries.is_empty() {
            return Err("Build produced no public files".into());
        }
        Ok(files)
    }

    pub(crate) fn dependencies(workspace: &Path, root: &Path) -> Result<Self> {
        let mut files = Files::default();
        let package =
            serde_json::from_slice(&std::fs::read(checked(root, Path::new("package.json"))?)?)?;
        service::graph(&mut files, workspace, root, package)?;
        Ok(files)
    }

    pub(crate) fn includes(&mut self, plan: &Task) -> Result<()> {
        for path in &plan.include {
            let file = checked(&plan.root, path)?;
            if file.is_dir() {
                self.tree(&file, path)?;
            } else {
                self.add(&file, path)?;
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn links_are_rejected_at_the_root_and_in_subdirectories() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("web")).unwrap();
        symlink(root, root.join("web/alias")).unwrap();
        assert!(checked(root, Path::new("web/alias/web")).is_err());
        assert!(
            Files::default()
                .tree(&root.join("web"), Path::new(""))
                .is_err()
        );
    }
}
