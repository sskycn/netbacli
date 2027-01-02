//! Attached Docker CLI processes share supervision, output and retries with
//! applications. Each generation owns a private CID file, never a name lookup.
use crate::{
    Plan, Target, WatchMode,
    environment::Environment,
    health::Health,
    lifecycle::{self, Restart},
    process::Process,
};
use netba_build::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    num::NonZeroU16,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Mysql,
    Redis,
    Docker,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Config {
    #[serde(rename = "type")]
    kind: Kind,
    image: Option<String>,
    port: Option<NonZeroU16>,
    container_port: Option<NonZeroU16>,
    env: Option<Value>,
    env_file: Option<String>,
    #[serde(default)]
    command: Vec<String>,
    persist: Option<bool>,
    data_dir: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    restart: Option<Restart>,
    health: Option<Value>,
    pub ready_timeout_ms: Option<u64>,
}

pub(crate) struct Container {
    pub name: String,
    pub root: PathBuf,
    pub kind: Kind,
    image: String,
    publish: String,
    id: String,
    mount: Option<String>,
    command: Vec<String>,
}

pub fn validate_name(name: &str) -> Result<()> {
    netba_build::component(name)?;
    if name.len() > 63 || name.contains('+') {
        return Err("Invalid Docker service name".into());
    }
    Ok(())
}

impl Config {
    pub fn plan(
        self,
        name: &str,
        env: &Environment,
        timeout: Option<u64>,
        defaults: Restart,
        no_restart: bool,
    ) -> Result<Plan> {
        let (image, port, directory, health) = match self.kind {
            Kind::Mysql => ("mysql:8.4", 3306, Some("/var/lib/mysql"), "mysql"),
            Kind::Redis => ("redis:7-alpine", 6379, Some("/data"), "redis"),
            Kind::Docker => ("", 0, None, "tcp"),
        };
        let image = self.image.unwrap_or_else(|| image.into());
        if !image
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            || !image
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"./_:-@".contains(&b))
        {
            return Err("Expected Docker image reference".into());
        }
        let inside = self
            .container_port
            .or(NonZeroU16::new(port))
            .ok_or("Expected containerPort")?;
        let port = self.port.unwrap_or(inside);
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], port.get()));
        let mut probe = self.health.unwrap_or_else(|| json!({}));
        probe
            .as_object_mut()
            .ok_or("Expected service health object")?
            .entry("type")
            .or_insert(json!(health));
        let probe = serde_json::from_value::<Health>(probe)?.resolve(address)?;
        let vars = env.vars(&env.root, self.env_file.as_deref(), self.env, true)?;
        if matches!(self.kind, Kind::Mysql)
            && vars.get("MYSQL_ROOT_PASSWORD").is_none_or(String::is_empty)
        {
            return Err("MySQL requires MYSQL_ROOT_PASSWORD in service env or envFile".into());
        }
        let mut hash = Sha256::new();
        hash.update(env.root.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(env.name.as_deref().unwrap_or_default());
        let scope = u64::from_be_bytes(hash.finalize()[..8].try_into().unwrap());
        let id = format!("netba-{scope:016x}-{name}");
        let directory = self.data_dir.or_else(|| directory.map(String::from));
        let mount = if self.persist.unwrap_or(directory.is_some()) {
            let dir = directory.ok_or("Persistent container requires dataDir")?;
            if !dir.starts_with('/')
                || dir.len() < 2
                || dir.contains("..")
                || dir.contains(',')
                || dir.contains(char::is_control)
            {
                return Err("Expected absolute container dataDir".into());
            }
            Some(format!("type=volume,source={id}-data,target={dir}"))
        } else {
            None
        };
        let mut policy = self.restart.unwrap_or(defaults).validate()?;
        if no_restart {
            policy.max_retries = 0;
        }
        let timeout_ms = lifecycle::timeout(timeout.or(Some(120000)))?;
        let target = Target::Container(Container {
            name: name.into(),
            root: env.root.clone(),
            kind: self.kind,
            image,
            id,
            mount,
            publish: format!("127.0.0.1:{port}:{inside}"),
            command: self.command,
        });
        Ok(Plan {
            remote: None,
            changes: None,
            target,
            vars,
            environment: env.name.clone(),
            host: Some("127.0.0.1".into()),
            port: Some(port),
            mode: WatchMode::Off,
            debounce: 0,
            patterns: vec![],
            ignore: vec![],
            filter: None,
            log: None,
            service: lifecycle::Service {
                dependencies: vec![],
                available: Default::default(),
                required: false,
                level: 0,
                probe: Some(probe),
                timeout_ms,
                restart: Some(policy),
            },
        })
    }
}

impl Container {
    pub fn describe(&self, value: &mut Value) {
        value["container"] = json!({"image":self.image,"name":self.id,"publish":self.publish,
            "volume":self.mount.as_ref().map(|_|format!("{}-data",self.id))});
    }

    pub fn launch(&self, plan: &Plan) -> Result<(Process, Lease)> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let lease = Lease {
            dir: builder.prefix("netba-container-").tempdir()?,
            id: None,
            closed: false,
        };
        let mut cmd = Command::new("docker");
        cmd.current_dir(&self.root)
            .stdout(io::stderr())
            .args(["run", "--rm", "--sig-proxy=false", "--cidfile"])
            .arg(lease.cidfile())
            .args([
                "--name",
                &self.id,
                "--label",
                "io.netba.dev=true",
                "--publish",
                &self.publish,
            ]);
        if let Some(mount) = &self.mount {
            cmd.args(["--mount", mount]);
        }
        if !plan.vars.is_empty() {
            // Values must not enter argv or configure the Docker client itself.
            let path = lease.dir.path().join("env");
            let mut file = fs::File::create_new(&path)?;
            for (key, value) in &plan.vars {
                writeln!(file, "{key}={value}")?;
            }
            cmd.arg("--env-file").arg(path);
        }
        cmd.arg(&self.image).args(&self.command);
        let process = Process::launch(&mut cmd, &self.name, plan.log.as_ref(), false)
            .map_err(|e| format!("Cannot start docker: {e}"))?;
        Ok((process, lease))
    }
}

pub(crate) struct Lease {
    dir: tempfile::TempDir,
    id: Option<String>,
    closed: bool,
}
impl Lease {
    fn cidfile(&self) -> PathBuf {
        self.dir.path().join("cid")
    }
    pub fn attached(&mut self) -> bool {
        if self.id.is_none() {
            self.id = self.read_id();
            if self.id.is_some() {
                let _ = fs::remove_file(self.dir.path().join("env"));
            }
        }
        self.id.is_some()
    }
    fn read_id(&self) -> Option<String> {
        let text = fs::read_to_string(self.cidfile()).ok()?;
        let id = text.trim();
        (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_owned())
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let Some(id) = self.id.take().or_else(|| self.read_id()) else {
            return Ok(());
        };
        self.closed = true;
        // --rm handles exits and deletes anonymous volumes. Named volumes survive.
        let mut cmd = Command::new("docker");
        cmd.args(["stop", "--time", "5", &id])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut stop = Process::launch(&mut cmd, "docker", None, false)?;
        let start = Instant::now();
        loop {
            if let Some(status) = stop.status()? {
                if status.success() {
                    return Ok(());
                }
                return Err(
                    format!("Docker stop failed for {id} ({status}). Check docker ps").into(),
                );
            }
            if start.elapsed() >= Duration::from_secs(7) {
                return Err(format!("Docker stop timed out for {id}. Check docker ps").into());
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
