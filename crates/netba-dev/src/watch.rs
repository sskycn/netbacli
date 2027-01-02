//! Coalesce editor bursts even during a slow compile. Keep one deadline,
//! not a growing queue of individual filesystem notifications.
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use netba_build::{Kind, Result};
use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn ignored(path: &Path) -> bool {
    path.iter().any(|s| {
        let name = s.to_str().unwrap_or_default();
        matches!(
            name,
            "target"
                | "node_modules"
                | "dist"
                | "build"
                | ".git"
                | ".next"
                | ".nuxt"
                | ".output"
                | ".cache"
                | ".netba-cache"
                | "coverage"
                | "releases"
                | "vendor"
        ) || name.starts_with(".netba-")
            || name.ends_with('~')
    })
}

pub struct Filter {
    include: GlobSet,
    exclude: GlobSet,
}

pub fn patterns(kind: Kind, extra: &[String], ignore: &[String]) -> Result<Filter> {
    let defaults: &[&str] = match kind {
        Kind::Rust => &["**/*.rs", "**/Cargo.toml", ".cargo/config.toml"],
        Kind::Go => &["**/*.{go,c,h,s,cc,cpp}", "**/go.mod", "go.work"],
        _ => &["**/*.{js,jsx,mjs,cjs,ts,tsx,mts,cts,vue,svelte,html,css,scss,json}"],
    };
    let mut include = GlobSetBuilder::new();
    let mut exclude = GlobSetBuilder::new();
    for (set, defaults, extra) in [
        (&mut include, defaults, extra),
        (&mut exclude, &[][..], ignore),
    ] {
        for pattern in defaults
            .iter()
            .copied()
            .chain(extra.iter().map(String::as_str))
        {
            if pattern.is_empty()
                || Path::new(pattern).is_absolute()
                || pattern.split('/').any(|p| p == "..")
            {
                return Err(format!("Expected project-relative watch pattern: {pattern}").into());
            }
            set.add(GlobBuilder::new(pattern).literal_separator(true).build()?);
        }
    }
    Ok(Filter {
        include: include.build()?,
        exclude: exclude.build()?,
    })
}

#[derive(Default)]
struct Pending {
    change: Option<(Instant, PathBuf)>,
    error: Option<String>,
    #[cfg(target_os = "linux")]
    directories: std::collections::BTreeSet<PathBuf>,
}

pub struct Monitor {
    watcher: RecommendedWatcher,
    pending: Arc<Mutex<Pending>>,
    delay: Duration,
}

impl Monitor {
    pub fn start(root: &Path, patterns: Filter, delay: Duration) -> Result<Self> {
        let pending = Arc::new(Mutex::new(Pending::default()));
        let state = pending.clone();
        let base = root.to_owned();
        let owner = std::thread::current();
        let watcher = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| {
                if event
                    .as_ref()
                    .is_ok_and(|e| e.kind.is_access() && !e.need_rescan())
                {
                    return;
                }
                let mut state = state.lock().unwrap();
                match event {
                    Err(e) => state.error = Some(e.to_string()),
                    Ok(e) if e.need_rescan() => {
                        state.change = Some((Instant::now(), PathBuf::from(".")))
                    }
                    Ok(e) => {
                        for path in e.paths {
                            let Ok(relative) = path.strip_prefix(&base) else {
                                continue;
                            };
                            if ignored(relative) || patterns.exclude.is_match(relative) {
                                continue;
                            }
                            #[cfg(target_os = "linux")]
                            if (e.kind.is_create()
                                || matches!(
                                    e.kind,
                                    notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                                ))
                                && path.symlink_metadata().is_ok_and(|m| m.is_dir())
                            {
                                state.directories.insert(path.clone());
                                state.change = Some((Instant::now(), relative.into()));
                                continue;
                            }
                            if patterns.include.is_match(relative)
                                || matches!(
                                    e.kind,
                                    notify::EventKind::Remove(notify::event::RemoveKind::Folder)
                                )
                            {
                                state.change = Some((Instant::now(), relative.into()));
                            }
                        }
                    }
                }
                if state.change.is_some() || state.error.is_some() {
                    owner.unpark();
                }
            },
            Config::default().with_follow_symlinks(false),
        )?;
        let mut this = Self {
            watcher,
            pending,
            delay,
        };
        this.register(root)?;
        Ok(this)
    }

    // Avoid allocating inotify watches for build trees and installed packages.
    #[cfg(target_os = "linux")]
    fn register(&mut self, root: &Path) -> Result<()> {
        for entry in walkdir::WalkDir::new(root)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0 || e.file_type().is_dir() && !ignored(Path::new(e.file_name()))
            })
        {
            let entry = entry?;
            if entry.file_type().is_dir() {
                self.watcher
                    .watch(entry.path(), RecursiveMode::NonRecursive)?;
            }
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    fn register(&mut self, root: &Path) -> Result<()> {
        self.watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(())
    }

    pub fn take(&mut self) -> Result<Option<PathBuf>> {
        #[cfg(target_os = "linux")]
        {
            let dirs = std::mem::take(&mut self.pending.lock().unwrap().directories);
            for dir in dirs {
                if dir.is_dir() {
                    self.register(&dir)?;
                }
            }
        }
        let mut pending = self.pending.lock().unwrap();
        if let Some(error) = pending.error.take() {
            return Err(format!("Source watcher: {error}").into());
        }
        if pending
            .change
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() >= self.delay)
        {
            return Ok(pending.change.take().map(|(_, path)| path));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_cover_root_and_nested_sources_and_skip_outputs() {
        for (kind, paths) in [
            (Kind::Go, ["main.go", "cmd/app/main.go"]),
            (Kind::Rust, ["Cargo.toml", "lib/src/lib.rs"]),
            (Kind::Ts, ["index.cts", "pages/a.tsx"]),
            (Kind::Js, ["app.cjs", "public/main.css"]),
        ] {
            let filters = patterns(
                kind,
                &["templates/**/*.html".into()],
                &["generated/**".into()],
            )
            .unwrap();
            for path in paths {
                assert!(filters.include.is_match(path), "{path}");
            }
            assert!(filters.include.is_match("templates/page.html"));
            assert!(filters.exclude.is_match("generated/main.go"));
        }
        for path in [
            "target/debug/build.rs",
            "web/node_modules/app/index.js",
            ".git/config",
            "web/dist/index.html",
            ".netba-cache/x/index.js",
        ] {
            assert!(ignored(Path::new(path)), "{path}");
        }
    }
}
