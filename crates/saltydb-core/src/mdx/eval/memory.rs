//! What the queries running now hold together, about: the sets of their
//! axes and their cells, from the sizes of the types. A set or a grid was
//! bounded by how many tuples or cells it had; nothing bounded what they
//! took (a tuple of eight members is three times one of one), nor several
//! large queries together, nor one user's many.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::Error;

/// Bytes held, and the most there may be (0: no limit).
#[derive(Debug)]
pub struct Gauge {
    held: AtomicUsize,
    per_query: AtomicUsize,
    together: AtomicUsize,
    per_user: AtomicUsize,
    /// What each user's queries hold (a query's user: the owner of its
    /// thread's cancellation token).
    users: parking_lot::Mutex<BTreeMap<Arc<str>, usize>>,
}

impl Default for Gauge {
    fn default() -> Self {
        Gauge::new()
    }
}

static QUERIES: Gauge = Gauge::new();

/// The gauge of the process's queries.
pub fn queries() -> &'static Gauge {
    &QUERIES
}

impl Gauge {
    pub const fn new() -> Gauge {
        Gauge {
            held: AtomicUsize::new(0),
            per_query: AtomicUsize::new(0),
            together: AtomicUsize::new(0),
            per_user: AtomicUsize::new(0),
            users: parking_lot::const_mutex(BTreeMap::new()),
        }
    }

    /// The most bytes the queries of one user may hold together (0: no
    /// limit).
    pub fn set_user_limit(&self, per_user: usize) {
        self.per_user.store(per_user, Ordering::Relaxed);
    }

    /// Bytes the queries of `user` hold now.
    pub fn held_by(&self, user: &str) -> usize {
        self.users.lock().get(user).copied().unwrap_or(0)
    }

    /// Adds `bytes` to what `user` holds, unless that passes the user's
    /// share.
    fn take_for(&self, user: &Arc<str>, bytes: usize) -> Result<(), Error> {
        let per_user = self.per_user.load(Ordering::Relaxed);
        let mut users = self.users.lock();
        let held = users.get(user).copied().unwrap_or(0);
        if per_user > 0 && held.saturating_add(bytes) > per_user {
            return Err(Error::MemoryLimit(format!(
                "the queries of {user} would hold about {} MB together, and one user's may hold {} MB",
                held.saturating_add(bytes) >> 20,
                per_user >> 20
            )));
        }
        *users.entry(user.clone()).or_insert(0) += bytes;
        Ok(())
    }

    fn give_back_for(&self, user: &Arc<str>, bytes: usize) {
        let mut users = self.users.lock();
        if let Some(held) = users.get_mut(user) {
            *held = held.saturating_sub(bytes);
            if *held == 0 {
                users.remove(user);
            }
        }
    }

    /// The most bytes one query may hold, and all of them together.
    pub fn set_limits(&self, per_query: usize, together: usize) {
        self.per_query.store(per_query, Ordering::Relaxed);
        self.together.store(together, Ordering::Relaxed);
    }

    /// Bytes held now.
    pub fn held(&self) -> usize {
        self.held.load(Ordering::Relaxed)
    }

    fn refuse(&self, query: usize, held: usize, bytes: usize) -> Option<Error> {
        let mb = |bytes: usize| bytes >> 20;
        let (per_query, together) = (self.per_query.load(Ordering::Relaxed), self.together.load(Ordering::Relaxed));
        if per_query > 0 && query.saturating_add(bytes) > per_query {
            return Some(Error::MemoryLimit(format!(
                "the query would hold about {} MB, and one may hold {} MB",
                mb(query.saturating_add(bytes)),
                mb(per_query)
            )));
        }
        if together > 0 && held.saturating_add(bytes) > together {
            return Some(Error::MemoryLimit(format!(
                "the query would hold about {} MB beside the {} MB of the queries running, and they may hold {} MB",
                mb(query.saturating_add(bytes)),
                mb(held.saturating_sub(query)),
                mb(together)
            )));
        }
        None
    }

    /// Whether `bytes` more may be taken for a moment.
    pub(super) fn check(&self, bytes: usize) -> Result<(), Error> {
        self.refuse(0, self.held(), bytes).map_or(Ok(()), Err)
    }
}

/// What one query holds: given back when it ends.
#[derive(Debug)]
pub(super) struct Holding {
    gauge: &'static Gauge,
    bytes: usize,
    /// What the gauge counts for it: `bytes` and room taken ahead (see
    /// `RESERVE_STEP`).
    reserved: usize,
    user: Option<Arc<str>>,
}

/// A query's room is taken from the gauge this much at a time at least: a
/// small query changes the process's count once as it starts holding and
/// once as it ends, not at every take (one place every query of every
/// core wrote to). Near a limit only what is wanted is taken.
const RESERVE_STEP: usize = 64 << 10;

impl Default for Holding {
    fn default() -> Self {
        Holding::of(&QUERIES)
    }
}

impl Holding {
    /// What a query of this thread's work holds (its user: the owner of
    /// the thread's cancellation token).
    fn of(gauge: &'static Gauge) -> Holding {
        Holding { gauge, bytes: 0, reserved: 0, user: crate::cancel::current().and_then(|t| t.owner()) }
    }

    /// Takes `bytes` more.
    pub(super) fn take(&mut self, bytes: usize) -> Result<(), Error> {
        let wanted = self.bytes.saturating_add(bytes);
        if wanted > self.reserved {
            let need = wanted - self.reserved;
            let step = need.max(RESERVE_STEP);
            // (The step refused, near a limit: only what is wanted.)
            if step == need || self.reserve(step).is_err() {
                self.reserve(need)?;
            }
        }
        self.bytes = wanted;
        Ok(())
    }

    /// Counts `more` for this query, unless a limit would be passed.
    fn reserve(&mut self, more: usize) -> Result<(), Error> {
        let before = self.gauge.held.fetch_add(more, Ordering::Relaxed);
        if let Some(e) = self.gauge.refuse(self.reserved, before, more) {
            self.gauge.held.fetch_sub(more, Ordering::Relaxed);
            return Err(e);
        }
        if let Some(user) = &self.user {
            if let Err(e) = self.gauge.take_for(user, more) {
                self.gauge.held.fetch_sub(more, Ordering::Relaxed);
                return Err(e);
            }
        }
        self.reserved += more;
        Ok(())
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        // (A query that took nothing changes nothing.)
        if self.reserved == 0 {
            return;
        }
        self.gauge.held.fetch_sub(self.reserved, Ordering::Relaxed);
        if let Some(user) = &self.user {
            self.gauge.give_back_for(user, self.reserved);
        }
    }
}

/// About what `tuples` tuples of `members` members take: a vector each.
pub(super) fn tuples(tuples: usize, members: usize) -> usize {
    const OF_A_VECTOR: usize = std::mem::size_of::<super::Tuple>() + 8;
    tuples.saturating_mul(OF_A_VECTOR + members * std::mem::size_of::<super::Mem>())
}

/// About what `cells` cells of a cube of `dims` dimensions take while a
/// result is made of them.
pub(super) fn cells(cells: usize, dims: usize) -> usize {
    cells.saturating_mul(32 + dims * 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_refused_past_its_share_and_past_what_all_may_hold() {
        static GAUGE: Gauge = Gauge::new();
        let refused = |e: Error| matches!(e, Error::MemoryLimit(_));
        let mut first = Holding::of(&GAUGE);
        // No limit.
        first.take(1 << 40).unwrap();
        drop(first);
        assert_eq!(GAUGE.held(), 0);
        GAUGE.set_limits(100 << 20, 150 << 20);
        let (mut a, mut b) = (Holding::of(&GAUGE), Holding::of(&GAUGE));
        a.take(60 << 20).unwrap();
        a.take(40 << 20).unwrap();
        assert!(refused(a.take(1).unwrap_err()), "past its share");
        b.take(50 << 20).unwrap();
        assert!(refused(b.take(1).unwrap_err()), "past what all may hold");
        assert!(refused(GAUGE.check(1).unwrap_err()));
        assert_eq!(GAUGE.held(), 150 << 20);
        // What was refused is not held, and a query that ends gives back.
        drop(a);
        assert_eq!(GAUGE.held(), 50 << 20);
        b.take(50 << 20).unwrap();
        GAUGE.check(50 << 20).unwrap();
        assert!(refused(GAUGE.check(101 << 20).unwrap_err()), "past a query's share");
        drop(b);
        assert_eq!(GAUGE.held(), 0);
    }

    /// Small takes are counted a step at a time (the process's count moves
    /// once for many of them); near a limit only what is wanted is taken,
    /// so a query is refused no sooner than it was.
    #[test]
    fn small_takes_are_counted_a_step_at_a_time_and_limits_stay_exact() {
        static GAUGE: Gauge = Gauge::new();
        let mut a = Holding::of(&GAUGE);
        for _ in 0..100 {
            a.take(100).unwrap();
        }
        assert_eq!(GAUGE.held(), RESERVE_STEP, "one step for 10,000 bytes");
        a.take(RESERVE_STEP).unwrap();
        assert_eq!(GAUGE.held(), 2 * RESERVE_STEP, "another step");
        a.take(1 << 20).unwrap();
        assert_eq!(GAUGE.held(), 10_000 + RESERVE_STEP + (1 << 20), "more than a step: what is wanted");
        drop(a);
        assert_eq!(GAUGE.held(), 0);
        drop(Holding::of(&GAUGE));
        assert_eq!(GAUGE.held(), 0, "a query that took nothing");
        // A query's share of 100 KB: taken to the byte, a step being more.
        GAUGE.set_limits(100 << 10, 0);
        let mut b = Holding::of(&GAUGE);
        b.take(70 << 10).unwrap();
        b.take(30 << 10).unwrap();
        assert!(matches!(b.take(1).unwrap_err(), Error::MemoryLimit(_)));
        assert_eq!(GAUGE.held(), 100 << 10);
        drop(b);
        assert_eq!(GAUGE.held(), 0);
    }

    #[test]
    fn a_users_queries_are_refused_past_their_share_together() {
        static GAUGE: Gauge = Gauge::new();
        let refused = |e: Error| matches!(e, Error::MemoryLimit(_));
        GAUGE.set_limits(100 << 20, 1000 << 20);
        GAUGE.set_user_limit(150 << 20);
        let token = crate::cancel::Token::new();
        token.set_owner("Plan/rowan");
        let previous = crate::cancel::install(Some(token));
        let (mut a, mut b) = (Holding::of(&GAUGE), Holding::of(&GAUGE));
        crate::cancel::install(previous);
        a.take(100 << 20).unwrap();
        b.take(50 << 20).unwrap();
        assert_eq!(GAUGE.held_by("Plan/rowan"), 150 << 20);
        assert!(refused(b.take(1).unwrap_err()), "past the user's share");
        // Another user, and work of no user, are not held back by it.
        let other = crate::cancel::Token::new();
        other.set_owner("Plan/ilse");
        let previous = crate::cancel::install(Some(other));
        let mut c = Holding::of(&GAUGE);
        crate::cancel::install(previous);
        c.take(100 << 20).unwrap();
        let mut d = Holding::of(&GAUGE);
        d.take(100 << 20).unwrap();
        // What was refused is not held; a query that ends gives back.
        assert_eq!(GAUGE.held(), 350 << 20);
        drop(a);
        assert_eq!(GAUGE.held_by("Plan/rowan"), 50 << 20);
        b.take(50 << 20).unwrap();
        drop((b, c, d));
        assert_eq!((GAUGE.held(), GAUGE.held_by("Plan/rowan"), GAUGE.held_by("Plan/ilse")), (0, 0, 0));
    }
}
