//! Containers that are cheap to copy and cheap to change after a copy.
//!
//! A committed dimension is immutable; an edit works on a copy. With plain
//! maps and vectors that copy costs as much as the dimension is large, for
//! every single edit. These containers keep their entries in parts shared
//! between the copies: a copy shares every part, a change copies only the
//! part it touches.

use std::borrow::Borrow;
use std::hash::{BuildHasher, Hash};
use std::sync::Arc;

use rustc_hash::{FxBuildHasher, FxHashMap};

/// Entries per part a map grows to before it splits into more parts: fewer
/// than fill the 1,024 places a part is made with (896), so that no part
/// grows on the way (all of them did, shortly before each split).
const PART_ENTRIES: usize = 832;

/// A hash map in parts shared between copies. A small map is one part.
pub struct PartMap<K, V> {
    /// A power of two of parts; an entry lives in the part its hash names.
    parts: Vec<Arc<FxHashMap<K, V>>>,
    len: usize,
}

impl<K, V> Default for PartMap<K, V> {
    fn default() -> Self {
        PartMap { parts: vec![Arc::new(FxHashMap::default())], len: 0 }
    }
}

impl<K, V> Clone for PartMap<K, V> {
    fn clone(&self) -> Self {
        PartMap { parts: self.parts.clone(), len: self.len }
    }
}

impl<K: std::fmt::Debug, V: std::fmt::Debug> std::fmt::Debug for PartMap<K, V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.parts.iter().flat_map(|p| p.iter())).finish()
    }
}

fn part_index<K: Hash + ?Sized>(key: &K, parts: usize) -> usize {
    // Bits the parts' own tables lean on least.
    (FxBuildHasher.hash_one(key) >> 24) as usize & (parts - 1)
}

impl<K: Hash + Eq + Clone, V: Clone> PartMap<K, V> {
    fn part_of<Q: Hash + ?Sized>(&self, key: &Q) -> usize {
        if self.parts.len() == 1 {
            0
        } else {
            part_index(key, self.parts.len())
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Keeps the entries whose key `keep` is true of (a part that loses
    /// none is left shared).
    pub fn retain(&mut self, keep: impl Fn(&K) -> bool) {
        for part in &mut self.parts {
            if part.keys().all(&keep) {
                continue;
            }
            let before = part.len();
            let part = Arc::make_mut(part);
            part.retain(|k, _| keep(k));
            self.len -= before - part.len();
        }
    }

    /// (By any borrowed form of the key that hashes as the key does.)
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.parts[self.part_of(key)].get(key)
    }

    /// The key as the map holds it (to share it instead of making it again).
    pub fn get_key<Q>(&self, key: &Q) -> Option<&K>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.parts[self.part_of(key)].get_key_value(key).map(|(k, _)| k)
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.get(key).is_some()
    }

    /// The value to change, if the key is there (only then is anything
    /// copied).
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let p = self.part_of(key);
        if !self.parts[p].contains_key(key) {
            return None;
        }
        Arc::make_mut(&mut self.parts[p]).get_mut(key)
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.grow();
        let p = self.part_of(&key);
        let old = Arc::make_mut(&mut self.parts[p]).insert(key, value);
        self.len += usize::from(old.is_none());
        old
    }

    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let p = self.part_of(key);
        if !self.parts[p].contains_key(key) {
            return None;
        }
        self.len -= 1;
        Arc::make_mut(&mut self.parts[p]).remove(key)
    }

    /// The value of a key, a default one put in first if it has none.
    pub fn or_default(&mut self, key: K) -> &mut V
    where
        V: Default,
    {
        self.grow();
        let p = self.part_of(&key);
        if !self.parts[p].contains_key(&key) {
            self.len += 1;
        }
        Arc::make_mut(&mut self.parts[p]).entry(key).or_default()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.parts.iter().flat_map(|p| p.iter())
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.parts.iter().flat_map(|p| p.values())
    }

    /// Twice the parts once the parts are full.
    fn grow(&mut self) {
        if self.len < self.parts.len() * PART_ENTRIES {
            return;
        }
        let n = self.parts.len() * 2;
        let mut parts: Vec<FxHashMap<K, V>> =
            (0..n).map(|_| FxHashMap::with_capacity_and_hasher(PART_ENTRIES, FxBuildHasher)).collect();
        for old in std::mem::take(&mut self.parts) {
            match Arc::try_unwrap(old) {
                Ok(map) => {
                    for (k, v) in map {
                        parts[part_index(&k, n)].insert(k, v);
                    }
                }
                Err(shared) => {
                    for (k, v) in shared.iter() {
                        parts[part_index(k, n)].insert(k.clone(), v.clone());
                    }
                }
            }
        }
        self.parts = parts.into_iter().map(Arc::new).collect();
    }
}

impl<K: Hash + Eq + Clone, V: Clone> FromIterator<(K, V)> for PartMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = PartMap::default();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}

/// Items per part of a [`PartVec`].
const PART_ITEMS: usize = 1024;

/// A vector in parts shared between copies.
pub struct PartVec<T> {
    parts: Vec<Arc<Vec<T>>>,
    len: usize,
}

impl<T> Default for PartVec<T> {
    fn default() -> Self {
        PartVec { parts: Vec::new(), len: 0 }
    }
}

impl<T> Clone for PartVec<T> {
    fn clone(&self) -> Self {
        PartVec { parts: self.parts.clone(), len: self.len }
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for PartVec<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.parts.iter().flat_map(|p| p.iter())).finish()
    }
}

impl<T: Clone> PartVec<T> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, i: usize) -> Option<&T> {
        self.parts.get(i / PART_ITEMS)?.get(i % PART_ITEMS)
    }

    /// The item to change (its part is copied if it is shared).
    pub fn at_mut(&mut self, i: usize) -> &mut T {
        &mut Arc::make_mut(&mut self.parts[i / PART_ITEMS])[i % PART_ITEMS]
    }

    pub fn push(&mut self, item: T) {
        if self.len.is_multiple_of(PART_ITEMS) {
            self.parts.push(Arc::new(Vec::new()));
        }
        Arc::make_mut(self.parts.last_mut().expect("a part was added")).push(item);
        self.len += 1;
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.parts.iter().flat_map(|p| p.iter())
    }
}

impl<T> std::ops::Index<usize> for PartVec<T> {
    type Output = T;

    fn index(&self, i: usize) -> &T {
        &self.parts[i / PART_ITEMS][i % PART_ITEMS]
    }
}

impl<T: Clone> FromIterator<T> for PartVec<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut v = PartVec::default();
        for item in iter {
            v.push(item);
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_grows_through_parts_and_copies_stay_apart() {
        let mut m: PartMap<u32, String> = PartMap::default();
        for i in 0..10_000u32 {
            assert!(m.insert(i, i.to_string()).is_none());
        }
        assert_eq!(m.len(), 10_000);
        assert!(m.parts.len() > 1);
        let before = m.clone();
        assert_eq!(m.insert(7, "seven".into()).as_deref(), Some("7"));
        assert_eq!(m.remove(&8).as_deref(), Some("8"));
        assert!(m.remove(&8).is_none());
        m.or_default(20_000).push_str("new");
        m.get_mut(&9).unwrap().push('!');
        assert!(m.get_mut(&30_000).is_none());
        assert_eq!(m.len(), 10_000);
        assert_eq!(m.get(&7).unwrap(), "seven");
        assert_eq!(m.get(&9).unwrap(), "9!");
        assert_eq!(m.get(&20_000).unwrap(), "new");
        assert!(!m.contains_key(&8));
        // The copy taken before sees none of it, and most parts are shared.
        assert_eq!(before.len(), 10_000);
        assert_eq!(before.get(&7).unwrap(), "7");
        assert_eq!(before.get(&8).unwrap(), "8");
        assert_eq!(before.get(&9).unwrap(), "9");
        assert!(!before.contains_key(&20_000));
        let shared = m.parts.iter().zip(&before.parts).filter(|(a, b)| Arc::ptr_eq(a, b)).count();
        assert!(shared + 4 >= m.parts.len());
        assert_eq!(m.iter().count(), m.len());
        let mut all: Vec<u32> = before.iter().map(|(k, _)| *k).collect();
        all.sort_unstable();
        assert_eq!(all, (0..10_000).collect::<Vec<_>>());
        // Entries left out: the parts that lose none stay shared.
        let mut few = before.clone();
        few.retain(|k| *k != 5 && *k != 6);
        assert_eq!((few.len(), few.iter().count(), before.len()), (9_998, 9_998, 10_000));
        assert!(!few.contains_key(&5) && before.contains_key(&5));
        let shared = few.parts.iter().zip(&before.parts).filter(|(a, b)| Arc::ptr_eq(a, b)).count();
        assert!(shared + 2 >= few.parts.len());
    }

    #[test]
    fn a_vector_copies_the_part_it_changes() {
        let mut v: PartVec<u32> = (0..5000).collect();
        let before = v.clone();
        v.push(5000);
        *v.at_mut(3) = 33;
        assert_eq!((v.len(), before.len()), (5001, 5000));
        assert_eq!((v[3], before[3]), (33, 3));
        assert_eq!(v[5000], 5000);
        assert!(before.get(5000).is_none());
        assert_eq!(v.iter().count(), 5001);
        assert!(Arc::ptr_eq(&v.parts[1], &before.parts[1]));
    }
}
