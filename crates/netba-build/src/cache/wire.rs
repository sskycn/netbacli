//! One bounded, streaming object per task. No archive links, device files,
//! owner metadata or extraction into an existing tree. All integers are BE.
use super::{Index, Pending, read};
use crate::{Files, Result, Task, files};
use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"NETBAB01";
pub(crate) const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const MAX_INDEX: usize = 4 * 1024 * 1024;
const MAX_NAME: usize = 4096;

pub(crate) fn field(out: &mut impl Write, bytes: &[u8], limit: usize) -> Result<()> {
    if bytes.is_empty() || bytes.len() > limit {
        return Err("Invalid cache metadata length".into());
    }
    out.write_all(&(bytes.len() as u32).to_be_bytes())?;
    out.write_all(bytes)?;
    Ok(())
}

fn number(input: &mut impl Read) -> Result<u32> {
    let mut buf = [0; 4];
    input.read_exact(&mut buf)?;
    Ok(u32::from_be_bytes(buf))
}

pub(crate) fn bytes(input: &mut impl Read, limit: usize) -> Result<Vec<u8>> {
    let n = number(input)? as usize;
    if n == 0 || n > limit {
        return Err("Invalid cache field size".into());
    }
    let mut data = vec![0; n];
    input.read_exact(&mut data)?;
    Ok(data)
}

impl Pending {
    pub(crate) fn encode(&self, output: impl Write) -> Result<()> {
        let mut out = BufWriter::new(output);
        out.write_all(MAGIC)?;
        let index = fs::read(self.temp.path().join("index.json"))?;
        field(&mut out, &index, MAX_INDEX)?;
        let root = self.temp.path().join("files");
        write_files(
            &mut out,
            self.names.iter().map(|n| (n.as_str(), root.join(n))),
            (MAGIC.len() + 4 + index.len()) as u64,
        )?;
        out.flush()?;
        Ok(())
    }
}

pub(crate) fn decode(
    mut data: File,
    base: &Path,
    key: &str,
    task: &Task,
) -> Result<(Pending, Files, String)> {
    if data.metadata()?.len() > MAX_BYTES {
        return Err("Cache object too large".into());
    }
    data.rewind()?;
    let mut input = BufReader::new(data);
    let mut header = [0; 8];
    input.read_exact(&mut header)?;
    if &header != MAGIC {
        return Err("Unsupported cache object version".into());
    }
    let index = bytes(&mut input, MAX_INDEX)?;
    let _: Index = serde_json::from_slice(&index)?;
    let temp = tempfile::tempdir_in(base)?;
    fs::write(temp.path().join("index.json"), index)?;
    read_files(&mut input, &temp.path().join("files"), true)?;
    if input.read(&mut [0])? != 0 {
        return Err("Trailing data in cache object".into());
    }
    let (files, digest) = read(temp.path(), task, key)?;
    let pending = Pending {
        temp,
        dest: base.join(key),
        names: files.entries.keys().cloned().collect(),
        upload: false,
    };
    Ok((pending, files, digest))
}

pub(crate) fn write_files<'a>(
    out: &mut impl Write,
    files: impl ExactSizeIterator<Item = (&'a str, PathBuf)>,
    header: u64,
) -> Result<()> {
    if files.len() > MAX_FILES {
        return Err("Too many files for remote cache".into());
    }
    out.write_all(&(files.len() as u32).to_be_bytes())?;
    let mut total = header + 4;
    for (name, path) in files {
        field(out, name.as_bytes(), MAX_NAME)?;
        if !path.symlink_metadata()?.is_file() {
            return Err("Expected regular file for transfer".into());
        }
        let mut source = File::open(path)?;
        let m = source.metadata()?;
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            m.permissions().mode() & 0o777
        };
        #[cfg(not(unix))]
        let mode = 0o644u32;
        out.write_all(&mode.to_be_bytes())?;
        out.write_all(&m.len().to_be_bytes())?;
        total = total.saturating_add(m.len() + name.len() as u64 + 16);
        if total > MAX_BYTES || io::copy(&mut source, out)? != m.len() {
            return Err("Oversized or unstable cache entry".into());
        }
    }

    Ok(())
}

pub(crate) fn read_files(input: &mut impl Read, dir: &Path, dependencies: bool) -> Result<()> {
    let n = number(input)? as usize;
    if n == 0 || n > MAX_FILES {
        return Err("Invalid file count".into());
    }
    for _ in 0..n {
        let name = String::from_utf8(bytes(input, MAX_NAME)?)?;
        validate_name(&name, dependencies)?;
        let mode = number(input)?;
        if mode > 0o777 {
            return Err("Invalid cache file mode".into());
        }
        let mut length = [0; 8];
        input.read_exact(&mut length)?;
        let size = u64::from_be_bytes(length);
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut dest = File::create_new(path)?;
        if size > MAX_BYTES || io::copy(&mut input.by_ref().take(size), &mut dest)? != size {
            return Err("Invalid remote artifact size".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            dest.set_permissions(fs::Permissions::from_mode(mode))?;
        }
    }

    Ok(())
}

pub(crate) fn validate_name(name: &str, dependencies: bool) -> Result<()> {
    if name.is_empty() || name.len() > MAX_NAME {
        return Err("Invalid remote path length".into());
    }
    if name.contains(['\\', '\0'])
        || name
            .split('/')
            .any(|s| matches!(s, "" | "." | "..") || s.ends_with(['.', ' ']))
    {
        return Err("Invalid remote artifact path".into());
    }
    files::validate(Path::new(name), dependencies)?;
    Ok(())
}
