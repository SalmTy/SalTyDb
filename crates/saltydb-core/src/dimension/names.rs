//! What the names of a dimension mean, as something that looked names up
//! knows it (compiled rules: `rules::facts::Told`): whether a name it
//! asked for may mean another element now, or one where it meant none.

use super::*;

/// The names given last are kept by their hash, this many. (Something that
/// was worked out before more of them asks again.)
const GIVEN: usize = 32;

/// See [`Dimension::names`].
#[derive(Debug, Clone)]
pub(crate) struct Names {
    stamp: u64,
    /// The names given last, the oldest first: `stamp` as it was before each,
    /// and what was given (an alias changed: the one before and the new one;
    /// 0: none).
    given: smallvec::SmallVec<[(u64, [u64; 2]); GIVEN]>,
}

impl Names {
    pub(super) fn new(stamp: u64) -> Self {
        Names { stamp, given: smallvec::SmallVec::new() }
    }
}

/// A name as `Names` holds it: that of its key, so that names that are the
/// same name have the same. (Two that are not may have too, and one is then
/// taken for the other: asked again for nothing.)
pub(crate) fn name_hash(name: &str) -> u64 {
    use std::hash::Hasher;
    crate::name::with_key(name, |k| {
        let mut h = rustc_hash::FxHasher::default();
        h.write(k.as_bytes());
        h.finish().max(1)
    })
}

impl Dimension {
    /// Says what every name means in the dimension: which element, of which
    /// type, in which hierarchy, and which attributes there are. Another
    /// after any change that may change that, and one that no other dimension
    /// and no other state of this one has. (Not after an attribute that is
    /// no alias, or a weight: see [`Self::only_named`].)
    pub(crate) fn names(&self) -> u64 {
        self.names.stamp
    }

    /// Marks the dimension as changed, for a change that may turn out to have
    /// given names alone: what it returns is for [`Self::only_named`]. Until
    /// that is said, and so where the change fails half way, every name may
    /// mean something else.
    pub(crate) fn touch_noting(&mut self) -> Names {
        let version = next_version();
        self.version = version;
        std::mem::replace(&mut self.names, Names::new(version))
    }

    /// The change marked by [`Self::touch_noting`] gave these names and took
    /// these away (by `name_hash`), and what every other name means is as it
    /// was `before`. (The aliases that rules give are apart from these: see
    /// [`Self::aliases_from`].)
    pub(crate) fn only_named(&mut self, before: Names, given: &[[u64; 2]]) {
        if given.len() > GIVEN {
            return;
        }
        self.names = before;
        for name in given {
            let names = &mut self.names;
            if names.given.len() == GIVEN {
                names.given.remove(0);
            }
            names.given.push((names.stamp, *name));
            names.stamp = next_version();
        }
    }

    /// Whether rules may give the dimension's elements aliases.
    pub(crate) fn gives_aliases(&self) -> bool {
        self.ruled.as_ref().is_some_and(|rules| rules.aliases_given(self).next().is_some())
    }

    /// Which aliases rules give the dimension's elements: 0 where they give
    /// none, else a number that stays while what the aliases rest on does
    /// (`CubeRules::published_at`). They are looked up in the database's
    /// model, which is not the one this dimension is of where that is staged:
    /// `names` says nothing of them.
    pub(crate) fn aliases_from(&self) -> u64 {
        match &self.ruled {
            Some(rules) if self.gives_aliases() => rules.published_at(),
            _ => 0,
        }
    }

    /// The names given or taken away since the dimension's names were as
    /// `known` says ([`Self::names`]), each handed to `each`; `false` where
    /// that is not known: this is no later state of that one, or more has
    /// changed than names.
    pub(crate) fn named_since(&self, known: u64, mut each: impl FnMut(u64)) -> bool {
        if known == self.names.stamp {
            return true;
        }
        let Some(from) = self.names.given.iter().rposition(|(before, _)| *before == known) else { return false };
        self.names.given[from..].iter().flat_map(|(_, n)| n).filter(|n| **n != 0).for_each(|n| each(*n));
        true
    }

    /// The alias an attribute gives an element, as [`Self::only_named`] takes
    /// it (0: none, or no alias).
    pub(crate) fn alias_given(&self, id: ElementId, attribute: &str) -> u64 {
        match (self.attribute(attribute), self.attribute_value(attribute, id)) {
            (Some(a), Some(AttrValue::Text(t))) if a.kind == AttributeKind::Alias => name_hash(t),
            _ => 0,
        }
    }

    /// Whether an element is taken out of a hierarchy in the transaction
    /// under way (see `detached`): one added may be that one again.
    pub(crate) fn has_detached(&self) -> bool {
        !self.detached.is_empty()
    }
}
