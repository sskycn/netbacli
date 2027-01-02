//! Workers claim tasks in plan order. Stop admitting work after failure,
//! joining running processes before the caller removes the staging tree.
use crate::Result;
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

pub fn parallel<T: Send>(
    jobs: usize,
    count: usize,
    work: impl Fn(usize) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    if count <= 1 || jobs == 1 {
        return (0..count).map(work).collect();
    }
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        let mut workers = vec![];
        for _ in 0..jobs.min(count) {
            workers.push(thread::Builder::new().spawn_scoped(scope, || {
                let mut completed = Vec::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= count {
                        break;
                    }
                    let result = work(index);
                    if result.is_err() {
                        next.store(count, Ordering::Relaxed);
                    }
                    completed.push((index, result));
                }
                completed
            })?);
        }
        let mut results = Vec::with_capacity(count);
        for worker in workers {
            results.extend(worker.join().map_err(|_| "Release worker panicked")?);
        }
        results.sort_unstable_by_key(|(index, _)| *index);
        results.into_iter().map(|(_, result)| result).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    #[test]
    fn bounded_pool_runs_concurrently_and_keeps_plan_order() {
        let barrier = Barrier::new(2);
        let running = AtomicUsize::new(0);
        let results = parallel(2, 8, |i| {
            assert!(running.fetch_add(1, Ordering::SeqCst) < 2);
            if i < 2 {
                barrier.wait();
            }
            running.fetch_sub(1, Ordering::SeqCst);
            Ok(i)
        })
        .unwrap();
        assert_eq!(results, (0..8).collect::<Vec<_>>());
    }
}
