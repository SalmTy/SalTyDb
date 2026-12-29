//! Waits for this node's copies of the catalog and of the shards to reach a
//! position of their logs.

use super::*;

impl Database {
    pub(super) fn notify_catalog(&self) {
        let _g = self.catalog_signal.0.lock();
        self.catalog_signal.1.notify_all();
    }

    /// Waits until the catalog has a record after `after` (or the timeout
    /// passes). Returns the last catalog LSN.
    pub fn wait_for_catalog_after(&self, after: u64, timeout: Duration) -> u64 {
        let deadline = std::time::Instant::now() + timeout;
        let mut g = self.catalog_signal.0.lock();
        while self.wal.last_lsn() <= after {
            if self.catalog_signal.1.wait_until(&mut g, deadline).timed_out() {
                break;
            }
        }
        self.wal.last_lsn()
    }

    /// Waits until this node's catalog includes `lsn`, a position another
    /// node of the cluster had reached when it asked something of this one
    /// (0: none given).
    pub fn await_catalog(&self, lsn: u64) -> Result<()> {
        self.await_catalog_for(lsn, CATALOG_WAIT)
    }

    /// As [`Self::await_catalog`], this long at most.
    pub fn await_catalog_for(&self, lsn: u64, most: Duration) -> Result<()> {
        // (Not the last record logged: its model may not be published yet.)
        if lsn == 0 || self.visible_catalog() >= lsn {
            return Ok(());
        }
        // (Nothing of what was asked is done yet: it can be asked again.)
        self.wait_catalog(lsn, most).map_err(|e| match e {
            Error::Cluster { message, .. } => Error::Cluster { sent: false, message },
            e => e,
        })
    }

    /// Waits, to apply a catalog record that takes cells written through a
    /// shard's log (a cube move), for this node to have applied that log up
    /// to `lsn`: for as long as it takes, as `wait_catalog_to_apply` does
    /// the other way round. Not for a snapshot of that shard that reaches
    /// `lsn` and waits to be installed until the catalog has passed
    /// `catalog_lsn` (the record waiting): each would wait for the other.
    /// The snapshot replaces the cells the record takes, and its cubes are
    /// those of a catalog that has the record.
    pub(super) fn wait_shard_to_apply(&self, shard: u32, lsn: u64, catalog_lsn: u64) -> Result<()> {
        let _held_up = self.shards.held_up(Some(shard), lsn);
        let _waiting = crate::cancel::waiting_for(|| format!("this node's copy of shard {shard} to reach LSN {lsn}"));
        let snapshot_holds_it =
            || self.shards.installing.lock().get(&shard).is_some_and(|(s, c)| *s >= lsn && *c >= catalog_lsn);
        self.wait_logged(
            |seconds| {
                tracing::warn!(
                    database = self.name(),
                    shard,
                    lsn,
                    seconds,
                    "a cube move in the catalog waits for this node's copy of the cube's new shard to catch up"
                )
            },
            |waited| {
                if self.visible_lsn(shard) >= lsn || snapshot_holds_it() {
                    return Ok(true);
                }
                if self.shutdown.load(Ordering::Acquire) {
                    return Err(Error::Remote(format!(
                        "shard {shard} did not reach LSN {lsn} before the database shut down"
                    )));
                }
                std::thread::sleep(Duration::from_millis(if waited < Duration::from_millis(50) { 1 } else { 10 }));
                Ok(false)
            },
        )
    }

    /// What the applying of entries here waits for: a shard's log
    /// (`None`: the catalog's), and the position it is to be applied up to on
    /// this node. (The catalog waits for a shard where it moves a cube, and a
    /// shard's entry for the catalog it was made on.)
    pub fn applying_waits_for(&self) -> Vec<(Option<u32>, u64)> {
        self.shards.held_up.lock().clone()
    }

    /// Waits until `done` (given how long it has waited, and waiting a
    /// while itself where it is not) says it is done or fails, for as long
    /// as that takes, with `warn` told the seconds waited every two minutes.
    fn wait_logged(&self, warn: impl Fn(u64), mut done: impl FnMut(Duration) -> Result<bool>) -> Result<()> {
        let started = std::time::Instant::now();
        let mut told = Duration::ZERO;
        loop {
            let waited = started.elapsed();
            if done(waited)? {
                return Ok(());
            }
            if waited >= told + Duration::from_secs(120) {
                told = waited;
                warn(waited.as_secs());
            }
        }
    }

    /// Waits, to apply a shard's entry, for this node's catalog to reach
    /// the LSN the entry was validated against: for as long as it takes, a
    /// log line every two minutes, until the database shuts down. (A deadline
    /// made the wait a storage error, on which the consensus library stops
    /// the shard's group on this node for good: a node cut off from the
    /// catalog's leader for two minutes lost its replicas until a restart;
    /// robustness D1.)
    pub(super) fn wait_catalog_to_apply(&self, lsn: u64) -> Result<()> {
        // (How long it waits before it looks whether the database shuts
        // down; short in tests, which wait out several.)
        const LOOKS_EVERY: Duration = Duration::from_millis(if cfg!(test) { 40 } else { 10_000 });
        let _held_up = (self.wal.last_lsn() < lsn).then(|| self.shards.held_up(None, lsn));
        self.wait_logged(
            |seconds| {
                tracing::warn!(
                    database = self.name(),
                    lsn,
                    seconds,
                    "a shard's entry waits for this node's catalog to catch up"
                )
            },
            |_| match self.wait_catalog(lsn, LOOKS_EVERY) {
                Ok(()) => Ok(true),
                Err(_) if !self.shutdown.load(Ordering::Acquire) => Ok(false),
                Err(e) => Err(e),
            },
        )
    }

    /// Waits until this node's catalog includes `lsn`, a model change it
    /// forwarded and that is made (read-your-writes).
    pub(super) fn wait_made(&self, lsn: u64, most: Duration) -> Result<()> {
        self.wait_catalog(lsn, most).map_err(|e| match e {
            Error::Cluster { message, .. } => Error::Cluster {
                sent: true,
                message: format!("the change is made and not seen through this node yet ({message})"),
            },
            e => e,
        })
    }

    /// Waits until this node's catalog includes `lsn`.
    pub(crate) fn wait_catalog(&self, lsn: u64, timeout: Duration) -> Result<()> {
        let _waiting = crate::cancel::waiting_for(|| format!("this node's catalog to reach LSN {lsn}"));
        let deadline = std::time::Instant::now() + timeout;
        while self.wal.last_lsn() < lsn {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(Error::Cluster {
                    sent: true,
                    message: format!("this node's catalog did not reach LSN {lsn} in time"),
                });
            }
            // (For the record before it to be passed, not for the last one
            // as it is read here: with the record applied between the check
            // above and that read, the wait was for the record after it,
            // which a caller that is itself the one changing the catalog
            // waited the whole time for. A cube move stood still for 30
            // seconds after it had made its staging cube.)
            self.wait_for_catalog_after(lsn - 1, left);
        }
        // The LSN is logged before the entry's model is published (both under
        // the gate): wait for the publication too.
        drop(crate::cancel::read(&self.gate, || "the database's model changes to end".into()));
        Ok(())
    }
}
