//! A host-local development plan. The CLI owns signals, output and the
//! embedded UI adapter. Each external service owns its own supervisor.
mod engine;
mod gateway;
mod workspace;
pub use workspace::{Development, Role, Selection, Session, Workspace};
mod process;
mod watch;

use netba_build::{
    Kind, Result,
    development::{Launcher, Layout, Project},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{num::NonZeroU16, path::PathBuf};

#[derive(Default)]
pub struct Options {
    pub root: PathBuf,
    pub kind: Option<Kind>,
    pub host: Option<String>,
    pub port: Option<NonZeroU16>,
    pub bin: Option<String>,
    pub script: Option<String>,
    pub no_watch: bool,
    pub debounce: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Settings {
    role: Option<Role>,
    host: Option<String>,
    port: Option<NonZeroU16>,
    bin: Option<String>,
    script: Option<String>,
    debounce: Option<u64>,
    watch: Vec<String>,
    ignore: Vec<String>,
    watch_mode: Option<WatchMode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WatchMode {
    Restart,
    Delegate,
    Off,
}

pub struct Plan {
    pub launcher: Launcher,
    pub host: Option<String>,
    pub port: Option<NonZeroU16>,
    pub mode: WatchMode,
    debounce: u64,
    patterns: Vec<String>,
    ignore: Vec<String>,
    filter: Option<watch::Filter>,
}

// Avoid a second file watcher around common framework development servers.
// Unknown scripts can opt into delegation explicitly.
fn self_watching(script: &str) -> bool {
    script.split_ascii_whitespace().any(|arg| {
        matches!(
            arg,
            "vite"
                | "next"
                | "nuxt"
                | "nuxi"
                | "astro"
                | "ng"
                | "webpack-dev-server"
                | "react-scripts"
                | "vue-cli-service"
                | "nodemon"
                | "--watch"
                | "--hot"
        )
    }) || script.contains("tsx watch")
        || script.contains("webpack serve")
}

impl Settings {
    fn read(project: &mut Project) -> Result<Self> {
        Ok(serde_json::from_value(
            project.settings.take().unwrap_or_else(|| json!({})),
        )?)
    }
}

impl Options {
    pub fn plan(self, selection: Selection) -> Result<Development> {
        let root = if self.root.as_os_str().is_empty() {
            std::path::Path::new(".")
        } else {
            &self.root
        };
        match Layout::load(root, self.kind)? {
            Layout::Single(mut project) => {
                if !selection.is_empty() {
                    return Err("Workspace options require projects".into());
                }
                let settings = Settings::read(&mut project)?;
                Ok(Development::Single(Box::new(
                    self.member(*project, settings)?,
                )))
            }
            Layout::Workspace { settings, members } => Ok(Development::Workspace(Workspace::plan(
                self, selection, settings, members,
            )?)),
        }
    }
    fn member(self, project: Project, settings: Settings) -> Result<Plan> {
        let kind = project.kind;
        let host = self.host.or(settings.host);
        if host
            .as_ref()
            .is_some_and(|h| h.trim().is_empty() || h.contains(char::is_control))
        {
            return Err("Invalid dev host".into());
        }
        let bin = self.bin.or(settings.bin);
        let script = self.script.or(settings.script);
        let node = matches!(kind, Kind::Js | Kind::Ts);
        if !node && script.is_some() {
            return Err("--script requires JS or TS".into());
        }
        if bin.is_some() && kind != Kind::Rust {
            return Err("--bin requires Rust".into());
        }
        let debounce = self.debounce.or(settings.debounce);
        if kind == Kind::Netbaui
            && (debounce.is_some() || !settings.watch.is_empty() || !settings.ignore.is_empty())
        {
            return Err("NetbaUI manages its own input graph and debounce".into());
        }
        let debounce = debounce.unwrap_or(150);
        if !(1..=60000).contains(&debounce) {
            return Err("Expected debounce of 1-60000 ms".into());
        }
        let launcher = project.prepare(bin, script.as_deref())?;
        let delegate = kind == Kind::Netbaui || launcher.script().is_some_and(self_watching);
        let mut mode = settings.watch_mode.unwrap_or(if delegate {
            WatchMode::Delegate
        } else {
            WatchMode::Restart
        });
        if mode == WatchMode::Delegate && kind != Kind::Netbaui && launcher.script().is_none() {
            return Err("Delegation requires a package script or NetbaUI".into());
        }
        if kind == Kind::Netbaui && mode == WatchMode::Restart {
            return Err("NetbaUI uses embedded watching".into());
        }
        if self.no_watch {
            mode = WatchMode::Off;
        }
        let filter = (mode == WatchMode::Restart)
            .then(|| watch::patterns(kind, &settings.watch, &settings.ignore))
            .transpose()?;
        Ok(Plan {
            launcher,
            host,
            port: self.port.or(settings.port),
            mode,
            debounce,
            patterns: settings.watch,
            ignore: settings.ignore,
            filter,
        })
    }
}

impl Plan {
    pub fn preview(&self) -> Value {
        let app = &self.launcher;
        json!({"name":app.name,"root":app.root,"type":app.kind,"steps":app.steps(),
            "host":self.host,"port":self.port,"watchMode":self.mode,
            "debounce":(self.mode==WatchMode::Restart).then_some(self.debounce),
            "watch":self.patterns,"ignore":self.ignore})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delegates_frameworks_but_supervises_plain_node_scripts() {
        for command in [
            "vite --host localhost",
            "next dev",
            "node --watch app.js",
            "tsx watch src/app.ts",
        ] {
            assert!(self_watching(command));
        }
        for command in ["node dev.js", "node invite.js", "tsx server.ts"] {
            assert!(!self_watching(command));
        }
    }
}
