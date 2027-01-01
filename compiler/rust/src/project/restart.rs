//! Persistent metadata for one-shot builds. The manifest provides page
//! edges and the journal provides source fingerprints and linked module edges.
//! Never cache source text, models, diagnostic excerpts or executable bytes.
use super::{BuildReport, Config, Files, Manifest, chunks, digest, paths};
use crate::html::Location;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

// Large cache hits read every input and every output. Split each pass in
// two, retaining input-before-output ordering and a bounded buffer per reader.
fn matches_files<'a>(
    root: &Path,
    mut files: impl Iterator<Item = (&'a String, &'a String)> + Clone + Send,
    buffer: &mut [u8],
) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    let valid = AtomicBool::new(true);
    let check = |items: &mut dyn Iterator<Item = (&'a String, &'a String)>, buffer: &mut [u8]| {
        let at = Location::project();
        for (name, hash) in items {
            if !valid.load(Ordering::Relaxed) {
                break;
            }
            if !paths::regular(root, name, &at)
                .is_ok_and(|(file, _)| paths::file_digest(file, buffer).as_ref().ok() == Some(hash))
            {
                valid.store(false, Ordering::Relaxed);
                break;
            }
        }
    };
    if let Some(len @ 64..) = files.size_hint().1 {
        // Clone only the iterator cursor. The filtered output iterator may
        // contain one fewer item when the manifest was already verified.
        let mid = len / 2;
        let left = files.clone().take(mid);
        files.nth(mid - 1);
        let mut scratch = vec![0; paths::VERIFY_BUFFER];
        let mut halves = [
            (left, buffer),
            (files.take(len - mid), scratch.as_mut_slice()),
        ];
        let (a, b) = halves.split_at_mut(1);
        super::together(a, b, |(items, buffer)| check(items, buffer));
    } else {
        check(&mut files, buffer);
    }
    valid.into_inner()
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Inputs {
    pub source: BTreeMap<String, String>,
    pub ui: BTreeMap<String, String>,
    #[serde(skip)]
    inconsistent: bool,
}

impl Inputs {
    pub(super) fn current(&self, cfg: &Config, buffer: &mut [u8]) -> bool {
        !self.inconsistent
            && matches_files(&cfg.src, self.source.iter(), buffer)
            && matches_files(&cfg.dist, self.ui.iter(), buffer)
    }

    pub fn record(&mut self, name: &str, hash: String) {
        if let Some(old) = self.source.get(name) {
            self.inconsistent |= old != &hash;
        } else {
            self.source.insert(name.into(), hash);
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Record<I = Inputs> {
    version: u8,
    signature: String,
    pub inputs: I,
    pub bundle: Option<chunks::Linked>,
    // A default build has no public manifest. Keep its non-SSR page and
    // file metadata private so a cache hit can return the same report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<serde_json::Value>,
}

fn signature(
    cfg: &Config,
    inputs: &Inputs,
    bundle: &Option<chunks::Linked>,
    outputs: &IndexMap<String, String>,
    index: &Option<serde_json::Value>,
) -> String {
    let exports: BTreeMap<_, _> = cfg.exports.iter().collect();
    digest(
        &serde_json::to_vec(&(
            env!("NETBA_GRAPH"),
            &cfg.settings,
            cfg.auto_css,
            exports,
            inputs,
            bundle,
            index,
            outputs.iter().collect::<BTreeMap<_, _>>(),
        ))
        .unwrap(),
    )
}

pub(super) fn save(
    cfg: &Config,
    inputs: &Inputs,
    bundle: Option<chunks::Linked>,
    files: &Files,
    manifest: &Manifest,
) -> Option<serde_json::Value> {
    // Never treat missing inputs or conflicting reads as a clean publication.
    if inputs.inconsistent
        || manifest
            .pages
            .iter()
            .flat_map(|p| &p.dependencies)
            .any(|key| !inputs.source.contains_key(key))
    {
        return None;
    }
    let outputs = files
        .iter()
        .map(|(key, f)| (key.clone(), f.hash.clone()))
        .collect();
    let index = if cfg.settings.manifest {
        None
    } else {
        if manifest.ssr.is_some() {
            return None;
        }
        Some(serde_json::to_value(manifest).ok()?)
    };
    let signature = signature(cfg, inputs, &bundle, &outputs, &index);
    serde_json::to_value(Record {
        version: 1,
        signature,
        inputs,
        bundle,
        index,
    })
    .ok()
}

pub(super) struct Saved {
    root: PathBuf,
    pub graph: Record,
    files: IndexMap<String, String>,
}

impl Saved {
    pub fn open(
        cfg: &Config,
        value: serde_json::Value,
        files: IndexMap<String, String>,
    ) -> Option<Self> {
        let graph: Record = serde_json::from_value(value).ok()?;
        if graph.version != 1
            || graph.signature != signature(cfg, &graph.inputs, &graph.bundle, &files, &graph.index)
        {
            return None;
        }
        Some(Self {
            root: cfg.out.clone(),
            graph,
            files,
        })
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let hash = self.files.get(name)?;
        let bytes = paths::read(&self.root, name, &Location::project()).ok()?;
        (digest(&bytes) == *hash).then_some(bytes)
    }

    pub fn unchanged(
        &self,
        cfg: &Config,
        entries: &IndexMap<String, String>,
    ) -> Option<BuildReport> {
        let manifest: Manifest = if cfg.settings.manifest {
            serde_json::from_slice(&self.read("netbaui-manifest.json")?).ok()?
        } else {
            Manifest::deserialize(self.graph.index.as_ref()?).ok()?
        };
        if !manifest
            .pages
            .iter()
            .map(|p| (&p.entry, &p.html))
            .eq(entries)
        {
            return None;
        }
        let mut buffer = vec![0; paths::VERIFY_BUFFER];
        self.graph.inputs.current(cfg, &mut buffer).then_some(())?;
        let manifest_read = cfg.settings.manifest;
        let outputs = self
            .files
            .iter()
            .filter(|(name, _)| !manifest_read || *name != "netbaui-manifest.json");
        matches_files(&self.root, outputs, &mut buffer).then_some(())?;
        Some(BuildReport {
            manifest,
            rebuilt: Vec::new(),
            warnings: Vec::new(),
        })
    }
}
