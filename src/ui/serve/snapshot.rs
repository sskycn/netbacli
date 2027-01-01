//! Immutable verified bodies. Only this per-site queue and active responses
//! retain snapshots. Eviction never invalidates a reader already in flight.
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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
        // CLOCK: a hit earns a second chance. Bound the scan to one
        // extra pass even if concurrent readers keep marking every slot.
        let mut chances = self.entries.len();
        while self.bytes + bytes > limit || self.entries.len() >= MAX_ENTRIES {
            let entry = self.entries.pop_front().unwrap();
            if chances > 0 && entry.1.referenced.swap(false, Ordering::Relaxed) {
                chances -= 1;
                self.entries.push_back(entry);
            } else {
                self.bytes -= entry.0;
            }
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
        let body = Snapshot::new(Body::Memory(data));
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
        let body = Snapshot::new(Body::Disk(file));
        self.disk.lock().unwrap().retain(&body, bytes, DISK);
        Ok(body)
    }
}

pub(super) struct Snapshot {
    referenced: AtomicBool,
    body: Body,
}

enum Body {
    Memory(Vec<u8>),
    #[cfg(unix)]
    Disk(File),
    #[cfg(not(unix))]
    Disk(Mutex<File>),
}

impl Snapshot {
    fn new(body: Body) -> Arc<Self> {
        Arc::new(Self {
            referenced: AtomicBool::new(false),
            body,
        })
    }

    // This bit is only a hint for eviction. The Arc owns the verified bytes.
    pub fn touch(&self) {
        if !self.referenced.load(Ordering::Relaxed) {
            self.referenced.store(true, Ordering::Relaxed);
        }
    }

    pub fn reader(self: Arc<Self>) -> Box<dyn Read + Send> {
        Box::new(Reader {
            snapshot: self,
            offset: 0,
        })
    }
}

struct Reader {
    snapshot: Arc<Snapshot>,
    offset: usize,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = match &self.snapshot.body {
            Body::Memory(bytes) => (&bytes[self.offset..]).read(buf)?,
            #[cfg(unix)]
            Body::Disk(file) => {
                use std::os::unix::fs::FileExt;
                file.read_at(buf, self.offset as u64)?
            }
            #[cfg(not(unix))]
            Body::Disk(file) => {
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
        let first = Snapshot::new(Body::Memory(vec![1, 2, 3]));
        let old = Arc::downgrade(&first);
        pool.retain(&first, 3, 4);
        let mut reader = first.reader();
        let next = Snapshot::new(Body::Memory(vec![4; 4]));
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
    fn clock_spares_hot_bodies_without_exceeding_the_byte_limit() {
        let mut pool = Pool::default();
        let hot = Snapshot::new(Body::Memory(vec![1; 3]));
        pool.retain(&hot, 3, 6);
        let cold = Snapshot::new(Body::Memory(vec![2; 3]));
        pool.retain(&cold, 3, 6);
        hot.touch();
        pool.retain(&Snapshot::new(Body::Memory(vec![3; 2])), 2, 6);
        assert_eq!(Arc::strong_count(&hot), 2);
        assert_eq!(Arc::strong_count(&cold), 1);
        assert_eq!(pool.bytes, 5);
        for (_, body) in &pool.entries {
            body.touch();
        }
        pool.retain(&Snapshot::new(Body::Memory(vec![4; 6])), 6, 6);
        assert_eq!(pool.bytes, 6);
        assert_eq!(pool.entries.len(), 1);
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
