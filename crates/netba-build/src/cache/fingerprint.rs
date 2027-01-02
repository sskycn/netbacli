//! Share each source scan across the targets of a project.
//! Length-prefixed fields distinguish file boundaries and absent environment values.
use crate::{Files, Kind, Plan, Result, Task, checked, host, providers::Payload};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

// Recognize previously installed products in custom output directories.
// Never open a marker through a link or treat an arbitrary build.json as ours.
fn generated(dir: &Path) -> bool {
    fn read<T: serde::de::DeserializeOwned>(path: PathBuf) -> Option<T> {
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        serde_json::from_reader(std::io::BufReader::new(fs::File::open(path).ok()?)).ok()
    }
    #[derive(serde::Deserialize)]
    struct BuildMarker {
        generator: String,
        output: PathBuf,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ReleaseMarker {
        schema_version: u32,
        artifacts: Vec<Artifact>,
    }
    #[derive(serde::Deserialize)]
    struct Artifact {
        sha256: String,
    }
    read::<BuildMarker>(dir.join("build.json"))
        .is_some_and(|m| m.generator == "netba-build" && m.output == dir)
        || read::<ReleaseMarker>(dir.join("release.json")).is_some_and(|m| {
            m.schema_version == 1
                && !m.artifacts.is_empty()
                && m.artifacts.iter().all(|a| a.sha256.len() == 64)
        })
}

#[derive(Default)]
struct Hash(Sha256);

impl Hash {
    fn field(&mut self, data: impl AsRef<[u8]>) {
        let bytes = data.as_ref();
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    fn file(&mut self, name: &str, path: &Path) -> Result<()> {
        self.stream(name, path, None)
    }

    fn stream(&mut self, name: &str, path: &Path, mut out: Option<fs::File>) -> Result<()> {
        self.field(name);
        let mut file = fs::File::open(path)?;
        let metadata = file.metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            self.field(metadata.permissions().mode().to_le_bytes());
        }
        self.field(metadata.len().to_le_bytes());
        let mut buf = [0; 65536];
        let mut size = 0;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if let Some(out) = &mut out {
                out.write_all(&buf[..n])?;
            }
            self.0.update(&buf[..n]);
            size += n as u64;
        }
        if let Some(out) = out {
            out.set_permissions(metadata.permissions())?;
        }
        if size != metadata.len() || file.metadata()?.modified()? != metadata.modified()? {
            return Err(format!("Input changed while hashing {}", path.display()).into());
        }
        Ok(())
    }

    fn tree(&mut self, root: &Path, path: &Path, ignore: &[PathBuf]) -> Result<()> {
        let entries = WalkDir::new(path)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                !matches!(
                    name.as_ref(),
                    ".git" | ".netba-cache" | ".netba-release.lock" | "node_modules"
                ) && !name.starts_with(".netba-release-")
                    && !name.starts_with(".netba-build-")
                    && !ignore.iter().any(|p| p == e.path())
                    && (ignore.is_empty() || !e.file_type().is_dir() || !generated(e.path()))
            });
        for e in entries {
            let e = e?;
            if e.file_type().is_dir() {
                continue;
            }
            if !e.file_type().is_file() {
                return Err(format!(
                    "Unsupported cache input {}. Use --no-cache for links or special files",
                    e.path().display()
                )
                .into());
            }
            let name = e
                .path()
                .strip_prefix(root)?
                .to_str()
                .ok_or("Expected UTF-8 cache input")?;
            self.file(name, e.path())?;
        }
        Ok(())
    }

    fn finish(self) -> String {
        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for byte in self.0.finalize() {
            write!(hex, "{byte:02x}").unwrap();
        }
        hex
    }
}

pub(super) fn digest(files: &Files, key: &str, copy: Option<&Path>) -> Result<String> {
    let mut hash = Hash::default();
    hash.field(key);
    for (name, path) in &files.entries {
        hash.field([u8::from(files.binaries.contains(path))]);
        let out = if let Some(dir) = copy {
            let dest = dir.join(name);
            fs::create_dir_all(dest.parent().unwrap())?;
            Some(fs::File::create_new(dest)?)
        } else {
            None
        };
        hash.stream(name, path, out)?;
    }
    Ok(hash.finish())
}

pub(crate) type Upstream = BTreeMap<String, Vec<String>>;

pub(crate) fn sources(plan: &Plan, task: &Task, parents: &Upstream) -> Result<String> {
    let mut hash = Hash::default();
    let root = plan.root();
    hash.field(env!("CARGO_PKG_VERSION"));
    hash.field(host());
    hash.field(serde_json::to_vec(&(
        &task.name,
        task.kind,
        plan.profile,
        &task.root,
    ))?);
    for name in &task.depends_on {
        hash.field(name);
        for key in &parents[name] {
            hash.field(key)
        }
    }
    let vars = [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTC",
        "RUSTUP_TOOLCHAIN",
        "GOFLAGS",
        "GOEXPERIMENT",
        "GOTOOLCHAIN",
        "GOAMD64",
        "GOARM64",
        "CGO_ENABLED",
        "CC",
        "CXX",
        "CGO_CFLAGS",
        "CGO_LDFLAGS",
        "NODE_ENV",
        "NODE_OPTIONS",
        "SOURCE_DATE_EPOCH",
    ];
    for name in vars
        .into_iter()
        .chain(task.cache_env.iter().map(String::as_str))
    {
        hash.field(name);
        match env::var_os(name) {
            Some(v) => {
                hash.field([1]);
                hash.field(v.as_encoded_bytes());
            }
            None => hash.field([0]),
        }
    }
    let mut ignore = vec![plan.output.clone(), root.join("releases")];
    match &task.build.payload {
        Payload::Cargo { .. } => {
            ignore.push(task.root.join("Cargo.lock"));
            ignore.push(task.root.join("target"));
            if let Some(path) = env::var_os("CARGO_TARGET_DIR") {
                ignore.push(task.root.join(path))
            }
        }
        Payload::Go => ignore.push(task.root.join("go.sum")),
        Payload::Static { directory }
        | Payload::Server {
            directory: Some(directory),
            build: true,
            ..
        } => ignore.push(task.root.join(directory)),
        _ => {}
    }
    hash.tree(root, &task.root, &ignore)?;
    if task.root != root {
        let shared: &[&str] = match task.kind {
            Kind::Rust => &[
                "Cargo.toml",
                "rust-toolchain",
                "rust-toolchain.toml",
                ".cargo/config.toml",
            ],
            Kind::Go => &["go.work", "go.work.sum", "go.mod"],
            Kind::Js | Kind::Ts => &[
                "package.json",
                "pnpm-workspace.yaml",
                "pnpm-lock.yaml",
                "package-lock.json",
                "yarn.lock",
                "bun.lock",
                "bun.lockb",
            ],
            _ => &[],
        };
        for name in shared {
            let path = Path::new(name);
            if root.join(path).try_exists()? {
                hash.file(name, &checked(root, path)?)?
            }
        }
    }
    for input in &task.inputs {
        let path = checked(root, input)?;
        hash.tree(root, &path, &[])?;
    }
    if matches!(task.build.payload, Payload::Server { .. }) {
        hash.field(digest(
            &Files::dependencies(root, &task.root)?,
            "node",
            None,
        )?);
    }
    Ok(hash.finish())
}

pub(crate) fn key(plan: &Plan, task: &Task, sources: &str) -> Result<String> {
    let mut hash = Hash::default();
    hash.field(sources);
    hash.field(&task.target);
    // Cargo and Go may create their lock/checksum files on the first build.
    // Bind those files at lookup and again before recording new outputs.
    if matches!(task.kind, Kind::Rust | Kind::Go) {
        let name = if task.kind == Kind::Rust {
            "Cargo.lock"
        } else {
            "go.sum"
        };
        for base in std::iter::once(task.root.as_path())
            .chain((task.root != plan.root()).then_some(plan.root()))
        {
            if base.join(name).try_exists()? {
                let path = checked(base, Path::new(name))?;
                hash.file(path.to_str().ok_or("Non-UTF8 lockfile path")?, &path)?;
            }
        }
    }
    hash.field(serde_json::to_vec(&task.build.payload)?);
    if task.build.has_build() {
        let mut step = task.build.steps.last().unwrap().clone();
        // Scheduling knobs and preparation steps do not affect the product.
        for k in ["GOMAXPROCS", "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR"] {
            step.env.remove(k);
        }
        if task.kind == Kind::Rust {
            step.args.retain(|v| v != "--locked");
            let triple = crate::target::rust_triple(&task.target)?;
            let key = crate::target::linker_key(triple);
            if !step.env.contains_key(&key)
                && let Some(value) = env::var_os(&key)
            {
                hash.field(value.as_encoded_bytes());
            }
        }
        hash.field(serde_json::to_vec(&step)?);
    }
    Ok(hash.finish())
}
