//! Threads that are used again.
//!
//! On a machine with more to do than processors, a thread that waits is
//! woken in milliseconds, but a new one can begin only after seconds (up to
//! 20 were measured), the later the more of them a process starts. Another
//! node gives a connection up that is not greeted within three seconds and
//! opens the next: with a new thread for each, a node with much to do
//! greeted none in time, every connection given up left it one more thread
//! to start, and it was cut off from the others for as long as that went on.

use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

/// Runs jobs, each on a thread of its own for as long as it takes: one whose
/// job is done if there is one, else a new one. A new thread that is late
/// takes whichever job waits longest by then, and a thread that is done
/// takes those the new ones have yet to begin.
pub(crate) struct Threads {
    name: &'static str,
    /// How long a thread waits for another job before it ends.
    idle_for: Duration,
    state: Mutex<State>,
    come: Condvar,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    /// Threads waiting for a job.
    idle: usize,
    /// Threads started (tests).
    started: usize,
    closed: bool,
}

impl Threads {
    pub(crate) fn new(name: &'static str, idle_for: Duration) -> Arc<Threads> {
        Arc::new(Threads { name, idle_for, state: Mutex::default(), come: Condvar::new() })
    }

    /// Runs a job. Not one that comes after `close`.
    pub(crate) fn run(self: &Arc<Self>, job: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let mut state = self.state.lock();
        if state.closed {
            return Ok(());
        }
        state.jobs.push_back(Box::new(job));
        if state.jobs.len() <= state.idle {
            self.come.notify_one();
            return Ok(());
        }
        state.started += 1;
        drop(state);
        let this = self.clone();
        std::thread::Builder::new().name(self.name.into()).spawn(move || this.work()).map(drop)
    }

    /// Threads started so far.
    #[cfg(test)]
    pub(crate) fn started(&self) -> usize {
        self.state.lock().started
    }

    /// Threads waiting for a job.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.state.lock().idle
    }

    fn work(&self) {
        while let Some(job) = self.next() {
            job();
            saltydb_core::kept_threads::handed_back(self.name);
        }
    }

    fn next(&self) -> Option<Job> {
        let mut state = self.state.lock();
        let until = std::time::Instant::now() + self.idle_for;
        loop {
            if let Some(job) = state.jobs.pop_front() {
                return Some(job);
            }
            if state.closed || std::time::Instant::now() >= until {
                return None;
            }
            state.idle += 1;
            self.come.wait_until(&mut state, until);
            state.idle -= 1;
        }
    }

    /// Ends the threads that wait, and drops the jobs that did not begin.
    pub(crate) fn close(&self) {
        let mut state = self.state.lock();
        state.closed = true;
        let dropped = std::mem::take(&mut state.jobs);
        drop(state);
        self.come.notify_all();
        drop(dropped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// One job after another runs on one thread; two at once on two; and
    /// what waits is run by whichever thread is there first, none twice.
    #[test]
    fn a_thread_whose_job_is_done_takes_the_next() {
        let threads = Threads::new("test-jobs", Duration::from_secs(20));
        let (tell, told) = channel();
        let idle = |n: usize| {
            let until = std::time::Instant::now() + Duration::from_secs(20);
            while threads.state.lock().idle != n {
                assert!(std::time::Instant::now() < until, "{} idle", threads.state.lock().idle);
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        for i in 0..50 {
            let tell = tell.clone();
            threads.run(move || tell.send(i).unwrap()).unwrap();
            assert_eq!(told.recv_timeout(Duration::from_secs(20)).unwrap(), i);
            idle(1);
        }
        assert_eq!(threads.state.lock().started, 1);
        // Two that wait for each other.
        let (a, b) = (channel::<()>(), channel::<()>());
        let (tell_a, tell_b) = (tell.clone(), tell.clone());
        threads.run(move || (a.0.send(()), b.1.recv(), tell_a.send(100)).2.unwrap()).unwrap();
        threads.run(move || (b.0.send(()), a.1.recv(), tell_b.send(101)).2.unwrap()).unwrap();
        let mut both = [0, 0].map(|_| told.recv_timeout(Duration::from_secs(20)).unwrap());
        both.sort();
        assert_eq!((both, threads.state.lock().started), ([100, 101], 2));
        // Closed: those that wait end, and what comes after is not run.
        idle(2);
        threads.close();
        idle(0);
        threads.run(move || tell.send(102).unwrap()).unwrap();
        assert!(told.recv_timeout(Duration::from_millis(50)).is_err());
    }
}
