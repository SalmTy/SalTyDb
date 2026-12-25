//! The cubes of a model by name, and how many of them are element
//! security cubes: whether any element may be hidden from anybody is asked
//! once a query, and a model may have thousands of cubes to look through.

use std::sync::Arc;

use indexmap::IndexMap;
use rustc_hash::FxBuildHasher;

use crate::cube::Cube;
use crate::name::NameKey;
use crate::security::ELEMENT_SECURITY_PREFIX;

type Map = IndexMap<NameKey, Arc<Cube>, FxBuildHasher>;

/// Read as the map it holds; cubes come and go through its own functions
/// alone, which keep the count.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cubes {
    map: Map,
    element_security: usize,
}

fn secures_elements(key: &NameKey) -> bool {
    crate::name::with_key(ELEMENT_SECURITY_PREFIX, |prefix| key.as_str().starts_with(prefix))
}

impl Cubes {
    /// Whether the model holds an element security cube, of whatever
    /// dimension.
    pub(crate) fn secure_elements(&self) -> bool {
        self.element_security > 0
    }

    pub(crate) fn insert(&mut self, key: NameKey, cube: Arc<Cube>) -> Option<Arc<Cube>> {
        let secures = secures_elements(&key);
        let was = self.map.insert(key, cube);
        self.element_security += usize::from(secures && was.is_none());
        was
    }

    pub(crate) fn shift_remove(&mut self, key: &NameKey) -> Option<Arc<Cube>> {
        let was = self.map.shift_remove(key);
        self.element_security -= usize::from(was.is_some() && secures_elements(key));
        was
    }

    /// The cube of a name, to put another version of it in its place.
    pub(crate) fn get_mut(&mut self, key: &NameKey) -> Option<&mut Arc<Cube>> {
        self.map.get_mut(key)
    }
}

impl std::ops::Deref for Cubes {
    type Target = Map;

    fn deref(&self) -> &Map {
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
