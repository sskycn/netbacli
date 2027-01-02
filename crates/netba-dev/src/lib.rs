//! A development plan for local and SSH applications. The CLI owns signals, output and the
//! embedded UI adapter. Each external service owns its own supervisor.
mod control;
#[cfg(unix)]
pub use control::detach;
pub use control::{Controller, LogSink};
mod docker;
mod engine;
mod environment;
mod gateway;
mod health;
mod lifecycle;
mod workspace;
pub use workspace::{Development, Role, Selection, Session, Workspace};
mod process;
mod remote;
pub use remote::{Options as RemoteOptions, serve as serve_remote};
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
    pub remote: RemoteOptions,
    pub environment: Option<String>,
    pub env_file: Option<String>,
    pub kind: Option<Kind>,
    pub host: Option<String>,
    pub port: Option<NonZeroU16>,
    pub bin: Option<String>,
    pub script: Option<String>,
    pub no_watch: bool,
    pub debounce: Option<u64>,
    pub no_restart: bool,
    pub wait: bool,
    pub ready_timeout: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Settings {
    remote: remote::Config,
    env: Option<Value>,
    env_file: Option<String>,
    role: Option<Role>,
    depends_on: Vec<String>,
    health: Option<health::Health>,
    ready_timeout_ms: Option<u64>,
    restart: Option<lifecycle::Restart>,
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

enum Target {
    App(Launcher),
    Container(docker::Container),
}

pub struct Plan {
    target: Target,
    remote: Option<Box<remote::Remote>>,
    changes: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    vars: environment::Vars,
    pub environment: Option<String>,
    pub host: Option<String>,
    pub port: Option<NonZeroU16>,
    pub mode: WatchMode,
    debounce: u64,
    patterns: Vec<String>,
    ignore: Vec<String>,
    filter: Option<watch::Filter>,
    service: lifecycle::Service,
    log: Option<LogSink>,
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
        let remote = self.remote.clone();
        remote.validate(self.resolve(selection)?)
    }
    fn resolve(mut self, selection: Selection) -> Result<Development> {
        let root = if self.root.as_os_str().is_empty() {
            std::path::Path::new(".")
        } else {
            &self.root
        };
        self.root = root.canonicalize()?;
        match Layout::load(&self.root, self.kind)? {
            Layout::Single(mut project) => {
                let env = environment::Environment::read(&self, &mut project.settings)?;
                let mut settings = Settings::read(&mut project)?;
                if self.wait
                    && project.kind != Kind::Netbaui
                    && (env.services.is_empty() || settings.port.or(self.port).is_some())
                {
                    settings.health.get_or_insert_default();
                }
                if !env.services.is_empty() {
                    return Workspace::with_services(self, selection, env, *project, settings)
                        .map(Development::Workspace);
                }
                if !selection.is_empty() {
                    return Err("Workspace options require projects".into());
                }
                Ok(Development::Single(Box::new(
                    self.member(*project, settings, &env)?,
                )))
            }
            Layout::Workspace {
                mut settings,
                members,
            } => {
                let env = environment::Environment::read(&self, &mut settings)?;
                Workspace::plan(self, selection, settings, members, env).map(Development::Workspace)
            }
        }
    }
    fn member(
        self,
        project: Project,
        settings: Settings,
        env: &environment::Environment,
    ) -> Result<Plan> {
        let remote = self.remote.selected(project.name(), project.kind);
        let vars = env.vars(
            &project.root,
            settings.env_file.as_deref(),
            settings.env,
            false,
        )?;
        if !settings.depends_on.is_empty() {
            return Err("dev.dependsOn requires a workspace".into());
        }
        let kind = project.kind;
        let mut host = self.host.or(settings.host);
        if remote {
            if workspace::ip(host.as_deref())? != std::net::Ipv4Addr::LOCALHOST {
                return Err("SSH forwarding requires 127.0.0.1".into());
            }
            host = Some("127.0.0.1".into());
        }
        if host
            .as_ref()
            .is_some_and(|h| h.trim().is_empty() || h.contains(char::is_control))
        {
            return Err("Invalid dev host".into());
        }
        let port = self.port.or(settings.port);
        let timeout_ms = lifecycle::timeout(self.ready_timeout.or(settings.ready_timeout_ms))?;
        if kind == Kind::Netbaui
            && (settings.health.is_some()
                || settings.restart.is_some()
                || settings.ready_timeout_ms.is_some())
        {
            return Err("NetbaUI uses built-in preview readiness and watching".into());
        }
        let probe = settings
            .health
            .or_else(|| (remote && port.is_some()).then(health::Health::default))
            .map(|health| {
                let host = workspace::ip(host.as_deref())?;
                let port = port.ok_or("Health checks require a dev port")?.get();
                health.resolve((host, port).into())
            })
            .transpose()?;
        let mut restart = settings
            .restart
            .or_else(|| (remote || probe.is_some()).then(lifecycle::Restart::default))
            .map(lifecycle::Restart::validate)
            .transpose()?;
        if self.no_restart
            && let Some(policy) = &mut restart
        {
            policy.max_retries = 0;
        }
        let service = lifecycle::Service {
            dependencies: vec![],
            available: Default::default(),
            required: false,
            level: 0,
            probe,
            timeout_ms,
            restart,
        };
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
        let recipe = remote.then(|| project.recipe());
        let launcher = project.prepare(bin.clone(), script.as_deref())?;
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
        let mut plan = Plan {
            remote: None,
            changes: None,
            target: Target::App(launcher),
            vars,
            environment: env.name.clone(),
            host,
            port,
            service,
            log: None,
            mode,
            debounce,
            patterns: settings.watch,
            ignore: settings.ignore,
            filter,
        };
        if let Some(recipe) = recipe {
            plan.remote = Some(Box::new(remote::Remote::new(
                &plan,
                &self.remote,
                settings.remote,
                recipe,
                bin,
                script,
                env.private.clone(),
            )?));
        }
        Ok(plan)
    }
}

impl Plan {
    pub fn name(&self) -> &str {
        match &self.target {
            Target::App(app) => &app.name,
            Target::Container(c) => &c.name,
        }
    }
    pub fn root(&self) -> &std::path::Path {
        match &self.target {
            Target::App(app) => &app.root,
            Target::Container(c) => &c.root,
        }
    }
    pub fn app(&self) -> Option<&Launcher> {
        match &self.target {
            Target::App(app) => Some(app),
            Target::Container(_) => None,
        }
    }
    pub fn embedded(&self) -> bool {
        self.app().is_some_and(|app| app.kind == Kind::Netbaui)
    }
    pub fn kind(&self) -> Value {
        match &self.target {
            Target::App(app) => json!(app.kind),
            Target::Container(c) => json!(c.kind),
        }
    }

    pub fn preview(&self) -> Value {
        let mut value = json!({"name":self.name(),"root":self.root(),"type":self.kind(),"steps":self.app().map(Launcher::steps),
            "environment":self.environment,"envKeys":self.vars.keys().collect::<Vec<_>>(),
            "host":self.host,"port":self.port,"watchMode":self.mode,
            "debounce":(self.mode==WatchMode::Restart).then_some(self.debounce),
            "watch":self.patterns,"ignore":self.ignore,
            "dependsOn":self.service.names(),"level":self.service.level,
            "health":self.service.probe.as_ref().map(|p| &p.config),
            "readyTimeoutMs":self.service.timeout_ms,"restart":self.service.restart});
        if let Some(remote) = &self.remote {
            value["remote"] = remote.preview(self);
            value["envKeys"] = value["remote"]["envKeys"].clone();
        }
        if let Target::Container(c) = &self.target {
            c.describe(&mut value);
        }
        value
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
