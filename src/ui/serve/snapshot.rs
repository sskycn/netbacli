//! Immutable verified bodies. Only this per-site queue and active responses
//! retain snapshots. Eviction never invalidates a reader already in flight.
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Write},
    sync::{Arc, Mutex},
};

const MEMORY: usize = 32 * 1024 * 1024;
const DISK: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;

#[derive(Default)]
struct Pool {
    bytes: usize,
    entries: VecDeque<(usize, Arc<Snapshot>)>,
}

impl Pool {
    fn retain(&mut self, body: &Arc<Snapshot>, bytes: usize, limit: usize) {
        if bytes > limit {
            return;
        }
        while self.bytes + bytes > limit || self.entries.len() >= MAX_ENTRIES {
            self.bytes -= self.entries.pop_front().unwrap().0;
        }
        self.bytes += bytes;
        self.entries.push_back((bytes, body.clone()));
    }
}

#[derive(Default)]
pub(super) struct Cache {
    memory: Mutex<Pool>,
    disk: Mutex<Pool>,
}

impl Cache {
    pub fn preload(&self, bytes: usize) -> bool {
        let pool = self.memory.lock().unwrap();
        bytes > 0
            && bytes <= MEMORY / 4
            && pool.entries.len() < MAX_ENTRIES
            && bytes <= MEMORY - pool.bytes
    }

    pub fn insert(&self, data: Vec<u8>) -> Arc<Snapshot> {
        let bytes = data.capacity();
        let body = Arc::new(Snapshot::Memory(data));
        self.memory.lock().unwrap().retain(&body, bytes, MEMORY);
        body
    }

    pub fn capture(
        &self,
        bytes: usize,
        verify: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Arc<Snapshot>> {
        if bytes <= MEMORY / 2 {
            let mut data = Vec::with_capacity(bytes);
            verify(&mut data)?;
            return Ok(self.insert(data));
        }
        // Keep large responses off the heap. An anonymous file has no
        // pathname to reopen and is deleted with the last reader.
        let mut file = tempfile::tempfile()?;
        verify(&mut file)?;
        #[cfg(not(unix))]
        let file = Mutex::new(file);
        let body = Arc::new(Snapshot::Disk(file));
        self.disk.lock().unwrap().retain(&body, bytes, DISK);
        Ok(body)
    }
}

pub(super) enum Snapshot {
    Memory(Vec<u8>),
    #[cfg(unix)]
    Disk(File),
    #[cfg(not(unix))]
    Disk(Mutex<File>),
}

impl Snapshot {
    pub fn reader(self: Arc<Self>) -> Box<dyn Read + Send> {
        Box::new(Reader {
            body: self,
            offset: 0,
        })
    }
}

struct Reader {
    body: Arc<Snapshot>,
    offset: usize,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = match self.body.as_ref() {
            Snapshot::Memory(bytes) => (&bytes[self.offset..]).read(buf)?,
            #[cfg(unix)]
            Snapshot::Disk(file) => {
                use std::os::unix::fs::FileExt;
                file.read_at(buf, self.offset as u64)?
            }
            #[cfg(not(unix))]
            Snapshot::Disk(file) => {
                use std::io::{Seek, SeekFrom};
                let mut file = file.lock().unwrap();
                file.seek(SeekFrom::Start(self.offset as u64))?;
                file.read(buf)?
            }
        };
        self.offset += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_and_entry_limits_allow_active_readers_to_finish() {
        let mut pool = Pool::default();
        let first = Arc::new(Snapshot::Memory(vec![1, 2, 3]));
        let old = Arc::downgrade(&first);
        pool.retain(&first, 3, 4);
        let mut reader = first.reader();
        let next = Arc::new(Snapshot::Memory(vec![4; 4]));
        pool.retain(&next, 4, 4);
        pool.retain(&next, 5, 4);
        assert_eq!(pool.entries.len(), 1);
        assert_eq!(pool.bytes, 4);
        let mut data = Vec::new();
        reader.read_to_end(&mut data).unwrap();
        assert_eq!(data, [1, 2, 3]);
        drop(reader);
        assert!(old.upgrade().is_none());
        for _ in 0..=MAX_ENTRIES {
            pool.retain(&next, 4, MEMORY);
        }
        assert_eq!(pool.entries.len(), MAX_ENTRIES);
        assert_eq!(pool.bytes, MAX_ENTRIES * 4);
    }

    #[test]
    fn failed_captures_are_never_cached() {
        let cache = Cache::default();
        for size in [1, MEMORY] {
            assert!(
                cache
                    .capture(size, |out| {
                        out.write_all(b"partial")?;
                        Err(io::Error::other("verification failed"))
                    })
                    .is_err()
            );
        }
        assert!(cache.memory.lock().unwrap().entries.is_empty());
        assert!(cache.disk.lock().unwrap().entries.is_empty());
    }
}
