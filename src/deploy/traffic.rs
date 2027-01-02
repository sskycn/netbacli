//! Deployment traffic state, kept separate from SSH receipts and the wire protocol.
mod haproxy;

use haproxy::{Backend, Stats};
use serde_json::{Value, json};
use std::{
    ops::Range,
    thread,
    time::{Duration, Instant},
};

pub(super) struct Policy {
    backend: Backend,
    timeout: Duration,
}

impl Policy {
    pub fn new(path: &str, targets: &[String], seconds: u32) -> Result<Self, String> {
        Ok(Self {
            backend: Backend::load(path, targets)?,
            timeout: Duration::from_secs(seconds.into()),
        })
    }

    pub fn report(&self, steps: &[u32], session: Option<&Session<'_>>) -> Value {
        let mut report = json!({
            "provider": "haproxy",
            "backend": self.backend.name,
            "servers": self.backend.servers,
            "drainTimeout": self.timeout.as_secs(),
            "steps": steps,
        });
        if let Some(s) = session {
            report["originalWeights"] = json!(s.original);
            report["verifiedSteps"] = json!(&steps[..s.verified]);
            report["recoveryErrors"] = json!(s.errors);
            report["finalWeights"] = json!(s.last);
        }
        report
    }
}

// Maximize integer precision, then distribute rounding remainders within
// each group. Never silently disable a member or approximate the group share.
fn weights(original: &[u32], count: usize, percent: u32) -> Result<Vec<u32>, String> {
    let (a, b) = original.split_at(count);
    let groups = [(a, percent as u64), (b, 100 - percent as u64)];
    let sum = |v: &[u32]| v.iter().map(|&n| u64::from(n)).sum::<u64>();
    let scale = groups
        .iter()
        .map(|(g, p)| 256 * sum(g) / (p * u64::from(*g.iter().max().unwrap())))
        .min()
        .unwrap();
    let mut out = Vec::with_capacity(original.len());
    for (g, p) in groups {
        let total = p * scale;
        let den = sum(g);
        let start = out.len();
        let mut remainders = Vec::with_capacity(g.len());
        for &n in g {
            let num = total * u64::from(n);
            remainders.push((num % den, out.len()));
            out.push((num / den) as u32);
        }
        let extra = (total - sum(&out[start..])) as usize;
        if extra > 0 {
            remainders.select_nth_unstable_by(extra, |a, b| b.cmp(a));
        }
        for &(_, i) in &remainders[..extra] {
            out[i] += 1
        }
    }
    if out.contains(&0) {
        return Err(format!(
            "Cannot represent {percent}% with positive HAProxy weights"
        ));
    }
    Ok(out)
}

pub(super) struct Session<'a> {
    policy: &'a Policy,
    original: Vec<u32>,
    expected: Vec<u32>,
    // A lost reply leaves exactly two possible values for the last command.
    pending: Option<(usize, u32)>,
    last: Option<Vec<u32>>,
    stages: Vec<Vec<u32>>,
    weighting: bool,
    verified: usize,
    pub errors: Vec<String>,
}

impl<'a> Session<'a> {
    pub fn begin(policy: &'a Policy, count: usize, steps: &[u32]) -> Result<Self, String> {
        policy.backend.lock()?;
        let initial = policy.backend.stats(policy.timeout)?;
        let mut original = Vec::new();
        for (i, s) in initial.iter().enumerate() {
            if !s.ready || s.weight == 0 {
                return Err(format!(
                    "HAProxy server {} must be healthy with positive weight",
                    policy.backend.servers[i]
                ));
            }
            original.push(s.weight);
        }
        let stages = steps
            .iter()
            .map(|&p| weights(&original, count, p))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            policy,
            expected: original.clone(),
            pending: None,
            last: Some(original.clone()),
            original,
            stages,
            weighting: false,
            verified: 0,
            errors: vec![],
        })
    }

    fn read(&mut self, timeout: Duration) -> Result<Vec<Stats>, String> {
        self.last = None;
        let stats = self.policy.backend.stats(timeout)?;
        self.last = Some(stats.iter().map(|s| s.weight).collect());
        if let Some((i, w)) = self.pending.take()
            && stats[i].weight == w
        {
            self.expected[i] = w;
        }
        for (i, s) in stats.iter().enumerate() {
            if s.weight != self.expected[i] {
                return Err(format!(
                    "HAProxy weight conflict on {} (expected {}, got {})",
                    self.policy.backend.servers[i], self.expected[i], s.weight
                ));
            }
        }
        Ok(stats)
    }

    fn write(&mut self, i: usize, value: u32, deadline: Instant) -> Result<(), String> {
        if self.expected[i] != value {
            let timeout =
                super::remaining(deadline).map_err(|_| "HAProxy weight change timed out")?;
            self.last = None;
            self.pending = Some((i, value));
            self.policy.backend.weight(i, value, timeout)?;
            self.expected[i] = value;
            self.pending = None;
        }
        Ok(())
    }

    fn wait(
        &mut self,
        deadline: Instant,
        what: &str,
        cancel: &dyn Fn() -> bool,
        done: impl Fn(&[Stats]) -> bool,
    ) -> Result<(), String> {
        loop {
            if cancel() {
                return Err("interrupted".into());
            }
            let remaining =
                || super::remaining(deadline).map_err(|_| format!("HAProxy {what} timed out"));
            let stats = self.read(remaining()?)?;
            if done(&stats) {
                return Ok(());
            }
            thread::sleep(remaining()?.min(Duration::from_millis(100)));
        }
    }

    pub fn drain(
        &mut self,
        range: Range<usize>,
        recovery: bool,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let deadline = Instant::now() + self.policy.timeout;
        let stats = self.read(self.policy.timeout)?;
        let capacity = |s: &[Stats]| {
            s.iter()
                .enumerate()
                .any(|(i, x)| !range.contains(&i) && x.ready && x.weight > 0)
        };
        // If a different node has failed, a batch already at zero can
        // still be recovered without taking any more capacity offline.
        let isolated = recovery && stats[range.clone()].iter().all(|x| x.weight == 0);
        if (!isolated && !capacity(&stats)) || (!recovery && stats.iter().any(|s| !s.ready)) {
            return Err("Insufficient healthy HAProxy capacity for drain".into());
        }
        for i in range.clone() {
            self.write(i, 0, deadline)?
        }
        self.wait(deadline, "drain", cancel, |s| {
            (isolated || capacity(s)) && s[range.clone()].iter().all(|x| !x.busy)
        })
    }

    pub fn check(&mut self) -> Result<(), String> {
        if self.read(self.policy.timeout)?.iter().all(|s| s.ready) {
            Ok(())
        } else {
            Err("HAProxy backend is unhealthy".into())
        }
    }

    pub fn route(
        &mut self,
        stage: Option<usize>,
        count: usize,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let deadline = Instant::now() + self.policy.timeout;
        self.wait(deadline, "readiness", cancel, |s| s.iter().all(|x| x.ready))?;
        self.weighting |= stage.is_some();
        // Update the group that decreases the canary share first, limiting
        // transient exposure while commands are applied one server at a time.
        for first in [true, false] {
            for i in 0..self.original.len() {
                let value = stage.map_or(self.original[i], |k| self.stages[k][i]);
                let reduces_share = if i < count {
                    value < self.expected[i]
                } else {
                    value > self.expected[i]
                };
                if reduces_share == first && value != self.expected[i] {
                    if cancel() {
                        return Err("interrupted".into());
                    }
                    self.write(i, value, deadline)?;
                }
            }
        }
        self.check()?;
        self.weighting = stage.is_some();
        Ok(())
    }

    pub fn verified(&mut self) {
        self.verified += 1
    }

    pub fn prepare_recovery(&mut self, end: usize) {
        // Never lower stable weights while failed canaries still take
        // traffic. On a failed drain, retry per batch before reversing SSH.
        if self.weighting
            && let Err(e) = self.drain(0..end, true, &|| false)
        {
            self.errors.push(e);
            return;
        }
        self.weighting = false;
        if end < self.original.len() {
            self.restore(end..self.original.len(), |_| true);
        }
    }

    // Re-admit confirmed recoveries as each becomes ready. A slow or
    // rejected peer must not strand the rest of the batch at weight zero.
    pub fn restore(&mut self, range: Range<usize>, eligible: impl Fn(usize) -> bool) {
        let mut targets = range.filter(|&i| eligible(i)).collect::<Vec<_>>();
        let deadline = Instant::now() + self.policy.timeout;
        while !targets.is_empty() {
            let Ok(remaining) = super::remaining(deadline) else {
                self.errors
                    .push("HAProxy recovery readiness timed out".into());
                return;
            };
            let stats = match self.read(remaining) {
                Ok(stats) => stats,
                Err(e) => {
                    self.errors.push(e);
                    return;
                }
            };
            let mut waiting = Vec::new();
            for i in targets {
                if stats[i].weight == self.original[i] {
                    continue;
                }
                if !stats[i].ready {
                    waiting.push(i);
                    continue;
                }
                if let Err(e) = self.write(i, self.original[i], deadline) {
                    self.errors.push(e);
                    // Resolve the outcome of this write before any further changes.
                    if let Err(e) = self.read(self.policy.timeout) {
                        self.errors.push(e);
                        return;
                    }
                }
            }
            targets = waiting;
            if !targets.is_empty() {
                thread::sleep(remaining.min(Duration::from_millis(100)))
            }
        }
    }

    pub fn finish(&mut self, end: usize) {
        // Retry restoring the stable group if the initial cohort drain
        // failed but the subsequent per-batch recoveries succeeded.
        if self.weighting
            && self.expected[..end]
                .iter()
                .zip(&self.original)
                .all(|(&w, &old)| w == 0 || w == old)
        {
            self.restore(end..self.original.len(), |_| true);
        }
        match self.read(self.policy.timeout) {
            Ok(s) => {
                for (i, state) in s.iter().enumerate() {
                    if state.weight != self.original[i] || !state.ready {
                        self.errors.push(format!(
                            "Check HAProxy server {} (weight {}, originally {})",
                            self.policy.backend.servers[i], state.weight, self.original[i]
                        ));
                    }
                }
            }
            Err(e) => self.errors.push(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::weights;

    #[test]
    fn preserves_group_share_and_never_clamps_a_server_to_zero() {
        let original = [10, 20, 15];
        for count in 1..original.len() {
            for percent in 1..100 {
                let w = weights(&original, count, percent).unwrap();
                assert!(w.iter().all(|v| (1..=256).contains(v)));
                assert_eq!(
                    w[..count].iter().sum::<u32>() * 100,
                    w.iter().sum::<u32>() * percent
                );
            }
        }
        assert!(weights(&[10, 30, 15, 20, 25], 1, 99).is_err());
    }
}
