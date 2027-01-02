//! Shared by application releases, UI sites and explicit SSH rollbacks.
//! The service and health endpoint always come from the operator.
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use url::Url;

pub const HELP: &str = "netba deploy HOST:/ROOT [--release DIR [--only MEMBER] [--target TARGET]]
netba rollback HOST:/ROOT RELEASE_ID
  --service UNIT              Restart systemd service and check active state
  --service-scope system|user Choose system (default) or user manager
  --restart-timeout SECONDS   Limit each service operation (default 30)
  --health-url URL            Require HTTP 2xx on the remote loopback interface
  --health-timeout SECONDS    Readiness deadline per version (default 30)
  --health-interval SECONDS   Delay between probes (default 1)
  --connect-timeout SECONDS   SSH connection limit (default 15)
  --timeout SECONDS           Total client limit (default 300)
  --check                     Preview without SSH
  --json                      Print one structured result
Service or health failures automatically restore the previous version.
Without --release, deploy uses the NetbaUI static site. See netba ui --help.";

#[derive(Default)]
pub struct Options {
    connect: Option<u32>,
    total: Option<u32>,
    service: Option<String>,
    scope: Option<String>,
    restart: Option<u32>,
    health: Option<String>,
    timeout: Option<u32>,
    interval: Option<u32>,
}

pub fn recognizes(key: &str) -> bool {
    matches!(
        key,
        "--connect-timeout"
            | "--timeout"
            | "--service"
            | "--service-scope"
            | "--restart-timeout"
            | "--health-url"
            | "--health-timeout"
            | "--health-interval"
    )
}

impl Options {
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let seconds = || {
            value
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("Expected positive seconds for {key}"))
        };
        match key {
            "--connect-timeout" => self.connect = Some(seconds()?),
            "--timeout" => self.total = Some(seconds()?),
            "--restart-timeout" => self.restart = Some(seconds()?),
            "--health-timeout" => self.timeout = Some(seconds()?),
            "--health-interval" => self.interval = Some(seconds()?),
            "--service" => {
                let name = value.strip_suffix(".service").unwrap_or(value);
                if !name.starts_with(|c: char| c.is_ascii_alphanumeric())
                    || name.len() + ".service".len() > 255
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.@:-".contains(&b))
                    || name.matches('@').count() > 1
                    || name.ends_with('@')
                {
                    return Err("Expected one concrete systemd service name".into());
                }
                self.service = Some(format!("{name}.service"));
            }
            "--service-scope" if matches!(value, "user" | "system") => {
                self.scope = Some(value.into())
            }
            "--service-scope" => return Err("Expected --service-scope system or user".into()),
            "--health-url" => self.health = Some(endpoint(value)?),
            _ => return Err(format!("Unknown deployment flag {key}")),
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.service.is_none() && (self.scope.is_some() || self.restart.is_some()) {
            return Err("--service-scope and --restart-timeout require --service".into());
        }
        if self.health.is_none() && (self.timeout.is_some() || self.interval.is_some()) {
            return Err("--health-timeout and --health-interval require --health-url".into());
        }
        Ok(())
    }

    pub fn deadline(&self) -> Instant {
        Instant::now() + Duration::from_secs(self.total.unwrap_or(300) as u64)
    }

    pub(super) fn connect(&self) -> u32 {
        self.connect.unwrap_or(15)
    }
    fn scope(&self) -> &str {
        self.scope.as_deref().unwrap_or("system")
    }
    fn restart(&self) -> u32 {
        self.restart.unwrap_or(30)
    }
    fn timeout(&self) -> u32 {
        self.timeout.unwrap_or(30)
    }
    fn interval(&self) -> u32 {
        self.interval.unwrap_or(1)
    }
    fn enabled(&self) -> bool {
        self.service.is_some() || self.health.is_some()
    }

    pub(super) fn arguments(&self) -> String {
        if !self.enabled() {
            return String::new();
        }
        format!(
            " {} {} {} {} {} {}",
            self.service.as_deref().unwrap_or("-"),
            self.scope(),
            self.restart(),
            quote(self.health.as_deref().unwrap_or("-")),
            self.timeout(),
            self.interval()
        )
    }

    pub fn report(&self, mut result: Value) -> Value {
        if self.enabled() {
            let mut policy = json!({"autoRollback":true});
            if let Some(unit) = &self.service {
                policy["service"] = json!(unit);
                policy["serviceScope"] = json!(self.scope());
                policy["restartTimeout"] = json!(self.restart());
            }
            if let Some(url) = &self.health {
                policy["healthUrl"] = json!(url);
                policy["healthTimeout"] = json!(self.timeout());
                policy["healthInterval"] = json!(self.interval());
            }
            result["activation"] = policy;
        }
        result
    }
}

pub(super) fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn endpoint(raw: &str) -> Result<String, String> {
    let invalid = "Expected a loopback HTTP(S) health URL without credentials, query or fragment";
    let url = Url::parse(raw).map_err(|_| invalid)?;
    if raw.len() > 2048
        || raw.chars().any(char::is_control)
        || raw.contains('\\')
        || !matches!(url.scheme(), "http" | "https")
        || !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(invalid.into());
    }
    Ok(url.into())
}
