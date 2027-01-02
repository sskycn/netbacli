//! Per-service policy and availability shared by dependents and gateway routes.
use crate::health::Probe;
use netba_build::Result;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Restart {
    pub max_retries: u32,
    delay_ms: u64,
    max_delay_ms: u64,
    reset_after_ms: u64,
}
impl Default for Restart {
    fn default() -> Self {
        Self {
            max_retries: 3,
            delay_ms: 250,
            max_delay_ms: 5000,
            reset_after_ms: 30000,
        }
    }
}
impl Restart {
    pub fn validate(self) -> Result<Self> {
        if self.max_retries > 100
            || !(1..=60000).contains(&self.delay_ms)
            || !(self.delay_ms..=60000).contains(&self.max_delay_ms)
            || !(1000..=3600000).contains(&self.reset_after_ms)
        {
            return Err("Expected maxRetries 0-100, 1 <= delayMs <= maxDelayMs <= 60000 and resetAfterMs 1000-3600000".into());
        }
        Ok(self)
    }
    pub fn delay(self, attempt: &mut u32, uptime: Duration) -> Option<Duration> {
        if uptime >= Duration::from_millis(self.reset_after_ms) {
            *attempt = 0;
        }
        if *attempt >= self.max_retries {
            return None;
        }
        let ms = (self.delay_ms << (*attempt).min(16)).min(self.max_delay_ms);
        *attempt += 1;
        Some(Duration::from_millis(ms))
    }
}

pub(crate) fn timeout(value: Option<u64>) -> Result<u64> {
    let ms = value.unwrap_or(30000);
    if !(1..=3600000).contains(&ms) {
        return Err("Expected readyTimeoutMs of 1-3600000".into());
    }
    Ok(ms)
}

// Gateway requests only read the atomic. Blocked dependents sleep until
// this particular upstream becomes ready or the whole session is cancelled.
#[derive(Default)]
pub(crate) struct Signal {
    ready: AtomicBool,
    lock: Mutex<()>,
    changed: Condvar,
}
pub(crate) type Availability = Arc<Signal>;
impl Signal {
    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
    pub fn wake(&self) {
        let _guard = self.lock.lock().unwrap();
        self.changed.notify_all();
    }
    fn wait(&self, stop: &AtomicBool) {
        let _guard = self
            .changed
            .wait_while(self.lock.lock().unwrap(), |_| {
                !self.ready() && !stop.load(Ordering::Acquire)
            })
            .unwrap();
    }
}

pub(crate) struct Service {
    pub dependencies: Vec<(String, Availability)>,
    pub available: Availability,
    pub required: bool,
    pub level: usize,
    pub probe: Option<Probe>,
    pub timeout_ms: u64,
    pub restart: Option<Restart>,
}

impl Service {
    pub fn names(&self) -> Vec<&str> {
        self.dependencies
            .iter()
            .map(|(name, _)| name.as_str())
            .collect()
    }
    pub fn set_ready(&self, value: bool) {
        self.available.ready.store(value, Ordering::Release);
        if value && self.required {
            self.available.wake();
        }
    }

    pub fn wait(&self, stop: &AtomicBool, waiting: impl FnOnce()) -> bool {
        wait_all(
            self.dependencies.iter().map(|(_, state)| state),
            stop,
            waiting,
        )
    }
}

// Recheck the whole set after waking. An earlier dependency could have
// exited while a later one was still starting.
pub(crate) fn wait_all<'a>(
    states: impl Iterator<Item = &'a Availability> + Clone,
    stop: &AtomicBool,
    waiting: impl FnOnce(),
) -> bool {
    let mut announce = Some(waiting);
    while !stop.load(Ordering::Acquire) {
        let Some(state) = states.clone().find(|state| !state.ready()) else {
            return true;
        };
        if let Some(notify) = announce.take() {
            notify();
        }
        state.wait(stop);
    }
    false
}

impl Drop for Service {
    fn drop(&mut self) {
        self.set_ready(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_budget_caps_delays_and_resets_only_after_stable_uptime() {
        let policy = Restart {
            max_retries: 4,
            delay_ms: 100,
            max_delay_ms: 300,
            ..Default::default()
        };
        let mut n = 0;
        for ms in [100, 200, 300, 300] {
            assert_eq!(
                policy.delay(&mut n, Duration::from_secs(1)),
                Some(Duration::from_millis(ms))
            );
        }
        assert_eq!(policy.delay(&mut n, Duration::from_secs(29)), None);
        assert_eq!(
            policy.delay(&mut n, Duration::from_secs(30)),
            Some(Duration::from_millis(100))
        );
        assert_eq!(n, 1);
    }
}
