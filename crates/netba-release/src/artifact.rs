//! Collect an explicit, sorted set of files. Never archive the project root.
mod service;
use crate::{Archive, Result, plan::Task, providers::Payload};
use flate2::{Compression, write::GzEncoder};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
};
use walkdir::WalkDir;
use zip::{ZipWriter, write::SimpleFileOptions};

#[derive(Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    #[serde(default)]
    pub format: Archive,
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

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
    ) || name == ".env"
        || name.starts_with(".env.")
        || name.starts_with(".netba-release-")
        || [".key", ".pem", ".p12", ".pfx"]
            .iter()
            .any(|ext| name.ends_with(ext))
}

pub(crate) fn relative(path: &Path) -> Result<()> {
    validate(path, false)
}
fn validate(path: &Path, dependencies: bool) -> Result<()> {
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

pub(crate) fn checked(root: &Path, path: &Path) -> Result<PathBuf> {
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
struct Files {
    entries: BTreeMap<String, PathBuf>,
    // Cross builds on Windows cannot infer executable bits from metadata.
    binaries: std::collections::BTreeSet<PathBuf>,
}

impl Files {
    fn add(&mut self, source: &Path, dest: &Path) -> Result<()> {
        self.insert(source, dest, false)
    }

    fn insert(&mut self, source: &Path, dest: &Path, dependencies: bool) -> Result<()> {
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

    fn tree(&mut self, dir: &Path, prefix: &Path) -> Result<()> {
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

    fn collect(plan: &Task, workspace: &Path, work: &Path, built: &[PathBuf]) -> Result<Self> {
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
        for path in &plan.include {
            let file = checked(&plan.root, path)?;
            if file.is_dir() {
                files.tree(&file, path)?;
            } else {
                files.add(&file, path)?;
            }
        }
        Ok(files)
    }

    fn tar(&self, file: impl Write) -> Result<()> {
        let writer = GzEncoder::new(BufWriter::new(file), Compression::fast());
        let mut tar = tar::Builder::new(writer);
        for (name, path) in &self.entries {
            let mut input = File::open(path)?;
            if self.binaries.contains(path) {
                let mut header = tar::Header::new_gnu();
                header.set_metadata(&input.metadata()?);
                header.set_mode(0o755);
                tar.append_data(&mut header, name, input)?;
            } else {
                tar.append_file(name, &mut input)?;
            }
        }
        tar.into_inner()?.finish()?.flush()?;
        Ok(())
    }

    fn zip(&self, file: impl Write) -> Result<()> {
        let mut zip = ZipWriter::new_stream(BufWriter::new(file));
        for (name, path) in &self.entries {
            let mut input = File::open(path)?;
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .large_file(input.metadata()?.len() >= u32::MAX as u64);
            #[cfg(unix)]
            let options = {
                use std::os::unix::fs::PermissionsExt;
                options.unix_permissions(input.metadata()?.permissions().mode())
            };
            let options = if self.binaries.contains(path) {
                options.unix_permissions(0o755)
            } else {
                options
            };
            zip.start_file(name, options)?;
            io::copy(&mut input, &mut zip)?;
        }
        zip.finish()?.flush()?;
        Ok(())
    }
}

// Feed the digest as the archive is emitted, including the footer. ZIP
// uses data descriptors so it never has to seek back and patch hashed bytes.
struct Output {
    file: File,
    sha: Sha256,
    size: u64,
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.file.write(bytes)?;
        self.sha.update(&bytes[..n]);
        self.size += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Output {
    fn create(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: File::create_new(path)?,
            sha: Sha256::new(),
            size: 0,
        })
    }
    fn finish(self, file: String, target: &str) -> Artifact {
        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for byte in self.sha.finalize() {
            write!(hex, "{byte:02x}").unwrap();
        }
        Artifact {
            format: Archive::None,
            file,
            size: self.size,
            sha256: hex,
            target: target.into(),
            project: None,
        }
    }
}

pub(crate) fn package(
    plan: &Task,
    workspace: &Path,
    version: &str,
    out: &Path,
    work: &Path,
    built: &[PathBuf],
) -> Result<Vec<Artifact>> {
    let files = Files::collect(plan, workspace, work, built)?;
    fs::create_dir_all(out)?;
    if plan.archive == Archive::None {
        let mut artifacts = vec![];
        for (name, path) in files.entries {
            let dest = out.join(&name);
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut output = Output::create(&dest)?;
            io::copy(&mut File::open(&path)?, &mut output)?;
            fs::set_permissions(&dest, fs::metadata(path)?.permissions())?;
            artifacts.push(output.finish(name, &plan.target));
        }
        return Ok(artifacts);
    }
    let ext = if plan.archive == Archive::Zip {
        "zip"
    } else {
        "tar.gz"
    };
    let name = format!("{}-{}-{}.{ext}", plan.name, version, plan.target);
    let mut file = Output::create(&out.join(&name))?;
    if plan.archive == Archive::Zip {
        files.zip(&mut file)?;
    } else {
        files.tar(&mut file)?;
    }
    let mut item = file.finish(name, &plan.target);
    item.format = plan.archive;
    Ok(vec![item])
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;

    #[test]
    fn both_formats_round_trip_the_same_public_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let web = root.join("web");
        fs::create_dir_all(web.join("assets")).unwrap();
        fs::write(web.join("assets/首页.html"), "sample text").unwrap();
        fs::write(web.join(".env"), "excluded").unwrap();
        let mut files = Files::default();
        files.tree(&web, Path::new("")).unwrap();
        let tar = root.join("test.tar.gz");
        files.tar(File::create(&tar).unwrap()).unwrap();
        let mut archive = tar::Archive::new(GzDecoder::new(File::open(tar).unwrap()));
        let mut entries = archive.entries().unwrap();
        let mut entry = entries.next().unwrap().unwrap();
        assert_eq!(
            entry.path().unwrap().as_ref(),
            Path::new("assets/首页.html")
        );
        let mut data = String::new();
        entry.read_to_string(&mut data).unwrap();
        assert_eq!(data, "sample text");
        assert!(entries.next().is_none());
        let zip = root.join("test.zip");
        files.zip(File::create(&zip).unwrap()).unwrap();
        let mut archive = zip::ZipArchive::new(File::open(zip).unwrap()).unwrap();
        assert_eq!(archive.len(), 1);
        data.clear();
        archive
            .by_name("assets/首页.html")
            .unwrap()
            .read_to_string(&mut data)
            .unwrap();
        assert_eq!(data, "sample text");
    }

    #[cfg(unix)]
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
