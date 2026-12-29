//! Shard executors: worker pools pinned to a NUMA node.
//!
//! All work on a shard's cell data (writes, store construction during
//! recovery, cellset materialization) runs on its executor, so the memory it
//! allocates is NUMA-local. When pinning is disabled the executor runs work
//! inline on the caller's thread (no hop, no overhead).

use std::cell::Cell;
use std::sync::mpsc;
use std::sync::Arc;

use crate::numa::{self, NumaNode};

type Job = Box<dyn FnOnce() + Send + 'static>;

thread_local! {
    /// The executor the current thread works for (0 = none): by identity,
    /// not by shard number, which every database numbers from 0.
    static CURRENT_EXECUTOR: Cell<u64> = const { Cell::new(0) };
}

/// Whether the calling thread is a worker of a shard's executor. (Work
/// such a thread hands to other threads and waits for must not need its
/// own executor: that one's workers may all be waiting the same way.)
pub fn on_worker() -> bool {
    CURRENT_EXECUTOR.with(|c| c.get()) != 0
}

pub struct ShardExecutor {
    /// Unique in the process (see `CURRENT_EXECUTOR`).
    id: u64,
    shard: u32,
    node: Option<NumaNode>,
    /// (A queue every worker takes from without a lock of its own: with one
    /// receiver behind a mutex, the workers took turns waiting for work.)
    sender: Option<crossbeam_channel::Sender<Job>>,
    threads: usize,
}

impl std::fmt::Debug for ShardExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShardExecutor")
            .field("shard", &self.shard)
            .field("node", &self.node.as_ref().map(|n| n.id))
            .field("threads", &self.threads)
            .finish()
    }
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl ShardExecutor {
    /// An executor that runs work on the calling thread.
    pub fn inline(shard: u32) -> Arc<Self> {
        let id = next_id();
        Arc::new(ShardExecutor { id, shard, node: None, sender: None, threads: 0 })
    }

    /// A pool of `threads` workers pinned to `node`.
    pub fn pinned(shard: u32, node: NumaNode, threads: usize) -> Arc<Self> {
        let threads = threads.max(1);
        let id = next_id();
        let (tx, rx) = crossbeam_channel::unbounded::<Job>();
        let mut started = 0;
        for i in 0..threads {
            let rx = rx.clone();
            let node = node.clone();
            // Queries and rules nest deeply: a generous stack.
            let spawned = std::thread::Builder::new()
                .name(format!("saltydb-shard-{shard}-{i}"))
                .stack_size(16 << 20)
                .spawn(move || {
                    let pinned = numa::pin_current_thread(&node);
                    if !pinned && i == 0 {
                        tracing::warn!(shard, node = node.id, "could not pin shard worker to its NUMA node");
                    }
                    CURRENT_EXECUTOR.with(|c| c.set(id));
                    loop {
                        let job = rx.recv();
                        match job {
                            Ok(job) => {
                                job();
                                crate::kept_threads::handed_back("a shard's worker");
                            }
                            Err(_) => return, // executor dropped
                        }
                    }
                });
            started += usize::from(spawned.is_ok());
        }
        // (Without a single worker, work queued would wait for ever: it runs
        // on the caller's thread instead.)
        if started == 0 {
            tracing::error!(
                shard,
                "no worker thread could be started for the shard: its work runs on the caller's thread"
            );
            return Arc::new(ShardExecutor { id, shard, node: Some(node), sender: None, threads: 0 });
        }
        Arc::new(ShardExecutor { id, shard, node: Some(node), sender: Some(tx), threads: started })
    }

    pub fn shard(&self) -> u32 {
        self.shard
    }

    pub fn numa_node(&self) -> Option<u32> {
        self.node.as_ref().map(|n| n.id)
    }

    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Runs `f` on this shard's workers and waits for the result. Calls made
    /// from one of this executor's own workers run inline (no deadlock).
    /// (A panic of `f` is caught and raised again in the caller: in tests,
    /// which unwind. A release build aborts on a panic; see "A panic" in
    /// docs/fault-reports.md.)
    pub fn run<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> R {
        let Some(sender) = &self.sender else { return f() };
        if CURRENT_EXECUTOR.with(|c| c.get()) == self.id {
            return f();
        }
        let (tx, rx) = mpsc::sync_channel::<std::thread::Result<R>>(1);
        // (The caller's work goes with it: cancelled with its request, read
        // at its snapshot, logged as its user's; see `context`.)
        let carried = crate::context::Carried::capture();
        let job: Job = Box::new(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| carried.run(f)));
            let _ = tx.send(r);
        });
        if sender.send(job).is_err() {
            panic!("shard executor {} is shut down", self.shard);
        }
        let waiting = crate::cancel::waiting_for(|| format!("a worker of shard {}", self.shard));
        let done = rx.recv().expect("shard worker vanished");
        drop(waiting);
        match done {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_and_pinned_run_work() {
        assert_eq!(ShardExecutor::inline(0).run(|| 41 + 1), 42);
        let node = numa::topology().nodes[0].clone();
        let ex = ShardExecutor::pinned(7, node, 2);
        assert_eq!(ex.run(|| 6 * 7), 42);
        // Nested calls from a worker run inline instead of deadlocking.
        let ex2 = ex.clone();
        assert_eq!(ex.run(move || ex2.run(|| 1) + 1), 2);
        // Many concurrent callers.
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let ex = ex.clone();
                std::thread::spawn(move || ex.run(move || i * 2))
            })
            .collect();
        let sum: i32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(sum, 56);
    }

    #[test]
    fn panics_propagate() {
        let ex = ShardExecutor::pinned(9, numa::topology().nodes[0].clone(), 1);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ex.run(|| panic!("boom"))));
        assert!(r.is_err());
        assert_eq!(ex.run(|| 5), 5, "the worker survives a panicking job");
    }
}
