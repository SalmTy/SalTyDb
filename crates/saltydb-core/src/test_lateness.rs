//! How late the machine begins threads while a test runs: what a limit on
//! the time of one step has to leave room for. (Of the server's tests too.)

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Begins a thread every 20 ms for as long as it lives, and keeps how late
/// the latest was.
pub struct Lateness {
    worst: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Lateness {
    pub fn begin() -> Lateness {
        let lateness = Lateness { worst: Default::default(), stop: Default::default() };
        let (worst, stop) = (lateness.worst.clone(), lateness.stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let asked = Instant::now();
                let late = std::thread::spawn(move || asked.elapsed()).join().unwrap_or_default();
                // (Also this one, where it was not let go on.)
                let late = late.max(asked.elapsed());
                worst.fetch_max(late.as_millis() as u64, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        lateness
    }

    pub fn worst(&self) -> Duration {
        Duration::from_millis(self.worst.load(Ordering::Relaxed))
    }

    /// Fails where a step took longer than 10 s and four of the latest
    /// threads: it stood still for something else than the machine.
    #[track_caller]
    pub fn allows(&self, step: Duration, what: &str) {
        let most = Duration::from_secs(10) + self.worst() * 4;
        assert!(step < most, "{what} took {step:?}, with threads up to {:?} late", self.worst());
    }
}

impl Drop for Lateness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
