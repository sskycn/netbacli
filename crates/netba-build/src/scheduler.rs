//! Workers claim tasks in admission order. Results always follow the plan.
//! Stop admitting work after failure and join running processes before cleanup.
use crate::Result;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

// Each project contributes one target per round. Ranges refer to the
// contiguous tasks of each project, so this takes linear time and space.
fn interleave(groups: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut next = 0;
    let mut queue = VecDeque::new();
    for length in groups {
        queue.push_back(next..next + length);
        next += length;
    }
    let mut order = Vec::with_capacity(next);
    while let Some(mut range) = queue.pop_front() {
        if let Some(i) = range.next() {
            order.push(i)
        }
        if !range.is_empty() {
            queue.push_back(range);
        }
    }
    order
}

pub fn targets<T: Send>(
    jobs: usize,
    groups: &[&[crate::Task]],
    work: impl Fn(usize) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let count = groups.iter().map(|g| g.len()).sum();
    if jobs == 1 || groups.len() == 1 || groups.len() == count {
        return parallel(jobs, count, work);
    }
    let order = interleave(groups.iter().map(|g| g.len()));
    schedule(jobs, count, |index| order[index], work)
}

pub fn parallel<T: Send>(
    jobs: usize,
    count: usize,
    work: impl Fn(usize) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    schedule(jobs, count, |i| i, work)
}

fn schedule<T: Send>(
    jobs: usize,
    count: usize,
    index_for: impl Fn(usize) -> usize + Sync,
    work: impl Fn(usize) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    if jobs == 0 && count != 0 {
        return Err("Expected a positive worker count".into());
    }
    let run = |index| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(index)))
            .unwrap_or_else(|_| Err("Build worker panicked".into()))
    };
    if count <= 1 || jobs == 1 {
        return (0..count).map(run).collect();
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
                    let index = index_for(index);
                    let result = run(index);
                    if result.is_err() {
                        next.store(count, Ordering::Relaxed);
                    }
                    completed.push((index, result));
                }
                completed
            })?);
        }
        let mut results: Vec<_> = (0..count).map(|_| None).collect();
        for worker in workers {
            for (index, value) in worker.join().map_err(|_| "Build worker panicked")? {
                results[index] = Some(value);
            }
        }
        results.into_iter().flatten().collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    #[test]
    fn admission_rotates_between_projects_and_output_keeps_plan_order() {
        let order = interleave([3, 1, 2]);
        assert_eq!(order, [0, 3, 4, 1, 5, 2]);
        assert_eq!(
            schedule(2, 6, |i| order[i], Ok).unwrap(),
            [0, 1, 2, 3, 4, 5]
        );
    }
    #[test]
    fn concurrent_panics_stop_admission_and_join_all_workers() {
        let barrier = Barrier::new(2);
        let calls = AtomicUsize::new(0);
        let result = parallel::<()>(2, 10, |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            barrier.wait();
            panic!("failed build")
        });
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(parallel(0, 2, Ok).is_err());
    }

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
