//! What the queries running now hold together, about: the sets of their
//! axes and their cells, from the sizes of the types. A set or a grid was
//! bounded by how many tuples or cells it had; nothing bounded what they
//! took (a tuple of eight members is three times one of one), nor several
//! large queries together.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::Error;

/// Bytes held, and the most there may be (0: no limit).
#[derive(Debug, Default)]
pub struct Gauge {
    held: AtomicUsize,
    per_query: AtomicUsize,
    together: AtomicUsize,
}

static QUERIES: Gauge = Gauge::new();

/// The gauge of the process's queries.
pub fn queries() -> &'static Gauge {
    &QUERIES
}

impl Gauge {
    pub const fn new() -> Gauge {
        Gauge { held: AtomicUsize::new(0), per_query: AtomicUsize::new(0), together: AtomicUsize::new(0) }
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
}

impl Default for Holding {
    fn default() -> Self {
        Holding::of(&QUERIES)
    }
}

impl Holding {
    fn of(gauge: &'static Gauge) -> Holding {
        Holding { gauge, bytes: 0 }
    }

    /// Takes `bytes` more.
    pub(super) fn take(&mut self, bytes: usize) -> Result<(), Error> {
        let before = self.gauge.held.fetch_add(bytes, Ordering::Relaxed);
        if let Some(e) = self.gauge.refuse(self.bytes, before, bytes) {
            self.gauge.held.fetch_sub(bytes, Ordering::Relaxed);
            return Err(e);
        }
        self.bytes += bytes;
        Ok(())
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        self.gauge.held.fetch_sub(self.bytes, Ordering::Relaxed);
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
}
