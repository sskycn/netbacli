//! Opt-in, calling-thread measurements for the release benchmark.
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Sample {
    pub stages: Vec<(&'static str, Duration)>,
    pub entries: usize,
    pub writes: usize,
    pub bytes: usize,
}

thread_local! {
    static ACTIVE: RefCell<Option<(Instant,Sample)>> = const { RefCell::new(None) };
}

pub fn measure<T>(build: impl FnOnce() -> T) -> (T, Sample) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.take();
        }
    }
    ACTIVE.with_borrow_mut(|slot| {
        assert!(slot.is_none());
        *slot = Some((Instant::now(), Sample::default()));
    });
    let _reset = Reset;
    let result = build();
    mark("finish");
    (result, ACTIVE.take().unwrap().1)
}

pub(crate) fn record(update: impl FnOnce(&mut Sample)) {
    ACTIVE.with_borrow_mut(|slot| {
        if let Some((_, sample)) = slot {
            update(sample);
        }
    });
}

pub(crate) fn mark(stage: &'static str) {
    ACTIVE.with_borrow_mut(|slot| {
        if let Some((start, sample)) = slot {
            let now = Instant::now();
            sample.stages.push((stage, now.duration_since(*start)));
            *start = now;
        }
    });
}
