//! Bytes a structure holds on the heap, worked out from capacities and the
//! layout of the standard collections, for the cache budget
//! (`Server.CacheMemoryMb`; memory audit 1, 2, 8). Not exact to the byte
//! (an allocator rounds each block up a little) and not an estimate per
//! entry either: a flat 90 bytes an entry said 1.2 to 3.2 times what the
//! caches held, and the budget let them go that much early
//! (`tests/cache_memory.rs`).

use std::collections::HashMap;

/// The buckets a hash table of the standard library allocates for room for
/// `capacity` entries (powers of two, seven eighths of them used; fewer
/// than eight buckets, all but one).
fn buckets(capacity: usize) -> usize {
    if capacity == 0 {
        return 0;
    }
    let mut b = 4usize;
    while (if b < 8 { b - 1 } else { b / 8 * 7 }) < capacity {
        b *= 2;
    }
    b
}

/// The table of a hash map of entries of `slot` bytes with room for
/// `capacity`: the entries, a control byte each and a group of control
/// bytes more.
pub(crate) fn table(capacity: usize, slot: usize) -> usize {
    match buckets(capacity) {
        0 => 0,
        b => b * slot + b + 16,
    }
}

/// A hash map's table (what its keys and values hold elsewhere is not in
/// it).
pub(crate) fn map<K, V, S>(m: &HashMap<K, V, S>) -> usize {
    table(m.capacity(), std::mem::size_of::<(K, V)>())
}

/// A vector's buffer.
pub(crate) fn vec<T>(v: &Vec<T>) -> usize {
    v.capacity() * std::mem::size_of::<T>()
}

/// `n` boxed slices of `len` elements of `T` each.
pub(crate) fn boxed<T>(n: usize, len: usize) -> usize {
    n * len * std::mem::size_of::<T>()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tables come out at the size the standard library gives them.
    #[test]
    fn tables_are_as_large_as_the_library_makes_them() {
        for n in [1usize, 3, 4, 7, 8, 13, 14, 15, 100, 1000, 1 << 16] {
            let mut m: HashMap<u64, u64> = HashMap::new();
            for i in 0..n as u64 {
                m.insert(i, i);
            }
            let b = buckets(m.capacity());
            assert!(b.is_power_of_two() && b >= 4, "{n}: {b}");
            let usable = if b < 8 { b - 1 } else { b / 8 * 7 };
            assert_eq!(usable, m.capacity(), "{n} entries");
            assert!(map(&m) >= n * 17, "{n}: {}", map(&m));
        }
        assert_eq!(table(0, 24), 0);
    }
}
