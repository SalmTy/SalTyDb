//! The rights stored in an element or a cell security cube, as the users'
//! groups have them. A request that asks about many elements or cells goes
//! through every stored right once, those of all groups, for the rights of
//! the user's own; where users of other groups ask too, one more pass puts
//! all of them in order by group, kept with the cube for whoever asks
//! next: what a group has is shared by its users, and what a user's own
//! small groups have is put together for each request.
//!
//! No user is in it, nor what anybody is an administrator of: the asker
//! brings the user's groups. It is of the cube's stored cells at one
//! version. What rules give is the asker's to add, and a transaction's or
//! a sandbox's own copy of the cube, or one read as it was before, is gone
//! through for the request alone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use rustc_hash::FxHashMap;

use super::memberships::current;
use super::{work, Level};
use crate::cube::Cube;
use crate::dimension::ElementId;
use crate::rules::IdBits;

/// How many places have each level, the lowest first.
type Counts = [usize; Level::Admin as usize + 1];

/// The level at each place (the elements of the security cube's dimensions
/// but `}Groups`) that has an entry: of a group, or the highest of some.
#[derive(Debug, Default)]
pub(super) struct Table {
    /// Of one dimension with an entry at many of its elements: the level by
    /// element (and nothing in the others below).
    dense: Vec<Option<Level>>,
    /// The places of the entries, one after another.
    keys: Vec<ElementId>,
    levels: Vec<Level>,
    /// Where an entry is, by its place's hash (its number from 1; 0: none,
    /// and what is looked for is not there).
    slots: Vec<u32>,
    /// Per dimension, the elements some entry is at: a cell with an element
    /// at none has no entry, which is most cells of most cubes.
    present: Vec<IdBits>,
    counts: Counts,
}

/// Entries gathered for a table: places one after another, and levels.
#[derive(Debug, Default)]
struct Entries {
    keys: Vec<ElementId>,
    levels: Vec<Level>,
}

impl Entries {
    fn add(&mut self, key: &[ElementId], level: Level) {
        self.keys.extend_from_slice(key);
        self.levels.push(level);
    }
}

fn mix(hash: u64, e: ElementId) -> u64 {
    (hash.rotate_left(5) ^ u64::from(e)).wrapping_mul(0x517c_c1b7_2722_0a95)
}

impl Table {
    /// The table of `entries` over `picked` dimensions: where several are at
    /// one place, the highest.
    fn of(picked: usize, entries: Entries) -> Table {
        let Entries { keys, levels } = entries;
        let mut table = Table::default();
        let top = keys.iter().max().map_or(0, |e| *e as usize + 1);
        if picked == 1 && top <= levels.len().saturating_mul(16) {
            table.dense = vec![None; top];
            for (e, level) in keys.iter().zip(&levels) {
                let at = &mut table.dense[*e as usize];
                *at = (*at).max(Some(*level));
            }
            table.dense.iter().flatten().for_each(|l| table.counts[*l as usize] += 1);
            return table;
        }
        table.slots = vec![0; (levels.len() * 2).next_power_of_two().max(2)];
        table.present = vec![IdBits::default(); picked];
        table.keys = Vec::with_capacity(keys.len());
        for (i, level) in levels.into_iter().enumerate() {
            let key = &keys[i * picked..(i + 1) * picked];
            match table.find(picked, |p| key[p]) {
                Ok(at) => table.levels[at] = table.levels[at].max(level),
                Err(slot) => {
                    table.keys.extend_from_slice(key);
                    table.levels.push(level);
                    table.slots[slot] = table.levels.len() as u32;
                    for (bits, &e) in table.present.iter_mut().zip(key) {
                        bits.insert(e);
                    }
                }
            }
        }
        table.levels.iter().for_each(|l| table.counts[*l as usize] += 1);
        table
    }

    /// The entry at a place, given as its element of each of the `picked`
    /// dimensions, or the free slot where it would be.
    #[inline]
    fn find(&self, picked: usize, key: impl Fn(usize) -> ElementId) -> Result<usize, usize> {
        let mask = self.slots.len() - 1;
        let hash = (0..picked).fold(0, |hash, p| mix(hash, key(p)));
        let mut slot = (hash >> 32) as usize & mask;
        loop {
            let Some(at) = (self.slots[slot] as usize).checked_sub(1) else { return Err(slot) };
            let entry = &self.keys[at * picked..(at + 1) * picked];
            if entry.iter().enumerate().all(|(p, e)| *e == key(p)) {
                return Ok(at);
            }
            slot = (slot + 1) & mask;
        }
    }

    /// The level at the place `coords` has at `positions` (one of each of
    /// the security cube's dimensions but the last).
    #[inline]
    fn level(&self, positions: &[usize], coords: &[ElementId]) -> Option<Level> {
        // (One dimension: the entry is where its element says.)
        if let (false, [at]) = (self.dense.is_empty(), positions) {
            return self.dense.get(*coords.get(*at)? as usize).copied().flatten();
        }
        // (Most cells of most cubes have no entry: told from the cell's
        // elements alone, before anything is looked for.)
        let present = |(bits, p): (&IdBits, &usize)| coords.get(*p).is_some_and(|e| bits.holds(*e));
        if self.levels.is_empty() || !self.present.iter().zip(positions).all(present) {
            return None;
        }
        self.find(self.present.len(), |p| coords[positions[p]]).ok().map(|at| self.levels[at])
    }

    /// Goes over the entries.
    fn for_each(&self, mut f: impl FnMut(&[ElementId], Level)) {
        for (e, level) in self.dense.iter().enumerate() {
            if let Some(level) = level {
                f(&[e as ElementId], *level);
            }
        }
        let picked = self.present.len();
        for (i, level) in self.levels.iter().enumerate() {
            f(&self.keys[i * picked..(i + 1) * picked], *level);
        }
    }

    /// The places that have an entry.
    fn len(&self) -> usize {
        self.counts.iter().sum()
    }

    fn bytes(&self) -> usize {
        self.dense.capacity()
            + self.keys.capacity() * 4
            + self.levels.capacity()
            + self.slots.capacity() * 4
            + self.present.iter().map(IdBits::bytes).sum::<usize>()
    }
}

/// The rights some groups have in a security cube, each place's the highest
/// among the tables.
#[derive(Debug, Default)]
pub(super) struct GroupRights {
    /// (By itself: most users have one, and it is asked for every cell.)
    first: Arc<Table>,
    others: Vec<Arc<Table>>,
    /// How many places have each level as the highest among the tables,
    /// once asked for (one table says so itself).
    highest: OnceLock<Counts>,
    /// The entries of the table that is of these groups alone and not one
    /// group's, and its bytes.
    own: (usize, usize),
}

impl GroupRights {
    fn of(picked: usize, entries: Entries) -> GroupRights {
        let first = Arc::new(Table::of(picked, entries));
        GroupRights { own: (first.len(), first.bytes()), first, ..GroupRights::default() }
    }

    /// The same with the levels rules give elements for other groups.
    pub(super) fn with(&self, ruled: impl Iterator<Item = (ElementId, Level)>) -> GroupRights {
        let mut entries = Entries::default();
        ruled.for_each(|(e, level)| entries.add(&[e], level));
        let mut others = self.others.clone();
        others.push(Arc::new(Table::of(1, entries)));
        GroupRights { first: self.first.clone(), others, ..GroupRights::default() }
    }

    /// The highest level of an entry at the place a cell has at `positions`
    /// (`None`: no group has one there; not the same as `NONE`).
    #[inline]
    pub(super) fn level(&self, positions: &[usize], coords: &[ElementId]) -> Option<Level> {
        let first = self.first.level(positions, coords);
        if self.others.is_empty() {
            return first;
        }
        self.others.iter().map(|t| t.level(positions, coords)).fold(first, Option::max)
    }

    fn tables(&self) -> impl Iterator<Item = &Arc<Table>> {
        std::iter::once(&self.first).chain(&self.others)
    }

    /// Whether some place's right is below `need`.
    pub(super) fn restricts(&self, need: Level) -> bool {
        self.highest()[..need as usize].iter().any(|n| *n > 0)
    }

    /// How many places have each level as the highest: those of the largest
    /// table, put right by the entries of the others (what everybody's group
    /// has is not gone over for each of its users).
    fn highest(&self) -> Counts {
        if self.others.is_empty() {
            return self.first.counts;
        }
        if let Some(counts) = self.highest.get() {
            return *counts;
        }
        let mut tables: Vec<&Table> = self.tables().map(|t| &**t).collect();
        tables.sort_by_key(|t| std::cmp::Reverse(t.len()));
        let all: Vec<usize> = (0..tables.iter().map(|t| t.present.len()).max().unwrap_or(0).max(1)).collect();
        let mut counts = tables[0].counts;
        for (n, table) in tables.iter().enumerate().skip(1) {
            work::gathered(table.len());
            table.for_each(|key, level| {
                let before = tables[..n].iter().filter_map(|t| t.level(&all, key)).max();
                if before < Some(level) {
                    before.into_iter().for_each(|l| counts[l as usize] -= 1);
                    counts[level as usize] += 1;
                }
            });
        }
        // (Another may have been as quick: it is the same.)
        let _ = self.highest.set(counts);
        counts
    }
}

/// A group with this many entries or more has a table of its own, shared by
/// its users; what smaller ones have is put together for each request.
const LARGE: usize = 256;

/// Of a user in more large groups than this, the tables are put together to
/// one: each question asked every one of them.
const APART: usize = 4;

/// Of a user in fewer large groups, too, where those beside the largest
/// have so much together: this many times that is more than the largest
/// has. (Asked about each cell, two tables of 50,000 rights take nearly
/// twice as long as one, and four three times. A few thousand rights of a
/// user's own beside everybody's 200,000 stay apart: put together, each
/// user would keep a copy of everybody's.)
const ALIKE: usize = 4;

/// Entries gone over for each request, at most: the small groups' put
/// together, and those of all tables but the largest to tell whether
/// anything is hidden. What takes more is kept for the set of groups.
const AT_ONCE: usize = 1024;

/// The entries of whole sets of groups that are kept, at most, as times
/// the rights stored. (No set has more than those, so some thirty sets
/// asking in turn find their own, whichever they are: with less room each
/// would find its own just given up.)
const SETS_KEPT: usize = 32;

/// The tables of a few large groups are put together only while what is
/// kept of whole sets comes to no more than so many times the rights
/// stored: past that they are asked one by one, and push nothing out.
const SETS_PUT_TOGETHER: usize = 8;

/// Every stored right of a security cube, by group.
#[derive(Debug, Default)]
struct ByGroup {
    /// The dimensions but `}Groups`.
    picked: usize,
    /// The groups that have entries, in order of their ids, and where the
    /// entries of each begin.
    groups: Vec<(ElementId, usize)>,
    keys: Vec<ElementId>,
    levels: Vec<Level>,
    /// The tables of the large groups asked about so far. (Who comes while
    /// one is made waits for it: that takes no longer than making another.)
    tables: parking_lot::Mutex<FxHashMap<ElementId, Arc<OnceLock<Arc<Table>>>>>,
}

/// Goes over the stored rights of a security cube: the place, the group and
/// the level of each (a blank text is none).
fn for_each_right(sec: &Cube, mut f: impl FnMut(&[ElementId], ElementId, &str)) {
    let arity = sec.dimensions().len();
    sec.with_store(|store| {
        store.for_each_text(|k, v| {
            if let Some((group, place)) = k.split_last().filter(|_| k.len() == arity && !v.trim().is_empty()) {
                f(place, *group, v);
            }
        });
    });
    #[cfg(test)]
    AFTER_A_PASS.with(|f| f.take()).into_iter().for_each(|f| f());
}

#[cfg(test)]
thread_local! {
    /// What the tests do once the next pass of the thread has ended.
    static AFTER_A_PASS: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

impl ByGroup {
    fn read(sec: &Cube) -> ByGroup {
        let picked = sec.dimensions().len().saturating_sub(1);
        let stored = sec.stored_cells().1;
        let mut all = Entries { keys: Vec::with_capacity(stored * picked), levels: Vec::with_capacity(stored) };
        let mut group_of: Vec<ElementId> = Vec::with_capacity(stored);
        let mut starts: Vec<usize> = Vec::new();
        for_each_right(sec, |place, group, v| {
            all.add(place, Level::parse(v));
            group_of.push(group);
            if starts.len() <= group as usize {
                starts.resize(group as usize + 1, 0);
            }
            starts[group as usize] += 1;
        });
        // (Counted by group, then each put where its group's go.)
        let mut groups = Vec::new();
        let mut from = 0;
        for (group, n) in starts.iter_mut().enumerate() {
            if *n > 0 {
                groups.push((group as ElementId, from));
            }
            from += std::mem::replace(n, from);
        }
        let (mut keys, mut levels) = (vec![0; all.keys.len()], vec![Level::None; all.levels.len()]);
        for (i, group) in group_of.iter().enumerate() {
            let to = &mut starts[*group as usize];
            keys[*to * picked..(*to + 1) * picked].copy_from_slice(&all.keys[i * picked..(i + 1) * picked]);
            levels[*to] = all.levels[i];
            *to += 1;
        }
        groups.shrink_to_fit();
        ByGroup { picked, groups, keys, levels, tables: Default::default() }
    }

    /// Where a group's entries are.
    fn range(&self, group: ElementId) -> std::ops::Range<usize> {
        match self.groups.binary_search_by_key(&group, |g| g.0) {
            Ok(at) => self.groups[at].1..self.groups.get(at + 1).map_or(self.levels.len(), |g| g.1),
            Err(_) => 0..0,
        }
    }

    fn add(&self, range: std::ops::Range<usize>, to: &mut Entries) {
        to.keys.extend_from_slice(&self.keys[range.start * self.picked..range.end * self.picked]);
        to.levels.extend_from_slice(&self.levels[range]);
    }

    /// A large group's table, made for the first who asks.
    fn table(&self, group: ElementId, range: std::ops::Range<usize>) -> Arc<Table> {
        let table = self.tables.lock().entry(group).or_default().clone();
        let made = table.get_or_init(|| {
            work::gathered(range.len());
            let mut entries = Entries::default();
            self.add(range, &mut entries);
            Arc::new(Table::of(self.picked, entries))
        });
        made.clone()
    }

    /// Whether the large ones among some groups have their tables.
    fn made(&self, groups: &[ElementId]) -> bool {
        let tables = self.tables.lock();
        let made = |g: &ElementId| tables.get(g).is_some_and(|t| t.get().is_some());
        groups.iter().all(|g| self.range(*g).len() < LARGE || made(g))
    }

    /// The rights of some groups (`groups` names each once), with room for
    /// so many entries more among the sets kept.
    fn rights(&self, groups: &[ElementId], room: usize) -> GroupRights {
        let (large, small): (Vec<_>, Vec<_>) =
            groups.iter().map(|g| (*g, self.range(*g))).partition(|(_, r)| r.len() >= LARGE);
        let all: usize = large.iter().chain(&small).map(|(_, r)| r.len()).sum();
        let together = large.len() > APART || self.together(groups) && all <= room;
        let mut tables = Vec::new();
        let mut entries = Entries::default();
        for (_, range) in small.into_iter().chain(large.iter().filter(|_| together).cloned()) {
            self.add(range, &mut entries);
        }
        if !together {
            tables.extend(large.into_iter().map(|(g, range)| self.table(g, range)));
        }
        let mut own = (0, 0);
        if !entries.levels.is_empty() || tables.is_empty() {
            work::gathered(entries.levels.len());
            let table = Table::of(self.picked, entries);
            own = (table.len(), table.bytes());
            tables.push(Arc::new(table));
        }
        let first = tables.remove(0);
        GroupRights { first, others: tables, own, ..GroupRights::default() }
    }

    /// Whether the tables of some groups are put together to one, where
    /// there is room for it.
    fn together(&self, groups: &[ElementId]) -> bool {
        let large = || groups.iter().map(|g| self.range(*g).len()).filter(|n| *n >= LARGE);
        let most = large().max().unwrap_or(0);
        let rest = large().sum::<usize>() - most;
        large().count() > APART || rest > AT_ONCE && rest.saturating_mul(ALIKE) > most
    }

    /// Whether the rights of some groups are put together, and whether they
    /// hide anything is told, at little cost.
    fn at_once(&self, groups: &[ElementId]) -> bool {
        let sizes = groups.iter().map(|g| self.range(*g).len());
        let shared = sizes.clone().filter(|n| *n >= LARGE).max().unwrap_or(0);
        !self.together(groups) && sizes.sum::<usize>() - shared <= AT_ONCE
    }

    fn bytes(&self) -> usize {
        self.groups.capacity() * std::mem::size_of::<(ElementId, usize)>()
            + self.keys.capacity() * 4
            + self.levels.capacity()
            + self.tables.lock().values().filter_map(|t| t.get()).map(|t| t.bytes()).sum::<usize>()
    }
}

/// What is kept with a security cube of its stored rights, of one version
/// of it.
///
/// The first who needs a pass at a version reads the rights of their own
/// groups, which the next of the same groups finds; a pass more, and the
/// rights are put in order by group (or once as much was read one by one).
/// A request that asks about a few cells of a cube of many rights reads
/// those, whatever others do. A right written between any two requests, no
/// more is done than a pass for each. Where what was put in order was let
/// go before another used it, twice as much is waited for the next time.
#[derive(Debug, Default)]
pub(crate) struct KeptRights {
    slot: parking_lot::Mutex<Slot>,
    /// Somebody is putting them in order: nobody waits for it.
    reading: AtomicBool,
}

#[derive(Debug, Default)]
struct Slot {
    version: Option<u64>,
    by_group: Option<Arc<ByGroup>>,
    /// The rights of whole sets of groups (in order of their ids), each
    /// with when it was asked for last.
    sets: FxHashMap<Vec<ElementId>, (Arc<GroupRights>, u64)>,
    /// What the sets come to (see `weight`), and the last time one was
    /// asked for.
    held: usize,
    asked: u64,
    /// Rights gone through at this version, by those who found nothing.
    read: usize,
    /// Times `by_group` was used, whoever made it included.
    used: usize,
    /// How often as much as the cube stores is to be gone through first,
    /// less one, as a power of two.
    patience: u32,
}

const MOST_PATIENCE: u32 = 3;

impl Slot {
    /// Of `version` from here on; false where it is of a newer one.
    fn at(&mut self, version: u64) -> bool {
        if self.version == Some(version) {
            return true;
        }
        if self.version > Some(version) {
            return false;
        }
        if self.by_group.is_some() {
            self.patience = if self.used > 1 { 0 } else { (self.patience + 1).min(MOST_PATIENCE) };
        }
        *self = Slot { version: Some(version), patience: self.patience, ..Slot::default() };
        true
    }

    fn find(&mut self, set: &[ElementId]) -> Option<Arc<GroupRights>> {
        let (rights, asked) = self.sets.get_mut(set)?;
        self.asked += 1;
        *asked = self.asked;
        Some(rights.clone())
    }

    /// The entries there is room for before tables stay apart (see
    /// `SETS_PUT_TOGETHER`).
    fn room(&self, stored: usize) -> usize {
        stored.saturating_mul(SETS_PUT_TOGETHER).saturating_sub(self.held)
    }

    /// Whether what was gone through would have paid for putting the rights
    /// in order.
    fn earned(&self, stored: usize) -> bool {
        self.read >= stored << self.patience
    }

    /// What a set kept takes, in entries: its own, and as much as some for
    /// itself.
    fn weight(set: &[ElementId], rights: &GroupRights) -> usize {
        rights.own.0 + set.len() + 16
    }

    /// Keeps the rights of a set of groups: no more of them than some times
    /// the rights stored, those asked for longest ago given up first.
    fn keep(&mut self, set: Vec<ElementId>, rights: &Arc<GroupRights>, stored: usize) {
        self.give_up(&set);
        self.held += Self::weight(&set, rights);
        self.asked += 1;
        self.sets.insert(set, (rights.clone(), self.asked));
        while self.held > stored.saturating_mul(SETS_KEPT) && self.sets.len() > 1 {
            let Some(oldest) = self.sets.iter().min_by_key(|(_, s)| s.1).map(|(set, _)| set.clone()) else { break };
            self.give_up(&oldest);
        }
    }

    fn give_up(&mut self, set: &[ElementId]) {
        if let Some((rights, _)) = self.sets.remove(set) {
            self.held -= Self::weight(set, &rights);
        }
    }

    /// The rights in order by group, made at this version: they serve all
    /// sets but those whose tables would be put together again.
    fn publish(&mut self, made: &Arc<ByGroup>) {
        self.by_group = Some(made.clone());
        self.sets.retain(|set, _| made.together(set));
        self.held = self.sets.iter().map(|(set, s)| Self::weight(set, &s.0)).sum();
        self.used = 1;
    }
}

/// A set of groups as the sets kept are named: no answer depends on their
/// order.
fn named(groups: &[ElementId]) -> Vec<ElementId> {
    let mut set = groups.to_vec();
    set.sort_unstable();
    set.dedup();
    set
}

struct Reading<'a>(&'a AtomicBool);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The stored rights of `groups` in `sec` where they are kept and at hand,
/// for a request that has asked nothing yet. (How much it will ask is not
/// known: a large group's table is not made for it.)
pub(super) fn at_hand(sec: &Cube, groups: &[ElementId]) -> Option<Arc<GroupRights>> {
    let version = current(sec)?;
    let set = named(groups);
    let by_group = {
        let mut slot = sec.kept_rights().slot.lock();
        if slot.version != Some(version) {
            return None;
        }
        if let Some(rights) = slot.find(&set) {
            sec.used();
            return Some(rights);
        }
        let by_group = slot.by_group.clone().filter(|b| b.at_once(&set) && b.made(&set))?;
        slot.used += 1;
        by_group
    };
    sec.used();
    Some(Arc::new(by_group.rights(&set, 0)))
}

/// Whether a request that has asked about `asked` places one by one, for
/// `groups` groups each, is better served by `read`: past `after` of them,
/// once the rights read so far come to an eighth of those stored, or where
/// the rights are kept or shall be.
pub(super) fn due(sec: &Cube, asked: usize, after: usize, groups: usize) -> bool {
    asked > after && asked.saturating_mul(groups.max(1)).saturating_mul(8) >= sec.stored_cells().1
        || asked >= after && asked.is_power_of_two() && worth_reading(sec)
}

/// The places a request has asked about one by one in a security cube,
/// noted with the cube once the request is done.
#[derive(Debug, Default)]
pub(super) struct OneByOne {
    places: usize,
    /// The cube, and the groups asked for at each place.
    of: Option<(Arc<Cube>, usize)>,
}

impl OneByOne {
    pub(super) fn places(&self) -> usize {
        self.places
    }

    pub(super) fn one_more(&mut self, sec: &Arc<Cube>, groups: usize) {
        if self.places == 0 {
            self.of = Some((sec.clone(), groups.max(1)));
        }
        self.places += 1;
    }

    /// The rest are not read one by one (what that took is noted already).
    pub(super) fn read_together(&mut self) {
        self.of = None;
    }
}

impl Drop for OneByOne {
    fn drop(&mut self) {
        if let Some((sec, groups)) = &self.of {
            read_one_by_one(sec, self.places.saturating_mul(*groups));
        }
    }
}

/// Whether the stored rights are kept, or were gone through often enough
/// for them to be: a request that goes on asking is better served by
/// `read`. (Not while somebody puts them in order: `read` would go through
/// all of them for this request alone. It goes on one by one, and finds
/// them when they are.)
fn worth_reading(sec: &Cube) -> bool {
    let Some(version) = current(sec) else { return false };
    let stored = sec.stored_cells().1;
    let kept = sec.kept_rights();
    let slot = kept.slot.lock();
    slot.version == Some(version)
        && (slot.by_group.is_some() || slot.earned(stored) && !kept.reading.load(Ordering::Acquire))
}

/// Notes `reads` rights read one by one by a request that found nothing
/// kept. (One costs about what going past eight takes.)
fn read_one_by_one(sec: &Cube, reads: usize) {
    if reads > 0 && !sec.is_private() {
        let mut slot = sec.kept_rights().slot.lock();
        // (At the cube's version of now, whichever the reads were at: a
        // count of what is asked is all it is.)
        if slot.at(sec.data_version()) {
            slot.read = slot.read.saturating_add(reads.saturating_mul(8));
        }
    }
}

/// The stored rights of `groups` in `sec`, as this thread reads it now.
pub(super) fn read(sec: &Cube, groups: &[ElementId]) -> Arc<GroupRights> {
    let kept = sec.kept_rights();
    let set = named(groups);
    let version = current(sec);
    let stored = sec.stored_cells().1;
    let mut by_group = None;
    let mut reading = None;
    if let Some(version) = version {
        let mut slot = kept.slot.lock();
        if slot.at(version) {
            if let Some(rights) = slot.find(&set) {
                sec.used();
                return rights;
            }
            by_group = slot.by_group.clone();
            if by_group.is_some() {
                slot.used += 1;
            } else if slot.earned(stored) && !kept.reading.swap(true, Ordering::AcqRel) {
                reading = Some(Reading(&kept.reading));
            }
        }
    }
    // (A write publishes its version while it holds the cells: with the
    // version the same after a pass, nothing newer was read.)
    let unchanged = |slot: &mut Slot| version.is_some_and(|v| current(sec) == Some(v) && slot.at(v));
    if reading.is_some() {
        let made = {
            let _charged = sec.charging();
            Arc::new(ByGroup::read(sec))
        };
        let mut slot = kept.slot.lock();
        if unchanged(&mut slot) {
            slot.publish(&made);
        }
        by_group = Some(made);
    }
    if let Some(by_group) = by_group {
        let room = kept.slot.lock().room(stored);
        let rights = Arc::new(by_group.rights(&set, room));
        if !by_group.at_once(&set) {
            let mut slot = kept.slot.lock();
            if unchanged(&mut slot) {
                slot.keep(set, &rights, stored);
            }
        }
        sec.used();
        return rights;
    }
    let rights = {
        let _charged = sec.charging();
        let mut entries = Entries::default();
        for_each_right(sec, |place, group, v| {
            if set.binary_search(&group).is_ok() {
                entries.add(place, Level::parse(v));
            }
        });
        Arc::new(GroupRights::of(sec.dimensions().len().saturating_sub(1), entries))
    };
    let mut slot = kept.slot.lock();
    if unchanged(&mut slot) {
        slot.read = slot.read.saturating_add(stored);
        slot.keep(set, &rights, stored);
        sec.used();
    }
    rights
}

impl KeptRights {
    pub(crate) fn bytes(&self) -> usize {
        let slot = self.slot.lock();
        // (One group's tables are `by_group`'s.)
        let each =
            std::mem::size_of::<(Vec<ElementId>, (Arc<GroupRights>, u64))>() + std::mem::size_of::<GroupRights>();
        let of = |r: &GroupRights| each + r.others.capacity() * std::mem::size_of::<Arc<Table>>() + r.own.1;
        slot.by_group.as_ref().map_or(0, |b| b.bytes())
            + slot.sets.iter().map(|(s, (r, _))| s.capacity() * 4 + of(r)).sum::<usize>()
    }

    pub(crate) fn clear(&self) {
        let mut slot = self.slot.lock();
        *slot = Slot { patience: slot.patience, ..Slot::default() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{Principal, GROUPS};
    use crate::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

    /// Moat over Pier (p0, p1) and Gauge, the groups Wardens and Pilots, and
    /// Moat's cell security over Pier.
    fn moat(dir: &std::path::Path) -> Arc<Database> {
        let mut c = DatabaseConfig::in_dir("H", dir);
        c.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(c).unwrap();
        let mut ops = vec![Op::CreateDimension { name: "Pier".into() }, Op::CreateDimension { name: "Gauge".into() }];
        for (dimension, name) in [("Pier", "p0"), ("Pier", "p1"), ("Gauge", "Depth")] {
            ops.push(Op::AddElement {
                dimension: dimension.into(),
                hierarchy: String::new(),
                name: name.into(),
                element_type: ElementType::Numeric,
            });
        }
        ops.push(Op::CreateCube { name: "Moat".into(), dimensions: vec!["Pier".into(), "Gauge".into()] });
        ops.extend(["Wardens", "Pilots"].map(|g| Op::CreateGroup { name: g.into() }));
        ops.push(Op::CreateCube { name: "}CellSecurity_Moat".into(), dimensions: vec!["Pier".into(), GROUPS.into()] });
        db.execute(ops).unwrap();
        db
    }

    fn right(db: &Database, pier: &str, group: &str, level: &str) {
        let model = db.model();
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        let coords = model.resolve(sec, &[pier.into(), group.into()]).unwrap();
        let cells = vec![CellWrite { coords, value: CellValue::String(level.into()) }];
        db.execute(vec![Op::WriteCells { cube: "}CellSecurity_Moat".into(), cells }]).unwrap();
    }

    /// Whether anything of Moat is hidden from the members of a group.
    fn hides(db: &Database, group: &str) -> bool {
        let model = db.model();
        let who = Principal::new("kim".into(), vec![group.into()], false);
        let hidden = who.cell_security(&model, model.cube("Moat").unwrap()).unwrap().restricts(Level::Read);
        hidden
    }

    /// What is kept: the version, whether by group, and the sets of groups.
    fn kept(db: &Database) -> (Option<u64>, bool, usize) {
        let model = db.model();
        let slot = model.cube("}CellSecurity_Moat").unwrap().kept_rights().slot.lock();
        (slot.version, slot.by_group.is_some(), slot.sets.len())
    }

    fn version(db: &Database) -> Option<u64> {
        Some(db.model().cube("}CellSecurity_Moat").unwrap().data_version())
    }

    /// A right written while the rights are gone through, for one set of
    /// groups or by group: what was read is that request's own, and kept
    /// neither as what they were nor as what they are.
    #[test]
    fn what_was_read_across_a_write_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        right(&db, "p0", "Wardens", "NONE");
        let meanwhile = |level: &'static str| {
            let db = db.clone();
            AFTER_A_PASS.with(|f| f.set(Some(Box::new(move || right(&db, "p0", "Wardens", level)))));
        };
        meanwhile("READ");
        assert!(hides(&db, "Wardens"), "as it was when asked");
        assert_eq!((kept(&db).1, kept(&db).2), (false, 0));
        assert!(!hides(&db, "Wardens"));
        assert_eq!(kept(&db), (version(&db), false, 1));
        meanwhile("NONE");
        assert!(!hides(&db, "Pilots"));
        assert!(!kept(&db).1 && kept(&db).0 < version(&db), "by group, of before the write");
        assert!(hides(&db, "Wardens") && !hides(&db, "Pilots") && hides(&db, "Wardens"));
        assert_eq!(kept(&db), (version(&db), true, 0));
    }

    /// A node that is given an image of the catalog, in place of the records
    /// it missed, has the rights and the memberships of the image, whatever it
    /// kept of those before.
    #[test]
    fn an_image_of_the_catalog_brings_its_rights() {
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (db, other) = (moat(here.path()), moat(there.path()));
        let user = || Op::CreateUser { name: "kim".into(), friendly_name: None, password_hash: None, enabled: true };
        let put = |db: &Database, group: &str| {
            db.execute(vec![Op::SetUserGroups { user: "kim".into(), groups: vec![group.into()] }]).unwrap();
        };
        let kim = |db: &Database| Principal::for_user(&db.model(), "kim").unwrap().groups;
        for (db, level, group) in [(&db, "NONE", "Wardens"), (&other, "READ", "Pilots")] {
            db.execute(vec![user()]).unwrap();
            right(db, "p0", "Wardens", level);
            put(db, group);
        }
        // (As many records further, as a node that is behind is given one.)
        for _ in 0..3 {
            assert!(hides(&db, "Wardens") && !hides(&db, "Pilots") && kim(&db) == ["Wardens"]);
            put(&other, "Pilots");
        }
        assert!(kept(&db).1);
        let (lsn, image) = other.write_catalog_image(Vec::new()).unwrap();
        db.install_catalog_image(lsn, &image[..]).unwrap();
        for _ in 0..3 {
            assert!(!hides(&db, "Wardens") && kim(&db) == ["Pilots"]);
        }
        right(&db, "p0", "Wardens", "NONE");
        assert!(hides(&db, "Wardens"));
    }

    /// Somebody puts the rights in order: another goes through them for its
    /// own groups and does not wait; one who ends in a panic makes way.
    #[test]
    fn nobody_waits_for_who_puts_them_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        right(&db, "p0", "Wardens", "NONE");
        let model = db.model();
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        sec.kept_rights().reading.store(true, Ordering::Release);
        for _ in 0..2 {
            assert!(hides(&db, "Wardens") && !hides(&db, "Pilots"));
        }
        assert!(!kept(&db).1);
        sec.kept_rights().reading.store(false, Ordering::Release);
        sec.drop_kept();
        assert!(hides(&db, "Wardens"));
        AFTER_A_PASS.with(|f| f.set(Some(Box::new(|| panic!("the pass ended")))));
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hides(&db, "Pilots"))).is_err());
        assert!(!sec.kept_rights().reading.load(Ordering::Acquire));
        assert!(!hides(&db, "Pilots") && kept(&db).1);
    }

    /// The rights put in order and let go before another used them are put
    /// in order later the next times; used, as soon as at first.
    #[test]
    fn what_did_not_pay_is_waited_for_longer() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        let sets: Vec<Vec<ElementId>> = (100..130).map(|g| vec![g]).collect();
        let model = db.model();
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        // How many sets of groups are asked about before it is.
        let after = |more: usize| {
            right(&db, "p0", "Wardens", "READ");
            right(&db, "p0", "Wardens", "NONE");
            let n = sets.iter().position(|s| {
                read(sec, s);
                kept(&db).1
            });
            sets.iter().take(more).for_each(|s| drop(read(sec, s)));
            n.unwrap()
        };
        assert_eq!([after(0), after(0), after(0), after(0), after(0)], [1, 2, 4, 8, 8]);
        assert_eq!([after(1), after(0), after(0)], [8, 1, 2]);
    }

    /// A transaction's own copy is asked about by nobody else: nothing of
    /// it is kept.
    #[test]
    fn nothing_of_a_private_copy_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        right(&db, "p0", "Wardens", "READ");
        let mut tx = db.begin();
        let model = db.model();
        let coords =
            model.resolve(model.cube("}CellSecurity_Moat").unwrap(), &["p1".into(), "Wardens".into()]).unwrap();
        let cells = vec![CellWrite { coords, value: CellValue::String("NONE".into()) }];
        tx.execute(vec![Op::WriteCells { cube: "}CellSecurity_Moat".into(), cells }]).unwrap();
        let model = tx.model();
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        assert!(sec.is_private());
        for group in ["Wardens", "Pilots", "Wardens"] {
            let who = Principal::new("kim".into(), vec![group.into()], false);
            let hidden = who.cell_security(&model, model.cube("Moat").unwrap()).unwrap().restricts(Level::Read);
            assert_eq!(hidden, group == "Wardens");
        }
        let mut asked = OneByOne::default();
        asked.one_more(sec, 1);
        drop(asked);
        assert_eq!((sec.kept_bytes(), sec.kept_rights().slot.lock().read), (0, 0));
        drop(tx);
        assert!(!hides(&db, "Wardens"));
    }

    /// The rights of whole sets of groups that are kept come to no more
    /// than some times the rights stored, the one asked for longest ago
    /// given up first; the order of the groups makes no other set.
    #[test]
    fn sets_kept_are_bounded_by_the_rights_stored() {
        let mut slot = Slot::default();
        let rights = |n: usize| {
            let entries = Entries { keys: (0..n as u32).collect(), levels: vec![Level::Read; n] };
            Arc::new(GroupRights::of(1, entries))
        };
        // (Room for 4,000: each takes 900 and some.)
        const STORED: usize = 4000 / SETS_KEPT;
        assert_eq!(STORED, 125);
        for g in 0..4 {
            slot.keep(named(&[g, 9]), &rights(900), STORED);
            slot.keep(named(&[g, 9]), &rights(900), STORED);
        }
        assert!(slot.find(&named(&[9, 0])).is_some());
        slot.keep(vec![7], &rights(900), STORED);
        let held = |slot: &Slot| {
            let mut held: Vec<ElementId> = slot.sets.keys().map(|s| s[0]).collect();
            held.sort_unstable();
            held
        };
        assert_eq!(held(&slot), [0, 2, 3, 7]);
        assert_eq!(slot.held, 4 * 916 + 3 * 2 + 1);
        slot.keep(vec![8], &rights(5000), STORED);
        assert_eq!((held(&slot), slot.held), (vec![8], 5017));
    }

    /// Once the rights are in order by group, the sets kept until then go,
    /// but for those whose tables would be put together again.
    #[test]
    fn sets_the_order_serves_are_let_go() {
        let by_group = Arc::new(alike(1 + APART as ElementId, LARGE as u32, |_| Level::Read));
        let mut slot = Slot::default();
        let (many, few): (Vec<ElementId>, Vec<ElementId>) = ((0..=APART as ElementId).collect(), vec![0, 1]);
        for set in [&many, &few] {
            slot.keep(set.clone(), &Arc::new(by_group.rights(set, 0)), 1 << 20);
        }
        slot.publish(&by_group);
        assert!(slot.find(&many).is_some() && slot.find(&few).is_none());
        assert_eq!(slot.held, LARGE + many.len() + 16);
    }

    /// Groups that each have the level `of` says at every one of `places`.
    fn alike(groups: ElementId, places: u32, of: impl Fn(ElementId) -> Level) -> ByGroup {
        let mut by_group = ByGroup { picked: 1, ..ByGroup::default() };
        for group in 0..groups {
            by_group.groups.push((group, by_group.levels.len()));
            by_group.keys.extend(0..places);
            by_group.levels.extend((0..places).map(|_| of(group)));
        }
        by_group
    }

    /// Requests that each ask about a few places find nothing kept and go
    /// through nothing; what they read is noted, and once it comes to the
    /// rights stored, the next that asks about many has them put in order.
    #[test]
    fn what_is_read_one_by_one_counts_too() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        for (pier, group) in [("p0", "Wardens"), ("p1", "Wardens"), ("p1", "Pilots")] {
            right(&db, pier, group, "READ");
        }
        let model = db.model();
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        let few = |together: bool| {
            let mut asked = OneByOne::default();
            asked.one_more(sec, 2);
            if together {
                asked.read_together();
            }
            assert_eq!(asked.places(), 1);
        };
        // (Three stored; one place asked of two groups counts sixteen.)
        few(true);
        assert!(!worth_reading(sec) && !due(sec, 64, 64, 0));
        few(false);
        assert_eq!(sec.kept_rights().slot.lock().read, 16);
        assert!(worth_reading(sec) && due(sec, 64, 64, 0) && !due(sec, 63, 64, 0));
        // (Somebody puts them in order: the others go on as they were.)
        sec.kept_rights().reading.store(true, Ordering::Release);
        assert!(!worth_reading(sec) && !due(sec, 64, 64, 0));
        sec.kept_rights().reading.store(false, Ordering::Release);
        read(sec, &[1]);
        assert!(kept(&db).1);
    }

    /// Two groups of many rights each: what one closes and the other opens
    /// at the same place hides nothing, and is told so whoever asked
    /// before, from tables of each group and from those put together.
    #[test]
    fn what_one_large_group_closes_another_opens() {
        // (0 and 2 to 7 close every place, 1 opens all of them.)
        let of_group = |group| if group == 1 { Level::Read } else { Level::None };
        let by_group = alike(8, LARGE as u32, of_group);
        let of = |groups: &[ElementId]| by_group.rights(groups, 0);
        for groups in [&[0, 1][..], &[1, 2, 3, 4], &[0, 1, 2, 3, 4, 5, 6, 7]] {
            let (rights, together) = (of(groups), by_group.together(groups));
            assert_eq!(together, groups.len() > APART);
            assert_eq!(rights.tables().count(), if together { 1 } else { groups.len() });
            assert!(!rights.restricts(Level::Read) && rights.restricts(Level::Write), "{groups:?}");
        }
        assert!(of(&[0]).restricts(Level::Read) && of(&[0, 2]).restricts(Level::Read));
        assert!(by_group.at_once(&[0, 1, 2, 3]) && !by_group.at_once(&[0, 1, 2, 3, 4]));
        assert!(!of(&[]).restricts(Level::Admin));
        // (The largest is its users', the rest is gone over for each.)
        let wide = alike(3, AT_ONCE as u32, of_group);
        assert!(wide.at_once(&[0, 1]) && !wide.at_once(&[0, 1, 2]));
    }

    /// The tables of two groups with much the same number of rights are put
    /// together while there is room, one that has few beside the largest's
    /// is not; the rights are the same either way.
    #[test]
    fn a_few_groups_alike_are_put_together_while_there_is_room() {
        const MOST: u32 = 6000;
        // (0 has a right at every place, 1 and 2 at some.)
        let mut by_group = alike(1, MOST, |_| Level::Read);
        for (group, step) in [(1, 3), (2, 5)] {
            by_group.groups.push((group, by_group.levels.len()));
            for place in (0..MOST).step_by(step) {
                by_group.keys.push(place);
                by_group.levels.push(if place % 2 == 0 { Level::None } else { Level::Write });
            }
        }
        let tables = |groups: &[ElementId], room| by_group.rights(groups, room).tables().count();
        assert_eq!([tables(&[0, 1], 8000), tables(&[0, 1], 7999), tables(&[0, 1], 0)], [1, 2, 2]);
        assert_eq!([tables(&[0, 2], 1 << 20), tables(&[1, 2], 1 << 20)], [2, 1]);
        let (one, apart) = (by_group.rights(&[0, 1], 1 << 20), by_group.rights(&[0, 1], 0));
        for place in 0..MOST + 1 {
            assert_eq!(one.level(&[0], &[place]), apart.level(&[0], &[place]), "{place}");
        }
        for need in [Level::Read, Level::Write, Level::Admin] {
            assert_eq!(one.restricts(need), apart.restricts(need));
        }
    }

    /// Room is what is kept of whole sets leaves of some times the rights
    /// stored: a set put together takes of it, and without any the next
    /// has its groups' own tables.
    #[test]
    fn a_set_put_together_takes_of_the_room() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        const PIERS: usize = 1200;
        let add = |i| Op::AddElement {
            dimension: "Pier".into(),
            hierarchy: String::new(),
            name: format!("q{i}"),
            element_type: ElementType::Numeric,
        };
        db.execute((0..PIERS).map(add).chain([Op::CreateGroup { name: "Divers".into() }]).collect()).unwrap();
        let model = db.model();
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        let at = |i: usize, group: &str| model.resolve(sec, &[format!("q{i}").as_str().into(), group.into()]).unwrap();
        let groups = ["Wardens", "Pilots", "Divers"];
        let cells = (0..PIERS * 3)
            .map(|n| CellWrite { coords: at(n / 3, groups[n % 3]), value: CellValue::String("READ".into()) });
        db.execute(vec![Op::WriteCells { cube: "}CellSecurity_Moat".into(), cells: cells.collect() }]).unwrap();
        let [w, p, d] = groups.map(|g| at(0, g)[1]);
        read(sec, &[w]);
        assert_eq!(read(sec, &[w, p]).tables().count(), 1);
        let room = |held| {
            let mut slot = sec.kept_rights().slot.lock();
            assert!(slot.by_group.is_some());
            slot.held += held;
            slot.room(3 * PIERS)
        };
        assert_eq!(room(0), 8 * 3 * PIERS - (PIERS + 2 + 16));
        assert_eq!(room(8 * 3 * PIERS), 0);
        assert_eq!(read(sec, &[w, d]).tables().count(), 2);
    }

    /// What is kept is of the newest version it was asked at: one who read
    /// the cube before that leaves it as it is.
    #[test]
    fn an_older_version_does_not_replace_a_newer() {
        let mut slot = Slot::default();
        assert!(slot.at(7) && slot.at(7));
        slot.read = 5;
        assert!(!slot.at(6));
        assert_eq!((slot.version, slot.read), (Some(7), 5));
        assert!(slot.at(8));
        assert_eq!((slot.version, slot.read), (Some(8), 0));
    }

    /// The words of a right in any case and with blanks around them.
    #[test]
    fn a_level_is_read_as_it_was() {
        let before = |s: &str| match s.trim().to_ascii_uppercase().as_str() {
            "READ" => Level::Read,
            "WRITE" => Level::Write,
            "RESERVE" => Level::Reserve,
            "LOCK" => Level::Lock,
            "ADMIN" => Level::Admin,
            _ => Level::None,
        };
        let words = ["read", "WRITE", "Reserve", "lock", "ADMIN", "NONE", "", "reads", "rea", "a dmin", "ádmin"];
        for word in words {
            for text in [word.to_string(), format!(" {word}\t"), word.to_uppercase(), word.to_lowercase()] {
                assert_eq!(Level::parse(&text), before(&text), "{text:?}");
            }
        }
    }
}
