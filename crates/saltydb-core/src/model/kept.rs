//! The cubes and the rules of a model, each with a number that says what
//! stands in it: what is worked out from which rules there are and which
//! dimensions the cubes have (what a cube's rules lead to: `rules::deps`) is
//! kept by these, and stays while a load adds elements, sets attributes and
//! writes cells.
//!
//! A number is taken from one count of the process at every change that
//! matters and goes with a copy of the model. So two models that have the
//! same one hold the same, whichever they are: a database's, a staged one, a
//! sandbox's, another database's; and what a transaction changed and gave up
//! has a number that nothing else has. The maps are changed through the
//! functions here alone (they lend themselves out to be read only), so no
//! change can be made without its number.
//!
//! The cubes come with a count, too: how many of them are element security
//! cubes. Whether any element may be hidden from anybody is asked once a
//! query, and a model may have thousands of cubes to look through.

use std::ops::Deref;
use std::sync::Arc;

use indexmap::IndexMap;
use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::cube::Cube;
use crate::name::NameKey;
use crate::rules::CubeRules;
use crate::security::ELEMENT_SECURITY_PREFIX;

type Map<V> = IndexMap<NameKey, Arc<V>, FxBuildHasher>;

fn next() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The cubes, in the order they were made. (Shared by the copies of a model
/// until one of them changes: a transaction copies its model at every change
/// it stages.)
#[derive(Debug, Clone, Default)]
pub(crate) struct Cubes {
    map: Arc<Map<Cube>>,
    shape: u64,
    element_security: usize,
}

fn secures_elements(key: &NameKey) -> bool {
    crate::name::with_key(ELEMENT_SECURITY_PREFIX, |prefix| key.as_str().starts_with(prefix))
}

impl Cubes {
    /// Says which cubes there are, in which order, and which dimensions each
    /// has. (Not which object stands for one: a copy of a cube with a
    /// transaction's cells, or a sandbox's, takes its place and leaves this
    /// as it was.)
    pub(crate) fn shape(&self) -> u64 {
        self.shape
    }

    /// Whether the model holds an element security cube, of whatever
    /// dimension.
    pub(crate) fn secure_elements(&self) -> bool {
        self.element_security > 0
    }

    pub(crate) fn insert(&mut self, key: NameKey, cube: Arc<Cube>) {
        let secures = secures_elements(&key);
        let same = self.map.get(&key).is_some_and(|c| {
            c.dimensions() == cube.dimensions() && c.attribute_dimension() == cube.attribute_dimension()
        });
        let was = Arc::make_mut(&mut self.map).insert(key, cube);
        self.element_security += usize::from(secures && was.is_none());
        if !same {
            self.shape = next();
        }
    }

    pub(crate) fn shift_remove(&mut self, key: &NameKey) -> Option<Arc<Cube>> {
        let gone = Arc::make_mut(&mut self.map).shift_remove(key);
        if gone.is_some() {
            self.element_security -= usize::from(secures_elements(key));
            self.shape = next();
        }
        gone
    }
}

impl Deref for Cubes {
    type Target = Map<Cube>;
    fn deref(&self) -> &Map<Cube> {
        &self.map
    }
}

/// The rules, by cube.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    map: Arc<Map<CubeRules>>,
    stamp: u64,
}

impl Rules {
    /// Says which cubes have which rules.
    pub(crate) fn stamp(&self) -> u64 {
        self.stamp
    }

    pub(crate) fn insert(&mut self, key: NameKey, rules: Arc<CubeRules>) {
        Arc::make_mut(&mut self.map).insert(key, rules);
        self.stamp = next();
    }

    pub(crate) fn shift_remove(&mut self, key: &NameKey) -> Option<Arc<CubeRules>> {
        if !self.map.contains_key(key) {
            return None;
        }
        self.stamp = next();
        Arc::make_mut(&mut self.map).shift_remove(key)
    }
}

impl Rules {
    /// Which of them give attributes is found again (`AttributeRules`): what
    /// goes by `stamp` goes by that too.
    pub(crate) fn renew(&mut self) {
        self.stamp = next();
    }
}

impl Deref for Rules {
    type Target = Map<CubeRules>;
    fn deref(&self) -> &Map<CubeRules> {
        &self.map
    }
}

/// The rules of attribute cubes, by the dimension whose attributes they give
/// (see `Model::note_attribute_rules`).
#[derive(Debug, Clone, Default)]
pub(crate) struct AttributeRules {
    map: Arc<FxHashMap<NameKey, Arc<CubeRules>>>,
    stamp: u64,
}

impl AttributeRules {
    pub(crate) fn new(map: FxHashMap<NameKey, Arc<CubeRules>>) -> Self {
        AttributeRules { map: Arc::new(map), stamp: next() }
    }

    /// Says which dimensions have which.
    pub(crate) fn stamp(&self) -> u64 {
        self.stamp
    }
}

impl Deref for AttributeRules {
    type Target = FxHashMap<NameKey, Arc<CubeRules>>;
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The count is that of the names, however the cubes came and went.
    #[test]
    fn the_element_security_cubes_are_counted() {
        let cube = |name: &str| Arc::new(Cube::new(name, vec!["D".into(), "}Groups".into()], &[1, 1], 0, 0));
        let mut cubes = Cubes::default();
        let put = |cubes: &mut Cubes, name: &str| cubes.insert(NameKey::new(name), cube(name));
        put(&mut cubes, "Sales");
        put(&mut cubes, "}CellSecurity_Sales");
        assert!(!cubes.secure_elements());
        put(&mut cubes, "}ElementSecurity_D");
        // (Another version of it, under another spelling.)
        put(&mut cubes, "}element security_d");
        assert!(cubes.secure_elements() && cubes.clone().secure_elements());
        put(&mut cubes, "}ElementSecurity_E");
        assert!(cubes.shift_remove(&NameKey::new("}ElementSecurity_D")).is_some());
        assert!(cubes.shift_remove(&NameKey::new("}ElementSecurity_D")).is_none());
        assert!(cubes.shift_remove(&NameKey::new("Sales")).is_some());
        assert!(cubes.secure_elements());
        assert!(cubes.shift_remove(&NameKey::new("}ElementSecurity_E")).is_some());
        assert!(!cubes.secure_elements() && cubes.len() == 1);
    }
}
