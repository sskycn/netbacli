//! One supervisor per selected member. Runtime selection is independent
//! from the build graph. Only native compilers hold a shared job slot.
use crate::{
    Options, Plan, Settings,
    gateway::{Gateway, Rule},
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
#[serde(default, deny_unknown_fields)]
struct Config {
    host: Option<String>,
    port: Option<NonZeroU16>,
    debounce: Option<u64>,
    jobs: Option<usize>,
    gateway: Option<bool>,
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
}

fn ip(host: Option<&str>) -> Result<IpAddr> {
    match host.unwrap_or("127.0.0.1") {
        "localhost" => Ok(std::net::Ipv4Addr::LOCALHOST.into()),
        host => host
            .parse()
            .map_err(|_| "Expected an IP address or localhost".into()),
    }
}

impl Workspace {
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
        let names: BTreeSet<_> = projects.iter().filter_map(Project::name).collect();
        let mut seen = BTreeSet::new();
        for name in selection.only.iter().chain(&selection.exclude) {
            if !names.contains(name.as_str()) || !seen.insert(name) {
                return Err(
                    format!("Unknown, duplicate or conflicting project selection: {name}").into(),
                );
            }
        }
        let mut members = Vec::new();
        let mut targets = BTreeMap::new();
        let mut frontend = None;
        let mut backend = None;
        let mut next_front = 5173u16;
        let mut next_back = 9000u16;
        let mut ports = BTreeSet::new();
        for mut project in projects {
            let mut settings = Settings::read(&mut project)?;
            let name = project.name().ok_or("Expected member name")?.to_owned();
            let role = settings.role.unwrap_or_else(|| {
                if project.server() || matches!(project.kind, Kind::Go | Kind::Rust) {
                    Role::Backend
                } else {
                    Role::Frontend
                }
            });
            let selected = selection.role.is_none_or(|wanted| wanted == role)
                && (selection.only.is_empty() || selection.only.contains(&name))
                && !selection.exclude.contains(&name);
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
            let mut plan = Options {
                host: Some(host.to_string()),
                no_watch: opts.no_watch,
                debounce,
                ..Default::default()
            }
            .member(project, settings)
            .map_err(|e| format!("{name}: {e}"))?;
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
            Some(Gateway::new(address, rules, &targets)?)
        } else {
            None
        };
        Ok(Self {
            members,
            gateway,
            jobs,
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
        json!({"type":"workspace","projects":projects,"jobs":self.jobs,"gateway":self.gateway})
    }

    pub fn run(
        self,
        session: &Session,
        emit: impl Fn(Value) + Sync,
        ui: impl Fn(&Plan) -> Result<()> + Sync,
    ) -> Result<()> {
        // Fail before launching any code if an endpoint is already occupied.
        let bound = self
            .gateway
            .map(|g| g.bind().map(|socket| (g, socket)))
            .transpose()?;
        for member in &self.members {
            if let Some(addr) = member.address {
                TcpListener::bind(addr).map_err(|e| {
                    format!("{} cannot bind {addr}: {e}", member.plan.launcher.name)
                })?;
            }
        }
        let slots = crate::engine::Slots::new(self.jobs);
        let run = |plan: Plan| -> Result<()> {
            let name = plan.launcher.name.clone();
            let result = if plan.launcher.kind == Kind::Netbaui {
                ui(&plan)
            } else {
                plan.supervise_with(&session.stopped, &emit, Some(&slots))
            };
            if let Err(e) = result {
                session.stop();
                return Err(format!("{name}: {e}").into());
            }
            Ok(())
        };
        thread::scope(|scope| -> Result<()> {
            let mut services = Vec::new();
            for m in self.members {
                let service = &run;
                let plan = m.plan;
                match thread::Builder::new().spawn_scoped(scope, move || service(plan)) {
                    Ok(job) => services.push(job),
                    Err(e) => {
                        session.stop();
                        return Err(e.into());
                    }
                }
            }
            let gateway = if let Some((g, listener)) = bound {
                let url = format!("http://{}/", g.address);
                let handle = thread::Builder::new()
                    .spawn_scoped(scope, move || {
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
