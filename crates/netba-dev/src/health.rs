//! Direct loopback checks. All supervisors drive the same I/O runtime on
//! their own threads, including when the development gateway is disabled.
use http_body_util::Empty;
use hyper::{Uri, body::Bytes};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use netba_build::Result;
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, time::timeout};

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Tcp,
    Http,
    Mysql,
    Redis,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Health {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    interval_ms: u64,
    timeout_ms: u64,
    failures: u32,
}
impl Default for Health {
    fn default() -> Self {
        Self {
            kind: Kind::Tcp,
            path: None,
            interval_ms: 1000,
            timeout_ms: 1000,
            failures: 3,
        }
    }
}

pub(crate) struct Probe {
    pub config: Health,
    pub address: SocketAddr,
    uri: Option<Uri>,
}

impl Health {
    pub fn resolve(self, address: SocketAddr) -> Result<Probe> {
        if !address.ip().is_loopback() {
            return Err("Health checks require a loopback address".into());
        }
        if !(50..=60000).contains(&self.interval_ms)
            || !(1..=60000).contains(&self.timeout_ms)
            || !(1..=100).contains(&self.failures)
        {
            return Err(
                "Expected health intervalMs 50-60000, timeoutMs 1-60000 and failures 1-100".into(),
            );
        }
        let uri = match self.kind {
            kind if kind != Kind::Http && self.path.is_some() => {
                return Err("health.path requires type http".into());
            }
            Kind::Tcp | Kind::Mysql | Kind::Redis => None,
            Kind::Http => {
                let path = self.path.as_deref().unwrap_or("/");
                if !path.starts_with('/') || path.starts_with("//") || path.contains('#') {
                    return Err("Expected a local health path starting with /".into());
                }
                Some(
                    Uri::builder()
                        .scheme("http")
                        .authority(address.to_string())
                        .path_and_query(path)
                        .build()?,
                )
            }
        };
        Ok(Probe {
            config: self,
            address,
            uri,
        })
    }
}

pub(crate) struct Driver {
    runtime: Runtime,
    client: Client<HttpConnector, Empty<Bytes>>,
}
impl Driver {
    pub fn new() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        // A successful check must reach the current listener, not a pooled
        // connection from a previous generation. Never follow redirects.
        let client = Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(0)
            .build_http();
        Ok(Self { runtime, client })
    }

    fn check(&self, probe: &Probe, budget: Duration, stop: &AtomicBool) -> Result<()> {
        self.runtime.block_on(async {
            let request = async {
                if let Some(uri) = &probe.uri {
                    let response = self.client.get(uri.clone()).await?;
                    if !response.status().is_success() {
                        return Err(format!("HTTP {}", response.status()).into());
                    }
                } else {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut stream = tokio::net::TcpStream::connect(probe.address).await?;
                    // A Docker port forwarder can accept connections well before
                    // the database has finished initialization.
                    match probe.config.kind {
                        Kind::Redis => {
                            stream.write_all(b"PING\r\n").await?;
                            let mut reply = [0; 7];
                            stream.read_exact(&mut reply).await?;
                            if &reply != b"+PONG\r\n" {
                                return Err("Expected Redis PONG".into());
                            }
                        }
                        Kind::Mysql => {
                            let mut header = [0; 5];
                            stream.read_exact(&mut header).await?;
                            if header[3..] != [0, 10] {
                                return Err("Expected MySQL v10 greeting".into());
                            }
                        }
                        _ => {}
                    }
                }
                Ok(())
            };
            let mut check = std::pin::pin!(timeout(budget, request));
            loop {
                if let Ok(result) = timeout(Duration::from_millis(80), &mut check).await {
                    return result.map_err(|_| "Probe timed out")?;
                }
                if stop.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
            }
        })
    }
}

/// State is private to one process generation. A new PID never inherits
/// successful checks or transient failures from the previous process.
pub(crate) struct Monitor {
    next: Instant,
    deadline: Instant,
    failures: u32,
    last: String,
    pub ready_since: Option<Instant>,
}
impl Monitor {
    pub fn new(timeout_ms: u64) -> Self {
        let now = Instant::now();
        Self {
            next: now,
            deadline: now + Duration::from_millis(timeout_ms),
            failures: 0,
            last: String::new(),
            ready_since: None,
        }
    }

    /// True exactly once when the service becomes available.
    pub fn tick(
        &mut self,
        probe: &Probe,
        driver: &Driver,
        stop: &AtomicBool,
        attached: bool,
    ) -> Result<bool> {
        let now = Instant::now();
        let starting = self.ready_since.is_none();
        if starting && now >= self.deadline {
            return Err(format!("Readiness timeout: {}", self.last).into());
        }
        if !attached || now < self.next {
            return Ok(false);
        }
        let cfg = &probe.config;
        let mut budget = Duration::from_millis(cfg.timeout_ms);
        if starting {
            budget = budget.min(self.deadline - now);
        }
        let result = driver.check(probe, budget, stop);
        let after = Instant::now();
        if starting && after >= self.deadline {
            let reason = result
                .err()
                .map_or_else(|| "probe finished too late".to_owned(), |e| e.to_string());
            return Err(format!("Readiness timeout: {reason}").into());
        }
        self.next = after
            + Duration::from_millis(if starting && result.is_err() {
                cfg.interval_ms.min(100)
            } else {
                cfg.interval_ms
            });
        match result {
            Ok(()) => {
                self.failures = 0;
                if starting {
                    self.ready_since = Some(after);
                }
                Ok(starting)
            }
            Err(e) => {
                self.last = e.to_string();
                if !starting {
                    self.failures += 1;
                    if self.failures >= cfg.failures {
                        return Err(
                            format!("{} consecutive health failures: {e}", self.failures).into(),
                        );
                    }
                }
                Ok(false)
            }
        }
    }
}
