//! Collect an explicit, sorted set of files. Never archive the project root.
use crate::{Archive, Result};
use flate2::{Compression, write::GzEncoder};
use netba_build::{Files, Task};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::Path,
};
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

trait ArchiveFiles {
    fn tar(&self, file: impl Write) -> Result<()>;
    fn zip(&self, file: impl Write) -> Result<()>;
}
impl ArchiveFiles for Files {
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
    version: &str,
    out: &Path,
    files: Files,
) -> Result<Vec<Artifact>> {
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
    use std::io::Read;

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
}
