//! Two bounded JSON Lines segments per run, with sequence numbers so readers
//! can resume across rotation without duplicating records.
use super::store::now;
use netba_build::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 2 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
pub struct Record {
    pub run: String,
    pub seq: u64,
    pub time: u64,
    pub service: String,
    pub stream: String,
    pub message: String,
}

pub struct Logs {
    dir: PathBuf,
    run: String,
    file: File,
    size: u64,
    seq: u64,
}
impl Logs {
    pub fn open(dir: &Path, run: &str) -> Result<Self> {
        let file = tempfile::NamedTempFile::new_in(dir)?.persist(dir.join("log"))?;
        Ok(Self {
            dir: dir.into(),
            run: run.into(),
            file,
            size: 0,
            seq: 0,
        })
    }
    pub fn append(&mut self, service: &str, stream: &str, message: &str) -> Result<()> {
        self.seq += 1;
        let mut line = serde_json::to_vec(&Record {
            run: self.run.clone(),
            seq: self.seq,
            time: now(),
            service: service.into(),
            stream: stream.into(),
            message: message[..message.floor_char_boundary(16384.min(message.len()))].into(),
        })?;
        line.push(b'\n');
        if self.size + line.len() as u64 > LIMIT {
            std::fs::rename(self.dir.join("log"), self.dir.join("log.1"))?;
            self.file =
                tempfile::NamedTempFile::new_in(&self.dir)?.persist(self.dir.join("log"))?;
            self.size = 0;
        }
        self.file.write_all(&line)?;
        self.size += line.len() as u64;
        Ok(())
    }
}

#[derive(Default)]
pub struct Cursor {
    seq: u64,
    offset: u64,
    first: u64,
}

impl Cursor {
    pub fn read(
        &mut self,
        dir: &Path,
        run: &str,
        service: Option<&str>,
        tail: Option<usize>,
    ) -> Result<VecDeque<Record>> {
        let mut records = VecDeque::new();
        // Reopen the current path on each follow tick. Its first sequence
        // identifies rotation even if the new file has already grown larger.
        let current = dir.join("log");
        let Some(mut reader) = open(&current)? else {
            return Ok(records);
        };
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line)?;
        if !line.ends_with(b"\n") {
            return Ok(records);
        }
        let head: Record = serde_json::from_slice(&line)?;
        if head.run != run {
            return Ok(records);
        }
        if head.seq != self.first {
            if head.seq > self.seq + 1
                && let Some(mut previous) = open(&dir.join("log.1"))?
            {
                self.collect(&mut previous, run, service, tail, &mut records)?;
            }
            self.first = head.seq;
            self.offset = 0;
        }
        reader.seek(SeekFrom::Start(self.offset))?;
        self.collect(&mut reader, run, service, tail, &mut records)?;
        Ok(records)
    }
    fn collect(
        &mut self,
        reader: &mut BufReader<File>,
        run: &str,
        service: Option<&str>,
        tail: Option<usize>,
        records: &mut VecDeque<Record>,
    ) -> Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            if n == 0 || !line.ends_with(b"\n") {
                break;
            }
            self.offset += n as u64;
            let record: Record = serde_json::from_slice(&line)?;
            if record.run != run || record.seq <= self.seq {
                continue;
            }
            self.seq = record.seq;
            if service.is_none_or(|name| name == record.service) {
                records.push_back(record);
                if tail.is_some_and(|n| records.len() > n) {
                    records.pop_front();
                }
            }
        }
        Ok(())
    }
}
fn open(path: &Path) -> Result<Option<BufReader<File>>> {
    match path.symlink_metadata() {
        Ok(info) if info.is_file() => Ok(Some(BufReader::new(File::open(path)?))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err("Invalid development log".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_follows_rotation_and_never_replays_previous_run() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut cursor = Cursor::default();
        let mut log = Logs::open(dir, "first").unwrap();
        let line = "x".repeat(16384);
        for _ in 0..110 {
            log.append("web", "stdout", &line).unwrap();
        }
        let tail = cursor.read(dir, "first", None, Some(3)).unwrap();
        assert_eq!(tail.front().unwrap().seq, 108);
        for _ in 0..24 {
            log.append("api", "stderr", &line).unwrap();
        }
        let next = cursor.read(dir, "first", Some("api"), None).unwrap();
        assert_eq!(next.len(), 24);
        assert_eq!(next.front().unwrap().seq, 111);
        assert_eq!(next.back().unwrap().seq, 134);
        assert!(cursor.read(dir, "first", None, None).unwrap().is_empty());
        for file in ["log", "log.1"] {
            assert!(dir.join(file).metadata().unwrap().len() <= LIMIT);
        }
        drop(log);
        let mut second = Logs::open(dir, "second").unwrap();
        second.append("api", "stdout", "hello").unwrap();
        assert!(cursor.read(dir, "first", None, None).unwrap().is_empty());
        let rows = Cursor::default().read(dir, "second", None, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message, "hello");
    }
}
