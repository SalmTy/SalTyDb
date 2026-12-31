//! Dimensions, hierarchies, elements and element attributes.
//!
//! Storage model:
//! * Every dimension owns an *element pool*; each element gets a stable
//!   [`ElementId`] that is never reused. Cube cells are addressed by these ids.
//! * Leaf elements (numeric / string) are shared by all hierarchies of a
//!   dimension, exactly like the reference server: the leaf `Jan` in hierarchy `Period` and in
//!   alternate hierarchy `Quarters` is the same cell coordinate.
//! * Consolidated elements belong to a single hierarchy; two hierarchies may
//!   each own a consolidation with the same name.
//! * As in the reference server, once a dimension has an alternate hierarchy it also gets an
//!   automatically maintained `Leaves` hierarchy holding every leaf.
//! * Attribute values are keyed by element id, so numeric (and string)
//!   attributes can be stored against consolidated elements too.
//!
//! Committed dimensions are immutable (`Arc<Dimension>`); edits operate on a
//! clone inside a transaction, so readers never observe a half-applied change.

use crate::name::names_equal;
use std::sync::Arc;

use indexmap::IndexMap;
use parking_lot::RwLock;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::cow::{PartMap, PartVec};
use crate::name::{validate_name, NameKey, Owner};
use crate::{Error, Result};

pub type ElementId = saltydb_store::ElementId;

/// Name of the automatic all-leaves hierarchy.
pub const LEAVES_HIERARCHY: &str = "Leaves";

fn is_leaves_key(k: &NameKey) -> bool {
    k.as_str() == "leaves"
}

/// Whether a hierarchy's name is that of the all-leaves hierarchy (compared
/// as names are: `Lea ves` is it too).
pub fn is_leaves_name(name: &str) -> bool {
    crate::name::names_equal(name, LEAVES_HIERARCHY)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ElementType {
    Numeric,
    String,
    Consolidated,
}

impl ElementType {
    pub fn is_leaf(self) -> bool {
        !matches!(self, ElementType::Consolidated)
    }

    /// The reference server REST spelling (`Numeric`, `String`, `Consolidated`).
    pub fn as_str(self) -> &'static str {
        match self {
            ElementType::Numeric => "Numeric",
            ElementType::String => "String",
            ElementType::Consolidated => "Consolidated",
        }
    }

    /// The reference server enum value (1, 2, 3).
    pub fn code(self) -> i64 {
        match self {
            ElementType::Numeric => 1,
            ElementType::String => 2,
            ElementType::Consolidated => 3,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "numeric" | "n" | "1" => Some(ElementType::Numeric),
            "string" | "s" | "2" => Some(ElementType::String),
            "consolidated" | "c" | "3" => Some(ElementType::Consolidated),
            _ => None,
        }
    }
}

/// (Images hold elements packed, not as a map of these fields: see
/// `checkpoint::pieces`. The tests still write the map, to measure the
/// packed piece against it.)
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(Serialize, Deserialize))]
pub struct ElementEntry {
    pub name: std::sync::Arc<str>,
    pub etype: ElementType,
    /// Owning hierarchy for consolidated elements; `None` for shared leaves.
    #[cfg_attr(test, serde(deserialize_with = "crate::stored::required"))]
    pub hierarchy: Option<Owner>,
    pub alive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttributeKind {
    Numeric,
    String,
    Alias,
}

impl AttributeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AttributeKind::Numeric => "Numeric",
            AttributeKind::String => "String",
            AttributeKind::Alias => "Alias",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "numeric" | "n" => Some(AttributeKind::Numeric),
            "string" | "s" | "text" => Some(AttributeKind::String),
            "alias" | "a" => Some(AttributeKind::Alias),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttributeDef {
    pub name: String,
    pub kind: AttributeKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AttrValue {
    Number(f64),
    Text(String),
}

/// Weighted leaf expansion of an element: `(leaf id, accumulated weight)`,
/// sorted by leaf id. A leaf's own is held in place (a block was allocated
/// and freed for every leaf coordinate asked about: every coordinate of
/// every total of a grid). A consolidation whose leaves all count once, as
/// nearly every one does, holds their ids alone: four bytes a leaf, where
/// a weight beside each took sixteen (for every consolidation, of every
/// hierarchy, the leaves beneath it: the most a large dimension holds).
#[derive(Debug, Clone)]
pub enum LeafWeights {
    /// Of a consolidation with nothing beneath it.
    None,
    /// Of a leaf: itself, once.
    One(ElementId),
    /// Of a consolidation whose leaves all count once: shared with its
    /// hierarchy (and with any consolidation of the dimension over the same
    /// leaves).
    Unit(Arc<[ElementId]>),
    /// Of a consolidation with other weights: likewise shared.
    Weighted(Arc<[(ElementId, f64)]>),
}

impl LeafWeights {
    /// Whether every leaf's weight is 1: the sum of the leaves needs no
    /// multiplying, as nearly every consolidation's. Found when the
    /// leaves are first listed and kept with them until the hierarchy
    /// changes, so no sum looks through the weights to find it out.
    #[inline]
    pub fn unit(&self) -> bool {
        !matches!(self, LeafWeights::Weighted(_))
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            LeafWeights::None => 0,
            LeafWeights::One(_) => 1,
            LeafWeights::Unit(ids) => ids.len(),
            LeafWeights::Weighted(pairs) => pairs.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The leaves with their weights, in order of leaf id.
    #[inline]
    pub fn iter(&self) -> LeafIter<'_> {
        match self {
            LeafWeights::None => LeafIter::Ids([].iter()),
            LeafWeights::One(id) => LeafIter::Ids(std::slice::from_ref(id).iter()),
            LeafWeights::Unit(ids) => LeafIter::Ids(ids.iter()),
            LeafWeights::Weighted(pairs) => LeafIter::Pairs(pairs.iter()),
        }
    }

    /// The leaves alone, in order of leaf id.
    #[inline]
    pub fn ids(&self) -> impl ExactSizeIterator<Item = ElementId> + DoubleEndedIterator + Clone + '_ {
        self.iter().map(|(e, _)| e)
    }

    /// The `i`th leaf with its weight.
    #[inline]
    pub fn get(&self, i: usize) -> (ElementId, f64) {
        match self {
            LeafWeights::None => panic!("no leaf {i} of none"),
            LeafWeights::One(id) => {
                assert_eq!(i, 0, "leaf {i} of one");
                (*id, 1.0)
            }
            LeafWeights::Unit(ids) => (ids[i], 1.0),
            LeafWeights::Weighted(pairs) => pairs[i],
        }
    }

    /// Where a leaf is among these (`None`: not one of them).
    #[inline]
    pub fn position(&self, id: ElementId) -> Option<usize> {
        match self {
            LeafWeights::None => None,
            LeafWeights::One(e) => (*e == id).then_some(0),
            LeafWeights::Unit(ids) => ids.binary_search(&id).ok(),
            LeafWeights::Weighted(pairs) => pairs.binary_search_by_key(&id, |(e, _)| *e).ok(),
        }
    }

    /// The weight of a leaf among these (`None`: not one of them).
    #[inline]
    pub fn weight_of(&self, id: ElementId) -> Option<f64> {
        match self {
            LeafWeights::None => None,
            LeafWeights::One(e) => (*e == id).then_some(1.0),
            LeafWeights::Unit(ids) => ids.binary_search(&id).ok().map(|_| 1.0),
            LeafWeights::Weighted(pairs) => pairs.binary_search_by_key(&id, |(e, _)| *e).ok().map(|i| pairs[i].1),
        }
    }

    pub fn to_vec(&self) -> Vec<(ElementId, f64)> {
        self.iter().collect()
    }
}

/// The leaves of a [`LeafWeights`] with their weights.
#[derive(Clone, Debug)]
pub enum LeafIter<'a> {
    Ids(std::slice::Iter<'a, ElementId>),
    Pairs(std::slice::Iter<'a, (ElementId, f64)>),
}

impl Iterator for LeafIter<'_> {
    type Item = (ElementId, f64);
    #[inline]
    fn next(&mut self) -> Option<(ElementId, f64)> {
        match self {
            LeafIter::Ids(it) => it.next().map(|&e| (e, 1.0)),
            LeafIter::Pairs(it) => it.next().copied(),
        }
    }
    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            LeafIter::Ids(it) => it.size_hint(),
            LeafIter::Pairs(it) => it.size_hint(),
        }
    }
}

impl DoubleEndedIterator for LeafIter<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<(ElementId, f64)> {
        match self {
            LeafIter::Ids(it) => it.next_back().map(|&e| (e, 1.0)),
            LeafIter::Pairs(it) => it.next_back().copied(),
        }
    }
}

impl ExactSizeIterator for LeafIter<'_> {}

/// The leaf lists of a dimension's consolidations, each held once: two
/// consolidations over the same leaves (a total of one child, the same
/// rollup in two hierarchies) share one list. Weak, so a list no hierarchy
/// keeps any more goes; a copy of the dimension starts with none.
#[derive(Default)]
struct LeafLists(parking_lot::Mutex<FxHashMap<u64, Vec<WeakList>>>);

enum WeakList {
    Unit(std::sync::Weak<[ElementId]>),
    Weighted(std::sync::Weak<[(ElementId, f64)]>),
}

impl WeakList {
    /// Whether a hierarchy still holds the list.
    fn alive(&self) -> bool {
        match self {
            WeakList::Unit(w) => w.strong_count() > 0,
            WeakList::Weighted(w) => w.strong_count() > 0,
        }
    }
}

impl Clone for LeafLists {
    fn clone(&self) -> Self {
        LeafLists::default()
    }
}

impl std::fmt::Debug for LeafLists {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LeafLists")
    }
}

impl LeafLists {
    /// The list of these leaves the dimension holds, or this one, held
    /// from now on.
    fn intern(&self, list: LeafWeights) -> LeafWeights {
        use std::hash::{Hash, Hasher};
        let mut h = rustc_hash::FxHasher::default();
        match &list {
            LeafWeights::Unit(ids) => ids.hash(&mut h),
            LeafWeights::Weighted(pairs) => {
                for (e, w) in pairs.iter() {
                    e.hash(&mut h);
                    w.to_bits().hash(&mut h);
                }
            }
            LeafWeights::None | LeafWeights::One(_) => return list,
        }
        let key = h.finish();
        let mut map = self.0.lock();
        let held = map.entry(key).or_default();
        for w in held.iter() {
            match (w, &list) {
                (WeakList::Unit(w), LeafWeights::Unit(ids)) => {
                    if let Some(found) = w.upgrade().filter(|f| f[..] == ids[..]) {
                        return LeafWeights::Unit(found);
                    }
                }
                (WeakList::Weighted(w), LeafWeights::Weighted(pairs)) => {
                    let same = |f: &[(ElementId, f64)]| {
                        f.len() == pairs.len()
                            && f.iter().zip(pairs.iter()).all(|(a, b)| a.0 == b.0 && a.1.to_bits() == b.1.to_bits())
                    };
                    if let Some(found) = w.upgrade().filter(|f| same(f)) {
                        return LeafWeights::Weighted(found);
                    }
                }
                _ => {}
            }
        }
        held.retain(WeakList::alive);
        held.push(match &list {
            LeafWeights::Unit(ids) => WeakList::Unit(Arc::downgrade(ids)),
            LeafWeights::Weighted(pairs) => WeakList::Weighted(Arc::downgrade(pairs)),
            LeafWeights::None | LeafWeights::One(_) => unreachable!("returned above"),
        });
        // What no hierarchy holds any more is let go of now and then.
        if map.len() > 1024 && map.len().is_power_of_two() {
            map.retain(|_, held| {
                held.retain(WeakList::alive);
                !held.is_empty()
            });
        }
        list
    }
}

// ---------------------------------------------------------------------------
// Hierarchy
// ---------------------------------------------------------------------------

/// The parents of an element in a hierarchy, held in place up to four (as
/// large as the vector it was, which had its one parent in a block of its
/// own for every element: memory audit 12).
type Parents = smallvec::SmallVec<[ElementId; 4]>;

/// The parents of every element of a hierarchy: the one parent nearly
/// every element has in a table by element id (4 bytes an element of the
/// dimension, in parts shared with the copies of the hierarchy), and the
/// parents of the few with several beside it, in the order they were
/// given. (A map entry per element before, 37 bytes of it: memory audit
/// 12.)
#[derive(Clone, Default, Debug)]
struct ParentTable {
    one: PartVec<ElementId>,
    several: PartMap<ElementId, Parents>,
}

impl ParentTable {
    /// No parent.
    const NONE: ElementId = ElementId::MAX;
    /// Several: see `several`.
    const SEVERAL: ElementId = ElementId::MAX - 1;

    #[inline]
    fn of(&self, id: ElementId) -> &[ElementId] {
        match self.one.get(id as usize) {
            None | Some(&Self::NONE) => &[],
            Some(&Self::SEVERAL) => self.several.get(&id).map(|ps| ps.as_slice()).unwrap_or(&[]),
            Some(p) => std::slice::from_ref(p),
        }
    }

    /// Gives `child` another parent, after those it has.
    fn add(&mut self, child: ElementId, parent: ElementId) {
        while self.one.len() <= child as usize {
            self.one.push(Self::NONE);
        }
        match self.one[child as usize] {
            Self::NONE => *self.one.at_mut(child as usize) = parent,
            Self::SEVERAL => self.several.or_default(child).push(parent),
            first => {
                self.several.insert(child, Parents::from_slice(&[first, parent]));
                *self.one.at_mut(child as usize) = Self::SEVERAL;
            }
        }
    }

    /// Takes `parent` from the parents of `child`.
    fn remove(&mut self, child: ElementId, parent: ElementId) {
        match self.one.get(child as usize).copied() {
            None | Some(Self::NONE) => {}
            Some(Self::SEVERAL) => {
                let Some(ps) = self.several.get_mut(&child) else { return };
                ps.retain(|p| *p != parent);
                if ps.len() <= 1 {
                    let left = ps.first().copied().unwrap_or(Self::NONE);
                    self.several.remove(&child);
                    *self.one.at_mut(child as usize) = left;
                }
            }
            Some(p) if p == parent => *self.one.at_mut(child as usize) = Self::NONE,
            Some(_) => {}
        }
    }

    /// Takes every parent from `child` and gives them.
    fn take(&mut self, child: ElementId) -> Parents {
        match self.one.get(child as usize).copied() {
            None | Some(Self::NONE) => Parents::new(),
            Some(Self::SEVERAL) => {
                *self.one.at_mut(child as usize) = Self::NONE;
                self.several.remove(&child).unwrap_or_default()
            }
            Some(p) => {
                *self.one.at_mut(child as usize) = Self::NONE;
                Parents::from_slice(&[p])
            }
        }
    }
}

#[derive(Clone)]
pub struct Hierarchy {
    name: String,
    /// Members in hierarchy order; the position is the element `Index`.
    members: Members,
    /// The consolidations of the hierarchy by name. Its leaves are the
    /// dimension's, found by name there and here by membership: each
    /// hierarchy held every leaf it has again, about 30 bytes a leaf a
    /// hierarchy (memory audit 12), the `Leaves` hierarchy every leaf.
    by_name: PartMap<NameKey, ElementId>,
    /// (Each parent's list is shared with the copies of the hierarchy
    /// until it is changed.)
    children: PartMap<ElementId, Arc<Vec<(ElementId, f64)>>>,
    parents: ParentTable,
    /// Public subsets, in creation order.
    subsets: IndexMap<NameKey, Subset, FxBuildHasher>,
    /// Level names by depth (`}HierarchyProperties`); empty for the default
    /// `levelNNN`.
    level_names: Vec<String>,
    /// The default member's name (`}HierarchyProperties`), if set.
    default_member: Option<String>,
    caches: HierarchyCaches,
}

/// What was worked out about a hierarchy as it is, each once asked for:
/// forgotten with every change (`Hierarchy::forget`); a copy starts with
/// none.
#[derive(Default)]
struct HierarchyCaches {
    /// Weighted leaf expansions.
    leaf: RwLock<FxHashMap<ElementId, LeafWeights>>,
    /// The hierarchy's `Structure`.
    structure: std::sync::OnceLock<u8>,
    /// The members counted once per path to them (see `instances`).
    instances: std::sync::OnceLock<usize>,
    /// The depth of every member by element id.
    depth: std::sync::OnceLock<Arc<Vec<u32>>>,
    /// Every member's first parent and place in the order, by element id.
    tables: std::sync::OnceLock<Arc<MemberTables>>,
    /// Every member's place in the order, by element id.
    places: std::sync::OnceLock<Arc<Vec<u32>>>,
    /// The level of every consolidation, for a caller that asks for many
    /// (see `Dimension::levels`).
    levels: std::sync::OnceLock<Arc<LevelTable>>,
    /// The levels of consolidations asked for one by one (see
    /// `Dimension::element_level`).
    level_memo: parking_lot::Mutex<FxHashMap<ElementId, u32>>,
    /// What the hierarchy holds, as a number (see `Dimension::fingerprint`).
    fingerprint: std::sync::OnceLock<u64>,
}

impl Clone for HierarchyCaches {
    fn clone(&self) -> Self {
        HierarchyCaches::default()
    }
}

/// The members of a hierarchy in their order. A copy of a hierarchy shares
/// them: a model change copies every dimension it touches, and one element
/// added to a dimension of 200,000 copied (and hashed again) two lists of
/// that length and every parent's list of children, 2.4 ms. A change
/// copies the order (four bytes a member) and a part of the set.
#[derive(Clone, Default)]
struct Members {
    order: Arc<Vec<ElementId>>,
    /// Which elements are members: a bit by element id, in parts shared
    /// with the copies. (A map entry a member before: memory audit 12.)
    has: PartVec<u64>,
}

impl Members {
    fn len(&self) -> usize {
        self.order.len()
    }

    fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn iter(&self) -> std::slice::Iter<'_, ElementId> {
        self.order.iter()
    }

    fn get_index(&self, at: usize) -> Option<&ElementId> {
        self.order.get(at)
    }

    #[inline]
    fn contains(&self, id: &ElementId) -> bool {
        self.has.get(*id as usize / 64).is_some_and(|word| word >> (id % 64) & 1 == 1)
    }

    /// Adds a member at the end (one there already stays where it is).
    fn insert(&mut self, id: ElementId) {
        if !self.contains(&id) {
            while self.has.len() <= id as usize / 64 {
                self.has.push(0);
            }
            *self.has.at_mut(id as usize / 64) |= 1 << (id % 64);
            Arc::make_mut(&mut self.order).push(id);
        }
    }

    /// Takes a member out; those after it move up.
    fn shift_remove(&mut self, id: &ElementId) {
        if self.contains(id) {
            *self.has.at_mut(*id as usize / 64) &= !(1 << (id % 64));
            let order = Arc::make_mut(&mut self.order);
            if let Some(at) = order.iter().position(|m| m == id) {
                order.remove(at);
            }
        }
    }
}

impl FromIterator<ElementId> for Members {
    fn from_iter<I: IntoIterator<Item = ElementId>>(ids: I) -> Self {
        let mut members = Members::default();
        for id in ids {
            members.insert(id);
        }
        members
    }
}

/// A hierarchy's members by element id: what an axis asks of every member
/// it shows, read from a table where the hierarchy's maps (as large as the
/// hierarchy) cost a search each.
#[derive(Debug)]
pub struct MemberTables {
    /// The first parent (`ElementId::MAX`: none, or no member): the one an
    /// element is first met under, walking the hierarchy depth first from
    /// its roots in order. (Not the first of its parents as listed: a product
    /// in its family and under a later root of new launches, listed under the
    /// later root first, is its family's on the reference server.)
    parent: Vec<ElementId>,
    /// The depth (root = 0) of that first occurrence (`u32::MAX`: none).
    depth: Vec<u32>,
    /// No member has two parents: the first parents are all of them.
    single: bool,
    /// The place (from 1) where an element is first met walking the
    /// hierarchy depth first from its roots, a member under each of its
    /// parents (0: no member): its ordinal on the reference server.
    ordinal: Vec<u64>,
    /// Where no member has two parents: each member's place in the walk
    /// (`u32::MAX`: none) and the members under it, itself included. The
    /// members under `a` are the places `place[a]..place[a] + size[a]`.
    /// (Walking up from `id` to look for `a` took a step per level: the
    /// display flags of a set of a chain 5,000 levels deep asked it of
    /// every member and its ancestors, and took a minute.)
    place: Vec<u32>,
    size: Vec<u32>,
}

impl MemberTables {
    /// See `MemberTables::ordinal`.
    #[inline]
    pub fn ordinal(&self, id: ElementId) -> u64 {
        if self.single {
            // (Each member is met once: its ordinal is its place in the walk.)
            return self.place.get(id as usize).map_or(0, |p| p.wrapping_add(1) as u64);
        }
        self.ordinal.get(id as usize).copied().unwrap_or(0)
    }

    /// Whether `ancestor` is above `id`, where every member has one parent
    /// at most (`None` otherwise: the hierarchy has to be searched).
    #[inline]
    pub fn is_above(&self, ancestor: ElementId, id: ElementId) -> Option<bool> {
        if !self.single {
            return None;
        }
        let at = |e: ElementId| self.place.get(e as usize).copied().filter(|p| *p != u32::MAX);
        Some(match (at(ancestor), at(id)) {
            (Some(a), Some(i)) => a < i && i - a < self.size[ancestor as usize],
            _ => false,
        })
    }

    #[inline]
    pub fn parent(&self, id: ElementId) -> Option<ElementId> {
        self.parent.get(id as usize).copied().filter(|p| *p != ElementId::MAX)
    }

    /// No member has two parents.
    pub fn is_single(&self) -> bool {
        self.single
    }

    /// The depth (root = 0) of an element's first occurrence (see `parent`).
    pub fn depth(&self, id: ElementId) -> Option<u32> {
        self.depth.get(id as usize).copied().filter(|d| *d != u32::MAX)
    }
}

/// A public subset of a hierarchy: dynamic (an MDX set expression) or
/// static (a list of element names, kept in order).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subset {
    pub name: String,
    #[serde(deserialize_with = "crate::stored::required")]
    pub expression: Option<String>,
    pub elements: Vec<String>,
}

/// Refuses a dynamic subset: its elements are what its expression gives,
/// and they are `done` a static one.
fn static_only(sub: &Subset, done: &str) -> Result<()> {
    match &sub.expression {
        Some(_) => {
            Err(Error::invalid(format!("Subset '{}' is dynamic: elements are {done} a static subset", sub.name)))
        }
        None => Ok(()),
    }
}

/// Puts elements into a static subset (a dynamic one is refused): before
/// the listing at index `at`, or at the end (`None`, or an index past it).
pub fn add_to_static_subset(sub: &mut Subset, elements: &[String], at: Option<usize>) -> Result<()> {
    static_only(sub, "added to")?;
    let at = at.map_or(sub.elements.len(), |i| i.min(sub.elements.len()));
    sub.elements.splice(at..at, elements.iter().cloned());
    Ok(())
}

/// The elements a static subset keeps once one listing of `element` is
/// taken out: the one at index `at`, or the one nearest it (the earlier of
/// two as near). A listing names it by name or alias, or by its name where
/// the element is no more. A dynamic subset is refused; one that lists the
/// element no more (another change took it out meanwhile) keeps what it has.
pub fn kept_without_one_listing(
    d: &Dimension,
    h: &Hierarchy,
    sub: &Subset,
    element: &str,
    at: usize,
) -> Result<Vec<String>> {
    static_only(sub, "taken out of")?;
    let id = d.try_lookup_in(h, element);
    let names = |listed: &String| {
        crate::name::names_equal(listed, element) || id.is_some_and(|id| d.try_lookup_in(h, listed) == Some(id))
    };
    let nearest = sub
        .elements
        .iter()
        .enumerate()
        .filter(|(_, listed)| names(listed))
        .min_by_key(|(i, _)| (i.abs_diff(at), *i))
        .map(|(i, _)| i);
    let mut kept = sub.elements.clone();
    if let Some(i) = nearest {
        kept.remove(i);
    }
    Ok(kept)
}

/// The elements a static subset keeps once `elements` (each by name or
/// alias, taken out every time it is listed; `None`: all of them) are
/// taken out. A dynamic subset is refused, as is an element it does not
/// list.
pub fn kept_in_static_subset(
    d: &Dimension,
    h: &Hierarchy,
    sub: &Subset,
    elements: Option<&[String]>,
) -> Result<Vec<String>> {
    static_only(sub, "taken out of")?;
    let Some(elements) = elements else { return Ok(Vec::new()) };
    let listed: Vec<Option<ElementId>> = sub.elements.iter().map(|e| d.try_lookup_in(h, e)).collect();
    let mut out = Vec::with_capacity(elements.len());
    for e in elements {
        let id = d.lookup_in(h, e)?;
        if !listed.contains(&Some(id)) {
            return Err(Error::not_found("Element", d.element_name(id).to_string()));
        }
        out.push(id);
    }
    Ok(sub
        .elements
        .iter()
        .zip(&listed)
        .filter(|(_, id)| !id.is_some_and(|id| out.contains(&id)))
        .map(|(e, _)| e.clone())
        .collect())
}

impl std::fmt::Debug for Hierarchy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hierarchy").field("name", &self.name).field("members", &self.members.len()).finish()
    }
}

/// An edge `parent -> child` with a consolidation weight.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub parent: ElementId,
    pub child: ElementId,
    pub weight: f64,
}

impl Hierarchy {
    fn new(name: &str) -> Self {
        Hierarchy {
            name: name.to_string(),
            members: Members::default(),
            by_name: PartMap::default(),
            children: PartMap::default(),
            parents: ParentTable::default(),
            subsets: IndexMap::default(),
            level_names: Vec::new(),
            default_member: None,
            caches: HierarchyCaches::default(),
        }
    }

    /// One more than the highest member id (the length of the tables by
    /// element id).
    fn id_bound(&self) -> usize {
        self.members.iter().map(|id| *id as usize + 1).max().unwrap_or(0)
    }

    /// MDX depth of every member by element id (roots = 0; an element
    /// reached through several parents counts at its shallowest position;
    /// `u32::MAX` for an id that is no member). Worked out once per state
    /// of the hierarchy and shared by the queries over it.
    pub fn depth_table(&self) -> Arc<Vec<u32>> {
        self.caches.depth.get_or_init(|| Arc::new(self.work_out_depths())).clone()
    }

    fn work_out_depths(&self) -> Vec<u32> {
        let mut depth = vec![u32::MAX; self.id_bound()];
        let mut queue: std::collections::VecDeque<ElementId> = self.roots().collect();
        for r in &queue {
            depth[*r as usize] = 0;
        }
        while let Some(e) = queue.pop_front() {
            let d = depth[e as usize];
            for &(c, _) in self.children(e) {
                if let Some(slot @ &mut u32::MAX) = depth.get_mut(c as usize) {
                    *slot = d + 1;
                    queue.push_back(c);
                }
            }
        }
        depth
    }

    /// How many MDX levels (depths) the hierarchy has: one more than its
    /// deepest member's depth, 0 when it has no members.
    pub fn level_count(&self) -> u32 {
        self.depth_table().iter().copied().filter(|d| *d != u32::MAX).max().map_or(0, |d| d + 1)
    }

    /// The members' first parents and places by element id, worked out once
    /// per state of the hierarchy.
    pub fn member_tables(&self) -> &MemberTables {
        self.caches.tables.get_or_init(|| {
            let capacity = self.id_bound();
            let mut parent = vec![ElementId::MAX; capacity];
            let mut depth = vec![u32::MAX; capacity];
            let single = self.members.iter().all(|id| self.parents(*id).len() <= 1);
            // Depth first from the roots in order, children in order: the
            // first time an element is met gives its parent and depth.
            let mut stack: Vec<(ElementId, ElementId, u32)> = self.roots().map(|r| (r, ElementId::MAX, 0)).collect();
            stack.reverse();
            let mut walk: Vec<ElementId> = Vec::new();
            while let Some((e, p, d)) = stack.pop() {
                let Some(slot) = depth.get_mut(e as usize) else { continue };
                if *slot != u32::MAX {
                    continue;
                }
                *slot = d;
                parent[e as usize] = p;
                walk.push(e);
                for (c, _) in self.children(e).iter().rev() {
                    if depth.get(*c as usize).is_some_and(|x| *x == u32::MAX) {
                        stack.push((*c, e, d + 1));
                    }
                }
            }
            // (In a hierarchy of single parents the walk is depth first:
            // the members under one follow it in one run.)
            let (mut place, mut size) = (Vec::new(), Vec::new());
            if single {
                place = vec![u32::MAX; capacity];
                size = vec![0u32; capacity];
                for (i, e) in walk.iter().enumerate() {
                    place[*e as usize] = i as u32;
                }
                for e in walk.iter().rev() {
                    size[*e as usize] += 1;
                    let p = parent[*e as usize];
                    if p != ElementId::MAX {
                        size[p as usize] += size[*e as usize];
                    }
                }
            }
            if single {
                // (The ordinals are the places: two more walks of the
                // hierarchy and 8 bytes a member are not spent on them. They
                // took most of a first query's time over a large dimension.)
                return Arc::new(MemberTables { parent, depth, single, ordinal: Vec::new(), place, size });
            }
            // Each element's ordinal: a subtree met before is passed over by
            // the members under it (under every parent counted), not walked
            // again.
            let under = self.instances_under(capacity);
            let mut ordinal = vec![0u64; capacity];
            let mut at = 0u64;
            let mut todo: Vec<ElementId> = self.roots().collect();
            todo.reverse();
            while let Some(e) = todo.pop() {
                let Some(slot) = ordinal.get_mut(e as usize) else { continue };
                if *slot != 0 {
                    at = at.saturating_add(under[e as usize]);
                    continue;
                }
                at += 1;
                *slot = at;
                for (c, _) in self.children(e).iter().rev() {
                    todo.push(*c);
                }
            }
            Arc::new(MemberTables { parent, depth, single, ordinal, place, size })
        })
    }

    /// The members under each element (by id, of `capacity`), itself
    /// included and each counted once per path to it (0: not reached from
    /// a root).
    fn instances_under(&self, capacity: usize) -> Vec<u64> {
        let mut under = vec![0u64; capacity];
        let mut state = vec![0u8; capacity];
        let mut stack: Vec<ElementId> = self.roots().collect();
        while let Some(&e) = stack.last() {
            match state.get(e as usize).copied() {
                Some(0) => {
                    state[e as usize] = 1;
                    for (c, _) in self.children(e) {
                        if state.get(*c as usize) == Some(&0) {
                            stack.push(*c);
                        }
                    }
                }
                Some(1) => {
                    stack.pop();
                    let below = self.children(e).iter().map(|(c, _)| under.get(*c as usize).copied().unwrap_or(0));
                    under[e as usize] = below.fold(1u64, u64::saturating_add);
                    state[e as usize] = 2;
                }
                _ => {
                    stack.pop();
                }
            }
        }
        under
    }

    /// The members' places in the order by element id (`u32::MAX`: no
    /// member), worked out once per state of the hierarchy.
    fn places(&self) -> &[u32] {
        self.caches.places.get_or_init(|| {
            let mut places = vec![u32::MAX; self.id_bound()];
            for (at, id) in self.members.iter().enumerate() {
                places[*id as usize] = at as u32;
            }
            Arc::new(places)
        })
    }

    /// The name of the level at MDX depth `depth` (root = 0): its
    /// `}HierarchyProperties` name, or `levelNNN`.
    pub fn level_name(&self, depth: u32) -> String {
        match self.level_names.get(depth as usize) {
            Some(n) if !n.is_empty() => n.clone(),
            _ => format!("level{depth:03}"),
        }
    }

    /// The depth of the level with this name (custom or `levelNNN`).
    pub fn level_by_name(&self, name: &str) -> Option<u32> {
        if let Some(i) = self.level_names.iter().position(|n| !n.is_empty() && names_equal(n, name)) {
            return Some(i as u32);
        }
        name.to_ascii_lowercase().strip_prefix("level").and_then(|d| d.parse().ok())
    }

    /// How many levels have a stored name (custom or empty).
    pub fn level_names_len(&self) -> usize {
        self.level_names.len()
    }

    /// The default member's name, if `}HierarchyProperties` set one.
    pub fn default_member_name(&self) -> Option<&str> {
        self.default_member.as_deref()
    }

    pub fn subsets(&self) -> impl ExactSizeIterator<Item = &Subset> {
        self.subsets.values()
    }

    pub fn subset(&self, name: &str) -> Option<&Subset> {
        crate::name::with_key(name, |k| self.subsets.get(k))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_leaves(&self) -> bool {
        is_leaves_name(&self.name)
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// The members counted once per place in the hierarchy: an element
    /// under two parents counts twice, and so does everything below it.
    pub fn instances(&self) -> usize {
        *self.caches.instances.get_or_init(|| {
            if !self.members().any(|m| self.parents(m).len() > 1) {
                return self.len();
            }
            let under = self.instances_under(self.id_bound());
            self.roots().fold(0usize, |n, r| n.saturating_add(under[r as usize] as usize))
        })
    }

    /// The members of `among` counted as `instances` counts all of them,
    /// in the hierarchy they make by themselves: one with no parent among
    /// them is a root.
    pub fn places_among(&self, among: &rustc_hash::FxHashSet<ElementId>) -> usize {
        let parents = |e: ElementId| self.parents(e).iter().copied().filter(|p| among.contains(p));
        if !among.iter().any(|e| self.parents(*e).len() > 1 && parents(*e).nth(1).is_some()) {
            return among.len();
        }
        // Each one's places are those of its parents, worked out first.
        let mut places: rustc_hash::FxHashMap<ElementId, usize> = Default::default();
        let mut total = 0usize;
        for &from in among {
            let mut stack = vec![from];
            while let Some(&e) = stack.last() {
                if places.contains_key(&e) {
                    stack.pop();
                    continue;
                }
                let before = stack.len();
                stack.extend(parents(e).filter(|p| !places.contains_key(p)));
                if stack.len() == before {
                    let under: usize = parents(e).fold(0, |n, p| n.saturating_add(places[&p]));
                    places.insert(e, under.max(1));
                    total = total.saturating_add(under.max(1));
                    stack.pop();
                }
            }
        }
        total
    }

    /// Members in hierarchy order. (The type is told so that a caller can
    /// go through no members, its default, by the same code.)
    pub fn members(&self) -> std::iter::Copied<std::slice::Iter<'_, ElementId>> {
        self.members.iter().copied()
    }

    /// The member at a position of the hierarchy's order.
    pub fn member_at(&self, index: usize) -> Option<ElementId> {
        self.members.get_index(index).copied()
    }

    pub fn contains(&self, id: ElementId) -> bool {
        self.members.contains(&id)
    }

    /// Zero-based position of the element in the hierarchy.
    pub fn index_of(&self, id: ElementId) -> Option<usize> {
        self.places().get(id as usize).copied().filter(|at| *at != u32::MAX).map(|at| at as usize)
    }

    pub fn children(&self, id: ElementId) -> &[(ElementId, f64)] {
        self.children.get(&id).map(|kids| kids.as_slice()).unwrap_or(&[])
    }

    pub fn parents(&self, id: ElementId) -> &[ElementId] {
        self.parents.of(id)
    }

    pub fn edges(&self) -> impl Iterator<Item = Edge> + '_ {
        // Deterministic order: parents in member order, children in edge order.
        self.members
            .iter()
            .flat_map(move |p| self.children(*p).iter().map(move |&(c, w)| Edge { parent: *p, child: c, weight: w }))
    }

    pub fn roots(&self) -> impl Iterator<Item = ElementId> + '_ {
        self.members.iter().copied().filter(move |id| self.parents(*id).is_empty())
    }

    /// The reference server `Structure`: 0 when every bottom element sits at the same depth
    /// below its root (balanced), 2 otherwise (unbalanced).
    pub fn structure(&self) -> u8 {
        *self.caches.structure.get_or_init(|| self.work_out_structure())
    }

    /// Forgets what was worked out about the hierarchy as it was.
    fn forget(&mut self) {
        self.caches = HierarchyCaches::default();
    }

    fn work_out_structure(&self) -> u8 {
        // (The depths kept, where a query asked for them; else worked out
        // for this and let go.)
        let depth = match self.caches.depth.get() {
            Some(kept) => kept.clone(),
            None => Arc::new(self.work_out_depths()),
        };
        let mut leaf_depths = self
            .members
            .iter()
            .filter(|m| self.children(**m).is_empty())
            .map(|m| depth[*m as usize])
            .filter(|d| *d != u32::MAX);
        match leaf_depths.next() {
            None => 0,
            Some(first) => {
                if leaf_depths.all(|d| d == first) {
                    0
                } else {
                    2
                }
            }
        }
    }

    /// Is `ancestor` reachable upwards from `id` (or equal to it)?
    pub fn is_ancestor(&self, ancestor: ElementId, id: ElementId) -> bool {
        if ancestor == id {
            return true;
        }
        // A chain of single parents (the usual hierarchy) is walked as it is.
        let mut id = id;
        let mut steps = 0usize;
        loop {
            match self.parents(id) {
                [] => return false,
                [p] if steps <= self.members.len() => {
                    if *p == ancestor {
                        return true;
                    }
                    id = *p;
                    steps += 1;
                }
                _ => break,
            }
        }
        let mut stack: Vec<ElementId> = self.parents(id).to_vec();
        let mut seen = rustc_hash::FxHashSet::default();
        while let Some(p) = stack.pop() {
            if p == ancestor {
                return true;
            }
            if seen.insert(p) {
                stack.extend_from_slice(self.parents(p));
            }
        }
        false
    }

    /// (By the key of its name, which the caller has or finds: the
    /// dimension and each hierarchy a leaf is in held a copy of their own,
    /// an allocation each. Memory audit 12.)
    fn insert_member(&mut self, id: ElementId, key: NameKey, leaf: bool) {
        self.members.insert(id);
        if !leaf {
            self.by_name.insert(key, id);
        }
    }

    fn remove_member(&mut self, id: ElementId, name: &str) {
        if let Some(kids) = self.children.remove(&id) {
            for (c, _) in kids.iter() {
                self.parents.remove(*c, id);
            }
        }
        {
            for p in self.parents.take(id) {
                if let Some(kids) = self.children.get_mut(&p) {
                    let kids = Arc::make_mut(kids);
                    kids.retain(|(c, _)| *c != id);
                    if kids.is_empty() {
                        self.children.remove(&p);
                    }
                }
            }
        }
        self.members.shift_remove(&id);
        self.by_name.remove(&NameKey::new(name));
    }

    /// Weighted leaf expansion, cached. String leaves never consolidate.
    /// A child of weight 0 is no part of its parent, as on the reference
    /// server: what lies beneath it only through such children is left out
    /// (it adds nothing to the total, an error cell there does not make the
    /// total one, and spreading into the total leaves it alone). A leaf
    /// whose weights cancel over several paths stays, with weight 0.
    fn leaf_weights(&self, id: ElementId, pool: &PartVec<ElementEntry>, lists: &LeafLists) -> LeafWeights {
        if let Some(hit) = self.caches.leaf.read().get(&id) {
            return hit.clone();
        }
        let mut acc: FxHashMap<ElementId, f64> = FxHashMap::default();
        let mut stack: Vec<(ElementId, f64)> = vec![(id, 1.0)];
        while let Some((e, w)) = stack.pop() {
            match pool[e as usize].etype {
                ElementType::Numeric => *acc.entry(e).or_insert(0.0) += w,
                ElementType::String => {}
                ElementType::Consolidated => {
                    for &(c, cw) in self.children(e) {
                        if cw != 0.0 {
                            stack.push((c, w * cw));
                        }
                    }
                }
            }
        }
        let mut v: Vec<(ElementId, f64)> = acc.into_iter().collect();
        v.sort_unstable_by_key(|(e, _)| *e);
        let list = if v.iter().all(|(_, w)| *w == 1.0) {
            LeafWeights::Unit(v.iter().map(|(e, _)| *e).collect())
        } else {
            LeafWeights::Weighted(v.into())
        };
        let list = lists.intern(list);
        self.caches.leaf.write().insert(id, list.clone());
        list
    }
}

// ---------------------------------------------------------------------------
// Dimension
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Dimension {
    name: String,
    pool: PartVec<ElementEntry>,
    /// Live leaf elements by name (shared across hierarchies).
    leaves: PartMap<NameKey, ElementId>,
    hierarchies: IndexMap<NameKey, Hierarchy, FxBuildHasher>,
    /// The leaf lists of the hierarchies' consolidations, each held once.
    leaf_lists: LeafLists,
    attributes: IndexMap<NameKey, AttributeDef, FxBuildHasher>,
    attr_values: FxHashMap<NameKey, PartMap<ElementId, AttrValue>>,
    /// Alias value -> element id (alias values are unique per dimension).
    aliases: PartMap<NameKey, ElementId>,
    /// Elements taken out of a hierarchy (hierarchy, name) in the
    /// transaction under way, kept until it releases them.
    detached: FxHashMap<(NameKey, NameKey), ElementId>,
    /// Changes whenever the dimension changes (cache validity).
    version: u64,
    /// What its names mean, for what was worked out from them.
    names: names::Names,
    /// The rules of its attribute cube, which may give aliases.
    pub(crate) ruled: Option<Arc<crate::rules::CubeRules>>,
}

/// The levels of a hierarchy's consolidations (see `Dimension::levels`).
#[derive(Debug, Default)]
pub struct LevelTable {
    by_id: FxHashMap<ElementId, u32>,
    /// The highest level of any member (0 when every member is a leaf).
    max: u32,
}

/// Element levels of one hierarchy, read without a lock: for a caller about
/// to ask for many (a listing of elements, a sort by level, a rule asking
/// for the number of levels).
#[derive(Clone)]
pub struct Levels<'a> {
    d: &'a Dimension,
    table: Arc<LevelTable>,
}

impl Levels<'_> {
    /// An element's level, as `Dimension::element_level` gives it.
    pub fn of(&self, id: ElementId) -> u32 {
        if self.d.pool[id as usize].etype.is_leaf() {
            return 0;
        }
        // (A consolidation that is no member of the hierarchy: level 1, as
        // one without children.)
        self.table.by_id.get(&id).copied().unwrap_or(1)
    }

    /// The highest level of any member of the hierarchy.
    pub fn max(&self) -> u32 {
        self.table.max
    }
}

/// Dimension versions: unique across the process, so a changed dimension
/// never reuses a version.
static NEXT_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_version() -> u64 {
    NEXT_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Dimension {
    /// The dimension's version: changes whenever the dimension does.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Marks the dimension as changed, and what any of its names means with
    /// it. (What its hierarchies worked out is forgotten by each change
    /// itself: see `forget`.)
    pub(crate) fn touch(&mut self) {
        self.touch_noting();
    }

    /// A dimension changed again (inside one transaction, say) is changed
    /// in place: what its hierarchies worked out before no longer holds.
    /// Every change of its hierarchies' members or edges calls it first.
    fn forget(&mut self) {
        for h in self.hierarchies.values_mut() {
            h.forget();
        }
    }

    /// A dimension with nothing in it, not even a hierarchy.
    fn bare(name: String) -> Self {
        let version = next_version();
        Dimension {
            name,
            pool: PartVec::default(),
            leaves: PartMap::default(),
            hierarchies: IndexMap::default(),
            attributes: IndexMap::default(),
            attr_values: FxHashMap::default(),
            aliases: PartMap::default(),
            detached: FxHashMap::default(),
            version,
            names: names::Names::new(version),
            leaf_lists: LeafLists::default(),
            ruled: None,
        }
    }

    pub fn new(name: &str) -> Result<Self> {
        let mut d = Dimension::new_empty(name)?;
        d.hierarchies.insert(NameKey::new(name), Hierarchy::new(name));
        Ok(d)
    }

    /// A dimension without any hierarchy, as the reference server creates one when no
    /// hierarchy is supplied. Creating a hierarchy with the dimension's name
    /// later makes it the default hierarchy.
    pub fn new_empty(name: &str) -> Result<Self> {
        validate_name("Dimension", name)?;
        Ok(Dimension::bare(name.to_string()))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Size of the element id space (including dead ids).
    pub fn id_capacity(&self) -> usize {
        self.pool.len()
    }

    pub fn element(&self, id: ElementId) -> Option<&ElementEntry> {
        self.pool.get(id as usize).filter(|e| e.alive)
    }

    pub fn element_name(&self, id: ElementId) -> &str {
        &self.pool[id as usize].name
    }

    pub fn element_type(&self, id: ElementId) -> ElementType {
        self.pool[id as usize].etype
    }

    /// An element of this dimension in the dimension as it is `now`: the one
    /// of its name there, at the same id or another (`None`: it is gone).
    pub fn element_in(&self, id: ElementId, now: &Dimension) -> Option<ElementId> {
        self.element(id)?;
        let name = self.element_name(id);
        let of_the_name = |id: &ElementId| now.element(*id).is_some() && now.element_name(*id) == name;
        Some(id)
            .filter(of_the_name)
            .or_else(|| now.hierarchies().find_map(|h| now.try_lookup_in(h, name)).filter(of_the_name))
    }

    /// The hierarchy named like the dimension (absent for a dimension
    /// created without hierarchies).
    pub fn default_hierarchy(&self) -> Option<&Hierarchy> {
        crate::name::with_key(&self.name, |k| self.hierarchies.get(k))
    }

    /// The default hierarchy, else the first there is.
    pub fn main_hierarchy(&self) -> Option<&Hierarchy> {
        self.default_hierarchy().or_else(|| self.hierarchies().next())
    }

    pub fn hierarchies(&self) -> impl Iterator<Item = &Hierarchy> {
        self.hierarchies.values()
    }

    /// `Leaves` once the dimension has alternate hierarchies, else empty.
    pub fn all_leaves_hierarchy_name(&self) -> &str {
        if self.hierarchies.keys().any(is_leaves_key) {
            LEAVES_HIERARCHY
        } else {
            ""
        }
    }

    pub fn hierarchy(&self, name: &str) -> Option<&Hierarchy> {
        crate::name::with_key(name, |k| self.hierarchies.get(k))
    }

    /// A hierarchy and its position among the dimension's hierarchies, for
    /// `hierarchy_at`: callers that ask for the same hierarchy many times
    /// (a query, per member) look its name up once.
    pub fn hierarchy_position(&self, name: &str) -> Option<usize> {
        crate::name::with_key(name, |k| self.hierarchies.get_index_of(k))
    }

    /// The hierarchy at a position `hierarchy_position` gave (of this same
    /// state of the dimension).
    pub fn hierarchy_at(&self, position: usize) -> Option<&Hierarchy> {
        self.hierarchies.get_index(position).map(|(_, h)| h)
    }

    pub fn hierarchy_or_err(&self, name: &str) -> Result<&Hierarchy> {
        self.hierarchy(name).ok_or_else(|| Error::not_found("Hierarchy", name))
    }

    fn hierarchy_mut(&mut self, name: &str) -> Result<&mut Hierarchy> {
        self.hierarchies.get_mut(&NameKey::new(name)).ok_or_else(|| Error::not_found("Hierarchy", name))
    }

    /// The place of a hierarchy among the dimension's, for user edits of
    /// what `Leaves` has none of (edges, an order, level names).
    fn editable_hierarchy(&self, name: &str) -> Result<usize> {
        let key = NameKey::new(name);
        let at = self.hierarchies.get_index_of(&key).ok_or_else(|| Error::not_found("Hierarchy", name))?;
        if is_leaves_key(&key) {
            return Err(Error::LeafConsolidation(format!("the Leaves hierarchy of '{}' holds leaves only", self.name)));
        }
        Ok(at)
    }

    /// Whether another hierarchy has a consolidation of this name.
    fn consolidated_elsewhere(&self, hierarchy: &NameKey, name: &NameKey) -> bool {
        self.hierarchies.iter().any(|(k, h)| {
            k != hierarchy && h.by_name.get(name).is_some_and(|id| !self.pool[*id as usize].etype.is_leaf())
        })
    }

    /// The element of a hierarchy with this name (not an alias): one of its
    /// consolidations, or a leaf of the dimension the hierarchy has.
    pub fn find_in(&self, h: &Hierarchy, name: &str) -> Option<ElementId> {
        crate::name::with_key(name, |key| self.named_in(h, key))
    }

    /// The element of this dimension that is element `id` of `other`, an
    /// earlier or later state of it: the same id where that holds the same
    /// element (name, type and hierarchy), else the element of that name and
    /// type (a leaf of the dimension, or a consolidation of the same
    /// hierarchy). `None` when this state has no such element (deleted), or
    /// `other` has no element `id`. (Ids are places in the dimension's
    /// pool: two states that each added an element have given the same id
    /// to different elements.)
    pub fn element_as_in(&self, other: &Dimension, id: ElementId) -> Option<ElementId> {
        let then = other.element(id)?;
        self.element_like(id, &then.name, then.etype, then.hierarchy.map(Owner::key))
    }

    /// The element named `name`, of type `etype`, a consolidation of
    /// `hierarchy`'s own (`None`: a leaf): the one at `id` if that is it,
    /// else the one of that name (see [`Self::element_as_in`]).
    pub fn element_like(
        &self,
        id: ElementId,
        name: &str,
        etype: ElementType,
        hierarchy: Option<&NameKey>,
    ) -> Option<ElementId> {
        let key = NameKey::new(name);
        let alike = |e: &ElementEntry| {
            e.etype == etype && e.hierarchy.map(Owner::key) == hierarchy && NameKey::new(&e.name) == key
        };
        if self.element(id).is_some_and(alike) {
            return Some(id);
        }
        let found = match hierarchy {
            None => self.leaves.get(&key).copied(),
            Some(h) => self.hierarchies.get(h).and_then(|h| h.by_name.get(&key).copied()),
        }?;
        self.element(found).is_some_and(alike).then_some(found)
    }

    #[inline]
    fn named_in<Q>(&self, h: &Hierarchy, key: &Q) -> Option<ElementId>
    where
        NameKey: std::borrow::Borrow<Q>,
        Q: std::hash::Hash + Eq + ?Sized,
    {
        h.by_name.get(key).copied().or_else(|| self.leaves.get(key).copied().filter(|id| h.contains(*id)))
    }

    /// Resolves an element (by name or alias) within a hierarchy.
    pub fn lookup(&self, hierarchy: &str, name: &str) -> Result<ElementId> {
        let h = self.hierarchy_or_err(hierarchy)?;
        self.lookup_in(h, name)
    }

    pub fn lookup_in(&self, h: &Hierarchy, name: &str) -> Result<ElementId> {
        self.try_lookup_in(h, name).ok_or_else(|| Error::not_found("Element", name))
    }

    /// The element of `h` with this name or alias, if any (`lookup_in`
    /// without the error).
    pub fn try_lookup_in(&self, h: &Hierarchy, name: &str) -> Option<ElementId> {
        // (Folded without allocating: every cell a process addresses by
        // names comes through here once per dimension.)
        let found = crate::name::with_key(name, |key| {
            self.named_in(h, key).or_else(|| self.aliases.get(key).copied().filter(|id| h.contains(*id)))
        });
        // (An alias a rule gives: after the names and the aliases written.)
        found.or_else(|| self.ruled.as_ref()?.alias(name).filter(|id| h.contains(*id)))
    }

    /// The element of the default hierarchy with this name or alias, if any.
    pub fn lookup_default(&self, name: &str) -> Option<ElementId> {
        self.try_lookup_in(self.default_hierarchy()?, name)
    }

    /// The element of the default hierarchy that has this name itself, no
    /// alias: how the rights on an object are found in the list of the
    /// objects of its kind.
    pub fn own_default(&self, name: &str) -> Option<ElementId> {
        self.find_in(self.default_hierarchy()?, name)
    }

    /// The element a name was written for as an alias (not one a rule gives).
    pub(crate) fn alias_written(&self, name: &str) -> Option<ElementId> {
        crate::name::with_key(name, |key| self.aliases.get(key).copied())
    }

    /// The leaf of `Leaves` with this name: what a cell's address means by a
    /// name the default hierarchy does not have.
    pub fn other_leaf(&self, name: &str) -> Option<ElementId> {
        if self.hierarchies.len() == 1 {
            return None;
        }
        self.try_lookup_in(self.hierarchy(LEAVES_HIERARCHY)?, name)
    }

    /// The consolidation with this name, where the default hierarchy has
    /// none and exactly one other has it.
    pub fn only_consolidation(&self, name: &str) -> Option<ElementId> {
        if self.hierarchies.len() == 1 {
            return None;
        }
        let mut found = None;
        for h in self.hierarchies.values().filter(|h| !h.is_leaves()) {
            if let Some(id) = self.try_lookup_in(h, name) {
                if found.replace(id).is_some_and(|before| before != id) {
                    return None;
                }
            }
        }
        found
    }

    /// Whether the cell of a total of one hierarchy, asked for at an element
    /// that hierarchy does not have, is that of the leaves under both.
    pub fn meets(&self, total: ElementId, element: ElementId) -> bool {
        self.hierarchies.len() > 1
            && !self.pool[total as usize].etype.is_leaf()
            && self.owning_hierarchy(total).is_some_and(|h| !h.contains(element))
    }

    /// The leaves under both of two elements, with the products of their
    /// weights.
    pub fn met(&self, a: ElementId, b: ElementId) -> Vec<(ElementId, f64)> {
        let under: rustc_hash::FxHashMap<ElementId, f64> = self.leaf_weights(b).iter().collect();
        let both = self.leaf_weights(a);
        both.iter().filter_map(|(l, w)| under.get(&l).map(|x| (l, w * x))).filter(|(_, w)| *w != 0.0).collect()
    }

    /// An element as a cell's address names it: of the default hierarchy,
    /// or a leaf of another.
    pub fn cell_element(&self, name: &str) -> Result<ElementId> {
        self.lookup(&self.name, name).or_else(|e| self.other_leaf(name).ok_or(e))
    }

    /// As [`Self::cell_element`], and `Hierarchy:Element` for an element of
    /// a hierarchy: a consolidation of another one has no other name.
    pub fn cell_element_or_path(&self, name: &str) -> Result<ElementId> {
        self.cell_element(name).or_else(|e| match name.split_once(':') {
            Some((h, en)) if self.hierarchy(h.trim()).is_some() => self.lookup(h.trim(), en.trim()),
            _ => Err(e),
        })
    }

    /// The reference server element level within a hierarchy: 0 for leaves, otherwise
    /// 1 + the highest child level (so an empty consolidation is level 1).
    ///
    /// For one element now and then: a cold call walks only the element's
    /// subtree. A caller about to ask for many elements of one hierarchy
    /// takes `levels` once instead.
    pub fn element_level(&self, h: &Hierarchy, id: ElementId) -> u32 {
        if self.pool[id as usize].etype.is_leaf() {
            return 0;
        }
        if let Some(table) = h.caches.levels.get() {
            if let Some(l) = table.by_id.get(&id) {
                return *l;
            }
        }
        // Remembered until the hierarchy changes: one walk of a subtree
        // gives the level of every consolidation in it.
        self.level_walk(h, id, 0, &mut h.caches.level_memo.lock())
    }

    /// The level of an element (see `element_level`), at `depth` below
    /// where the walk began, with every consolidation's met on the way
    /// remembered in `known`.
    fn level_walk(&self, h: &Hierarchy, id: ElementId, depth: u32, known: &mut FxHashMap<ElementId, u32>) -> u32 {
        if self.pool[id as usize].etype.is_leaf() || depth > 10_000 {
            return 0;
        }
        if let Some(l) = known.get(&id) {
            return *l;
        }
        let l = 1 + h.children(id).iter().map(|(c, _)| self.level_walk(h, *c, depth + 1, known)).max().unwrap_or(0);
        known.insert(id, l);
        l
    }

    /// Every level of a hierarchy, for a caller that asks for many: worked
    /// out in one pass over the hierarchy's consolidations the first time,
    /// kept until the hierarchy changes, then read without a lock. (Leaves
    /// are known by their type and take no room.)
    pub fn levels<'a>(&'a self, h: &'a Hierarchy) -> Levels<'a> {
        let table = h
            .caches
            .levels
            .get_or_init(|| {
                let mut by_id = FxHashMap::default();
                let mut max = 0;
                for id in h.members() {
                    max = max.max(self.level_walk(h, id, 0, &mut by_id));
                }
                by_id.shrink_to_fit();
                Arc::new(LevelTable { by_id, max })
            })
            .clone();
        Levels { d: self, table }
    }

    /// Owning hierarchy for an element id (default hierarchy for leaves).
    pub fn owning_hierarchy(&self, id: ElementId) -> Option<&Hierarchy> {
        match self.pool[id as usize].hierarchy.map(Owner::key) {
            // (The first hierarchy is nearly always the one: its name is
            // compared before a name is hashed, with every total read.)
            Some(k) => match self.hierarchies.get_index(0) {
                Some((first, h)) if first == k => Some(h),
                _ => self.hierarchies.get(k),
            },
            None => self.default_hierarchy().or_else(|| self.hierarchies.values().next()),
        }
    }

    /// A number that changes when the elements, the structure or the
    /// weights of a hierarchy do, the same on every server that holds the
    /// same (entity tags). Worked out once per version.
    pub fn fingerprint(&self, h: &Hierarchy) -> u64 {
        use std::hash::Hasher;
        *h.caches.fingerprint.get_or_init(|| {
            let mut hash = rustc_hash::FxHasher::default();
            for id in h.members() {
                hash.write(self.element_name(id).as_bytes());
                hash.write_u32(id);
                hash.write_u8(self.element_type(id).code() as u8);
                for (c, w) in h.children(id) {
                    hash.write_u32(*c);
                    hash.write_u64(w.to_bits());
                }
            }
            hash.finish()
        })
    }

    /// Weighted leaf expansion of any element of this dimension.
    pub fn leaf_weights(&self, id: ElementId) -> LeafWeights {
        let entry = &self.pool[id as usize];
        match entry.etype {
            // (A text element is a leaf too: of any dimension but the
            // last its cells are numbers.)
            ElementType::Numeric | ElementType::String => LeafWeights::One(id),
            ElementType::Consolidated => match self.owning_hierarchy(id) {
                Some(h) => h.leaf_weights(id, &self.pool, &self.leaf_lists),
                None => LeafWeights::None,
            },
        }
    }

    /// How many numeric leaves lie beneath an element, whatever their
    /// weights (`leaf_weights` leaves out what is reached through children
    /// of weight 0 alone): the element itself where it is a leaf.
    pub fn leaves_beneath(&self, id: ElementId) -> usize {
        match self.pool[id as usize].etype {
            ElementType::Numeric => 1,
            ElementType::String => 0,
            ElementType::Consolidated => {
                let Some(h) = self.owning_hierarchy(id) else { return 0 };
                let mut seen: FxHashSet<ElementId> = FxHashSet::default();
                let mut leaves = 0;
                let mut stack = vec![id];
                while let Some(e) = stack.pop() {
                    match self.pool[e as usize].etype {
                        ElementType::Numeric => leaves += 1,
                        ElementType::String => {}
                        ElementType::Consolidated => {
                            stack.extend(h.children(e).iter().map(|(c, _)| *c).filter(|c| seen.insert(*c)));
                        }
                    }
                }
                leaves
            }
        }
    }

    // ----- attributes -----

    pub fn attributes(&self) -> impl ExactSizeIterator<Item = &AttributeDef> {
        self.attributes.values()
    }

    pub fn attribute(&self, name: &str) -> Option<&AttributeDef> {
        crate::name::with_key(name, |k| self.attributes.get(k))
    }

    /// Adds a public subset. Static subsets may only name existing elements.
    pub fn add_subset(&mut self, hierarchy: &str, subset: Subset) -> Result<()> {
        validate_name("Subset", &subset.name)?;
        let key = NameKey::new(&subset.name);
        let hname = self.hierarchy_or_err(hierarchy)?.name().to_string();
        for e in &subset.elements {
            self.lookup(&hname, e)?;
        }
        let h = self.hierarchies.get_mut(&NameKey::new(&hname)).expect("checked");
        if h.subsets.contains_key(&key) {
            return Err(Error::exists("Subset", subset.name.clone()));
        }
        h.subsets.insert(key, subset);
        Ok(())
    }

    /// Puts elements into a static subset as it is now, before the listing
    /// at index `at` or at the end (a dynamic one is refused: its elements
    /// are what its expression gives).
    pub fn add_subset_elements(
        &mut self,
        hierarchy: &str,
        name: &str,
        elements: &[String],
        at: Option<usize>,
    ) -> Result<()> {
        for e in elements {
            self.lookup(hierarchy, e)?;
        }
        add_to_static_subset(self.subset_mut(hierarchy, name)?, elements, at)
    }

    /// A public subset of a hierarchy, to change.
    fn subset_mut(&mut self, hierarchy: &str, name: &str) -> Result<&mut Subset> {
        let h = self.hierarchy_mut(hierarchy)?;
        h.subsets.get_mut(&NameKey::new(name)).ok_or_else(|| Error::not_found("Subset", name))
    }

    /// Takes elements out of a static subset as it is now (`None`: all of
    /// them; see `kept_in_static_subset`). `at`, with one element given:
    /// only one listing of it (see `kept_without_one_listing`).
    pub fn remove_subset_elements(
        &mut self,
        hierarchy: &str,
        name: &str,
        elements: Option<&[String]>,
        at: Option<usize>,
    ) -> Result<()> {
        let h = self.hierarchy_or_err(hierarchy)?;
        let sub = h.subsets.get(&NameKey::new(name)).ok_or_else(|| Error::not_found("Subset", name))?;
        let kept = match (at, elements) {
            (Some(at), Some([one])) => kept_without_one_listing(self, h, sub, one, at)?,
            (Some(_), _) => {
                return Err(Error::invalid(format!(
                    "Subset '{name}': a listing at a place is taken out of one element"
                )))
            }
            (None, _) => kept_in_static_subset(self, h, sub, elements)?,
        };
        self.subset_mut(hierarchy, name)?.elements = kept;
        Ok(())
    }

    /// Makes a subset (static or dynamic) a list of every element of its
    /// hierarchy as it is now, in the hierarchy's order.
    pub fn set_subset_all(&mut self, hierarchy: &str, name: &str) -> Result<()> {
        let h = self.hierarchy_or_err(hierarchy)?;
        let all: Vec<String> = h.members().map(|id| self.element_name(id).to_string()).collect();
        let sub = self.subset_mut(hierarchy, name)?;
        sub.expression = None;
        sub.elements = all;
        Ok(())
    }

    pub fn remove_subset(&mut self, hierarchy: &str, name: &str) -> Result<()> {
        let h = self.hierarchy_mut(hierarchy)?;
        h.subsets.shift_remove(&NameKey::new(name)).map(|_| ()).ok_or_else(|| Error::not_found("Subset", name))
    }

    pub fn add_attribute(&mut self, name: &str, kind: AttributeKind) -> Result<()> {
        validate_name("ElementAttribute", name)?;
        let key = NameKey::new(name);
        if self.attributes.contains_key(&key) {
            return Err(Error::exists("ElementAttribute", name));
        }
        self.attributes.insert(key, AttributeDef { name: name.to_string(), kind });
        Ok(())
    }

    /// Puts an attribute after another (before all of them: an empty name).
    pub fn place_attribute(&mut self, name: &str, after: &str) -> Result<()> {
        let missing = |n: &str| Error::not_found("ElementAttribute", n);
        let from = self.attributes.get_index_of(&NameKey::new(name)).ok_or_else(|| missing(name))?;
        let to = match after {
            "" => 0,
            after => {
                let at = self.attributes.get_index_of(&NameKey::new(after)).ok_or_else(|| missing(after))?;
                if at < from {
                    at + 1
                } else {
                    at
                }
            }
        };
        self.attributes.move_index(from, to);
        Ok(())
    }

    pub fn remove_attribute(&mut self, name: &str) -> Result<()> {
        let key = NameKey::new(name);
        let def = self.attributes.shift_remove(&key).ok_or_else(|| Error::not_found("ElementAttribute", name))?;
        if let Some(values) = self.attr_values.remove(&key) {
            if def.kind == AttributeKind::Alias {
                for v in values.values() {
                    if let AttrValue::Text(t) = v {
                        self.aliases.remove(&NameKey::new(t));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn attribute_value(&self, attr: &str, id: ElementId) -> Option<&AttrValue> {
        crate::name::with_key(attr, |k| self.attr_values.get(k))?.get(&id)
    }

    /// All attribute values of an element, in attribute definition order.
    pub fn element_attributes(&self, id: ElementId) -> impl Iterator<Item = (&AttributeDef, Option<&AttrValue>)> {
        self.attributes.iter().map(move |(k, def)| (def, self.attr_values.get(k).and_then(|m| m.get(&id))))
    }

    /// Sets (or with `None` clears) an attribute value. Values may be set
    /// on consolidated elements too. An empty text clears; so does a numeric
    /// 0, unless `keep_zero` (`Engine.KeepNumericAttributeZeros`: kept, as
    /// the reference server keeps it, and shown where an attribute never set
    /// is left out).
    pub fn set_attribute(
        &mut self,
        id: ElementId,
        attr: &str,
        value: Option<AttrValue>,
        keep_zero: bool,
    ) -> Result<()> {
        let key = NameKey::new(attr);
        let def = self.attributes.get(&key).ok_or_else(|| Error::not_found("ElementAttribute", attr))?.clone();
        if self.element(id).is_none() {
            return Err(Error::not_found("Element", format!("#{id}")));
        }
        let value = match (def.kind, value) {
            (_, None) => None,
            (AttributeKind::Numeric, Some(AttrValue::Number(n))) => {
                (n != 0.0 || keep_zero).then_some(AttrValue::Number(n))
            }
            (AttributeKind::Numeric, Some(AttrValue::Text(t))) => {
                if t.trim().is_empty() {
                    None
                } else {
                    let n: f64 = t
                        .trim()
                        .parse()
                        .map_err(|_| Error::TypeMismatch(format!("attribute '{attr}' is numeric, got {t:?}")))?;
                    (n != 0.0 || keep_zero).then_some(AttrValue::Number(n))
                }
            }
            (_, Some(AttrValue::Text(t))) => (!t.is_empty()).then_some(AttrValue::Text(t)),
            (_, Some(AttrValue::Number(n))) => Some(AttrValue::Text(crate::scalar::number_text(n))),
        };
        if def.kind == AttributeKind::Alias {
            if let Some(AttrValue::Text(new)) = &value {
                let nk = NameKey::new(new);
                if self.aliases.get(&nk).is_some_and(|&other| other != id) {
                    return Err(Error::exists("Alias", new.clone()));
                }
                if self.hierarchies.values().any(|h| self.named_in(h, &nk).is_some_and(|e| e != id)) {
                    return Err(Error::exists("Element", new.clone()));
                }
            }
            if let Some(AttrValue::Text(old)) = self.attr_values.get(&key).and_then(|m| m.get(&id)) {
                self.aliases.remove(&NameKey::new(old));
            }
            if let Some(AttrValue::Text(new)) = &value {
                self.aliases.insert(NameKey::new(new), id);
            }
        }
        let values = self.attr_values.entry(key).or_default();
        match value {
            Some(v) => {
                values.insert(id, v);
            }
            None => {
                values.remove(&id);
            }
        }
        Ok(())
    }

    // ----- image support -----

    /// The dimension as the pieces an image holds it in (see
    /// `DimensionPiece`), in the order `DimensionBuilder` takes them. (The
    /// whole dimension was copied into one structure, every name, member,
    /// edge and attribute value of it, for every checkpoint: memory audit
    /// 18.)
    pub(crate) fn pieces(&self, emit: &mut dyn FnMut(DimensionPiece) -> Result<()>) -> Result<()> {
        emit(DimensionPiece::Start {
            name: self.name.clone(),
            attributes: self.attributes.values().cloned().collect(),
        })?;
        in_pieces(self.pool.iter().cloned(), |p| emit(DimensionPiece::Elements(p)))?;
        for h in self.hierarchies.values() {
            emit(DimensionPiece::Hierarchy {
                name: h.name.clone(),
                subsets: h.subsets.values().cloned().collect(),
                level_names: h.level_names.clone(),
                default_member: h.default_member.clone(),
            })?;
            in_pieces(h.members.iter().copied(), |p| emit(DimensionPiece::Members(p)))?;
            in_pieces(h.edges().map(|e| (e.parent, e.child, e.weight)), |p| emit(DimensionPiece::Edges(p)))?;
        }
        for (i, key) in self.attributes.keys().enumerate() {
            let Some(values) = self.attr_values.get(key) else { continue };
            // (By element, for an image that is the same for the same
            // dimension.)
            let mut sorted: Vec<(ElementId, &AttrValue)> = values.iter().map(|(id, v)| (*id, v)).collect();
            sorted.sort_by_key(|(id, _)| *id);
            in_pieces(sorted.into_iter().map(|(id, v)| (id, v.clone())), |p| {
                emit(DimensionPiece::AttrValues(i as u32, p))
            })?;
        }
        Ok(())
    }
}

/// At most this many elements, members, edges or attribute values go in a
/// piece.
pub(crate) const PIECE: usize = 1 << 16;

fn in_pieces<T>(items: impl Iterator<Item = T>, mut emit: impl FnMut(Vec<T>) -> Result<()>) -> Result<()> {
    let mut piece = Vec::new();
    for item in items {
        piece.push(item);
        if piece.len() == PIECE {
            emit(std::mem::take(&mut piece))?;
        }
    }
    if !piece.is_empty() {
        emit(piece)?;
    }
    Ok(())
}

/// A piece of a dimension as images hold it: `Start`, the elements by id,
/// then each hierarchy (its members in order, its edges), then the
/// attribute values (by the attribute's place among `Start`'s). The
/// pieces that hold something of every element are written packed
/// (`checkpoint::pieces`), the others as CBOR.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum DimensionPiece {
    Start {
        name: String,
        attributes: Vec<AttributeDef>,
    },
    #[serde(skip)]
    Elements(Vec<ElementEntry>),
    Hierarchy {
        name: String,
        subsets: Vec<Subset>,
        level_names: Vec<String>,
        #[serde(deserialize_with = "crate::stored::required")]
        default_member: Option<String>,
    },
    Members(Vec<ElementId>),
    #[serde(skip)]
    Edges(Vec<(ElementId, ElementId, f64)>),
    #[serde(skip)]
    AttrValues(u32, Vec<(ElementId, AttrValue)>),
}

/// Makes a dimension from its pieces, as they come.
pub(crate) struct DimensionBuilder {
    dim: Dimension,
    /// The hierarchy whose members and edges are coming.
    hierarchy: Option<Hierarchy>,
}

impl DimensionBuilder {
    pub(crate) fn new(name: String, attributes: Vec<AttributeDef>) -> Self {
        let mut dim = Dimension::bare(name);
        for def in attributes {
            let key = NameKey::new(&def.name);
            dim.attr_values.insert(key.clone(), PartMap::default());
            dim.attributes.insert(key, def);
        }
        DimensionBuilder { dim, hierarchy: None }
    }

    pub(crate) fn add(&mut self, piece: DimensionPiece) -> Result<()> {
        let no_hierarchy = || Error::Stored("image: members before their hierarchy".into());
        // (The elements come before what names them by id. An edge's
        // child past them was read, and room made for every id up to it:
        // 81 MB for a piece of eight bytes.)
        let elements = self.dim.pool.len();
        let known = |id: ElementId| match (id as usize) < elements {
            true => Ok(()),
            false => Err(Error::Stored(format!("image: bad element id {id}"))),
        };
        match piece {
            DimensionPiece::Start { .. } => return Err(Error::Stored("image: a dimension inside another".into())),
            DimensionPiece::Elements(entries) => {
                for e in entries {
                    if e.alive && e.etype.is_leaf() {
                        self.dim.leaves.insert(NameKey::of(&e.name), self.dim.pool.len() as ElementId);
                    }
                    self.dim.pool.push(e);
                }
            }
            DimensionPiece::Hierarchy { name, subsets, level_names, default_member } => {
                self.close();
                let mut h = Hierarchy::new(&name);
                for s in subsets {
                    h.subsets.insert(NameKey::new(&s.name), s);
                }
                h.level_names = level_names;
                h.default_member = default_member;
                self.hierarchy = Some(h);
            }
            DimensionPiece::Members(ids) => {
                let h = self.hierarchy.as_mut().ok_or_else(no_hierarchy)?;
                for id in ids {
                    let entry = self
                        .dim
                        .pool
                        .get(id as usize)
                        .ok_or_else(|| Error::Stored(format!("image: bad element id {id}")))?;
                    let leaf = entry.etype.is_leaf();
                    let key = match leaf {
                        true => self.dim.leaf_key(&entry.name),
                        false => NameKey::of(&entry.name),
                    };
                    h.insert_member(id, key, leaf);
                }
            }
            DimensionPiece::Edges(edges) => {
                let h = self.hierarchy.as_mut().ok_or_else(no_hierarchy)?;
                for (p, c, w) in edges {
                    known(p)?;
                    known(c)?;
                    Arc::make_mut(h.children.or_default(p)).push((c, w));
                    h.parents.add(c, p);
                }
            }
            DimensionPiece::AttrValues(attribute, values) => {
                let unknown = || Error::Stored(format!("image: values of an unknown attribute {attribute}"));
                let (key, def) = self.dim.attributes.get_index(attribute as usize).ok_or_else(unknown)?;
                let alias = def.kind == AttributeKind::Alias;
                let map = self.dim.attr_values.get_mut(key).ok_or_else(unknown)?;
                for (id, v) in values {
                    known(id)?;
                    if alias {
                        if let AttrValue::Text(t) = &v {
                            self.dim.aliases.insert(NameKey::new(t), id);
                        }
                    }
                    map.insert(id, v);
                }
            }
        }
        Ok(())
    }

    fn close(&mut self) {
        if let Some(h) = self.hierarchy.take() {
            self.dim.hierarchies.insert(NameKey::new(&h.name), h);
        }
    }

    pub(crate) fn finish(mut self) -> Dimension {
        self.close();
        self.dim
    }

    /// The dimension put together again from its own pieces.
    #[cfg(test)]
    fn rebuilt(d: &Dimension) -> Dimension {
        let mut builder: Option<DimensionBuilder> = None;
        d.pieces(&mut |piece| match (piece, &mut builder) {
            (DimensionPiece::Start { name, attributes }, _) => {
                builder = Some(DimensionBuilder::new(name, attributes));
                Ok(())
            }
            (piece, Some(b)) => b.add(piece),
            (_, None) => unreachable!(),
        })
        .unwrap();
        builder.unwrap().finish()
    }
}

/// The owner of a hierarchy's consolidations (see [`Owner`]).
fn owner(key: &NameKey) -> Result<Owner> {
    Owner::of(key).ok_or_else(|| Error::invalid("too many hierarchy names have owned consolidations"))
}

/// What the element functions of rules and of processes ask of a
/// hierarchy (`DIMIX`, `ELPAR`, `ELISANC`, ...). Each language finds the
/// dimension, the hierarchy and the elements its own way (they differ in
/// what a name may be) and asks here: the answers were written out twice,
/// line for line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementFn {
    /// `DIMIX`: the place of an element, from 1 (0: none).
    Index,
    /// `DIMNM`: the element at a place.
    Name,
    /// `DIMSIZ`: how many elements there are.
    Size,
    /// `DTYPE`: `N`, `S` or `C`.
    Type,
    /// `ELLEV`: the element's level (0: a leaf).
    Level,
    /// `ELPARN`, `ELCOMPN`: how many parents, or components, it has.
    ParentCount,
    ChildCount,
    /// `ELPAR`, `ELCOMP`: its parent, or component, at a place.
    Parent,
    Child,
    /// `ELISANC(a, b)`: whether `a` is above `b` (not itself).
    IsAncestor,
    /// `ELISPAR(a, b)`: whether `a` is a parent of `b`.
    IsParent,
    /// `ELISCOMP(a, b)`: whether `a` is a component of `b`.
    IsComponent,
    /// `ELWEIGHT(a, b)`: the weight of `b` in `a`.
    Weight,
}

/// What an element function gives.
#[derive(Debug, Clone, PartialEq)]
pub enum ElementAnswer {
    Num(f64),
    Text(String),
}

impl ElementFn {
    /// The function of a name (in upper case), if it is one of these.
    pub fn named(name: &str) -> Option<ElementFn> {
        Some(match name {
            "DIMIX" => ElementFn::Index,
            "DIMNM" => ElementFn::Name,
            "DIMSIZ" => ElementFn::Size,
            "DTYPE" => ElementFn::Type,
            "ELLEV" => ElementFn::Level,
            "ELPARN" => ElementFn::ParentCount,
            "ELCOMPN" => ElementFn::ChildCount,
            "ELPAR" => ElementFn::Parent,
            "ELCOMP" => ElementFn::Child,
            "ELISANC" => ElementFn::IsAncestor,
            "ELISPAR" => ElementFn::IsParent,
            "ELISCOMP" => ElementFn::IsComponent,
            "ELWEIGHT" => ElementFn::Weight,
            _ => return None,
        })
    }

    /// Whether the function gives text (a number otherwise).
    pub fn gives_text(self) -> bool {
        matches!(self, ElementFn::Name | ElementFn::Type | ElementFn::Parent | ElementFn::Child)
    }

    /// What the function gives where there is nothing to ask (no such
    /// dimension, hierarchy or element): no text, or zero.
    pub fn nothing(self) -> ElementAnswer {
        if self.gives_text() {
            ElementAnswer::Text(String::new())
        } else {
            ElementAnswer::Num(0.0)
        }
    }

    /// The function's answer in a hierarchy: `a` is the element it is
    /// asked about (the first of two for the functions of two), `b` the
    /// second, `place` the place counted from 1 (`DIMNM`, `ELPAR`,
    /// `ELCOMP`). An element that was not found is `None`.
    pub fn answer(
        self,
        d: &Dimension,
        h: &Hierarchy,
        a: Option<ElementId>,
        b: Option<ElementId>,
        place: usize,
    ) -> ElementAnswer {
        use ElementAnswer::{Num, Text};
        // Place 0 is no element's: the name asked for there is the empty
        // text, as for a place past the end. (Read as place 1, "the period
        // before" by index, `DIMNM(d, DIMIX(d, !d) - 1)`, was the first
        // period itself at the first period: counted twice, or a cell that
        // reads itself.)
        if place == 0 && matches!(self, ElementFn::Name | ElementFn::Parent | ElementFn::Child) {
            return Text(String::new());
        }
        let at = place.max(1) - 1;
        let name = |e: Option<ElementId>| Text(e.map(|e| d.element_name(e).to_string()).unwrap_or_default());
        match self {
            ElementFn::Size => Num(h.len() as f64),
            ElementFn::Name => name(h.member_at(at)),
            _ => {
                let Some(a) = a else { return self.nothing() };
                match self {
                    ElementFn::Index => Num(h.index_of(a).map_or(0.0, |i| (i + 1) as f64)),
                    ElementFn::Type => Text(
                        match d.element_type(a) {
                            ElementType::Numeric => "N",
                            ElementType::String => "S",
                            ElementType::Consolidated => "C",
                        }
                        .into(),
                    ),
                    ElementFn::Level => Num(f64::from(d.element_level(h, a))),
                    ElementFn::ParentCount => Num(h.parents(a).len() as f64),
                    ElementFn::ChildCount => Num(h.children(a).len() as f64),
                    ElementFn::Parent => name(h.parents(a).get(at).copied()),
                    ElementFn::Child => name(h.children(a).get(at).map(|(c, _)| *c)),
                    _ => {
                        let Some(b) = b else { return self.nothing() };
                        Num(match self {
                            // (Not an ancestor of itself, as on the reference server.)
                            ElementFn::IsAncestor => f64::from(u8::from(a != b && h.is_ancestor(a, b))),
                            ElementFn::IsParent => f64::from(u8::from(h.parents(b).contains(&a))),
                            ElementFn::IsComponent => f64::from(u8::from(h.parents(a).contains(&b))),
                            _ => h.children(a).iter().find(|(c, _)| *c == b).map_or(0.0, |(_, w)| *w),
                        })
                    }
                }
            }
        }
    }
}

mod mutations;
mod names;
pub(crate) use names::{name_hash, Before};

#[cfg(test)]
mod tests;
