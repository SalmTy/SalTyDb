//! The aliases that the rules of an attribute cube give: which element has one
//! in the database's model, and the number by which others know that they are
//! as they were.

use super::*;

/// The database's model as an attribute cube's rules know it.
#[derive(Debug, Default)]
pub(super) struct Published {
    model: std::sync::Weak<Model>,
    /// What the aliases rested on in the model `number` was given for
    /// (`None`: not known).
    rested: Option<u64>,
    number: u64,
}

/// `CubeRules::published_at` of rules no model of a database has.
const UNPUBLISHED: u64 = 1;

/// In `CubeRules::published_at`: the aliases rest on cells that this node of
/// a cluster may not have.
const ELSEWHERE: u64 = 1 << 62;

/// And in what a thread without a router is told of those: it reads this
/// node's copies alone, and what it works out is no reader's.
const HERE_ALONE: u64 = 1 << 63;

/// And while aliases are worked out: rules give none then (see `ASKED`).
const WORKING_OUT: u64 = u64::MAX;

thread_local! {
    /// While the aliases an attribute cube's rules give are worked out: a name
    /// looked up meanwhile is found by the names and the aliases written alone.
    pub(in crate::rules) static ASKED: Cell<bool> = const { Cell::new(false) };
}

/// Whether this thread's work is part of working out aliases (for a thread
/// that does some of it: see `context`).
pub(crate) fn working_out_aliases() -> bool {
    ASKED.with(Cell::get)
}

/// Runs `f` as such a part, or not as one.
pub(crate) fn as_working_out_aliases<R>(is: bool, f: impl FnOnce() -> R) -> R {
    crate::scoped(&ASKED, is, f)
}

impl CubeRules {
    /// Makes `model` the database's.
    pub(crate) fn publish(&self, model: &Arc<Model>) {
        let mut published = self.published.write();
        published.model = Arc::downgrade(model);
        self.published_at.store(0, std::sync::atomic::Ordering::Release);
    }

    /// Says which aliases these rules give (see `alias`), for what is worked
    /// out by them: another number in the next model of the database if
    /// anything they rest on has changed by then: a dimension, rules, or a
    /// cell written of a cube they read. The same after any other change of
    /// the model (it was another after each, and every rule over the
    /// dimension was compiled again), and until there is a next model.
    ///
    /// While aliases are worked out it is one of its own: names are looked up
    /// without them then, and what is compiled and added up so is no reader's.
    /// (Rules of a cube that the aliases come from and that name one did not
    /// compile there, and gave no cell to anybody from then on.) So it is, on
    /// a cluster, on a thread that asks no other node, where the aliases rest
    /// on cells of another: an entry of the catalog is applied on one.
    pub(crate) fn published_at(&self) -> u64 {
        if working_out_aliases() {
            return WORKING_OUT;
        }
        let at = match self.published_at.load(std::sync::atomic::Ordering::Acquire) {
            0 => self.find_published_at(),
            at => at,
        };
        match at & ELSEWHERE != 0 && !is_routed() {
            true => at | HERE_ALONE,
            false => at,
        }
    }

    #[cold]
    fn find_published_at(&self) -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(UNPUBLISHED + 1);
        loop {
            let of = self.published.read().model.clone();
            let Some(model) = of.upgrade() else { return UNPUBLISHED };
            let rested = self.aliases_rest_on(&model);
            let mut published = self.published.write();
            if !std::sync::Weak::ptr_eq(&published.model, &of) {
                continue;
            }
            // (Another thread may have looked at the same time.)
            let at = self.published_at.load(Ordering::Acquire);
            if at != 0 {
                return at;
            }
            if rested.is_none() || rested != published.rested {
                let apart = if self.aliases_rest_here(&model) { 0 } else { ELSEWHERE };
                (published.rested, published.number) = (rested, NEXT.fetch_add(1, Ordering::Relaxed) | apart);
            }
            self.published_at.store(published.number, Ordering::Release);
            return published.number;
        }
    }

    /// Another number once anything the aliases rest on is another in
    /// `model`. `None`: that cannot be told.
    fn aliases_rest_on(&self, model: &Model) -> Option<u64> {
        let (key, _) = model.attribute_rules.iter().find(|(_, r)| r.id == self.id)?;
        let cube = model.attribute_cube(model.dimensions.get(key)?).ok()?;
        Some(mix_version(structure_as_written(model, cube, self), data_behind(model, cube, self)?))
    }

    /// Whether every node of the cluster (or the only one there is) has the
    /// cells the aliases rest on in `model`.
    fn aliases_rest_here(&self, model: &Model) -> bool {
        let of = || {
            let (key, _) = model.attribute_rules.iter().find(|(_, r)| r.id == self.id)?;
            let cube = model.attribute_cube(model.dimensions.get(key)?).ok()?;
            Some(reach_with(model, cube, self)?.cubes_of(model).flatten().all(|c| on_every_node(model, c)))
        };
        model.cluster.is_none() || of().unwrap_or(false)
    }

    /// The alias attributes of the dimension that these rules, its attribute
    /// cube's, may give.
    pub(crate) fn aliases_given<'d>(&'d self, d: &'d Dimension) -> impl Iterator<Item = &'d str> {
        let given =
            |a: &&crate::dimension::AttributeDef| a.kind == AttributeKind::Alias && self.gives_attribute(d, &a.name);
        d.attributes().filter(given).map(|a| a.name.as_str())
    }

    /// The element an attribute cube's rules give an alias of this name, in
    /// the database's model. (All of them are worked out when one is asked
    /// for, and again once what they read has changed.)
    pub(crate) fn alias(&self, name: &str) -> Option<ElementId> {
        // (What gives the aliases goes by the names and the aliases written.)
        let asked = crate::Scoped::set(&ASKED, true);
        if asked.before() {
            return None;
        }
        let model = self.published.read().model.upgrade()?;
        let (key, _) = model.attribute_rules.iter().find(|(_, r)| r.id == self.id)?;
        let d = model.dimensions.get(key)?;
        let of: Vec<&str> = self.aliases_given(d).collect();
        if of.is_empty() {
            return None;
        }
        let cube = model.attribute_cube(d).ok()?;
        let compiled = model.compiled_attribute_rules(cube)?;
        let compiled = compiled.as_ref().as_ref().ok()?;
        let read = dependency_stamp(&model, cube, compiled);
        let stamp = mix_version(structure_as_written(&model, cube, self), read);
        let name = NameKey::new(name);
        if let Some((at, aliases)) = self.aliases.read().as_ref() {
            if *at == stamp {
                return aliases.get(&name).copied();
            }
        }
        // (Nor are cells read on the way those of the evaluation that asks.)
        let _apart = Apart::begin();
        let mut aliases: FxHashMap<NameKey, ElementId> = FxHashMap::default();
        for h in d.hierarchies() {
            for e in h.members() {
                for a in &of {
                    if let Some(AttrValue::Text(t)) = model.attribute(d, a, e).ok()?.as_deref() {
                        aliases.entry(NameKey::new(t)).or_insert(e);
                    }
                }
            }
        }
        let found = aliases.get(&name).copied();
        if cacheable(read) {
            *self.aliases.write() = Some((stamp, Arc::new(aliases)));
        }
        found
    }
}

/// Whether the aliases that rules give may come from the cells of one of
/// `cubes`, of `model`: a change of the model that writes them as well is
/// published once they are in. (Published before, its sandboxes were looked
/// through, and rules compiled for every reader, by the aliases of before the
/// write, until the model changed again.)
pub(crate) fn aliases_come_from(model: &Model, cubes: &[Arc<Cube>]) -> bool {
    model.attribute_rules.iter().any(|(key, rules)| {
        let Some(d) = model.dimensions.get(key).filter(|d| d.gives_aliases()) else { return false };
        let Ok(cube) = model.attribute_cube(d) else { return false };
        let Some(reach) = reach_with(model, cube, rules) else { return !cubes.is_empty() };
        let found = reach.cubes_of(model).flatten().any(|c| cubes.iter().any(|w| w.instance() == c.instance()));
        found
    })
}
