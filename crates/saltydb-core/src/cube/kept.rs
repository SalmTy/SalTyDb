//! What a cube keeps of its cells worked out, to be read again: totals of
//! rules and of stored cells, who is in which group and what the groups may
//! see; how much that is, what it cost, and letting it go.

use super::*;

impl Cube {
    // (Nothing is kept by a stamp that cannot be cached by: see
    // `rules::cacheable`. Each is new, so none was found by one; each was
    // a state of its own all the same, and pushed those kept out.)
    pub(crate) fn rule_cache_get(&self, generation: u64, stamp: u64, coords: &[ElementId]) -> Option<f64> {
        if !crate::rules::cacheable(stamp) {
            return None;
        }
        let hit = self.rule_cache.read(coords, |c| c.get((generation, stamp), coords)).flatten();
        if hit.is_some() {
            self.used();
        }
        hit
    }

    /// What the rule cache holds of each of several cells.
    pub(crate) fn rule_cache_get_many(&self, generation: u64, stamp: u64, cells: &[&[ElementId]]) -> Vec<Option<f64>> {
        if !crate::rules::cacheable(stamp) {
            return vec![None; cells.len()];
        }
        // (Every stripe read once, shared with other readers.)
        let kept = self.rule_cache.reader();
        let out: Vec<Option<f64>> = cells.iter().map(|c| kept.get(c, |m| m.get((generation, stamp), c))).collect();
        drop(kept);
        if out.iter().any(Option::is_some) {
            self.used();
        }
        out
    }

    pub(crate) fn rule_cache_put_many<'a>(
        &self,
        generation: u64,
        stamp: u64,
        cells: impl Iterator<Item = (&'a [ElementId], f64)>,
    ) {
        if !crate::rules::cacheable(stamp) {
            return;
        }
        put_batched(&self.rule_cache, (generation, stamp), cells, crate::striped::share(self.cache_limit));
        self.used();
    }

    /// A total of the cube's stored cells that rule kernels summed at
    /// `state` (structure, data version), if one is kept. Not with the
    /// consolidations a read of the cube keeps: a kernel adds the leaves up
    /// in an order of its own, and either taking the other's value could
    /// differ from what it gave before in the last digit. (A grid of 58,400
    /// rule cells each reading a window of 31 days of a cube without rules
    /// summed every window again whenever it was read: 45 ms each time.)
    pub(crate) fn stored_sum(&self, state: (u64, u64), coords: &[ElementId]) -> Option<f64> {
        let hit = self.stored_sums.read(coords, |c| c.get(state, coords)).flatten();
        if hit.is_some() {
            self.used();
        }
        hit
    }

    /// Keeps totals of the cube's stored cells that rule kernels summed at
    /// `state` (see `stored_sum`), within the limit of the cube's caches.
    pub(crate) fn keep_stored_sums<'a>(&self, state: (u64, u64), cells: impl Iterator<Item = (&'a [ElementId], f64)>) {
        // (Not what a transaction or a sandbox sees: its versions are its
        // own, and no one else reads them.)
        if is_private_version(state.1) {
            return;
        }
        // (An eighth of what the cube's other caches may hold each: these
        // are the small totals rule cells read, a grid's worth, and a whole
        // allowance more would let what each cube keeps grow by half.)
        put_batched(&self.stored_sums, state, cells, crate::striped::share(self.cache_limit / 8));
        self.used();
    }

    /// Totals remembered by the rule cache.
    pub(crate) fn rule_cache_len(&self) -> usize {
        self.rule_cache.sum(Versioned::len)
    }

    pub(crate) fn rule_cache_put(&self, generation: u64, stamp: u64, coords: &[ElementId], value: f64) {
        if !crate::rules::cacheable(stamp) {
            return;
        }
        let limit = crate::striped::share(self.cache_limit);
        self.rule_cache.write(coords, |c| c.put((generation, stamp), coords, value, limit));
        self.used();
    }

    /// Who is in which group, kept with the cube of memberships.
    pub(crate) fn kept_memberships(&self) -> &crate::security::KeptMemberships {
        &self.memberships
    }

    /// The groups' stored rights, kept with a security cube.
    pub(crate) fn kept_rights(&self) -> &crate::security::KeptRights {
        &self.rights
    }

    /// The cube's caches were used now (see `used_tick`).
    pub(crate) fn used(&self) {
        let now = CACHE_TICK.load(Ordering::Relaxed);
        if self.used_tick.load(Ordering::Relaxed) != now {
            self.used_tick.store(now, Ordering::Relaxed);
        }
    }

    /// When the cube's caches were last used (a tick of the cache clock; 0:
    /// never).
    pub fn kept_used(&self) -> u64 {
        self.used_tick.load(Ordering::Relaxed)
    }

    /// Charges the time of a read of the cube to what its caches cost
    /// (until the guard is dropped).
    pub(crate) fn charging(&self) -> Charging<'_> {
        Charging {
            cost: &self.kept_cost_ns,
            began: std::time::Instant::now(),
            outer_inner: INNER_READS_NS.with(|c| c.replace(0)),
        }
    }

    /// About what the cube's caches would take to work out again: the time
    /// reads of the cube have taken since they were last let go, less the
    /// reads of other cubes inside them. (Reads answered from the caches
    /// add little; the first reads that filled them, most of it.)
    pub fn kept_cost(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.kept_cost_ns.load(Ordering::Relaxed))
    }

    /// About how many bytes the cube's caches hold: consolidations and rule
    /// totals kept (as last computed, to bring up to date, and by state),
    /// slices, what rule kernels left (memory audit 1, 2, 8), and of the
    /// cube of memberships who is in which group, of a security cube what the
    /// groups have.
    pub fn kept_bytes(&self) -> usize {
        self.kept_parts().iter().map(|(_, b)| b).sum()
    }

    /// What each kind of the cube's caches holds, in bytes (measurements).
    #[doc(hidden)]
    pub fn kept_parts(&self) -> [(&'static str, usize); 10] {
        // (Worked out from the maps' capacities and the cube's arity, each
        // key a cell's coordinates: no entry is visited. A flat 90 bytes an
        // entry said 1.2 to 3.2 times what the caches held.)
        let arity = self.dimensions.len();
        let latest = self.latest.bytes(|l| l.bytes(arity));
        [
            ("consolidations", self.cache.bytes(|c| c.bytes(arity))),
            ("rule consolidations", self.rule_cache.bytes(|c| c.bytes(arity))),
            ("stored sums", self.stored_sums.bytes(|c| c.bytes(arity))),
            ("kept totals", latest),
            ("kept rule totals", self.rule_latest.bytes(|l| l.bytes(arity))),
            ("slices", self.slices.lock().bytes(arity)),
            ("kernel cells", crate::rules::kept_cells_bytes(&self.kernel_cells.lock(), arity)),
            ("rule leaves", crate::rules::kept_leaves_bytes(self.instance)),
            ("memberships", self.memberships.bytes()),
            ("rights by group", self.rights.bytes()),
        ]
    }

    /// Lets every cache of the cube go (they are worked out again as they
    /// are asked for).
    pub fn drop_kept(&self) {
        self.cache.clear();
        self.rule_cache.clear();
        self.stored_sums.clear();
        // (Emptied maps keep their tables: replaced, they let them go. A
        // cube told to give its caches up kept the tables of its kept
        // totals, some 60 MB for a million of them.)
        self.latest.clear();
        self.rule_latest.clear();
        *self.slices.lock() = crate::slice::SliceCache::default();
        *self.kernel_cells.lock() = None;
        crate::rules::drop_kept_leaves(self.instance);
        self.memberships.clear();
        self.rights.clear();
        self.kept_cost_ns.store(0, Ordering::Relaxed);
    }
}
