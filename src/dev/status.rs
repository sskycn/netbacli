//! Reduce supervisor events to a compact snapshot. Never serialize launch
//! arguments or environment variables into the session registry.
use super::store::{self, now};
use netba_build::Result;
use netba_dev::Workspace;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub id: String,
    pub run: String,
    pub root: PathBuf,
    #[serde(default)]
    pub environment: Option<String>,
    pub pid: u32,
    pub started_at: u64,
    pub running: bool,
    pub started: bool,
    pub wait: bool,
    pub initial_ready: bool,
    pub ready: bool,
    pub gateway: Option<String>,
    pub services: BTreeMap<String, Service>,
    pub error: Option<String>,
}
#[derive(Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub state: String,
    pub kind: String,
    pub port: Option<u16>,
    pub pid: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_pid: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<Value>,
    pub ready: bool,
    pub restarts: u64,
    #[serde(skip)]
    launched: bool,
    pub since: u64,
    pub last_error: Option<String>,
    pub depends_on: Vec<String>,
    pub probe: Option<String>,
    pub preview: Option<String>,
}
impl Snapshot {
    pub fn new(id: String, run: String, root: PathBuf, group: &Workspace) -> Self {
        let services = group
            .members
            .iter()
            .map(|m| {
                let p = &m.plan;
                let value = p.preview();
                let item = Service {
                    state: "pending".into(),
                    remote: value.get("remote").cloned(),
                    kind: value["type"].as_str().unwrap_or_default().into(),
                    port: p.port.map(|p| p.get()),
                    since: now(),
                    depends_on: serde_json::from_value(value["dependsOn"].clone())
                        .unwrap_or_default(),
                    probe: value["health"]["type"].as_str().map(String::from),
                    ..Default::default()
                };
                (p.name().to_owned(), item)
            })
            .collect();
        Self {
            id,
            run,
            root,
            environment: group.environment().map(str::to_owned),
            pid: std::process::id(),
            started_at: now(),
            running: true,
            started: false,
            wait: group.wait_requested(),
            initial_ready: false,
            ready: false,
            gateway: None,
            services,
            error: None,
        }
    }

    pub fn read(dir: &Path) -> Result<Self> {
        let mut snapshot: Self = store::get(dir, "state")?;
        if snapshot.running && store::lock(dir, "owner")?.is_some() {
            snapshot.end(Some("Session owner exited unexpectedly".into()));
        }
        Ok(snapshot)
    }
    pub fn end(&mut self, error: Option<String>) {
        self.running = false;
        self.ready = false;
        self.error = error;
        for item in self.services.values_mut() {
            item.ready = false;
            item.pid = None;
            item.remote_pid = None;
            if item.state != "failed" {
                item.state = "stopped".into();
            }
        }
    }

    pub fn update(&mut self, event: &Value) -> bool {
        let kind = event["event"].as_str().unwrap_or_default();
        let Some(item) = event["project"]
            .as_str()
            .and_then(|n| self.services.get_mut(n))
        else {
            match kind {
                "gateway" => self.gateway = event["url"].as_str().map(String::from),
                "sessionStarted" => self.started = true,
                "workspaceReady" => self.initial_ready = true,
                _ => return false,
            }
            return true;
        };
        let message = event["message"]
            .as_str()
            .map(|s| s.chars().take(1000).collect());
        match kind {
            "started" | "built" | "changed" | "warning" => return false,
            "synced" => {
                item.sync = Some(
                    serde_json::json!({"files":event["files"],"changed":event["changed"],"removed":event["removed"],"bytes":event["bytes"],"at":now()}),
                );
                return true;
            }
            "connecting" => {
                item.state = "connecting".into();
                item.pid = event["pid"].as_u64();
                item.ready = false;
            }
            "preview" => item.preview = event["url"].as_str().map(String::from),
            "running" | "restarted" => {
                item.restarts += u64::from(item.launched);
                item.launched = true;
                item.pid = event["pid"].as_u64();
                item.remote_pid = event["remotePid"].as_u64();
                item.ready = false;
                item.state = "running".into();
            }
            "ready" => {
                if item.kind == "netbaui" {
                    item.restarts += u64::from(item.launched);
                    item.launched = true;
                }
                item.ready = true;
                item.state = "ready".into();
            }
            "error" => {
                item.last_error = message;
                item.state = if item.ready { "ready" } else { "error" }.into();
            }
            "building" => item.state = "building".into(),
            "waiting" | "starting" | "stopped" | "retrying" | "failed" | "unhealthy" | "exited" => {
                if let Some(reason) = message {
                    item.last_error = Some(reason);
                }
                if kind != "waiting" || item.pid.is_none() {
                    item.pid = None;
                    item.remote_pid = None;
                    item.ready = false;
                }
                item.state = kind.into();
            }
            _ => return false,
        }
        item.since = now();
        self.ready = self.services.values().all(|s| s.ready);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stale_snapshot_cannot_claim_an_unrelated_live_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let owner = store::lock(dir, "owner").unwrap().unwrap();
        let s = Snapshot {
            id: "one".into(),
            run: "1".into(),
            root: dir.into(),
            environment: None,
            pid: std::process::id(),
            started_at: now(),
            running: true,
            started: true,
            wait: true,
            initial_ready: true,
            ready: true,
            gateway: None,
            services: BTreeMap::from([(
                "api".into(),
                Service {
                    state: "ready".into(),
                    pid: Some(123),
                    ready: true,
                    ..Default::default()
                },
            )]),
            error: None,
        };
        store::put(dir, "state", &s).unwrap();
        assert!(Snapshot::read(dir).unwrap().running);
        drop(owner);
        let state = Snapshot::read(dir).unwrap();
        assert!(!state.running && !state.ready && state.error.is_some());
        assert!(state.services["api"].pid.is_none());
    }
}
