//! One authenticated SSH channel per selected application. Destinations,
//! forwarded variables and reverse tunnels are operator decisions.
mod client;
mod sync;
mod worker;
pub use worker::serve;

use crate::{Development, Plan, WatchMode, environment::Vars, health::Health, watch};
use netba_build::{
    Kind, Result,
    development::{Recipe, transfer},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io::{Read, Write},
    num::NonZeroU16,
    path::PathBuf,
};

#[derive(Default, Clone)]
pub struct Options {
    pub destination: Option<String>,
    pub only: Vec<String>,
    pub bin: Option<String>,
    pub forward: Vec<String>,
    pub reverse: Vec<String>,
    pub env: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Config {
    port: Option<NonZeroU16>,
    forward: Vec<String>,
    include: Vec<String>,
    exclude: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Launch {
    scope: String,
    name: String,
    recipe: Recipe,
    port: Option<NonZeroU16>,
    health: Option<Health>,
    timeout: u64,
    mode: WatchMode,
    bin: Option<String>,
    script: Option<String>,
    vars: Vars,
}

#[derive(Serialize, Clone, Copy)]
struct Mapping {
    local: u16,
    remote: u16,
}
impl Mapping {
    fn parse(value: &str) -> Result<Self> {
        let (local, remote) = value.split_once(':').ok_or("Expected LOCAL:REMOTE ports")?;
        Ok(Self {
            local: local.parse::<NonZeroU16>()?.get(),
            remote: remote.parse::<NonZeroU16>()?.get(),
        })
    }
}

pub(crate) struct Remote {
    host: String,
    base: String,
    executable: String,
    forward: Vec<Mapping>,
    reverse: Vec<Mapping>,
    filter: watch::Filter,
    private: Vec<PathBuf>,
    launch: Launch,
}

impl Options {
    pub fn selected(&self, name: Option<&str>, kind: Kind) -> bool {
        self.destination.is_some()
            && kind != Kind::Netbaui
            && (self.only.is_empty() || name.is_some_and(|n| self.only.iter().any(|s| s == n)))
    }

    pub fn validate(&self, dev: Development) -> Result<Development> {
        let plans: Vec<&Plan> = match &dev {
            Development::Single(p) => vec![p],
            Development::Workspace(w) => w.members.iter().map(|m| &m.plan).collect(),
        };
        let remotes: Vec<_> = plans.iter().filter(|p| p.remote.is_some()).collect();
        if self.destination.is_none() {
            if !self.only.is_empty()
                || !self.forward.is_empty()
                || !self.reverse.is_empty()
                || !self.env.is_empty()
                || self.bin.is_some()
            {
                return Err("Remote options require --remote".into());
            }
            return Ok(dev);
        }
        if remotes.is_empty() || (!self.only.is_empty() && self.only.len() != remotes.len()) {
            return Err("Expected selected external applications for --remote-only".into());
        }
        if remotes.len() != 1 && (!self.forward.is_empty() || !self.reverse.is_empty()) {
            return Err("CLI forwards require one remote application".into());
        }
        let mut ports = BTreeSet::new();
        let mut listeners = BTreeSet::new();
        if let Development::Workspace(w) = &dev
            && let Some(port) = w.gateway_port()
        {
            ports.insert(port);
        }
        for p in plans {
            if let Some(port) = p.port
                && !ports.insert(port.get())
            {
                return Err(format!("Duplicate dev port {port}").into());
            }
            let Some(remote) = &p.remote else { continue };
            for m in &remote.forward {
                if !ports.insert(m.local) {
                    return Err(format!("Duplicate forwarded port {}", m.local).into());
                }
            }
            for port in remote
                .launch
                .port
                .map(NonZeroU16::get)
                .into_iter()
                .chain(remote.reverse.iter().map(|m| m.remote))
            {
                if !listeners.insert(port) {
                    return Err(format!("Duplicate remote port {port}").into());
                }
            }
        }
        Ok(dev)
    }
}

impl Remote {
    pub fn new(
        plan: &Plan,
        opts: &Options,
        config: Config,
        recipe: Recipe,
        bin: Option<String>,
        script: Option<String>,
        private: Vec<PathBuf>,
    ) -> Result<Self> {
        let (host, base) = transfer::destination(
            opts.destination
                .as_deref()
                .ok_or("Missing remote destination")?,
        )?;
        let executable = opts.bin.as_deref().unwrap_or("netba");
        if executable != "netba" && !transfer::absolute(executable) {
            return Err("Expected an absolute --remote-bin path".into());
        }
        if config.port.is_some() && plan.port.is_none() {
            return Err("remote.port requires a local application port".into());
        }
        let forward = opts
            .forward
            .iter()
            .chain(&config.forward)
            .map(|s| Mapping::parse(s))
            .collect::<Result<Vec<_>>>()?;
        let reverse = opts
            .reverse
            .iter()
            .map(|s| Mapping::parse(s))
            .collect::<Result<Vec<_>>>()?;
        if forward.len() + reverse.len() > 32 {
            return Err("Too many SSH forwards".into());
        }
        let mut vars = Vars::new();
        for key in &opts.env {
            let value = plan
                .vars
                .get(key)
                .ok_or_else(|| format!("Missing configured variable {key}"))?;
            vars.insert(key.clone(), value.clone());
        }
        if let Some(env) = &plan.environment {
            vars.insert("NETBA_ENV".into(), env.clone());
        }
        let mut hash = Sha256::new();
        hash.update(plan.root().as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(plan.name());
        hash.update([0]);
        hash.update(plan.environment.as_deref().unwrap_or_default());
        let scope = format!(
            "{:016x}",
            u64::from_be_bytes(hash.finalize()[..8].try_into().unwrap())
        );
        let filter = sync::patterns(
            &config.include,
            &[plan.ignore.clone(), config.exclude].concat(),
        )?;
        let launch = Launch {
            scope,
            name: plan.name().into(),
            recipe,
            port: config.port.or(plan.port),
            health: plan.service.probe.as_ref().map(|p| p.config.clone()),
            timeout: plan.service.timeout_ms,
            mode: plan.mode,
            bin,
            script,
            vars,
        };
        Ok(Self {
            host: host.into(),
            base: base.into(),
            executable: executable.into(),
            forward,
            reverse,
            filter,
            private,
            launch,
        })
    }

    pub fn dependency(&mut self, key: &str, local: u16) {
        if let Some(mapping) = self.reverse.iter().find(|m| m.local == local) {
            self.launch
                .vars
                .insert(format!("NETBA_SERVICE_{key}_HOST"), "127.0.0.1".into());
            self.launch.vars.insert(
                format!("NETBA_SERVICE_{key}_PORT"),
                mapping.remote.to_string(),
            );
        }
    }
    fn mappings(&self, plan: &Plan) -> impl Iterator<Item = Mapping> + '_ {
        plan.port
            .zip(self.launch.port)
            .map(|(l, r)| Mapping {
                local: l.get(),
                remote: r.get(),
            })
            .into_iter()
            .chain(self.forward.iter().copied())
    }
    pub fn preview(&self, plan: &Plan) -> Value {
        json!({"host":self.host,"directory":format!("{}/.netba-dev/{}/src",self.base,self.launch.scope),
            "forward":self.mappings(plan).collect::<Vec<_>>(),"reverse":self.reverse,
            "envKeys":self.launch.vars.keys().collect::<Vec<_>>()})
    }

    fn args(&self, plan: &Plan, doctor: bool) -> Vec<String> {
        let mut args = vec![
            "-T",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=8",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=3",
            "-oExitOnForwardFailure=yes",
            "-oForwardAgent=no",
            "-oControlPath=none",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        if !doctor {
            for m in self.mappings(plan) {
                args.extend([
                    "-L".into(),
                    format!("127.0.0.1:{}:127.0.0.1:{}", m.local, m.remote),
                ]);
            }
            for m in &self.reverse {
                args.extend([
                    "-R".into(),
                    format!("127.0.0.1:{}:127.0.0.1:{}", m.remote, m.local),
                ]);
            }
        }
        let mode = if doctor { "__probe-v1" } else { "__remote-v1" };
        args.extend([
            "--".into(),
            self.host.clone(),
            format!("cd {} && exec {} dev {mode}", self.base, self.executable),
        ]);
        args
    }
}

impl Plan {
    pub fn remote_doctor(&self) -> Option<netba_build::DoctorReport> {
        let remote = self.remote.as_ref()?;
        let args = remote.args(self, true);
        let mut report = netba_build::DoctorReport::new(vec![]);
        report.workspace_tool(
            self.root(),
            "ssh",
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        report.projects[0].name = self.name().into();
        report.projects[0].kind = self.app()?.kind;
        Some(report)
    }

    pub(crate) fn check_forwards(&self) -> Result<()> {
        if let Some(remote) = &self.remote {
            for m in &remote.forward {
                std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, m.local))
                    .map_err(|e| format!("Cannot forward local port {}: {e}", m.local))?;
            }
        }
        Ok(())
    }
}

const LIMIT: usize = 32 * 1024 * 1024;
fn send(out: &mut impl Write, data: &impl Serialize) -> Result<()> {
    transfer::field(out, &serde_json::to_vec(data)?, LIMIT)?;
    out.flush()?;
    Ok(())
}
fn receive<T: serde::de::DeserializeOwned>(input: &mut impl Read) -> Result<T> {
    Ok(serde_json::from_slice(&transfer::bytes(input, LIMIT)?)?)
}
