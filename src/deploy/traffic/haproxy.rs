//! One non-interactive Runtime API command per connection. No shell, DNS or
//! persistent management connection. Resolve CSV fields by name across versions.
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    backend: String,
    socket: Option<String>,
    address: Option<SocketAddr>,
    servers: HashMap<String, String>,
}

enum Endpoint {
    #[cfg(unix)]
    Unix(String),
    Tcp(SocketAddr),
}

pub(super) struct Backend {
    pub name: String,
    pub servers: Vec<String>,
    index: HashMap<String, usize>,
    endpoint: Endpoint,
    lock: File,
}

#[derive(Default)]
pub(super) struct Stats {
    pub weight: u32,
    pub ready: bool,
    pub busy: bool,
}

impl Backend {
    pub fn load(path: &str, targets: &[String]) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("Cannot open --lb file: {e}"))?;
        const LIMIT: u64 = 1024 * 1024;
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
        {
            return Err("Expected a regular --lb file up to 1 MiB".into());
        }
        let mut bytes = Vec::new();
        (&file)
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("--lb exceeds 1 MiB".into());
        }
        let config: Config =
            serde_json::from_slice(&bytes).map_err(|e| format!("Invalid --lb JSON: {e}"))?;
        let endpoint = match (config.socket, config.address) {
            #[cfg(unix)]
            (Some(path), None) if path.starts_with('/') && !path.contains('\0') => {
                Endpoint::Unix(path)
            }
            (None, Some(addr)) if addr.ip().is_loopback() && addr.port() != 0 => {
                Endpoint::Tcp(addr)
            }
            _ => {
                return Err(
                    "Expected one absolute Unix socket (Unix only) or loopback IP:port address"
                        .into(),
                );
            }
        };
        let safe = |s: &str| {
            s.starts_with(|c: char| c.is_ascii_alphanumeric())
                && s.len() <= 255
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        };
        if !safe(&config.backend) || config.servers.len() != targets.len() {
            return Err(
                "Expected a valid HAProxy backend and one server per deployment target".into(),
            );
        }
        let mut servers = Vec::new();
        let mut index = HashMap::new();
        for target in targets {
            let server = config
                .servers
                .get(target)
                .ok_or_else(|| format!("No HAProxy server for {target}"))?;
            if !safe(server) || index.insert(server.clone(), servers.len()).is_some() {
                return Err(format!("Invalid or duplicate HAProxy server for {target}"));
            }
            servers.push(server.clone());
        }
        Ok(Self {
            name: config.backend,
            servers,
            index,
            endpoint,
            lock: file,
        })
    }

    pub fn lock(&self) -> Result<(), String> {
        self.lock
            .try_lock()
            .map_err(|e| format!("Cannot lock --lb file: {e}"))
    }

    fn request(&self, command: &str, timeout: Duration) -> Result<String, String> {
        fn exchange(mut stream: impl Read + Write, command: &str) -> io::Result<String> {
            writeln!(stream, "{command}")?;
            const LIMIT: u64 = 8 * 1024 * 1024;
            let mut reply = String::new();
            stream.take(LIMIT + 1).read_to_string(&mut reply)?;
            if reply.len() as u64 > LIMIT {
                return Err(io::Error::other("HAProxy response exceeds 8 MiB"));
            }
            Ok(reply)
        }
        let timeout = timeout.min(Duration::from_secs(3));
        let send = || -> io::Result<String> {
            match &self.endpoint {
                #[cfg(unix)]
                Endpoint::Unix(path) => {
                    let stream = std::os::unix::net::UnixStream::connect(path)?;
                    stream.set_read_timeout(Some(timeout))?;
                    stream.set_write_timeout(Some(timeout))?;
                    exchange(stream, command)
                }
                Endpoint::Tcp(addr) => {
                    let stream = TcpStream::connect_timeout(addr, timeout)?;
                    stream.set_read_timeout(Some(timeout))?;
                    stream.set_write_timeout(Some(timeout))?;
                    exchange(stream, command)
                }
            }
        };
        send().map_err(|e| format!("HAProxy {command}: {e}"))
    }

    pub fn weight(&self, i: usize, value: u32, timeout: Duration) -> Result<(), String> {
        let cmd = format!("set weight {}/{} {value}", self.name, self.servers[i]);
        let reply = self.request(&cmd, timeout)?;
        if reply.trim().is_empty() {
            Ok(())
        } else {
            Err(format!(
                "HAProxy {cmd}: {}",
                reply.trim().chars().take(300).collect::<String>()
            ))
        }
    }

    pub fn stats(&self, timeout: Duration) -> Result<Vec<Stats>, String> {
        let csv = self.request("show stat", timeout)?;
        let mut lines = csv.lines();
        let invalid = "Invalid HAProxy show stat response";
        let header = lines
            .next()
            .and_then(|s| s.strip_prefix("# "))
            .ok_or(invalid)?;
        let column = |name: &str| {
            header
                .split(',')
                .position(|k| k == name)
                .ok_or_else(|| format!("Missing HAProxy column {name}"))
        };
        let [px, sv, kind, bck, status, weight, scur, qcur] = [
            "pxname", "svname", "type", "bck", "status", "weight", "scur", "qcur",
        ]
        .map(column);
        let (px, sv, kind, bck, status, weight, scur, qcur) =
            (px?, sv?, kind?, bck?, status?, weight?, scur?, qcur?);
        let user_weight = column("uweight").ok();
        let mut seen = vec![false; self.servers.len()];
        // A single show stat response can contain many unrelated backends.
        // Reuse the row buffer and skip unrelated proxies before splitting.
        let mut fields = Vec::new();
        let columns = header.split(',').count();
        let mut stats: Vec<_> = self.servers.iter().map(|_| Stats::default()).collect();
        for line in lines.filter(|l| !l.is_empty()) {
            if px == 0
                && line
                    .split_once(',')
                    .is_some_and(|(name, _)| name != self.name)
            {
                continue;
            }
            fields.clear();
            fields.extend(line.split(',').take(columns));
            let field = |i: usize| fields.get(i).copied().ok_or(invalid);
            if field(px)? != self.name || field(kind)? != "2" {
                continue;
            }
            let name = field(sv)?;
            let &i = self
                .index
                .get(name)
                .ok_or_else(|| format!("Unmapped HAProxy server {name}"))?;
            if seen[i] || field(bck)? != "0" {
                return Err(format!("Duplicate or backup HAProxy server {name}"));
            }
            seen[i] = true;
            let number = |i| field(i)?.parse::<u32>().map_err(|_| invalid);
            let effective = number(weight)?;
            let w = number(user_weight.unwrap_or(weight))?;
            if w > 256 {
                return Err(format!("Unsupported weight for {name}"));
            }
            stats[i] = Stats {
                weight: w,
                // A healthy server with runtime weight zero still reports
                // UP. Administrative DRAIN is operator-owned.
                ready: field(status)? == "UP" && w == effective,
                busy: number(scur)? != 0 || number(qcur)? != 0,
            };
        }
        if seen.contains(&false) {
            return Err(format!("Incomplete HAProxy backend {}", self.name));
        }
        Ok(stats)
    }
}
