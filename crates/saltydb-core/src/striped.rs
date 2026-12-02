//! A value split into stripes by cell address, each behind its own
//! reader-writer lock on a cache line of its own: readers of one cube's
//! caches share their locks, and readers and writers of different cells
//! seldom meet. (Each cache of a cube was one mutex: every reader of the
//! cube took it in turn, a grid of totals for its whole loop, and on a
//! machine of many cores the line it lives on went from core to core.)
//!
//! The stripes are made at the first write, so a cube never read holds
//! none.

use std::sync::OnceLock;

use parking_lot::{RwLock, RwLockReadGuard};

use crate::dimension::ElementId;

/// One stripe, on a cache line of its own (and the next: adjacent lines
/// are fetched in pairs).
#[repr(align(128))]
struct Stripe<T>(RwLock<T>);

pub(crate) struct Striped<T> {
    stripes: OnceLock<Box<[Stripe<T>]>>,
}

impl<T> Default for Striped<T> {
    fn default() -> Self {
        Striped { stripes: OnceLock::new() }
    }
}

/// Stripes per value: a quarter of the cores, from 8 to 64.
pub(crate) fn stripes() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| (crate::numa::cores() / 4).next_power_of_two().clamp(8, 64))
}

/// The share of `limit` one stripe keeps.
pub(crate) fn share(limit: usize) -> usize {
    (limit / stripes()).max(1)
}

/// The stripe of a cell (every position stirred in, the high bits taken).
#[inline]
fn stripe_of(coords: &[ElementId], n: usize) -> usize {
    let h = coords.iter().fold(0x243F_6A88_85A3_08D3u64, |h, &e| (h ^ e as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    ((h >> 32) as usize) & (n - 1)
}

impl<T: Default> Striped<T> {
    fn all(&self) -> &[Stripe<T>] {
        self.stripes.get_or_init(|| (0..stripes()).map(|_| Stripe(RwLock::new(T::default()))).collect())
    }

    /// `f` of the stripe of a cell, read (`None` before the first write).
    #[inline]
    pub(crate) fn read<R>(&self, coords: &[ElementId], f: impl FnOnce(&T) -> R) -> Option<R> {
        let all = self.stripes.get()?;
        Some(f(&all[stripe_of(coords, all.len())].0.read()))
    }

    /// `f` of the stripe of a cell, written.
    #[inline]
    pub(crate) fn write<R>(&self, coords: &[ElementId], f: impl FnOnce(&mut T) -> R) -> R {
        let all = self.all();
        f(&mut all[stripe_of(coords, all.len())].0.write())
    }

    /// Every stripe read at once, for many cells (a lock a stripe, not a
    /// lock a cell). Not to be held while writing.
    pub(crate) fn reader(&self) -> Reader<'_, T> {
        Reader(self.stripes.get().map(|all| all.iter().map(|s| s.0.read()).collect()).unwrap_or_default())
    }

    /// Cells written a stripe at a time (each stripe's lock taken once).
    pub(crate) fn write_many<'a, V>(
        &self,
        cells: impl IntoIterator<Item = (&'a [ElementId], V)>,
        mut f: impl FnMut(&mut T, &'a [ElementId], V),
    ) {
        let all = self.all();
        let mut by: Vec<Vec<(&'a [ElementId], V)>> = (0..all.len()).map(|_| Vec::new()).collect();
        for (c, v) in cells {
            by[stripe_of(c, all.len())].push((c, v));
        }
        for (stripe, cells) in all.iter().zip(by) {
            if !cells.is_empty() {
                let mut held = stripe.0.write();
                for (c, v) in cells {
                    f(&mut held, c, v);
                }
            }
        }
    }

    /// `f` summed over the stripes.
    pub(crate) fn sum(&self, f: impl Fn(&T) -> usize) -> usize {
        self.stripes.get().map_or(0, |all| all.iter().map(|s| f(&s.0.read())).sum())
    }

    /// Bytes held: `f` of each stripe, and the stripes themselves.
    pub(crate) fn bytes(&self, f: impl Fn(&T) -> usize) -> usize {
        self.stripes.get().map_or(0, |all| all.len() * std::mem::size_of::<Stripe<T>>()) + self.sum(f)
    }

    /// `f` of every stripe, written (one at a time).
    pub(crate) fn each_mut(&self, mut f: impl FnMut(&mut T)) {
        if let Some(all) = self.stripes.get() {
            for s in all.iter() {
                f(&mut s.0.write());
            }
        }
    }

    /// Every stripe emptied.
    pub(crate) fn clear(&self) {
        if let Some(all) = self.stripes.get() {
            for s in all.iter() {
                *s.0.write() = T::default();
            }
        }
    }
}

/// Every stripe of a value, read.
pub(crate) struct Reader<'a, T>(Vec<RwLockReadGuard<'a, T>>);

impl<T> Reader<'_, T> {
    /// `f` of the stripe of a cell (`None` before the first write).
    #[inline]
    pub(crate) fn get<R>(&self, coords: &[ElementId], f: impl FnOnce(&T) -> Option<R>) -> Option<R> {
        if self.0.is_empty() {
            return None;
        }
        f(&self.0[stripe_of(coords, self.0.len())])
    }
}

/// A reader-writer lock whose readers are spread over stripes, each
/// thread keeping to one: readers on different threads change different
/// cache lines, where a lock's one count of readers went from core to core
/// (and between the sockets of a machine of two) with every read. A writer
/// takes every stripe, in order.
pub(crate) struct ReadMostly<T> {
    stripes: Box<[Stripe<()>]>,
    value: std::cell::UnsafeCell<T>,
}

// SAFETY: the value is reached only through the guards: shared while any
// stripe is read, alone while every stripe is written (as `RwLock<T>`).
unsafe impl<T: Send> Send for ReadMostly<T> {}
// SAFETY: as above; readers on several threads share `&T`.
unsafe impl<T: Send + Sync> Sync for ReadMostly<T> {}

thread_local! {
    /// The stripe this thread reads through (given in turn as threads
    /// first read).
    static READ_STRIPE: usize = {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    };
}

impl<T> ReadMostly<T> {
    /// With `stripes()` stripes, or one (a value written far more often
    /// than read by others, such as a transaction's own copy of a cube).
    pub(crate) fn new(value: T, striped: bool) -> Self {
        let n = if striped { stripes() } else { 1 };
        ReadMostly {
            stripes: (0..n).map(|_| Stripe(RwLock::new(()))).collect(),
            value: std::cell::UnsafeCell::new(value),
        }
    }

    #[inline]
    pub(crate) fn read(&self) -> ReadGuard<'_, T> {
        let i = if self.stripes.len() == 1 { 0 } else { READ_STRIPE.with(|s| *s) & (self.stripes.len() - 1) };
        let held = self.stripes[i].0.read();
        // SAFETY: a stripe is read: no writer holds the value.
        ReadGuard { _held: held, value: unsafe { &*self.value.get() } }
    }

    pub(crate) fn write(&self) -> WriteGuard<'_, T> {
        let held = self.stripes.iter().map(|s| s.0.write()).collect();
        WriteGuard { _held: held, lock: self }
    }

    /// `write` without waiting: `None` when a stripe is held.
    pub(crate) fn try_write(&self) -> Option<WriteGuard<'_, T>> {
        let held = self.stripes.iter().map(|s| s.0.try_write()).collect::<Option<_>>()?;
        Some(WriteGuard { _held: held, lock: self })
    }
}

pub(crate) struct ReadGuard<'a, T> {
    _held: RwLockReadGuard<'a, ()>,
    value: &'a T,
}

impl<T> std::ops::Deref for ReadGuard<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        self.value
    }
}

pub(crate) struct WriteGuard<'a, T> {
    _held: smallvec::SmallVec<[parking_lot::RwLockWriteGuard<'a, ()>; 8]>,
    lock: &'a ReadMostly<T>,
}

impl<T> std::ops::Deref for WriteGuard<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        // SAFETY: every stripe is written: no other guard reaches the value.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> std::ops::DerefMut for WriteGuard<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`, and this guard is borrowed mutably.
        unsafe { &mut *self.lock.value.get() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_found_in_their_stripe_however_written() {
        let s: Striped<rustc_hash::FxHashMap<Vec<ElementId>, u32>> = Striped::default();
        assert_eq!(s.read(&[1, 2], |m| m.len()), None, "no stripes before a write");
        assert_eq!(s.sum(|m| m.len()), 0);
        let cells: Vec<Vec<ElementId>> = (0..1000).map(|i| vec![i, i * 7, 3]).collect();
        s.write_many(cells.iter().map(|c| (c.as_slice(), c[0])), |m, c, v| {
            m.insert(c.to_vec(), v);
        });
        s.write(&[5000, 1, 1], |m| m.insert(vec![5000, 1, 1], 9));
        assert_eq!(s.sum(|m| m.len()), 1001);
        let r = s.reader();
        for c in &cells {
            assert_eq!(r.get(c, |m| m.get(c).copied()), Some(c[0]));
            assert_eq!(s.read(c, |m| m.get(c).copied()), Some(Some(c[0])));
        }
        assert_eq!(r.get(&[5000, 1, 1], |m| m.get(&vec![5000, 1, 1]).copied()), Some(9));
        drop(r);
        // Spread over the stripes, not piled in a few.
        let busiest = s.stripes.get().unwrap().iter().map(|x| x.0.read().len()).max().unwrap();
        assert!(busiest < 1001 * 3 / stripes(), "{busiest} of 1001 in one of {} stripes", stripes());
        s.clear();
        assert_eq!(s.sum(|m| m.len()), 0);
    }

    /// Readers on many threads never see a writer's change half made, and
    /// every write is seen once all are done.
    #[test]
    fn readers_see_whole_writes_only() {
        for striped in [true, false] {
            let lock = std::sync::Arc::new(ReadMostly::new((0u64, 0u64), striped));
            std::thread::scope(|s| {
                for _ in 0..8 {
                    let lock = lock.clone();
                    s.spawn(move || {
                        for _ in 0..20_000 {
                            let v = lock.read();
                            assert_eq!(v.0, v.1, "a write seen half made");
                        }
                    });
                }
                for _ in 0..2 {
                    let lock = lock.clone();
                    s.spawn(move || {
                        for _ in 0..5_000 {
                            let mut v = lock.write();
                            v.0 += 1;
                            std::hint::black_box(&mut *v);
                            v.1 += 1;
                        }
                    });
                }
            });
            assert_eq!(*lock.read(), (10_000, 10_000));
        }
    }
}
