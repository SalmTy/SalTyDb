//! Session subsets: subsets that belong to one session.
//!
//! A session subset is made with `Hierarchies('h')/<alias>.CreateSessionSubset`,
//! listed under `Hierarchies('h')/SessionSubsets`, and resolved in MDX
//! before the user's private subsets and the public ones of the same name.
//! Only its session sees it. It is not part of the database: it is gone
//! when the session ends or the server stops.

use saltydb_core::name::names_equal;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use saltydb_core::dimension::Subset;

/// A session's subset with its dimension and hierarchy.
pub type Entry = (String, String, Arc<Subset>);

/// A session's subsets as a request holds them: the ones there were when
/// it began, whatever is added or taken away meanwhile.
pub type Entries = Arc<Vec<Entry>>;

#[derive(Default)]
pub struct SessionSubsets {
    /// Per session (its token; requests without a session share one per
    /// user).
    map: Mutex<HashMap<String, Entries>>,
    counter: AtomicU64,
}

fn same(e: &Entry, dimension: &str, hierarchy: &str, name: &str) -> bool {
    names_equal(&e.0, dimension) && names_equal(&e.1, hierarchy) && names_equal(&e.2.name, name)
}

impl SessionSubsets {
    /// The subsets of a session, in creation order: shared, not copied
    /// (every request of the session asks, under the one lock of all of
    /// the database's sessions).
    pub fn of(&self, session: &str) -> Entries {
        self.map.lock().get(session).cloned().unwrap_or_default()
    }

    /// A name no subset has been given here.
    pub fn new_name(&self) -> String {
        format!("SessionSubset_{}", self.counter.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// Adds a subset; `false` when the session has one of that name there.
    pub fn insert(&self, session: &str, dimension: &str, hierarchy: &str, subset: Arc<Subset>) -> bool {
        let mut map = self.map.lock();
        let list = map.entry(session.to_string()).or_default();
        if list.iter().any(|e| same(e, dimension, hierarchy, &subset.name)) {
            return false;
        }
        Arc::make_mut(list).push((dimension.to_string(), hierarchy.to_string(), subset));
        true
    }

    pub fn remove(&self, session: &str, dimension: &str, hierarchy: &str, name: &str) -> bool {
        let mut map = self.map.lock();
        let Some(list) = map.get_mut(session) else { return false };
        if !list.iter().any(|e| same(e, dimension, hierarchy, name)) {
            return false;
        }
        Arc::make_mut(list).retain(|e| !same(e, dimension, hierarchy, name));
        if list.is_empty() {
            map.remove(session);
        }
        true
    }

    /// Drops the subsets of sessions that have ended.
    pub fn retain(&self, alive: impl Fn(&str) -> bool) {
        self.map.lock().retain(|session, _| alive(session));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subset(name: &str) -> Arc<Subset> {
        Arc::new(Subset { name: name.into(), expression: None, elements: vec!["a".into()] })
    }

    /// A request is given the session's subsets, not copies of them, and
    /// keeps those it began with.
    #[test]
    fn a_request_shares_the_subsets_it_began_with() {
        let s = SessionSubsets::default();
        let pick = subset("Pick");
        assert!(s.insert("one", "D", "D", pick.clone()));
        let (first, second) = (s.of("one"), s.of("one"));
        assert!(Arc::ptr_eq(&first, &second) && Arc::ptr_eq(&first[0].2, &pick));
        assert!(s.insert("one", "D", "D", subset("Other")));
        assert!(s.remove("one", "D", "D", "Pick"));
        assert_eq!(first.len(), 1, "a request that had begun");
        assert_eq!(first[0].2.name, "Pick");
        let now = s.of("one");
        assert_eq!(now.iter().map(|e| e.2.name.as_str()).collect::<Vec<_>>(), ["Other"]);
        // (A subset that stays is the same one after its neighbours changed.)
        let model = saltydb_core::Model::default().with_session_subsets(&first);
        assert!(Arc::ptr_eq(model.session_subset("D", "D", "pick").unwrap(), &pick));
    }

    /// They go to another node as they did when each was held by itself:
    /// the shared ones are written out as what they hold.
    #[test]
    fn the_wire_form_is_that_of_the_subsets_themselves() {
        let bytes = |v: &dyn Fn(&mut Vec<u8>)| {
            let mut b = Vec::new();
            v(&mut b);
            b
        };
        let plain = vec![("D".to_string(), "H".to_string(), Subset::clone(&subset("Pick")))];
        let shared: Entries = Arc::new(vec![("D".to_string(), "H".to_string(), subset("Pick"))]);
        let sent = bytes(&|b| ciborium::into_writer(&shared, b).unwrap());
        assert_eq!(sent, bytes(&|b| ciborium::into_writer(&plain, b).unwrap()));
        let read: Entries = ciborium::from_reader(sent.as_slice()).unwrap();
        assert_eq!(read, shared);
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
