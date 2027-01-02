//! Bounded read-ahead for large runs of rebuilt pages.
use super::{CompileResult, IndexMap, config::Config};

pub(super) fn visit(
    entries: &IndexMap<String, String>,
    cfg: &Config,
    rebuild_all: bool,
    mut page: impl FnMut(&String, &String, Option<&str>) -> CompileResult<()>,
) -> CompileResult<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if rebuild_all && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
        let root = &cfg.src;
        let limit = cfg.settings.max_bytes.min(64 * 1024);
        return std::thread::scope(|scope| {
            let (sender, receiver) = std::sync::mpsc::sync_channel(4);
            let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                for entry in entries.keys() {
                    if sender.send(read(root, entry, limit)).is_err() {
                        break;
                    }
                }
            });
            // Drop the receiver on early return before joining a blocked producer.
            for (entry, dest) in entries {
                let bytes = worker
                    .as_ref()
                    .ok()
                    .and_then(|_| receiver.recv().ok().flatten());
                let text = bytes.as_deref().map(String::from_utf8_lossy);
                page(entry, dest, text.as_deref())?;
            }
            Ok(())
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (cfg, rebuild_all);
    entries
        .iter()
        .try_for_each(|(entry, dest)| page(entry, dest, None))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn read(root: &std::path::Path, entry: &str, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    // Let the normal loader handle templates, diagnostics and large inputs.
    if super::ssr::is_template(entry) {
        return None;
    }
    let (file, info) = super::paths::try_open_regular(&root.join(entry))?;
    if info.len() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}
