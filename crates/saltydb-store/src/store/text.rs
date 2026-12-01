//! The string cells of a store: in parts shared with its copies.
//!
//! A snapshot, a kernel's view or a checkpoint under way holds a copy of
//! the store. With the strings in one map, the first string written after
//! such a copy was taken copied every string of the cube (half a gigabyte
//! for five million comments), under the cube's write lock, for one cell.
//! In parts, it copies the part the cell is in: a thousand entries or so,
//! whose texts are shared.

use std::sync::Arc;

use rustc_hash::FxHashSet;

use super::*;
use crate::cow::PartMap;

#[derive(Debug, Clone)]
pub(super) enum TextKeys {
    Narrow(PartMap<u128, Arc<str>>),
    Wide(PartMap<Box<[ElementId]>, Arc<str>>),
}

impl TextKeys {
    pub(super) fn new(narrow: bool) -> Self {
        if narrow {
            TextKeys::Narrow(PartMap::default())
        } else {
            TextKeys::Wide(PartMap::default())
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            TextKeys::Narrow(m) => m.len(),
            TextKeys::Wide(m) => m.len(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Short texts written lately: a value written again (picklist cells repeat
/// a handful) is one text held once. A copy of the store starts without
/// them (only the store itself is written).
#[derive(Debug, Default)]
pub(super) struct Interned(FxHashSet<Arc<str>>);

/// Texts up to this long are looked for among the ones written lately.
const INTERN_BYTES: usize = 64;
/// Texts remembered, all let go when there are as many.
const INTERN_TEXTS: usize = 1024;

impl Clone for Interned {
    fn clone(&self) -> Self {
        Interned::default()
    }
}

impl Interned {
    pub(super) fn text(&mut self, value: &str) -> Arc<str> {
        if value.len() > INTERN_BYTES {
            return value.into();
        }
        if let Some(known) = self.0.get(value) {
            return known.clone();
        }
        if self.0.len() >= INTERN_TEXTS {
            self.0.clear();
        }
        let text: Arc<str> = value.into();
        self.0.insert(text.clone());
        text
    }
}
