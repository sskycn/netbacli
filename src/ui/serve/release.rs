//! Open a complete release without loading source files or UI distribution assets.
use super::{
    snapshot::{Cache, Snapshot},
    ssr::Renderer,
    stamp::Stamp,
};
use netbaui_compiler::{FileRecord, ProjectOptions, SsrManifest, UI_VERSION, valid_base};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Instant,
};

const MANIFEST: &str = "netbaui-manifest.json";

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    out_dir: Option<PathBuf>,
    host: Option<String>,
    port: Option<u16>,
    base: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    entry: String,
    render: Option<String>,
    html: String,
    #[serde(default)]
    links: Vec<String>,
}

#[derive(Deserialize)]
struct Release {
    version: String,
    pages: Vec<Page>,
    files: Vec<FileRecord>,
    #[serde(default)]
    brotli: Vec<FileRecord>,
    #[serde(default)]
    gzip: Vec<FileRecord>,
    ssr: Option<SsrManifest>,
}

pub(super) struct Site {
    pub host: String,
    pub port: u16,
    pub base: String,
    pub files: HashMap<String, Asset>,
    pub renderer: Option<Renderer>,
}

pub(super) struct Asset {
    pub original: Variant,
    pub br: Option<Variant>,
    pub gzip: Option<Variant>,
}

#[derive(Default)]
struct Verified {
    stamp: Option<Stamp>,
    body: Weak<Snapshot>,
}

pub(super) struct Variant {
    path: PathBuf,
    pub etag: String,
    pub bytes: usize,
    verified: Mutex<Verified>,
    #[cfg(test)]
    verifications: std::sync::atomic::AtomicUsize,
    cache: Option<Arc<Cache>>,
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))
}

fn regular(path: &Path) -> bool {
    fs::canonicalize(path).as_deref().ok() == Some(path) && path.is_file()
}

pub(super) fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

impl Variant {
    fn open(&self) -> io::Result<(File, Option<Stamp>)> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some((file, info)) = netbaui_compiler::dev_support::try_open_regular(&self.path) {
            let stamp = Stamp::read(&file, &info);
            return Ok((file, stamp));
        }
        if !regular(&self.path) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Expected a regular file without symlinks",
            ));
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Do not trust Windows file times while a writer still has it open.
            options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
        }
        let input = options.open(&self.path)?;
        let info = input.metadata()?;
        if !info.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let stamp = Stamp::read(&input, &info);
        Ok((input, stamp))
    }

    pub fn response_body(&self, send: bool) -> io::Result<Box<dyn Read + Send>> {
        fn reader(body: Option<Arc<Snapshot>>) -> Box<dyn Read + Send> {
            if let Some(body) = body {
                body.touch();
                return body.reader();
            }
            Box::new(io::empty())
        }

        let mut state = self.verified.lock().unwrap();
        let body = if send { state.body.upgrade() } else { None };
        if let Some(expected) = state.stamp
            && (!send || body.is_some())
        {
            // Keep the immutable snapshot alive during the path check.
            // Hits on the same asset can now verify their handles in parallel.
            drop(state);
            if self.open()?.1 == Some(expected) && expected.reusable() {
                return Ok(reader(body));
            }
            state = self.verified.lock().unwrap();
        }
        // Reopen after waiting for any other verifier. Only one request
        // can hash the source and fill the cache at a time.
        let (input, stamp) = self.open()?;
        let reusable = stamp.filter(Stamp::reusable);
        if send && body.is_none() {
            let cache = self
                .cache
                .as_deref()
                .ok_or_else(|| io::Error::other("No response cache"))?;
            let snapshot = cache.capture(self.bytes, |output| {
                self.verify_from(input, stamp, output, None)
            })?;
            state.body = Arc::downgrade(&snapshot);
            state.stamp = reusable;
            return Ok(snapshot.reader());
        }
        if reusable.is_none() || state.stamp != reusable {
            // The manifest digest binds the snapshot to the exact bytes.
            // A changed or unreliable stamp always requires a fresh digest.
            self.verify_from(input, stamp, &mut io::sink(), None)?;
            state.stamp = reusable;
        }
        Ok(reader(body))
    }

    // Deployments always verify the bytes copied to the archive.
    pub fn copy_verified(
        &self,
        output: &mut dyn Write,
        deadline: Option<Instant>,
    ) -> io::Result<()> {
        self.copy_with_stamp(output, deadline).map(|_| ())
    }

    fn copy_with_stamp(
        &self,
        output: &mut dyn Write,
        deadline: Option<Instant>,
    ) -> io::Result<Option<Stamp>> {
        let (input, stamp) = self.open()?;
        let reusable = stamp.filter(Stamp::reusable);
        self.verify_from(input, stamp, output, deadline)?;
        Ok(reusable)
    }

    fn verify_from(
        &self,
        mut input: File,
        stamp: Option<Stamp>,
        output: &mut dyn Write,
        deadline: Option<Instant>,
    ) -> io::Result<()> {
        #[cfg(test)]
        self.verifications
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut digest = Sha256::new();
        let mut buf = [0; 32768];
        let mut remaining = self.bytes;
        let mismatch = || io::Error::new(io::ErrorKind::InvalidData, "Size or hash mismatch");
        loop {
            if deadline.is_some_and(|end| Instant::now() >= end) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Deployment timed out",
                ));
            }
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            remaining = remaining.checked_sub(n).ok_or_else(mismatch)?;
            digest.update(&buf[..n]);
            output.write_all(&buf[..n])?;
        }
        if remaining != 0
            || self.etag != format!("\"{}\"", hex_digest(&digest.finalize()))
            // An ancestor directory may have been swapped while the open
            // handle continued to point at an unchanged old file.
            || self.open()?.1 != stamp
        {
            return Err(mismatch());
        }
        Ok(())
    }

    fn cache_body(&mut self, bytes: Vec<u8>) {
        if let Some(cache) = &self.cache
            && cache.preload(bytes.len())
        {
            self.verified.get_mut().unwrap().body = Arc::downgrade(&cache.insert(bytes));
        }
    }

    fn verify(
        root: &Path,
        record: &FileRecord,
        page: Option<&mut Vec<u8>>,
        cache: Option<&Arc<Cache>>,
        deadline: Option<Instant>,
    ) -> Result<Self, String> {
        let name = &record.path;
        if name == MANIFEST
            || name.contains(['\\', ':', '\0'])
            || name.split('/').any(|s| matches!(s, "" | "." | ".."))
        {
            return Err(format!("Invalid manifest path {name:?}"));
        }
        let mut file = Self {
            path: root.join(name),
            etag: format!("\"{}\"", record.hash),
            bytes: record.bytes,
            verified: Mutex::default(),
            #[cfg(test)]
            verifications: Default::default(),
            cache: cache.cloned(),
        };
        let mut cached = Vec::new();
        let mut sink = io::sink();
        let output: &mut dyn Write = match page {
            Some(bytes) => bytes,
            None if cache.is_some_and(|c| c.preload(record.bytes)) => {
                cached.reserve_exact(record.bytes);
                &mut cached
            }
            None => &mut sink,
        };
        let verified = file.copy_with_stamp(output, deadline).map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                format!("NB8003 {e} while verifying {name}")
            } else {
                format!("{e} for {name}. Run netba ui build --manifest again.")
            }
        })?;
        file.verified.get_mut().unwrap().stamp = verified;
        file.cache_body(cached);
        Ok(file)
    }
}

impl Settings {
    fn load(options: ProjectOptions) -> Result<(Self, PathBuf), String> {
        let (config, values) = options.read_settings().map_err(|e| e.to_string())?;
        let settings: Settings = serde_json::from_value(Value::Object(values))
            .map_err(|e| format!("Invalid server settings: {e}"))?;
        let out = settings.out_dir.as_deref().unwrap_or(Path::new("dist"));
        if settings.host.as_ref().is_some_and(|s| s.trim().is_empty())
            || settings.port == Some(0)
            || out.as_os_str().is_empty()
        {
            return Err("Invalid host, port or outDir".into());
        }
        let out = config.parent().unwrap_or(Path::new(".")).join(out);
        let root = fs::canonicalize(&out)
            .ok()
            .filter(|p| p.is_dir() && !out.is_symlink())
            .ok_or_else(|| {
                format!(
                    "Missing or invalid output directory {}. Run netba ui build --manifest.",
                    out.display()
                )
            })?;
        Ok((settings, root))
    }
}

impl Release {
    fn load(root: &Path) -> Result<Self, String> {
        let path = root.join(MANIFEST);
        if !regular(&path) {
            return Err(format!(
                "Missing or invalid {MANIFEST}. Run netba ui build --manifest."
            ));
        }
        let release: Release = serde_json::from_slice(&read(&path)?)
            .map_err(|e| format!("Invalid {MANIFEST}: {e}. Run netba ui build --manifest."))?;
        if release.version != UI_VERSION {
            return Err(format!(
                "Expected UI {UI_VERSION}. Run netba ui build --manifest with a matching compiler."
            ));
        }
        if release
            .ssr
            .as_ref()
            .is_some_and(|s| s.version != 2 || s.templates.is_empty() || !valid_base(&s.base))
        {
            return Err("Invalid or outdated SSR metadata. Rebuild .nbhtml templates with --manifest and an explicit base.".into());
        }
        Ok(release)
    }

    fn base(&self, configured: Option<String>, render: bool) -> Result<String, String> {
        if render {
            let index = self.ssr.as_ref()
                .ok_or("Missing or outdated SSR metadata. Use .nbhtml pages and run netba ui build --manifest.")?;
            if configured.is_some_and(|b| b != index.base) {
                return Err("SSR requires a matching explicit build base. Run netba ui build --manifest --base / or use your deployment prefix.".into());
            }
            return Ok(index.base.clone());
        }
        let base = configured
            .filter(|s| !s.is_empty())
            .or_else(|| self.ssr.as_ref().map(|s| s.base.clone()))
            .unwrap_or_else(|| "/".into());
        if !valid_base(&base) {
            return Err("Expected base such as /guide/".into());
        }
        Ok(base)
    }
}

impl Site {
    pub fn load(
        options: ProjectOptions,
        routes: Option<PathBuf>,
        verify_only: bool,
        deadline: Option<Instant>,
    ) -> Result<Self, String> {
        let (settings, root) = Settings::load(options)?;
        let release = Release::load(&root)?;
        let base = release.base(settings.base, routes.is_some())?;
        let mut pages = HashSet::new();
        let mut marked = release.ssr.map(|s| s.templates).unwrap_or_default();
        for page in &release.pages {
            let template = page
                .entry
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("nbhtml"));
            let dynamic = match (template, page.render.as_deref()) {
                (true, Some("ssg" | "csr")) => false,
                (_, None) | (true, Some("ssr")) => template,
                _ => return Err(format!("Invalid render mode for {}", page.html)),
            };
            if dynamic != marked.contains_key(&page.html) {
                return Err(format!(
                    "Missing or unexpected SSR template for {}",
                    page.html
                ));
            }
            if !pages.insert(page.html.as_str()) {
                return Err("Duplicate page in manifest".into());
            }
        }
        let mut templates = HashMap::new();
        let mut files = HashMap::new();
        // Only a running server retains response bodies. One site budget
        // covers identity, Brotli and gzip combined.
        let cache = (!verify_only).then(|| Arc::new(Cache::default()));
        for file in release.files {
            let inspect = pages.remove(file.path.as_str()) && marked.contains_key(&file.path);
            let mut bytes = Vec::new();
            let mut original = Variant::verify(
                &root,
                &file,
                inspect.then_some(&mut bytes),
                cache.as_ref(),
                deadline,
            )?;
            if inspect {
                let template = marked.swap_remove(&file.path).unwrap();
                let plan = template.verify(&file.path, &bytes)?;
                if routes.is_some() {
                    templates.insert(file.path.clone(), plan);
                } else {
                    original.cache_body(bytes);
                }
            }
            if files
                .insert(
                    file.path,
                    Asset {
                        original,
                        br: None,
                        gzip: None,
                    },
                )
                .is_some()
            {
                return Err("Duplicate file in manifest".into());
            }
        }
        for (suffix, variants) in [(".br", release.brotli), (".gz", release.gzip)] {
            for variant in variants {
                let name = &variant.path;
                if files.contains_key(name) {
                    return Err(format!("Encoding collides with original {name}"));
                }
                let original = name
                    .strip_suffix(suffix)
                    .and_then(|s| files.get_mut(s))
                    .ok_or_else(|| format!("Invalid {suffix} variant {name}"))?;
                let slot = if suffix == ".br" {
                    &mut original.br
                } else {
                    &mut original.gzip
                };
                if slot
                    .replace(Variant::verify(
                        &root,
                        &variant,
                        None,
                        cache.as_ref(),
                        deadline,
                    )?)
                    .is_some()
                {
                    return Err(format!("Duplicate variant {name}"));
                }
            }
        }
        if !pages.is_empty() || !marked.is_empty() {
            return Err("Invalid page reference in manifest".into());
        }
        let renderer = if let Some(path) = routes {
            let path = fs::canonicalize(&path)
                .map_err(|e| format!("Cannot open --ssr configuration: {e}"))?;
            if !path.is_file() || path.starts_with(&root) {
                return Err("Keep the --ssr route file outside the published directory".into());
            }
            for name in templates.keys() {
                files.remove(name);
            }
            let renderer = Renderer::new(&read(&path)?, templates, &files)?;
            if verify_only {
                // Links are source-relative entry names. The compiler emits
                // each target's exact public HTML path, including index.html.
                let hidden: HashMap<_, _> = release
                    .pages
                    .iter()
                    .filter(|page| {
                        !files.contains_key(&page.html) && renderer.find(&page.html).is_none()
                    })
                    .map(|page| (&page.entry, &page.html))
                    .collect();
                for page in &release.pages {
                    for link in &page.links {
                        if let Some(target) = hidden.get(link) {
                            return Err(format!(
                                "NB7008 {} links to hidden SSR preview {base}{target}. Add a route for /{target} or link to a public route.",
                                page.entry
                            ));
                        }
                    }
                }
            }
            Some(renderer)
        } else {
            None
        };
        Ok(Self {
            host: settings.host.unwrap_or_else(|| "127.0.0.1".into()),
            port: settings.port.unwrap_or(4177),
            base,
            files,
            renderer,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(unix, windows))]
    #[ignore = "release-mode throughput benchmark"]
    fn hot_static_responses() {
        use std::{sync::atomic::Ordering, thread, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let bytes = [42; 4096];
        let record = FileRecord {
            path: "hot.css".into(),
            bytes: bytes.len(),
            hash: hex_digest(&Sha256::digest(bytes)),
        };
        fs::write(root.join(&record.path), bytes).unwrap();
        thread::sleep(Duration::from_millis(1050));
        let file = Variant::verify(&root, &record, None, Some(&Arc::default()), None).unwrap();
        for readers in [1, 4] {
            let mut samples = [Duration::ZERO; 5];
            for sample in &mut samples {
                let start = Instant::now();
                thread::scope(|scope| {
                    for _ in 0..readers {
                        scope.spawn(|| {
                            let mut buf = [0; 4096];
                            for _ in 0..(10_000 / readers) {
                                file.response_body(true)
                                    .unwrap()
                                    .read_exact(&mut buf)
                                    .unwrap();
                                assert_eq!(buf, bytes);
                                assert_eq!(
                                    file.response_body(false).unwrap().read(&mut buf).unwrap(),
                                    0
                                );
                            }
                        });
                    }
                });
                *sample = start.elapsed();
            }
            samples.sort_unstable();
            eprintln!("10k GET + 10k HEAD, {readers} readers: {:?}", samples[2]);
        }
        assert_eq!(file.verifications.load(Ordering::Relaxed), 1);
    }

    #[test]
    #[cfg(unix)]
    fn hot_responses_reject_links_even_to_the_verified_inode() {
        use std::{os::unix::fs::symlink, thread, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let parent = root.join("assets");
        let path = parent.join("hot.css");
        fs::create_dir(&parent).unwrap();
        fs::write(&path, b"old").unwrap();
        let record = FileRecord {
            path: "assets/hot.css".into(),
            bytes: 3,
            hash: hex_digest(&Sha256::digest(b"old")),
        };
        thread::sleep(Duration::from_millis(1050));
        let file = Variant::verify(&root, &record, None, Some(&Arc::default()), None).unwrap();
        assert!(file.verified.lock().unwrap().stamp.is_some());
        let mut active = file.response_body(true).unwrap();
        for original in [&parent, &path] {
            let moved = original.with_extension("moved");
            fs::rename(original, &moved).unwrap();
            symlink(&moved, original).unwrap();
            for send in [true, false] {
                assert!(file.response_body(send).is_err());
            }
            fs::remove_file(original).unwrap();
            fs::rename(moved, original).unwrap();
        }
        let mtime = path.metadata().unwrap().modified().unwrap();
        fs::write(&path, b"new").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert!(file.response_body(true).is_err());
        assert!(file.response_body(false).is_err());
        let mut bytes = vec![];
        active.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"old");
    }

    #[test]
    fn static_template_preview_shares_the_site_cache() {
        use netbaui_compiler::{BuildRequest, Project};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("ui/dist")).unwrap();
        fs::write(root.join("ui/dist/netbaui.css"), "p{}").unwrap();
        fs::write(
            root.join("ui/package.json"),
            serde_json::json!({"version":UI_VERSION,"exports":{}}).to_string(),
        )
        .unwrap();
        fs::create_dir_all(root.join("src/pages")).unwrap();
        fs::write(root.join("src/pages/index.nbhtml"),
            "<!doctype html><html><head><title>Preview</title></head><body><p>@Model.one</p></body></html>").unwrap();
        fs::write(
            root.join("netbaui.config.json"),
            r#"{"manifest":true,"base":"/"}"#,
        )
        .unwrap();
        let options = ProjectOptions {
            cwd: root.into(),
            ui_root: Some("ui".into()),
            ..Default::default()
        };
        Project::open(options.clone())
            .unwrap()
            .build_once(BuildRequest::Full)
            .unwrap();
        for verify_only in [true, false] {
            let site = Site::load(options.clone(), None, verify_only, None).unwrap();
            assert_eq!(
                site.files["index.html"]
                    .original
                    .verified
                    .lock()
                    .unwrap()
                    .body
                    .upgrade()
                    .is_some(),
                !verify_only
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacement_during_verification_invalidates_the_copy() {
        struct Swap(PathBuf, bool);
        impl Write for Swap {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.1 {
                    let parent = self.0.parent().unwrap();
                    fs::rename(parent, parent.with_extension("previous"))?;
                    fs::create_dir(parent)?;
                    fs::write(&self.0, b"new")?;
                    fs::hard_link(&self.0, parent.join("alias"))?;
                } else {
                    let next = self.0.with_extension("tmp");
                    fs::write(&next, b"new")?;
                    fs::rename(next, &self.0)?;
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap().join("public");
        fs::create_dir(&root).unwrap();
        let path = root.join("site.css");
        let record = FileRecord {
            path: "site.css".into(),
            bytes: 3,
            hash: hex_digest(&Sha256::digest(b"old")),
        };
        for directory in [false, true] {
            fs::write(&path, b"old").unwrap();
            if directory {
                fs::hard_link(&path, root.join("alias")).unwrap();
                let file = File::open(&path).unwrap();
                assert!(
                    !Stamp::read(&file, &file.metadata().unwrap())
                        .unwrap()
                        .reusable()
                );
            }
            let variant =
                Variant::verify(&root, &record, None, Some(&Arc::default()), None).unwrap();
            assert_eq!(
                variant
                    .copy_verified(&mut Swap(path.clone(), directory), None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert!(variant.response_body(false).is_err());
        }
    }

    #[test]
    fn cached_and_uncached_bodies_are_verified_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let path = root.join("site.css");
        for (size, preloaded) in [(1024 * 1024 + 1, true), (17 * 1024 * 1024, false)] {
            let bytes = vec![b'a'; size];
            let record = FileRecord {
                path: "site.css".into(),
                bytes: bytes.len(),
                hash: hex_digest(&Sha256::digest(&bytes)),
            };
            fs::write(&path, &bytes).unwrap();
            let variant =
                Variant::verify(&root, &record, None, Some(&Arc::default()), None).unwrap();
            assert_eq!(
                variant.verified.lock().unwrap().body.upgrade().is_some(),
                preloaded
            );
            variant.response_body(false).unwrap();
            assert_eq!(
                variant.verified.lock().unwrap().body.upgrade().is_some(),
                preloaded
            );
            let mut body = variant.response_body(true).unwrap();
            let mut other = variant.response_body(true).unwrap();
            let mut head = [0; 10];
            other.read_exact(&mut head).unwrap();
            assert_eq!(&head, &bytes[..10]);
            fs::write(&path, vec![b'b'; bytes.len()]).unwrap();
            let mut sent = vec![];
            body.read_to_end(&mut sent).unwrap();
            assert_eq!(sent, bytes);
            sent.clear();
            other.read_to_end(&mut sent).unwrap();
            assert_eq!(sent, bytes[10..]);
            assert!(variant.response_body(true).is_err());
            assert!(variant.response_body(false).is_err());
            assert!(variant.copy_verified(&mut io::sink(), None).is_err());
            fs::remove_file(&path).unwrap();
            assert!(variant.response_body(false).is_err());
        }
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn large_gets_share_one_verified_snapshot() {
        use std::{
            sync::{Barrier, atomic::Ordering},
            thread,
            time::Duration,
        };
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let bytes = vec![42; 9 * 1024 * 1024];
        let record = FileRecord {
            path: "large.bin".into(),
            bytes: bytes.len(),
            hash: hex_digest(&Sha256::digest(&bytes)),
        };
        fs::write(root.join(&record.path), &bytes).unwrap();
        let cache = Arc::new(Cache::default());
        let file = Variant::verify(&root, &record, None, Some(&cache), None).unwrap();
        // The stamp must be outside the filesystem's last clock tick.
        thread::sleep(Duration::from_millis(1050));
        file.verifications.store(0, Ordering::Relaxed);
        let start = Instant::now();
        let barrier = Barrier::new(4);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    barrier.wait();
                    for _ in 0..3 {
                        let mut body = file.response_body(true).unwrap();
                        let mut buf = [0; 32768];
                        for chunk in bytes.chunks(buf.len()) {
                            body.read_exact(&mut buf[..chunk.len()]).unwrap();
                            assert_eq!(&buf[..chunk.len()], chunk);
                        }
                        assert_eq!(body.read(&mut buf).unwrap(), 0);
                    }
                });
            }
        });
        let count = file.verifications.load(Ordering::Relaxed);
        eprintln!(
            "12 x 9 MiB GET, 4 readers: {:?}, {count} source verifications",
            start.elapsed()
        );
        assert_eq!(count, 1);

        // Revisit a hot resource during three full scans of cold entries.
        // Count actual source reads instead of imposing a timing threshold.
        file.verifications.store(0, Ordering::Relaxed);
        let start = Instant::now();
        for _ in 0..24 {
            for i in 0..64 {
                cache.insert(vec![i]);
            }
            let mut first = [0];
            file.response_body(true)
                .unwrap()
                .read_exact(&mut first)
                .unwrap();
            assert_eq!(first, [42]);
        }
        let misses = file.verifications.load(Ordering::Relaxed);
        eprintln!(
            "24 hot GETs among 1536 cold inserts: {:?}, {misses} rechecks",
            start.elapsed()
        );
        assert_eq!(misses, 0);
    }
}
