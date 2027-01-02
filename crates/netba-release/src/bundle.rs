//! Consumers share one manifest reader, selector and verified archive format.
//! External transports only handle bounded reads and opaque file copies.
use crate::{Archive, Artifact, Kind, Release, Result, component};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::Path,
};
pub const INDEX_LIMIT: u64 = 4 * 1024 * 1024;
const MAX_SIZE: u64 = 16 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 200_000;

pub fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        write!(hex, "{b:02x}").unwrap();
    }
    hex
}

pub fn copy_hash(mut input: impl Read, mut out: impl Write, limit: u64) -> Result<(String, u64)> {
    use std::fmt::Write;
    let mut sha = Sha256::new();
    let mut size = 0;
    let mut buf = [0u8; 65536];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > limit {
            return Err("Release size limit exceeded".into());
        }
        sha.update(&buf[..n]);
        out.write_all(&buf[..n])?;
    }
    let mut hex = String::with_capacity(64);
    for b in sha.finalize() {
        write!(hex, "{b:02x}").unwrap();
    }
    Ok((hex, size))
}

pub struct Index {
    pub release: Release,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

pub fn regular(root: &Path, file: &str) -> Result<File> {
    let path = crate::artifact::checked(root, Path::new(file))?;
    if !path.is_file() {
        return Err(format!("Expected a regular release file: {file}").into());
    }
    Ok(File::open(path)?)
}

impl Index {
    pub fn open(dir: &Path, pin: Option<&str>) -> Result<Self> {
        let mut bytes = Vec::new();
        regular(dir, "release.json")?
            .take(INDEX_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(bytes, pin)
    }
    pub fn parse(bytes: Vec<u8>, pin: Option<&str>) -> Result<Self> {
        if bytes.len() as u64 > INDEX_LIMIT {
            return Err("Oversized release.json".into());
        }
        let sha256 = digest(&bytes);
        if pin.is_some_and(|expected| expected != sha256) {
            return Err("release.json SHA-256 mismatch".into());
        }
        let release: Release = serde_json::from_slice(&bytes)?;
        if release.schema_version != 1 || release.artifacts.is_empty() {
            return Err("Expected release schema 1 with archives".into());
        }
        component(&release.name)?;
        component(&release.version)?;
        let mut seen = BTreeSet::new();
        for item in &release.artifacts {
            let (name, prefix) = match (&item.project, release.kind) {
                (Some(name), Kind::Workspace) => {
                    component(name)?;
                    (name, format!("{name}/"))
                }
                (None, k) if k != Kind::Workspace => (&release.name, String::new()),
                _ => return Err("Invalid release member".into()),
            };
            component(&item.target)?;
            let base = format!("{prefix}{name}-{}-{}", release.version, item.target);
            let zip = matches!(item.format, Archive::Auto | Archive::Zip)
                && item.file == format!("{base}.zip");
            let tar = matches!(item.format, Archive::Auto | Archive::TarGz)
                && item.file == format!("{base}.tar.gz");
            if !(zip || tar) {
                return Err("Expected Netba archives. Build with --archive tar.gz or zip".into());
            }
            if item.size == 0
                || item.size > MAX_SIZE
                || item.sha256.len() != 64
                || !item
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || !seen.insert((name.to_ascii_lowercase(), item.target.to_ascii_lowercase()))
            {
                return Err(format!("Invalid or duplicate artifact {}", item.file).into());
            }
        }
        Ok(Self {
            release,
            bytes,
            sha256,
        })
    }

    pub fn select(&self, member: Option<&str>, target: Option<&str>) -> Result<&Artifact> {
        if (self.release.kind == Kind::Workspace) != member.is_some() {
            return Err(
                "Specify --only NAME for a workspace and omit it for a single project".into(),
            );
        }
        let mut items = self.release.artifacts.iter().filter(|item| {
            item.project.as_deref() == member && target.is_none_or(|t| item.target == t)
        });
        let item = items.next().ok_or("No matching release artifact")?;
        if items.next().is_some() {
            return Err("Select one artifact with --target".into());
        }
        Ok(item)
    }

    pub fn write(&self, dir: &Path, flat: bool) -> Result<()> {
        let mut sums = File::create_new(dir.join("checksums.sha256"))?;
        for item in &self.release.artifacts {
            writeln!(
                sums,
                "{}  {}",
                item.sha256,
                if flat { item.asset() } else { &item.file }
            )?;
        }
        File::create_new(dir.join("release.json"))?.write_all(&self.bytes)?;
        Ok(())
    }
}

impl Artifact {
    pub fn asset(&self) -> &str {
        self.file.rsplit('/').next().unwrap()
    }
    pub fn copy_verified(&self, input: impl Read, out: impl Write) -> Result<()> {
        let (hash, size) = copy_hash(input, out, self.size)?;
        if hash != self.sha256 || size != self.size {
            return Err(format!("SHA-256 or size mismatch: {}", self.file).into());
        }
        Ok(())
    }

    pub fn verified(&self, input: impl Read) -> Result<VerifiedArchive> {
        let mut archive = tempfile::tempfile()?;
        self.copy_verified(input, &mut archive)?;
        archive.rewind()?;
        Ok(VerifiedArchive {
            archive,
            zip: self.file.ends_with(".zip"),
            windows: self.target.starts_with("windows-"),
        })
    }
}

pub struct VerifiedArchive {
    archive: File,
    zip: bool,
    windows: bool,
}

impl VerifiedArchive {
    /// Extract only into a fresh, private directory. Never delegate path or
    /// permission handling to the archive or follow links from the payload.
    pub fn extract(self, out: &Path) -> Result<Inventory> {
        let archive = self.archive;
        fs::create_dir(out)?;
        let mut remaining = MAX_SIZE;
        let mut files = BTreeMap::new();
        let mut unpack = |name: &str, mode: u32, input: &mut dyn Read| -> Result<()> {
            safe_path(name)?;
            if files.len() >= MAX_FILES {
                return Err("Too many archive entries".into());
            }
            let path = out.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut dest = File::create_new(path)?;
            let (hash, n) = copy_hash(input, &mut dest, remaining)?;
            remaining -= n;
            // Use the destination platform's semantics even when deploying
            // a Linux payload from a Windows workstation.
            let executable = if self.windows {
                name.ends_with(".exe")
            } else {
                mode & 0o111 != 0
            };
            files.insert(name.to_owned(), (hash, executable));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                dest.set_permissions(fs::Permissions::from_mode(if executable {
                    0o755
                } else {
                    0o644
                }))?;
            }
            Ok(())
        };
        if self.zip {
            let mut zip = zip::ZipArchive::new(archive)?;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i)?;
                let mode = entry.unix_mode().unwrap_or(0);
                if !entry.is_file() || !matches!(mode & 0o170000, 0 | 0o100000) {
                    return Err("Expected regular ZIP entries".into());
                }
                let name = entry.name().to_owned();
                unpack(&name, mode, &mut entry)?;
            }
        } else {
            let mut tar = tar::Archive::new(GzDecoder::new(archive));
            for entry in tar.entries()? {
                let mut entry = entry?;
                if !entry.header().entry_type().is_file() {
                    return Err("Expected regular tar entries".into());
                }
                let name = String::from_utf8(entry.path_bytes().into_owned())?;
                unpack(&name, entry.header().mode()?, &mut entry)?;
            }
        }
        if files.is_empty() {
            return Err("Empty release archive".into());
        }
        Ok(Inventory::from_files(files))
    }
}

pub fn safe_path(name: &str) -> Result<()> {
    if name.contains(['\\', ':'])
        || name.chars().any(char::is_control)
        || name
            .split('/')
            .any(|part| matches!(part, "" | "." | "..") || part.ends_with(['.', ' ']))
    {
        return Err(format!("Invalid payload path {name:?}").into());
    }
    Ok(())
}

/// A stable byte inventory for local version checks and Linux activation.
pub struct Inventory {
    pub sums: String,
    pub executables: String,
}
impl Inventory {
    pub fn read(root: &Path) -> Result<Self> {
        if !root.symlink_metadata()?.is_dir() {
            return Err("Invalid app directory".into());
        }
        let mut files = BTreeMap::new();
        for entry in walkdir::WalkDir::new(root).follow_root_links(false) {
            let entry = entry?;
            if entry.file_type().is_dir() {
                continue;
            }
            let info = entry.metadata()?;
            if !entry.file_type().is_file() {
                return Err("Expected a regular installed file".into());
            }
            let path = entry
                .path()
                .strip_prefix(root)?
                .to_str()
                .ok_or("Expected UTF-8")?;
            #[cfg(windows)]
            let path = &path.replace('\\', "/");
            safe_path(path)?;
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::MetadataExt;
                if info.nlink() != 1 {
                    return Err("Unexpected hard link".into());
                }
                info.mode() & 0o111 != 0
            };
            #[cfg(not(unix))]
            let executable = path.ends_with(".exe");
            let (hash, _) = copy_hash(File::open(entry.path())?, io::sink(), info.len())?;
            files.insert(path.to_string(), (hash, executable));
        }
        Ok(Self::from_files(files))
    }

    fn from_files(files: BTreeMap<String, (String, bool)>) -> Self {
        let mut sums = String::new();
        let mut executables = String::new();
        for (path, (hash, executable)) in files {
            sums.push_str(&format!("{hash}  app/{path}\n"));
            if executable {
                executables.push_str(&path);
                executables.push('\n');
            }
        }
        sums.push_str(&format!("{}  execs\n", digest(executables.as_bytes())));
        Self { sums, executables }
    }
    pub fn id(&self) -> String {
        digest(self.sums.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_paths_are_portable_and_relative() {
        for name in [
            "",
            "../escape",
            "x/../../escape",
            "/root",
            "a//b",
            "a/./b",
            "x\\y",
            "C:temp",
            "name.",
            "line\nend",
        ] {
            assert!(safe_path(name).is_err(), "{name}");
        }
        safe_path("node_modules/@group/name/file with spaces.js").unwrap();
    }

    #[test]
    fn rejects_tar_links_even_with_valid_digest() {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        tar.append_link(&mut header, "link", "../outside").unwrap();
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        let item = Artifact {
            file: "example.tar.gz".into(),
            format: Archive::TarGz,
            sha256: digest(&bytes),
            size: bytes.len() as u64,
            target: "web".into(),
            project: None,
        };
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("app");
        assert!(
            item.verified(bytes.as_slice())
                .unwrap()
                .extract(&out)
                .is_err()
        );
        assert!(!out.join("link").is_symlink());
    }
}
