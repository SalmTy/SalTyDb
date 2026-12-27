//! How long a group's folder takes to have a vote written to it.

use super::*;

/// What `LogStore::time_a_write` writes.
const TIMED_FILE: &str = "timed";

impl LogStore {
    /// The last entry of the log (of one that starts with a snapshot, what
    /// that is of).
    pub fn last(&self) -> Option<LogId> {
        self.inner.lock().last_log_id
    }

    /// How long the last vote took to be written to disk, or the last write
    /// timed since (without a lock: one is held while a vote is written).
    pub fn vote_saved_in(&self) -> std::time::Duration {
        std::time::Duration::from_micros(self.vote_saved_in.load(Ordering::Relaxed))
    }

    /// Has a vote take so much longer to be written (tests: a slow disk).
    #[cfg(feature = "test-support")]
    pub fn save_votes_after(&self, late: std::time::Duration) {
        self.votes_late.store(late.as_millis() as u64, Ordering::Relaxed);
    }

    /// How many times this member saved a vote since it was started, and
    /// how long the last and the slowest took (tests: an election that no
    /// disk is fast enough for).
    #[cfg(feature = "test-support")]
    pub fn vote_saves(&self) -> (u64, std::time::Duration, std::time::Duration) {
        self.inner.lock().vote_saves
    }

    /// Writes a small file as a vote is written, and says how long that took
    /// (see `vote_saved_in`): whether a disk that was slow still is.
    pub fn time_a_write(&self) -> std::time::Duration {
        let began = std::time::Instant::now();
        #[cfg(feature = "test-support")]
        std::thread::sleep(std::time::Duration::from_millis(self.votes_late.load(Ordering::Relaxed)));
        // (One that fails says nothing about how long a vote would take.)
        if write_kept(&self.dir, TIMED_FILE, &0u8).is_ok() {
            self.vote_saved_in.store(began.elapsed().as_micros() as u64, Ordering::Relaxed);
            let _ = std::fs::remove_file(self.dir.join(TIMED_FILE));
        }
        self.vote_saved_in()
    }
}
