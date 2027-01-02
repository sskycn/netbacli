//! Runtime dependencies use the build planner's graph validation, but
//! maintain their own edges and availability for each development session.
use crate::{
    Options, Plan, Settings,
    gateway::{Gateway, Rule},
    lifecycle::{self, Availability, Restart},
};
use netba_build::{Kind, Result, development::Project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr, TcpListener},
    num::NonZeroU16,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub enum Development {
    Single(Box<Plan>),
    Workspace(Workspace),
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Frontend,
    Backend,
    Worker,
}

#[derive(Default)]
pub struct Selection {
    pub role: Option<Role>,
    pub only: Vec<String>,
    pub exclude: Vec<String>,
    pub jobs: Option<usize>,
    pub no_gateway: bool,
}
impl Selection {
    pub(crate) fn is_empty(&self) -> bool {
        self.role.is_none()
            && self.only.is_empty()
            && self.exclude.is_empty()
            && self.jobs.is_none()
            && !self.no_gateway
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    host: Option<String>,
    port: Option<NonZeroU16>,
    debounce: Option<u64>,
    jobs: Option<usize>,
    gateway: Option<bool>,
    wait: bool,
    ready_timeout_ms: Option<u64>,
    restart: Option<Restart>,
    proxy: Option<BTreeMap<String, Rule>>,
}

pub struct Member {
    pub plan: Plan,
    pub role: Role,
    address: Option<SocketAddr>,
}

pub struct Workspace {
    pub members: Vec<Member>,
    gateway: Option<Gateway>,
    jobs: usize,
    wait: bool,
}

pub(crate) fn ip(host: Option<&str>) -> Result<IpAddr> {
    match host.unwrap_or("127.0.0.1") {
        "localhost" => Ok(std::net::Ipv4Addr::LOCALHOST.into()),
        host => host
            .parse()
            .map_err(|_| "Expected an IP address or localhost".into()),
    }
}

struct Entry {
    name: String,
    project: Project,
    settings: Settings,
    role: Role,
    selected: bool,
    level: usize,
}

// Select the transitive closure before allocating launchers. Keep entries
// in declaration order for stable default ports and route assignments.
fn select(projects: Vec<Project>, selection: &Selection) -> Result<Vec<Entry>> {
    let names: BTreeSet<_> = projects.iter().filter_map(Project::name).collect();
    let mut seen = BTreeSet::new();
    for name in selection.only.iter().chain(&selection.exclude) {
        if !names.contains(name.as_str()) || !seen.insert(name) {
            return Err(
                format!("Unknown, duplicate or conflicting project selection: {name}").into(),
            );
        }
    }
    let mut entries = Vec::with_capacity(projects.len());
    let mut needed = Vec::with_capacity(projects.len());
    for mut project in projects {
        let name = project.name().ok_or("Expected member name")?.to_owned();
        let settings = Settings::read(&mut project).map_err(|e| format!("{name}: {e}"))?;
        let role = settings.role.unwrap_or_else(|| {
            if project.server() || matches!(project.kind, Kind::Go | Kind::Rust) {
                Role::Backend
            } else {
                Role::Frontend
            }
        });
        needed.push(
            selection.role.is_none_or(|wanted| wanted == role)
                && (selection.only.is_empty() || selection.only.contains(&name))
                && !selection.exclude.contains(&name),
        );
        entries.push(Entry {
            name,
            project,
            settings,
            role,
            selected: false,
            level: 0,
        });
    }
    let nodes: Vec<_> = entries
        .iter()
        .map(|e| (e.name.as_str(), e.settings.depends_on.as_slice()))
        .collect();
    let order = netba_build::dependency_order(&nodes, &mut needed, false)
        .map_err(|e| format!("dev.dependsOn: {e}"))?;
    for (i, level) in order {
        let entry = &mut entries[i];
        if needed[i] && selection.exclude.contains(&entry.name) {
            return Err(format!(
                "Cannot exclude required development dependency {}",
                entry.name
            )
            .into());
        }
        entry.selected = needed[i];
        entry.level = level;
    }
    Ok(entries)
}

impl Workspace {
    /// Reuse service lifecycle controls for standalone projects without
    /// applying workspace role, port, gateway or restart defaults.
    pub fn single(mut plan: Plan, wait: bool) -> Self {
        plan.service.required = wait;
        let address = plan.service.probe.as_ref().map(|probe| probe.address);
        Self {
            members: vec![Member {
                plan,
                role: Role::Worker,
                address,
            }],
            gateway: None,
            jobs: 1,
            wait,
        }
    }
    pub fn wait_requested(&self) -> bool {
        self.wait
    }

    pub(crate) fn plan(
        opts: Options,
        selection: Selection,
        settings: Option<Value>,
        projects: Vec<Project>,
    ) -> Result<Self> {
        if opts.bin.is_some() || opts.script.is_some() || opts.kind.is_some() {
            return Err("Configure bin, script and type on individual workspace members".into());
        }
        let config: Config = serde_json::from_value(settings.unwrap_or_else(|| json!({})))?;
        let jobs = selection
            .jobs
            .or(config.jobs)
            .unwrap_or_else(|| thread::available_parallelism().map_or(1, |n| n.get().min(4)));
        if !(1..=64).contains(&jobs) {
            return Err("Expected 1-64 compiler jobs".into());
        }
        let enabled = !selection.no_gateway && config.gateway.unwrap_or(true);
        let address = SocketAddr::new(
            ip(opts.host.or(config.host).as_deref())?,
            opts.port.or(config.port).map_or(8080, NonZeroU16::get),
        );
        let defaults = config.restart.unwrap_or_default().validate()?;
        lifecycle::timeout(opts.ready_timeout.or(config.ready_timeout_ms))?;
        let wait = opts.wait || config.wait;
        let entries = select(projects, &selection)?;
        let states: BTreeMap<String, Availability> = entries
            .iter()
            .filter(|e| e.selected)
            .map(|e| (e.name.clone(), Default::default()))
            .collect();
        let required: BTreeSet<_> = entries
            .iter()
            .filter(|e| e.selected)
            .flat_map(|e| e.settings.depends_on.iter().cloned())
            .collect();
        let mut members = Vec::new();
        let mut targets = BTreeMap::new();
        let mut frontend = None;
        let mut backend = None;
        let mut next_front = 5173u16;
        let mut next_back = 9000u16;
        let mut ports = BTreeSet::new();
        for Entry {
            project,
            mut settings,
            name,
            role,
            selected,
            level,
        } in entries
        {
            let default = match role {
                Role::Frontend => {
                    frontend.get_or_insert_with(|| name.clone());
                    Some(&mut next_front)
                }
                Role::Backend => {
                    backend.get_or_insert_with(|| name.clone());
                    Some(&mut next_back)
                }
                Role::Worker => None,
            };
            if let Some(port) = default {
                settings.port = settings.port.or(NonZeroU16::new(*port));
                *port = port.checked_add(1).ok_or("Too many members")?;
            }
            let host = ip(settings.host.as_deref())?;
            if !host.is_loopback() {
                return Err(format!(
                    "{name}: member host must be loopback. Set the gateway host for external access"
                )
                .into());
            }
            let addr = settings.port.map(|p| SocketAddr::new(host, p.get()));
            if let Some(addr) = addr {
                targets.insert(name.clone(), selected.then_some(addr));
                if selected && !ports.insert(addr.port()) {
                    return Err(format!("Duplicate dev port {} for {name}", addr.port()).into());
                }
            }
            if !selected {
                continue;
            }
            if project.kind == Kind::Netbaui && addr.is_none() {
                return Err("NetbaUI requires a port".into());
            }
            let debounce = if project.kind == Kind::Netbaui {
                None
            } else {
                opts.debounce.or(settings.debounce).or(config.debounce)
            };
            let dependencies = std::mem::take(&mut settings.depends_on);
            let required = wait || required.contains(&name);
            if project.kind != Kind::Netbaui {
                if required && addr.is_some() {
                    settings.health.get_or_insert_default();
                }
                settings.restart.get_or_insert(defaults);
                settings.ready_timeout_ms = settings.ready_timeout_ms.or(config.ready_timeout_ms);
            }
            let mut plan = Options {
                ready_timeout: opts.ready_timeout,
                no_restart: opts.no_restart,
                host: Some(host.to_string()),
                no_watch: opts.no_watch,
                debounce,
                ..Default::default()
            }
            .member(project, settings)
            .map_err(|e| format!("{name}: {e}"))?;
            plan.service.level = level;
            plan.service.required = required;
            plan.service.available = states[&name].clone();
            plan.service.dependencies = dependencies
                .into_iter()
                .map(|dep| {
                    let state = states[&dep].clone();
                    (dep, state)
                })
                .collect();
            if let Some(addr) = addr {
                plan.launcher.bind_vite(addr);
            }
            members.push(Member {
                plan,
                role,
                address: addr,
            });
        }
        if members.is_empty() {
            return Err("No development projects selected".into());
        }
        let rules = config.proxy.unwrap_or_else(|| {
            let mut rules = BTreeMap::new();
            if let Some(name) = backend {
                let path = if frontend.is_some() { "/api" } else { "/" };
                rules.insert(path.into(), Rule::Name(name));
            }
            if let Some(name) = frontend {
                rules.insert("/".into(), Rule::Name(name));
            }
            rules
        });
        let gateway = if enabled && !rules.is_empty() {
            if ports.contains(&address.port()) {
                return Err(format!("Duplicate dev port {} for gateway", address.port()).into());
            }
            let mut gateway = Gateway::new(address, rules, &targets)?;
            gateway.track(&states);
            Some(gateway)
        } else {
            None
        };
        Ok(Self {
            members,
            gateway,
            jobs,
            wait,
        })
    }

    pub fn preview(&self) -> Value {
        let projects: Vec<_> = self
            .members
            .iter()
            .map(|m| {
                let mut value = m.plan.preview();
                value["role"] = json!(m.role);
                value
            })
            .collect();
        json!({"type":"workspace","wait":self.wait,"projects":projects,"jobs":self.jobs,"gateway":self.gateway})
    }

    pub fn run(
        self,
        session: &Session,
        emit: impl Fn(Value) + Sync,
        ui: impl Fn(&Plan, &dyn Fn(), &Session) -> Result<()> + Sync,
        controls: Option<std::sync::Arc<crate::Controller>>,
    ) -> Result<()> {
        if let Some(control) = controls.clone() {
            session.on_stop(move || control.close());
        }
        // Fail before launching any code if an endpoint is already occupied.
        let bound = self
            .gateway
            .map(|g| g.bind().map(|socket| (g, socket)))
            .transpose()?;
        let mut readiness = Vec::new();
        for member in &self.members {
            if self.wait {
                readiness.push(member.plan.service.available.clone());
            }
            if member.plan.service.required {
                let signal = member.plan.service.available.clone();
                session.on_stop(move || signal.wake());
            }
            if let Some(addr) = member.address {
                TcpListener::bind(addr).map_err(|e| {
                    format!("{} cannot bind {addr}: {e}", member.plan.launcher.name)
                })?;
            }
        }
        let driver = self
            .members
            .iter()
            .any(|m| m.plan.service.probe.is_some())
            .then(crate::health::Driver::new)
            .transpose()?;
        let slots = crate::engine::Slots::new(self.jobs);
        let supervise = |plan: &mut Plan, local: &Session| -> Result<()> {
            let name = plan.launcher.name.clone();
            if !plan.service.wait(&local.stopped, || {
                emit(json!({"event":"waiting","project":name,"type":plan.launcher.kind,"dependsOn":plan.service.names()}));
            }) {
                return Ok(());
            }
            if plan.launcher.kind == Kind::Netbaui {
                ui(plan, &|| plan.service.set_ready(true), local)
            } else {
                plan.supervise_with(&local.stopped, &emit, Some(&slots), driver.as_ref())
            }
        };
        let run = |mut plan: Plan| -> Result<()> {
            if let Some(ctrl) = &controls {
                ctrl.manage(plan, &emit, supervise);
                return Ok(());
            }
            let name = plan.launcher.name.clone();
            if let Err(e) = supervise(&mut plan, session) {
                session.stop();
                return Err(format!("{name}: {e}").into());
            }
            Ok(())
        };
        thread::scope(|scope| -> Result<()> {
            let gateway = if let Some((g, listener)) = bound {
                let url = format!("http://{}/", g.address);
                let handle = thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let _guard = StopOnPanic(session);
                        let result = g.run(listener, &session.stopped);
                        session.stop();
                        result
                    })
                    .inspect_err(|_| session.stop())?;
                emit(json!({"event":"gateway","url":url}));
                Some(handle)
            } else {
                None
            };
            let mut services = Vec::new();
            for m in self.members {
                let service = &run;
                let plan = m.plan;
                match thread::Builder::new().spawn_scoped(scope, move || {
                    let _guard = StopOnPanic(session);
                    service(plan)
                }) {
                    Ok(job) => services.push(job),
                    Err(e) => {
                        session.stop();
                        return Err(e.into());
                    }
                }
            }
            if controls.is_some() {
                emit(json!({"event":"sessionStarted"}));
            }
            if self.wait && lifecycle::wait_all(readiness.iter(), &session.stopped, || {}) {
                emit(json!({"event":"workspaceReady","count":services.len()}));
            }
            let mut failures = Vec::new();
            for job in services {
                if let Err(error) = job
                    .join()
                    .unwrap_or_else(|_| Err("Service supervisor panicked".into()))
                {
                    session.stop();
                    failures.push(error.to_string());
                }
            }
            session.stop();
            if let Some(handle) = gateway {
                handle.join().map_err(|_| "Gateway failed")??;
            }
            if !failures.is_empty() {
                return Err(failures.join(", ").into());
            }
            Ok(())
        })
    }
}

// A panicking prerequisite must wake dependents before the parent joins them.
struct StopOnPanic<'a>(&'a Session);
impl Drop for StopOnPanic<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.stop();
        }
    }
}

#[derive(Default)]
pub struct Session {
    pub stopped: AtomicBool,
    callbacks: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl Session {
    pub fn on_stop(&self, callback: impl FnOnce() + Send + 'static) {
        let mut callbacks = self.callbacks.lock().unwrap();
        if self.stopped.load(Ordering::Acquire) {
            drop(callbacks);
            callback();
        } else {
            callbacks.push(Box::new(callback));
        }
    }
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        let callbacks = std::mem::take(&mut *self.callbacks.lock().unwrap());
        for stop in callbacks {
            stop();
        }
    }
}
