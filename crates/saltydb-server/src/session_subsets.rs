//! Session subsets: subsets that belong to one session.
//!
//! A session subset is made with `Hierarchies('h')/<alias>.CreateSessionSubset`,
//! listed under `Hierarchies('h')/SessionSubsets`, and resolved in MDX
//! before the user's private subsets and the public ones of the same name.
//! Only its session sees it. It is not part of the database: it is gone
//! when the session ends or the server stops.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;
use saltydb_core::dimension::Subset;
use saltydb_core::NameKey;

/// A session's subset with its dimension and hierarchy.
pub type Entry = (String, String, Subset);

#[derive(Default)]
pub struct SessionSubsets {
    /// Per session (its token; requests without a session share one per
    /// user).
    map: Mutex<HashMap<String, Vec<Entry>>>,
    counter: AtomicU64,
}

fn same(e: &Entry, dimension: &str, hierarchy: &str, name: &str) -> bool {
    NameKey::new(&e.0) == NameKey::new(dimension)
        && NameKey::new(&e.1) == NameKey::new(hierarchy)
        && NameKey::new(&e.2.name) == NameKey::new(name)
}

impl SessionSubsets {
    /// The subsets of a session, in creation order.
    pub fn of(&self, session: &str) -> Vec<Entry> {
        self.map.lock().get(session).cloned().unwrap_or_default()
    }

    /// A name no subset has been given here.
    pub fn new_name(&self) -> String {
        format!("SessionSubset_{}", self.counter.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// Adds a subset; `false` when the session has one of that name there.
    pub fn insert(&self, session: &str, dimension: &str, hierarchy: &str, subset: Subset) -> bool {
        let mut map = self.map.lock();
        let list = map.entry(session.to_string()).or_default();
        if list.iter().any(|e| same(e, dimension, hierarchy, &subset.name)) {
            return false;
        }
        list.push((dimension.to_string(), hierarchy.to_string(), subset));
        true
    }

    pub fn remove(&self, session: &str, dimension: &str, hierarchy: &str, name: &str) -> bool {
        let mut map = self.map.lock();
        let Some(list) = map.get_mut(session) else { return false };
        let before = list.len();
        list.retain(|e| !same(e, dimension, hierarchy, name));
        let removed = list.len() != before;
        if list.is_empty() {
            map.remove(session);
        }
        removed
    }

    /// Drops the subsets of sessions that have ended.
    pub fn retain(&self, alive: impl Fn(&str) -> bool) {
        self.map.lock().retain(|session, _| alive(session));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subset(name: &str) -> Subset {
        Subset { name: name.into(), expression: None, elements: vec!["a".into()] }
    }

    #[test]
    fn each_session_has_its_own() {
        let s = SessionSubsets::default();
        assert!(s.insert("one", "D", "D", subset("Pick")));
        assert!(!s.insert("one", "d", "d", subset("pick")), "names are compared as object names are");
        assert!(s.insert("two", "D", "D", subset("Pick")));
        assert!(s.insert("one", "D", "Alt", subset("Pick")));
        assert_eq!(s.of("one").len(), 2);
        assert!(s.remove("one", "D", "D", "PICK") && !s.remove("one", "D", "D", "Pick"));
        s.retain(|session| session == "two");
        assert!(s.of("one").is_empty() && s.of("two").len() == 1);
        assert_ne!(s.new_name(), s.new_name());
    }
}
