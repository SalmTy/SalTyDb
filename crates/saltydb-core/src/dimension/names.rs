//! What the names of a dimension mean, as something that looked names up
//! knows it (compiled rules: `rules::facts::Told`): whether a name it
//! asked for may mean another element now, or one where it meant none.

use super::*;

/// The names given last are kept by their hash, this many. (Something that
/// was worked out before more of them asks again.)
const GIVEN: usize = 32;

/// See [`Dimension::names`].
///
/// Changed in its place: a dimension is built by two changes an element, each
/// of which marks it and says what it named. (The list was moved out and in
/// again by each, and all of it up by one place for every name.)
#[derive(Debug, Clone)]
pub(crate) struct Names {
    stamp: u64,
    /// The names given last: `stamp` as it was before each, and what was
    /// given (an alias changed: the one before and the new one; 0: none).
    /// The oldest first, but that with `GIVEN` of them a new one takes the
    /// place of the oldest, which is at `oldest`.
    given: smallvec::SmallVec<[(u64, [u64; 2]); GIVEN]>,
    oldest: usize,
    /// The stamp the last of them led to: while `stamp` is another, more than
    /// names has changed since, and the list says nothing.
    leads_to: u64,
}

impl Names {
    pub(super) fn new(stamp: u64) -> Self {
        Names { stamp, given: smallvec::SmallVec::new(), oldest: 0, leads_to: stamp }
    }

    /// A name given or taken away.
    fn give(&mut self, name: [u64; 2]) {
        let given = (self.stamp, name);
        if self.given.len() < GIVEN {
            self.given.push(given);
        } else {
            self.given[self.oldest] = given;
            self.oldest = (self.oldest + 1) % GIVEN;
        }
        self.stamp = next_version();
        self.leads_to = self.stamp;
    }

    /// The names given, the last first.
    fn latest_first(&self) -> impl Iterator<Item = &(u64, [u64; 2])> {
        let (newer, older) = self.given.split_at(self.oldest);
        newer.iter().rev().chain(older.iter().rev())
    }
}

/// What the names were before a change (see [`Dimension::touch_noting`]).
#[derive(Debug)]
pub(crate) struct Before(u64);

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
    pub(crate) fn touch_noting(&mut self) -> Before {
        self.version = next_version();
        Before(std::mem::replace(&mut self.names.stamp, self.version))
    }

    /// The change marked by [`Self::touch_noting`] gave these names and took
    /// these away (by `name_hash`), and what every other name means is as it
    /// was `before`. (The aliases that rules give are apart from these: see
    /// [`Self::aliases_from`].)
    pub(crate) fn only_named(&mut self, before: Before, given: &[[u64; 2]]) {
        if given.len() > GIVEN {
            return;
        }
        let names = &mut self.names;
        names.stamp = before.0;
        if names.leads_to != names.stamp {
            // (Those are of before a change of more than names.)
            names.given.clear();
            (names.oldest, names.leads_to) = (0, names.stamp);
        }
        given.iter().for_each(|name| names.give(*name));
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
        if self.names.leads_to != self.names.stamp {
            return false;
        }
        let Some(at) = self.names.latest_first().position(|(before, _)| *before == known) else { return false };
        let since = self.names.latest_first().take(at + 1);
        since.flat_map(|(_, n)| n).filter(|n| **n != 0).for_each(|n| each(*n));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// What is said of the names given since each state of a dimension's, over
    /// many changes of every kind, is what a list of all of them says: those
    /// given since, or nothing where more than names has changed since, or
    /// more names than are kept.
    #[test]
    fn the_names_given_since_a_state_are_those_of_a_list_of_all() {
        let mut d = Dimension::new("D").unwrap();
        // The states since the names were last not told, and what led from
        // each to the next.
        let mut states = vec![d.names()];
        let mut led: Vec<[u64; 2]> = Vec::new();
        let mut before_that: Vec<u64> = Vec::new();
        let mut seed = 99u64;
        let mut told = 0;
        for i in 0..1500u64 {
            seed = crate::xorshift(seed);
            match seed % 100 {
                // (Not only names, or a change that failed half way.)
                0 => d.touch(),
                1 => drop(d.touch_noting()),
                // (Nothing of the names: a weight.)
                2..20 => {
                    let before = d.touch_noting();
                    d.only_named(before, &[]);
                }
                n => {
                    let given: Vec<[u64; 2]> = (0..1 + n % 3).map(|k| [10 * i + k + 1, (n % 2) * (i + 1)]).collect();
                    let before = d.touch_noting();
                    assert_ne!(d.names(), *states.last().unwrap(), "told of before it is said what was given");
                    d.only_named(before, &given);
                    // (Between the names of one change is a state nobody was shown.)
                    states.extend(vec![0; given.len()]);
                    led.extend(given);
                    *states.last_mut().unwrap() = d.names();
                }
            }
            if seed % 100 < 2 {
                before_that.extend(states.iter().rev().filter(|s| **s != 0).take(GIVEN));
                (states, led) = (vec![d.names()], Vec::new());
            }
            assert_eq!(d.names(), *states.last().unwrap());
            for (at, state) in states.iter().enumerate().filter(|(_, s)| **s != 0) {
                let mut since = Vec::new();
                let known = d.named_since(*state, |n| since.push(n));
                let mut want: Vec<u64> = led[at..].iter().flatten().copied().filter(|n| *n != 0).collect();
                assert_eq!(known, led.len() - at <= GIVEN, "{i}: {at} of {}", led.len());
                want.sort_unstable();
                since.sort_unstable();
                assert_eq!(since, if known { want } else { Vec::new() }, "{i}: {at} of {}", led.len());
                told += usize::from(known);
            }
            assert!(before_that.iter().all(|s| !d.named_since(*s, |_| ())), "{i}: of before more than names changed");
        }
        assert!(told > 10_000 && before_that.len() > 200, "{told} {}", before_that.len());
        // (What a change hands on is a number: the list stays where it is.)
        assert!(std::mem::size_of::<Before>() <= 8);
        // A copy of the dimension goes its own way.
        let (state, mut copy) = (d.names(), d.clone());
        let before = copy.touch_noting();
        copy.only_named(before, &[[5, 0]]);
        assert!(copy.named_since(state, |n| assert_eq!(n, 5)) && !d.named_since(copy.names(), |_| ()));
    }
}
