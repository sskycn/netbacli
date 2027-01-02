//! One manifest, one transport archive and bounded SSH batches. Every host
//! guards its own predecessor. No cluster-wide lock or resident agent.
use super::{Options, Payload, RemoteError, activate, destination, validate_id};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    ops::Range,
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime},
};

pub(crate) struct Plan<'a> {
    options: &'a Options,
    targets: Vec<String>,
    size: usize,
    canaries: usize,
    batches: Vec<Range<usize>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Node<'a> {
    target: &'a str,
    batch: usize,
    canary: bool,
    status: &'static str,
    previous: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rollback: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rollback_error: Option<String>,
    #[serde(skip)]
    token: String,
}

fn inventory(file: &str) -> Result<Vec<String>, String> {
    const LIMIT: u64 = 1024 * 1024;
    let mut text = String::new();
    File::open(file)
        .and_then(|f| f.take(LIMIT + 1).read_to_string(&mut text))
        .map_err(|e| format!("NB5002 Cannot read --hosts {file}: {e}"))?;
    if text.len() as u64 > LIMIT {
        return Err("NB5002 Host list exceeds 1 MiB".into());
    }
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

fn canaries(value: Option<&str>, count: usize) -> Result<usize, String> {
    let Some(value) = value else { return Ok(0) };
    let invalid = "NB5002 Expected --canary N or P% selecting at least one node and leaving at least one for promotion";
    let n = if let Some(pct) = value.strip_suffix('%') {
        let fraction = pct
            .parse::<usize>()
            .ok()
            .filter(|v| (1..100).contains(v))
            .ok_or(invalid)?;
        (count * fraction).div_ceil(100)
    } else {
        value.parse().map_err(|_| invalid)?
    };
    if n == 0 || n >= count {
        return Err(invalid.into());
    }
    Ok(n)
}

impl<'a> Plan<'a> {
    pub fn new<'b>(
        targets: impl Iterator<Item = &'b str>,
        options: &'a Options,
    ) -> Result<Self, String> {
        let mut targets: Vec<_> = targets.map(str::to_owned).collect();
        if let Some(path) = &options.hosts {
            if !targets.is_empty() {
                return Err("NB5002 Use either --hosts or positional destinations".into());
            }
            targets = inventory(path)?;
        }
        if targets.is_empty() {
            return Err("NB5002 Expected at least one deployment destination".into());
        }
        let mut seen = HashSet::new();
        for target in &targets {
            let (host, root) = destination(target)?;
            let machine = host.rsplit('@').next().unwrap().to_ascii_lowercase();
            if !seen.insert((machine, root)) {
                return Err(format!("NB5002 Duplicate deployment destination {target}"));
            }
        }
        let canaries = canaries(options.canary.as_deref(), targets.len())?;
        let size = options.batch_size.unwrap_or(1);
        // Do not mix canaries with regular hosts, even across a partial batch.
        let mut batches = Vec::new();
        for group in [0..canaries, canaries..targets.len()] {
            let end = group.end;
            for i in group.step_by(size) {
                batches.push(i..(i + size).min(end));
            }
        }
        Ok(Self {
            options,
            targets,
            size,
            canaries,
            batches,
        })
    }

    pub fn cluster(&self) -> bool {
        self.targets.len() > 1 || self.options.hosts.is_some()
    }

    pub fn run(
        &self,
        id: &str,
        payload: Option<Payload<'_>>,
        deadline: Instant,
    ) -> Result<Value, String> {
        if !self.cluster() {
            let remote = destination(&self.targets[0])?;
            let previous = payload
                .map(|p| activate(remote, id, p, None, self.options, deadline))
                .transpose()
                .map_err(|e| e.message)?;
            return Ok(self
                .options
                .report(json!({"release":id,"previous":previous,"activated":payload.is_some()})));
        }
        let seed = format!("{id}:{}:{:?}", std::process::id(), SystemTime::now());
        let mut nodes = vec![];
        for (batch, range) in self.batches.iter().enumerate() {
            for i in range.clone() {
                nodes.push(Node {
                    target: &self.targets[i],
                    batch: batch + 1,
                    canary: i < self.canaries,
                    status: if payload.is_some() {
                        "skipped"
                    } else {
                        "planned"
                    },
                    previous: None,
                    error: None,
                    rollback: None,
                    rollback_error: None,
                    token: netba_release::bundle::digest(format!("{seed}:{i}").as_bytes()),
                });
            }
        }
        let failed = if let Some(payload) = payload {
            let (cancel, stop) = mpsc::sync_channel(1);
            ctrlc::set_handler(move || {
                let _ = cancel.try_send(());
            })
            .map_err(|e| format!("NB8003 Cannot register rollout cancellation: {e}"))?;
            !self.execute(&mut nodes, id, payload, stop)
        } else {
            false
        };
        let mut result = self.options.report(json!({
            "release":id,"activated":payload.is_some()&&!failed,
            "strategy":if self.canaries==0 {"rolling"} else {"canary"},
            "batchSize":self.size,"batchDelay":self.options.batch_delay.unwrap_or_default(),
            "canary":self.canaries,"canaryWait":if self.canaries>0 {self.options.canary_wait.or(self.options.batch_delay).unwrap_or_default()} else {0},
            "autoRollback":true,"nodes":nodes,
        }));
        if failed {
            let cause = nodes
                .iter()
                .find_map(|node| {
                    node.error.as_ref().map(|message| {
                        format!(
                            "failed on {}: {}",
                            node.target,
                            message.trim_start_matches("NB8003 ")
                        )
                    })
                })
                .unwrap_or_else(|| "interrupted".into());
            let incomplete = nodes.iter().filter(|n| n.rollback_error.is_some()).count();
            let message = format!("NB8003 Rollout {cause}. Unconfirmed recoveries: {incomplete}");
            result["error"] = json!(netba_tools::diagnostic::Issue::new(
                message, "error", "NB8003"
            ));
        }
        Ok(result)
    }

    fn execute(
        &self,
        nodes: &mut [Node<'_>],
        id: &str,
        payload: Payload<'_>,
        stop: mpsc::Receiver<()>,
    ) -> bool {
        let cancelled = |delay: Option<u32>| match delay {
            Some(seconds) if seconds > 0 => stop
                .recv_timeout(Duration::from_secs(seconds.into()))
                .is_ok(),
            _ => stop.try_recv().is_ok(),
        };
        let mut attempted = 0;
        for range in &self.batches {
            let delay = if range.start != 0 && range.start != self.canaries {
                self.options.batch_delay
            } else {
                None
            };
            if cancelled(delay) {
                break;
            }
            attempted += 1;
            if !self.batch(&mut nodes[range.clone()], id, payload) {
                break;
            }
            if range.end == self.canaries {
                if cancelled(self.options.canary_wait.or(self.options.batch_delay)) {
                    break;
                }
                if !nodes[..self.canaries]
                    .chunks_mut(self.size)
                    .all(|group| !cancelled(None) && self.batch(group, id, Payload::Observe))
                {
                    break;
                }
            }
            if range.end == nodes.len() && !cancelled(None) {
                return true;
            }
        }
        // Join the failed batch before compensating. A recovery error on one
        // host must never prevent attempts on the other hosts.
        for affected in self.batches[..attempted].iter().rev() {
            self.batch(&mut nodes[affected.clone()], id, Payload::Undo);
        }
        false
    }

    fn batch(&self, nodes: &mut [Node<'_>], id: &str, op: Payload<'_>) -> bool {
        let work = |node: &Node<'_>| {
            if matches!(op, Payload::Undo) {
                if node.rollback == Some("notRequired") {
                    return Ok(("notRequired", String::new()));
                }
                if node.previous.as_deref() == Some(id) {
                    return Ok(("unchanged", id.to_owned()));
                }
            }
            let reply = activate(
                destination(node.target)?,
                id,
                op,
                Some(&node.token),
                self.options,
                self.options.deadline(),
            )?;
            receipt(&reply, op, id)
        };
        let results = parallel(nodes, work);
        let mut ok = true;
        for (node, result) in nodes.iter_mut().zip(results) {
            match (op, result) {
                (Payload::Undo, Ok(("notRequired", _))) => (),
                (Payload::Undo, Ok((state, prev))) => {
                    node.rollback = Some(state);
                    node.previous = Some(prev);
                }
                (Payload::Undo, Err(e)) => {
                    node.rollback = Some("unconfirmed");
                    node.rollback_error = Some(e.message);
                }
                (_, Err(e)) => {
                    node.status = "failed";
                    if e.rejected && !matches!(op, Payload::Observe) {
                        node.rollback = Some("notRequired");
                    }
                    node.error = Some(e.message);
                    ok = false;
                }
                (Payload::Observe, Ok(_)) => (),
                (_, Ok((state, previous))) => {
                    node.status = state;
                    node.previous = Some(previous);
                }
            }
        }
        ok
    }
}

type Receipt = Result<(&'static str, String), RemoteError>;

fn receipt(reply: &str, op: Payload<'_>, id: &str) -> Receipt {
    let invalid = || "NB8003 Invalid SSH rollout receipt".to_owned();
    let (status, prev) = reply.split_once(':').ok_or_else(invalid)?;
    if prev != "-" {
        validate_id(prev).map_err(|_| invalid())?;
    }
    let status = match (op, status) {
        (Payload::Observe, "verified") => "verified",
        (Payload::Undo, "restored") => "restored",
        (Payload::Undo, "unchanged") if prev == id => "unchanged",
        (Payload::Observe | Payload::Undo, _) => return Err(invalid().into()),
        (_, "activated") if prev == id => "unchanged",
        (_, "activated") => "activated",
        _ => return Err(invalid().into()),
    };
    Ok((
        status,
        if prev == "-" {
            String::new()
        } else {
            prev.to_owned()
        },
    ))
}

fn parallel(nodes: &[Node<'_>], work: impl Fn(&Node<'_>) -> Receipt + Sync) -> Vec<Receipt> {
    if nodes.len() == 1 {
        return vec![work(&nodes[0])];
    }
    thread::scope(|scope| {
        let workers: Vec<_> = nodes
            .iter()
            .map(|node| thread::Builder::new().spawn_scoped(scope, || work(node)))
            .collect();
        workers
            .into_iter()
            .map(|worker| match worker {
                Ok(handle) => handle
                    .join()
                    .unwrap_or_else(|_| Err("Deployment worker panicked".to_owned().into())),
                Err(e) => Err(format!("Cannot start deployment worker: {e}").into()),
            })
            .collect()
    })
}
