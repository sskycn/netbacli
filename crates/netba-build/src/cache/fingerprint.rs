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
struct Hash {
    digest: Sha256,
    buffer: Vec<u8>,
}

impl Hash {
    fn field(&mut self, data: impl AsRef<[u8]>) {
        let bytes = data.as_ref();
        self.digest.update((bytes.len() as u64).to_le_bytes());
        self.digest.update(bytes);
    }

    fn file(&mut self, name: &str, path: &Path) -> Result<()> {
        self.stream(name, path, None, true)
    }

    fn stream(
        &mut self,
        name: &str,
        path: &Path,
        mut out: Option<fs::File>,
        input: bool,
    ) -> Result<()> {
        self.field(name);
        let mut file = fs::File::open(path)?;
        let metadata = file.metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Git preserves the executable flag, not the checkout umask.
            // Snapshot verification still binds every permission bit.
            let mode = metadata.permissions().mode();
            self.field(
                if input {
                    u32::from(mode & 0o111 != 0)
                } else {
                    mode
                }
                .to_le_bytes(),
            );
        }
        #[cfg(not(unix))]
        let _ = input;
        self.field(metadata.len().to_le_bytes());
        // Reuse one scratch buffer across every file in this scan.
        self.buffer.resize(65536, 0);
        let buf = &mut self.buffer;
        let mut size = 0;
        loop {
            let n = file.read(buf)?;
            if n == 0 {
                break;
            }
            if let Some(out) = &mut out {
                out.write_all(&buf[..n])?;
            }
            self.digest.update(&buf[..n]);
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

    fn tree(
        root: &Path,
        path: &Path,
        ignore: &[PathBuf],
        visit: &mut impl FnMut(&str, &Path) -> Result<()>,
    ) -> Result<()> {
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
            visit(&name.replace(std::path::MAIN_SEPARATOR, "/"), e.path())?;
        }
        Ok(())
    }

    fn finish(self) -> String {
        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for byte in self.digest.finalize() {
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
        hash.stream(name, path, out, false)?;
    }
    Ok(hash.finish())
}

pub(crate) type Upstream = BTreeMap<String, Vec<super::Dependency>>;

pub(crate) fn sources(plan: &Plan, task: &Task, parents: &Upstream) -> Result<String> {
    let mut hash = Hash::default();
    let root = plan.root();
    hash.field(env!("CARGO_PKG_VERSION"));
    hash.field("netba-portable-v1");
    if task.kind == Kind::Netbaui && !plan.ui_fingerprint.is_empty() {
        hash.field(plan.ui_fingerprint);
    }
    hash.field([u8::from(cfg!(unix))]);
    hash.field(plan.distribution.namespace.as_deref().unwrap_or("default"));
    hash.field(serde_json::to_vec(&(
        &task.name,
        task.kind,
        plan.profile,
        task.root
            .strip_prefix(root)?
            .to_str()
            .ok_or("Non-UTF8 member")?
            .replace(std::path::MAIN_SEPARATOR, "/"),
    ))?);
    for name in &task.depends_on {
        hash.field(name);
        for key in &parents[name] {
            hash.field(&key.digest)
        }
    }
    let vars = [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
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
        .filter(|k| match *k {
            "SOURCE_DATE_EPOCH" => true,
            "NODE_OPTIONS" | "NODE_ENV" => matches!(task.kind, Kind::Js | Kind::Ts),
            "CC" | "CXX" => matches!(task.kind, Kind::Rust | Kind::Go),
            _ if k.starts_with("GO") || k.starts_with("CGO") => task.kind == Kind::Go,
            _ => task.kind == Kind::Rust,
        })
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
    visit_inputs(plan, task, |name, path| hash.file(name, path))?;
    if matches!(task.build.payload, Payload::Server { .. }) {
        hash.field(digest(
            &Files::dependencies(root, &task.root)?,
            "node",
            None,
        )?);
    }
    Ok(hash.finish())
}

pub(crate) fn visit_inputs(
    plan: &Plan,
    task: &Task,
    mut visit: impl FnMut(&str, &Path) -> Result<()>,
) -> Result<()> {
    let root = plan.root();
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
    Hash::tree(root, &task.root, &ignore, &mut visit)?;
    if task.root != root {
        let shared: &[&str] = match task.kind {
            Kind::Rust => &[
                "Cargo.toml",
                "rust-toolchain",
                "rust-toolchain.toml",
                ".cargo/config",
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
                visit(name, &checked(root, path)?)?
            }
        }
    }
    for input in &task.inputs {
        let path = checked(root, input)?;
        Hash::tree(root, &path, &[], &mut visit)?;
    }
    Ok(())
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
                hash.file(
                    &path
                        .strip_prefix(plan.root())?
                        .to_str()
                        .ok_or("Non-UTF8 lockfile path")?
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                    &path,
                )?;
            }
        }
    }
    // Hosted services and native ABI defaults must match the producing host.
    if matches!(task.build.payload, Payload::Server { .. }) {
        hash.field(host());
    }
    hash.field(serde_json::to_vec(&task.build.payload)?);
    if task.build.has_build() {
        let mut step = task.build.steps.last().unwrap().clone();
        // Scheduling knobs and preparation steps do not affect the product.
        for k in ["GOMAXPROCS", "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR"] {
            step.env.remove(k);
        }
        if task.kind == Kind::Go && !step.env.get("CGO_ENABLED").is_some_and(|v| v == "0") {
            hash.field(host());
        }
        if task.kind == Kind::Rust {
            step.args.retain(|v| v != "--locked");
            let triple = crate::target::rust_triple(&task.target)?;
            if triple == "host-tuple"
                || (task.target == host()
                    && (cfg!(target_env = "musl") || cfg!(all(windows, target_env = "gnu"))))
            {
                hash.field(host());
                hash.field("native-abi");
            } else {
                for arg in &mut step.args {
                    if arg == "--target=host-tuple" {
                        *arg = format!("--target={triple}");
                    }
                }
            }
            let linker = crate::target::linker_key(triple);
            let flags = format!(
                "CARGO_TARGET_{}_RUSTFLAGS",
                triple.replace('-', "_").to_ascii_uppercase()
            );
            for key in [linker, flags] {
                if !step.env.contains_key(&key)
                    && let Some(value) = env::var_os(&key)
                {
                    hash.field(key);
                    hash.field(value.as_encoded_bytes());
                }
            }
        }
        hash.field(serde_json::to_vec(&step)?);
    }
    Ok(hash.finish())
}

#[test]
fn only_ui_members_depend_on_the_compiler_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("web")).unwrap();
    fs::create_dir(root.join("app")).unwrap();
    fs::write(root.join("web/netbaui.config.json"), "{}").unwrap();
    fs::write(root.join("app/go.mod"), "module example.org/app").unwrap();
    fs::write(
        root.join("netba.json"),
        r#"{"projects":[{"name":"web","path":"web"},{"name":"app","path":"app"}]}"#,
    )
    .unwrap();
    let plan = crate::plan(crate::Options {
        project: Some(root.into()),
        ..Default::default()
    })
    .unwrap();
    let scan = |plan: &Plan| {
        plan.tasks()
            .iter()
            .map(|task| sources(plan, task, &Upstream::new()).unwrap())
            .collect::<Vec<_>>()
    };
    let before = scan(&plan);
    let after = scan(&plan.with_ui_fingerprint("updated-compiler"));
    assert_ne!(before[0], after[0]);
    assert_eq!(before[1], after[1]);
}
