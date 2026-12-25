//! `DisplayInfo` and `DisplayInfoAbove`: how a client draws the members of
//! an axis (which stand under which), worked out when they are asked for.

use super::*;

/// What the display flags of an axis are worked out from: its members as
/// the query had them. (Their dimensions are held by the axis's members
/// anyway, and nothing of a dimension changes in place: flags read long
/// after the query are those of the query.)
#[derive(Debug, Clone, Default)]
pub(super) struct ShownMembers {
    /// In the order of the axis's members, each once.
    members: Vec<Mem>,
    /// The hierarchies they are of: each once, by the query's number.
    hierarchies: Vec<(u16, Arc<Dimension>, usize)>,
    /// The parents they were reached through where not the first ones
    /// (see `Mem::via`), up to their roots.
    parents: rustc_hash::FxHashMap<u32, Mem>,
}

impl Evaluator<'_> {
    /// What the display flags of an axis of `members` are worked out from.
    pub(super) fn shown_members(&self, members: Vec<Mem>) -> ShownMembers {
        let mut shown = ShownMembers::default();
        for m in &members {
            if !shown.hierarchies.iter().any(|(h, ..)| *h == m.h) {
                let hi = &self.hiers[m.h as usize];
                shown.hierarchies.push((m.h, hi.dim.clone(), hi.at));
            }
            let mut at = *m;
            while let Some(p) = self.via_parent(at) {
                if shown.parents.insert(at.via, p).is_some() {
                    break;
                }
                at = p;
            }
        }
        shown.members = members;
        shown
    }
}

/// A member of an axis as its display flags ask for it, looked up once
/// however often it is on the axis.
struct Shown<'a> {
    member: Mem,
    hierarchy: &'a Hierarchy,
    /// The parent it stands under: the one it was reached through, its
    /// first otherwise; none of a calculated member.
    parent: Option<Mem>,
    /// Nothing stands under it (a leaf, or a calculated member).
    bottom: bool,
}

impl ShownMembers {
    /// About the memory it takes.
    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of_val(&self.members[..]) + self.parents.len() * std::mem::size_of::<(u32, Mem)>()
    }

    fn parent(&self, h: &Hierarchy, m: Mem) -> Option<Mem> {
        match m.id {
            MId::Calc(_) => None,
            MId::Element(_) if m.via != NO_VIA => self.parents.get(&m.via).copied(),
            MId::Element(e) => h.member_tables().parent(e).map(|p| Mem::el(m.h, p)),
        }
    }

    /// The depth of the occurrence a member stands for (see
    /// `Evaluator::mdepth`).
    fn depth(&self, of: &Shown<'_>) -> u32 {
        let (mut at, mut below) = (of.member, 0);
        while let Some(p) = self.parents.get(&at.via) {
            (at, below) = (*p, below + 1);
        }
        match at.id {
            MId::Element(top) => of.hierarchy.member_tables().depth(top).unwrap_or(0) + below,
            MId::Calc(_) => 0,
        }
    }

    /// Whether `a` is an ancestor of `b` as an axis shows them: on the way
    /// up from `b` through the parents they stand under (not through
    /// another parent of a member with several).
    fn above(&self, a: &Shown<'_>, b: &Shown<'_>) -> bool {
        let (MId::Element(x), MId::Element(y)) = (a.member.id, b.member.id) else {
            return false;
        };
        if a.bottom || a.member.h != b.member.h || x == y {
            return false;
        }
        if b.member.via == NO_VIA {
            if let Some(above) = a.hierarchy.member_tables().is_above(x, y) {
                return above;
            }
        }
        // (The occurrence of `a` itself: an element under two parents is
        // a member under each, and so is all below it.)
        let mut at = b.member;
        while let Some(p) = self.parent(b.hierarchy, at) {
            if p == a.member {
                return true;
            }
            at = p;
        }
        false
    }

    /// `DisplayInfo` at every place of an axis of these members (`places`:
    /// `width` a tuple), or `DisplayInfoAbove`: the same of the tuples in
    /// reverse.
    ///
    /// Like the reference server, each column's flags are of its members in
    /// order, those of an inner column within each run of the same outer
    /// members, and a member that follows itself counts once.
    pub(super) fn flags(&self, places: &[u32], width: usize, reversed: bool) -> Vec<u32> {
        let mut out = vec![0u32; places.len()];
        if width == 0 {
            return out;
        }
        let hierarchy = |h: u16| {
            let (_, dim, at) = self.hierarchies.iter().find(|(x, ..)| *x == h).expect("a hierarchy of the axis");
            (dim, dim.hierarchy_at(*at).expect("hierarchy exists"))
        };
        let members: Vec<Shown<'_>> = self
            .members
            .iter()
            .map(|&member| {
                let (dim, hierarchy) = hierarchy(member.h);
                let bottom = match member.id {
                    MId::Element(e) => dim.element_type(e).is_leaf(),
                    MId::Calc(_) => true,
                };
                Shown { member, hierarchy, parent: self.parent(hierarchy, member), bottom }
            })
            .collect();
        let rows = places.len() / width;
        // Where a run of the same outer members begins.
        let mut begins = vec![false; rows];
        // A run's members (one that follows itself once), those of the run
        // before and their flags, kept while runs are the same (an inner
        // set of a crossjoin is under every outer member), and where each
        // row's member is among the run's.
        let (mut run, mut last): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
        let (mut flags, mut room, mut map) = (Vec::new(), Room::default(), Vec::new());
        for col in 0..width {
            let at = |row: usize| places[row * width + col];
            let mut start = 0;
            while start < rows {
                run.clear();
                map.clear();
                let mut end = start;
                while end < rows && (end == start || !begins[end]) {
                    if run.last() != Some(&at(end)) {
                        run.push(at(end));
                    }
                    map.push(run.len() - 1);
                    end += 1;
                }
                if reversed {
                    run.reverse();
                }
                if run != last {
                    self.run_flags(&members, &run, &mut flags, &mut room);
                    std::mem::swap(&mut run, &mut last);
                }
                for (row, &k) in (start..end).zip(&map) {
                    let k = if reversed { flags.len() - 1 - k } else { k };
                    out[row * width + col] = flags[k];
                }
                start = end;
            }
            for row in 1..rows {
                begins[row] |= at(row) != at(row - 1);
            }
        }
        out
    }

    /// The reference server's `DisplayInfo` flags for a sequence of members
    /// of one hierarchy: low byte = number of ancestors shown earlier (the
    /// ancestors among the members before it, each of them an ancestor of
    /// every member since), second byte = its depth below the outermost of
    /// them, 0x10000 = the next member is a descendant, 0x20000 = the
    /// previous member is a different member with the same parent, 0x40000 =
    /// an ancestor is shown earlier and the first member after its own
    /// descendants is a sibling (or the member itself again, not next to
    /// it). A member stands under the parent it was reached through, its
    /// first parent otherwise; a calculated member stands under nothing.
    /// (Into `out`, with the room of `room`.)
    fn run_flags(&self, members: &[Shown<'_>], run: &[u32], out: &mut Vec<u32>, room: &mut Room) {
        out.clear();
        let member = |i: usize| &members[run[i] as usize];
        let sibling = |i: usize| i > 0 && member(i).parent.is_some() && member(i - 1).parent == member(i).parent;
        // Members nothing stands under (most runs of a large axis are
        // leaves): no ancestor is shown, and a member has the one flag that
        // is of its neighbour alone.
        if run.iter().all(|m| members[*m as usize].bottom) {
            out.extend((0..run.len()).map(|i| if sibling(i) { 0x20000 } else { 0 }));
            return;
        }
        note_nested_run();
        let Room { stack, after } = room;
        stack.clear();
        // In a hierarchy where no member has two parents a descendant's
        // descendants are the member's too: the members held are each an
        // ancestor of the next (those above a member are the first of
        // them), and the first place after a member that holds none of its
        // descendants is found passing whole runs of them at once.
        let single = member(0).hierarchy.member_tables().is_single();
        after.clear();
        if single {
            after.resize(run.len(), run.len());
            for i in (0..run.len()).rev() {
                let mut j = i + 1;
                while j < run.len() && self.above(member(i), member(j)) {
                    j = after[j];
                }
                after[i] = j;
            }
        }
        for i in 0..run.len() {
            let m = member(i);
            if single {
                while stack.last().is_some_and(|a| !self.above(member(*a), m)) {
                    stack.pop();
                }
            } else {
                stack.retain(|a| self.above(member(*a), m));
            }
            let mut flags = 0;
            if let Some(&outer) = stack.first() {
                let depth = self.depth(m).saturating_sub(self.depth(member(outer)));
                flags |= (stack.len() as u32 & 0xff) | ((depth & 0xff) << 8);
            }
            if i + 1 < run.len() && self.above(m, member(i + 1)) {
                flags |= 0x10000;
            }
            if sibling(i) {
                flags |= 0x20000;
            }
            if m.parent.is_some() && !stack.is_empty() {
                let next = match single {
                    true => Some(after[i]).filter(|j| *j < run.len()),
                    false => (i + 1..run.len()).find(|j| !self.above(m, member(*j))),
                };
                if next.is_some_and(|j| member(j).parent == m.parent) {
                    flags |= 0x40000;
                }
            }
            out.push(flags);
            // (One nothing stands under would be taken off again by the
            // next member.)
            if !m.bottom {
                stack.push(i);
            }
        }
    }
}

/// The room `ShownMembers::run_flags` works in, kept between its calls.
#[derive(Default)]
struct Room {
    /// Places in the run.
    stack: Vec<usize>,
    after: Vec<usize>,
}

#[cfg(test)]
thread_local! {
    /// Runs with members others may stand under whose flags were worked
    /// out (tests: that the others, and runs like the one before, were not).
    static NESTED_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn note_nested_run() {
    #[cfg(test)]
    NESTED_RUNS.with(|c| c.set(c.get() + 1));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, DatabaseConfig, Op};

    /// Quay: qT over qA (q1 to q3) and qB (qC over q4 and q5, q6), and q7
    /// alone; Crate: cT over cA (c1, c2, cX) and cB (cX, c3), cX over x1
    /// and x2 (so under two parents), and c4 alone.
    fn db() -> (tempfile::TempDir, Arc<Database>) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DatabaseConfig::in_dir("D", dir.path());
        config.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(config).unwrap();
        let mut ops = Vec::new();
        for (dim, totals, leaves, edges) in [
            ("Quay", "qT qA qB qC", "q1 q2 q3 q4 q5 q6 q7", "qT>qA qT>qB qA>q1 qA>q2 qA>q3 qB>qC qC>q4 qC>q5 qB>q6"),
            ("Crate", "cT cA cB cX", "c1 c2 c3 c4 x1 x2", "cT>cA cT>cB cA>c1 cA>c2 cA>cX cB>cX cB>c3 cX>x1 cX>x2"),
        ] {
            ops.push(Op::CreateDimension { name: dim.into() });
            for (names, element_type) in [(totals, ElementType::Consolidated), (leaves, ElementType::Numeric)] {
                for n in names.split(' ') {
                    let (dimension, hierarchy) = (dim.into(), String::new());
                    ops.push(Op::AddElement { dimension, hierarchy, name: n.into(), element_type });
                }
            }
            for e in edges.split(' ') {
                let (parent, child) = e.split_once('>').unwrap();
                let (dimension, hierarchy) = (dim.into(), String::new());
                let (parent, child) = (parent.into(), child.into());
                ops.push(Op::AddEdge { dimension, hierarchy, parent, child, weight: 1.0 });
            }
        }
        db.execute(ops).unwrap();
        (dir, db)
    }

    /// The flags as the bits are defined, each member against every other.
    fn by_definition(ev: &Evaluator<'_>, seq: &[Mem]) -> Vec<u32> {
        let above = |m: Mem| -> Vec<Mem> { std::iter::successors(ev.parent(m), |p| ev.parent(*p)).collect() };
        let under = |a: usize, b: usize| above(seq[b]).contains(&seq[a]);
        let n = seq.len();
        (0..n)
            .map(|i| {
                let shown: Vec<usize> = (0..i).filter(|&j| (j + 1..=i).all(|k| under(j, k))).collect();
                let parent = ev.parent(seq[i]);
                let mut flags = 0;
                if let Some(&outer) = shown.first() {
                    let depth = above(seq[i]).len() - above(seq[outer]).len();
                    flags |= shown.len() as u32 | (depth as u32) << 8;
                    let next = (i + 1..n).find(|&j| !under(i, j));
                    if parent.is_some() && next.is_some_and(|j| ev.parent(seq[j]) == parent) {
                        flags |= 0x40000;
                    }
                }
                if i + 1 < n && under(i, i + 1) {
                    flags |= 0x10000;
                }
                if i > 0 && parent.is_some() && ev.parent(seq[i - 1]) == parent {
                    flags |= 0x20000;
                }
                flags
            })
            .collect()
    }

    /// Every column of `set` by the definition, forward or reversed.
    fn expected(ev: &Evaluator<'_>, set: &[Tuple], reversed: bool) -> Vec<Vec<u32>> {
        let mut out = vec![Vec::new(); set.len()];
        for col in 0..set.first().map_or(0, Vec::len) {
            for run in set.chunk_by(|a, b| a[..col] == b[..col]) {
                let from = (run.as_ptr() as usize - set.as_ptr() as usize) / std::mem::size_of::<Tuple>();
                let mut seq: Vec<Mem> = run.iter().map(|t| t[col]).collect();
                seq.dedup();
                if reversed {
                    seq.reverse();
                }
                let mut flags = by_definition(ev, &seq);
                if reversed {
                    flags.reverse();
                }
                let mut k = 0;
                for (i, t) in run.iter().enumerate() {
                    k += usize::from(i > 0 && run[i - 1][col] != t[col]);
                    out[from + i].push(flags[k]);
                }
            }
        }
        out
    }

    fn evaluated<'a>(model: &'a Model, src: &str) -> (Evaluator<'a>, Vec<Tuple>) {
        let expr = crate::mdx::parser::parse_expression(src).unwrap();
        let mut ev = Evaluator::blank(model, MdxOptions::default(), &AllowAll);
        ev.lenient_members = true;
        let set = ev.eval_set(&expr, &[], None).unwrap();
        (ev, set)
    }

    fn list(names: &[&str]) -> String {
        let dim = |n: &str| if n.starts_with('q') { "Quay" } else { "Crate" };
        let named: Vec<String> = names.iter().map(|n| format!("[{0}].[{0}].[{n}]", dim(n))).collect();
        format!("{{{}}}", named.join(", "))
    }

    /// Both flags of axes of single members, leaves, totals in totals,
    /// repeats, members under two parents and crossjoins of two and three
    /// sets, against the definition of every bit; whichever of the two is
    /// asked for first.
    #[test]
    fn the_flags_asked_for_are_those_of_the_definition() {
        let (_dir, db) = db();
        let model = db.model();
        const QUAYS: [&str; 11] = ["qT", "qA", "q1", "q2", "q3", "qB", "qC", "q4", "q5", "q6", "q7"];
        const CRATES: [&str; 10] = ["cT", "cA", "c1", "c2", "cX", "x1", "x2", "cB", "c3", "c4"];
        let mut sets: Vec<String> = QUAYS.iter().chain(&CRATES).map(|n| list(&[n])).collect();
        let quays = list(&QUAYS);
        let crates = "{[Crate].[Crate].[cT], [Crate].[Crate].[cT].Children, [Crate].[Crate].[cA].Children, \
                      [Crate].[Crate].[cB], [Crate].[Crate].[cB].Children, [Crate].[Crate].[cB].FirstChild.Children, \
                      [Crate].[Crate].[c4]}";
        sets.push(quays.clone());
        sets.push(crates.to_string());
        sets.push(list(&["q1", "q2", "q2", "q3", "q1", "q7", "q6", "q4"]));
        // (Lists drawn at random, repeats next to each other and apart.)
        let mut seed = 12_345u64;
        let mut draw = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        for _ in 0..200 {
            let names: &[&str] = if draw(2) == 0 { &QUAYS } else { &CRATES };
            let some: Vec<&str> = (0..2 + draw(12)).map(|_| names[draw(names.len())]).collect();
            sets.push(list(&some));
        }
        for i in 0..40 {
            let (a, b) = (sets[23 + 5 * i].clone(), sets[24 + 5 * i].clone());
            if a.contains("Quay") != b.contains("Quay") {
                sets.push(format!("{a} * {b}"));
            }
        }
        sets.push(format!("{quays} * {crates}"));
        sets.push(format!("{crates} * {quays}"));
        sets.push(format!("{} * {crates}", list(&["q1", "q2", "q3"])));
        let mut crossed = 0;
        for (n, src) in sets.iter().enumerate() {
            let (ev, set) = evaluated(&model, src);
            crossed += usize::from(set[0].len() > 1);
            let axis = ev.axis_result(&set);
            assert_eq!(axis.tuples.display_flags_known(), (false, false), "{src}");
            let forward = |t: &Tuples| -> Vec<Vec<u32>> {
                t.iter().map(|t| t.iter().map(|m| m.display_info() as u32).collect()).collect()
            };
            let reversed = |t: &Tuples| -> Vec<Vec<u32>> {
                t.iter().map(|t| t.iter().map(|m| m.display_info_above() as u32).collect()).collect()
            };
            // (The other of the two is left to its own first reader.)
            if n % 2 == 0 {
                assert_eq!(forward(&axis.tuples), expected(&ev, &set, false), "{src}");
                assert_eq!(axis.tuples.display_flags_known(), (true, false), "{src}");
                assert_eq!(reversed(&axis.tuples), expected(&ev, &set, true), "{src}, reversed");
            } else {
                assert_eq!(reversed(&axis.tuples), expected(&ev, &set, true), "{src}, reversed");
                assert_eq!(axis.tuples.display_flags_known(), (false, true), "{src}");
                assert_eq!(forward(&axis.tuples), expected(&ev, &set, false), "{src}");
            }
            // The first tuples of an axis show the flags they have on it.
            let fresh = ev.axis_result(&set);
            assert_eq!(forward(&fresh.tuples.head(2)), forward(&axis.tuples)[..set.len().min(2)], "{src}");
        }
        assert!(crossed > 10, "{crossed} crossjoins");
    }

    /// The flags are the query's: the hierarchy edited since shows nothing
    /// in them. Many first readers at once see the same.
    #[test]
    fn flags_read_later_are_those_of_the_query() {
        let (_dir, db) = db();
        let model = db.model();
        let src = list(&["qT", "qA", "q1", "q2", "qB", "q7"]);
        let (ev, set) = evaluated(&model, &src);
        let (forward, reversed) = (expected(&ev, &set, false), expected(&ev, &set, true));
        let axis = ev.axis_result(&set);
        drop(ev);
        let edge = |parent: &str, child: &str| (String::from(parent), String::from(child));
        let (parent, child) = edge("qA", "q1");
        let (dimension, hierarchy) = (String::from("Quay"), String::new());
        db.execute(vec![Op::DeleteEdge { dimension, hierarchy, parent, child }]).unwrap();
        let (parent, child) = edge("qA", "q7");
        let (dimension, hierarchy) = (String::from("Quay"), String::new());
        db.execute(vec![Op::AddEdge { dimension, hierarchy, parent, child, weight: 1.0 }]).unwrap();
        drop(model);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for (i, t) in axis.tuples.iter().enumerate() {
                        let m = t.first().unwrap();
                        assert_eq!(
                            (m.display_info(), m.display_info_above()),
                            (forward[i][0].into(), reversed[i][0].into())
                        );
                    }
                });
            }
        });
        let now = db.model();
        let (ev, set) = evaluated(&now, &src);
        assert_ne!(expected(&ev, &set, false), forward, "the edit shows in a query made after it");
    }

    /// Runs of leaves are not looked at for what stands under what, and a
    /// run like the one before is not worked out again.
    #[test]
    fn leaves_and_runs_that_repeat_take_no_nesting_work() {
        let (_dir, db) = db();
        let model = db.model();
        let leaves = list(&["q1", "q2", "q3", "q4", "q5", "q6", "q7"]);
        let more = list(&["c1", "c2", "c3", "c4"]);
        let tree = list(&["cT", "cA", "c1", "c2"]);
        let nested = |src: &str| -> (usize, usize) {
            let (ev, set) = evaluated(&model, src);
            let before = NESTED_RUNS.get();
            let axis = ev.axis_result(&set);
            let made = NESTED_RUNS.get() - before;
            axis.tuples.first().unwrap().first().unwrap().display_info();
            (made, NESTED_RUNS.get() - before)
        };
        assert_eq!(nested(&leaves), (0, 0));
        assert_eq!(nested(&format!("{leaves} * {more}")), (0, 0));
        assert_eq!(nested(&format!("{leaves} * {tree}")), (0, 1), "one run of the tree for seven leaves");
        assert_eq!(nested(&format!("{tree} * {leaves}")), (0, 1), "the outer column alone");
    }
}
