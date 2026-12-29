//! Cells of cubes this node does not hold: the router that reads them
//! from other nodes, what is remembered of them within a query, and what
//! is read ahead.

use super::*;

/// Reads cells of other cubes for `DB()` (a clustered database reads cubes
/// led by other nodes remotely).
pub trait CellRouter: Sync {
    fn read(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue>;
    /// Many cells of one cube in one round trip.
    fn read_many(&self, model: &Model, cube: &Cube, coords: crate::places::Places) -> Result<Vec<CellValue>> {
        coords.rows().map(|c| self.read(model, cube, c)).collect()
    }
    /// A cell at totals made for a query (see `read_total`).
    fn read_total(&self, model: &Model, cube: &Cube, coords: &[ElementId], totals: &Totals) -> Result<CellValue>;
    /// As `read_total`, for a right (see [`read_total_telling`]).
    fn read_total_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &Totals,
    ) -> Result<(CellValue, bool)> {
        read_total_telling(model, cube, coords, totals)
    }
    /// As `read_many`, for a right: with each cell, whether it rests on a
    /// cell that has no value (see [`read_telling`]).
    fn read_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: crate::places::Places,
    ) -> Result<Vec<(CellValue, bool)>> {
        read_telling(model, cube, &coords.refs())
    }
    /// Whether this node holds the current data of a cube (its changes are
    /// visible to the consolidation cache).
    fn local(&self, cube: &Cube) -> bool;
    /// Before a query takes the snapshot it reads: has the copies this node
    /// keeps of `cubes` come as far as their leaders are, where the query
    /// will read them here. (Taken before, the snapshot is of what they were.)
    fn come_up(&self, _model: &Model, _cubes: &[Arc<Cube>]) -> Result<()> {
        Ok(())
    }
    /// The router as something work handed to another thread can keep and
    /// ask there (`context::Carried`); `None`: it stays on its thread.
    fn shared(&self) -> Option<Arc<dyn CellRouter + Send + Sync>> {
        None
    }
}

/// This thread's router, to take along with work handed to another thread.
pub(crate) fn router_to_carry() -> Option<Arc<dyn CellRouter + Send + Sync>> {
    routed(|r| r.and_then(|r| r.shared()))
}

/// Runs `f` with `router` serving `DB()` reads.
pub fn with_router<R>(router: &dyn CellRouter, f: impl FnOnce() -> R) -> R {
    // SAFETY: only the lifetime is erased, to keep the pointer in a
    // thread-local; it is dereferenced in `routed` alone, while `router`
    // is borrowed here (the previous value is restored before returning).
    let ptr: *const (dyn CellRouter + 'static) = unsafe { std::mem::transmute(router as *const dyn CellRouter) };
    let _router = crate::Scoped::set(&ROUTER, Some(ptr));
    crate::scoped(&CHECKED_HERE, false, f)
}

/// Whether a router serves this thread's `DB()` reads.
pub fn is_routed() -> bool {
    ROUTER.with(|r| r.get()).is_some()
}

/// What `f` makes of this thread's router, where it reads `cube` from another
/// node (or refuses to); `None`: the cells of the model here are the ones to
/// read. What reads cells outside a rule, with no source of its own to ask,
/// asks here first: a query in a change set read the copy of another node's
/// cube that was not here, and was told that its cells are empty.
pub(crate) fn elsewhere<R>(cube: &Cube, f: impl FnOnce(&dyn CellRouter) -> R) -> Option<R> {
    if !is_routed() {
        return None;
    }
    routed(|r| r.filter(|r| !r.local(cube)).map(f))
}

/// Has the copies here come up to their leaders before a snapshot is taken
/// of them: see [`CellRouter::come_up`].
pub(crate) fn come_up(model: &Model, cubes: &[Arc<Cube>]) -> Result<()> {
    routed(|r| r.map_or(Ok(()), |r| r.come_up(model, cubes)))
}

/// Runs `f` with no router, whatever the thread had.
pub(crate) fn without_router<R>(f: impl FnOnce() -> R) -> R {
    let _router = crate::Scoped::set(&ROUTER, None);
    crate::scoped(&CHECKED_HERE, false, f)
}

/// Where a thread's work stands to the router that serves `DB()`.
///
/// A router that can be shared (a database's) goes with work handed to
/// another thread (`context::Carried`), and the work asks it there as on
/// the thread it came from. One that cannot stays on the thread
/// `with_router` was called on: the work then runs without it, and reads
/// the cubes of this node's copy as a database on its own does. That is right
/// where everything the work reads is on this node, which `reads_here`
/// answers and every parallel path asks first; it is wrong, without a
/// sign, anywhere else (another node's cube read from this node's copy of
/// it). The rule held by convention: here it is carried along and checked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hop {
    /// This thread's own work: its router, if any, is the one to ask.
    Here,
    /// Handed over from a thread with a router, after a cube's reads were
    /// found to be on this node.
    CheckedHere,
    /// Handed over from a thread with a router, and nothing was asked of
    /// it first: a read of another cube here would not know where the
    /// cube is.
    Unchecked,
}

/// What work handed over from this thread is to run as.
pub(crate) fn hop_from_here() -> Hop {
    if ROUTER.with(|r| r.get()).is_none() {
        // (Handed on: as it came.)
        return HOP.with(|h| h.get());
    }
    match CHECKED_HERE.with(|c| c.get()) {
        true => Hop::CheckedHere,
        false => Hop::Unchecked,
    }
}

/// Runs `f` as work handed over with `hop`.
pub(crate) fn hopped<R>(hop: Hop, f: impl FnOnce() -> R) -> R {
    crate::scoped(&HOP, hop, f)
}

/// Whether this thread reads another cube without knowing where it is:
/// its work came from a thread with a router that was never asked.
pub(super) fn reads_blind() -> bool {
    ROUTER.with(|r| r.get()).is_none() && HOP.with(|h| h.get()) == Hop::Unchecked
}

/// Cells read from other nodes, and what is known of what they rest on
/// (told where they were read for a right).
type RemoteCells = FxHashMap<(usize, Vec<ElementId>), (CellValue, Rests)>;

/// Cells asked of the node that has them: for a right, each with whether it
/// rests on a cell without a value.
fn ask(
    r: &dyn CellRouter,
    model: &Model,
    cube: &Cube,
    coords: crate::places::Places,
    right: bool,
) -> Result<Vec<(CellValue, Rests)>> {
    if !right {
        return Ok(r.read_many(model, cube, coords)?.into_iter().map(|v| (v, Rests::Unknown)).collect());
    }
    let told = |undefined| if undefined { Rests::OnUndefined } else { Rests::OnValues };
    Ok(r.read_telling(model, cube, coords)?.into_iter().map(|(v, undefined)| (v, told(undefined))).collect())
}

/// Reads a cell for a right, and tells whether it rests on one that has no
/// value.
fn telling(read: impl FnOnce() -> Result<CellValue>) -> Result<(CellValue, bool)> {
    let before = UNDEFINED.with(Cell::get);
    let v = for_a_right(read)?;
    let none = matches!(v, CellValue::Number(n) if !n.is_finite());
    Ok((v, none || UNDEFINED.with(Cell::get) != before))
}

/// A cell at totals made for a query (see `read_total`), for a right
/// another node works out: as [`read_telling`] tells of a cell.
pub fn read_total_telling(
    model: &Model,
    cube: &Cube,
    coords: &[ElementId],
    totals: &Totals,
) -> Result<(CellValue, bool)> {
    let _evaluation = evaluation();
    telling(|| read_total(model, cube, coords, totals))
}

/// Reads cells for a right another node works out: each cell's value, and
/// whether it rests on a cell that has no value (a circular one, an error
/// cell), itself or beneath a total, which the value may not show.
pub fn read_telling(model: &Model, cube: &Cube, coords: &[&[ElementId]]) -> Result<Vec<(CellValue, bool)>> {
    let _evaluation = evaluation();
    // (Together first: totals are then worked out as a slice, and kept.)
    if coords.len() >= PREFETCH_MIN_CELLS {
        model.read_many(cube, coords)?;
    }
    let one = |k: &&[ElementId]| telling(|| model.read_cell(cube, k));
    let all = || coords.iter().map(one).collect::<Result<Vec<_>>>();
    let compiled = model.compiled_rules(cube);
    match compiled.as_deref().and_then(|c| c.as_ref().ok()) {
        Some(c) if coords.len() >= PREFETCH_MIN_CELLS => routed(|r| match r {
            Some(r) if reaches_remote(r, model, cube, c) => {
                let ahead = || for_a_right(|| prefetch_remote(r, model, c, all));
                if remembering() {
                    ahead()
                } else {
                    with_remote_memo(ahead)
                }
            }
            _ => all(),
        }),
        _ => all(),
    }
}

thread_local! {
    /// Cells of cubes led by other nodes, read by rules during one query
    /// (`None` outside `with_remote_memo`).
    pub(super) static REMOTE_MEMO: std::cell::RefCell<Option<RemoteCells>> = const { std::cell::RefCell::new(None) };
    /// While set, remote cells not in the memo are not fetched but noted
    /// here (by cube name), and read as empty (see `prefetch_remote`).
    pub(super) static COLLECTING: std::cell::RefCell<Option<FxHashMap<String, Vec<Vec<ElementId>>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Cells of a batch below which a collecting pass is not worth its while.
pub(super) const PREFETCH_MIN_CELLS: usize = 4;

/// Runs `f` with the cells of other nodes it reads noted and read as empty,
/// and gives them, by cube.
///
/// (Over with the pass, also where it panics: a thread that went on after it
/// noted every cell of another node, and read it as empty, for good.)
pub(super) fn collecting_pass(f: impl FnOnce()) -> FxHashMap<String, Vec<Vec<ElementId>>> {
    let _collecting = crate::ScopedRef::set(&COLLECTING, Some(FxHashMap::default()));
    f();
    COLLECTING.take().unwrap_or_default()
}

/// Fetches the cells of other nodes that evaluating `f` will read, in one
/// round trip per cube, before `f` runs for real: `f` is run once with
/// every such cell not yet known reading as empty while their addresses are
/// noted (rule caches are not fed meanwhile: the data of other nodes is
/// uncacheable anyway), then the memo is filled and `f` runs again.
/// Where a condition on such a cell decides whether another is read
/// (`compiled`: the rules; see [`Compiled::reads_in_turn`]) that is done again
/// for the cells it leads to. (Each of them was a round trip.) Other branches
/// on remote values may still read a few cells one by one.
pub(super) fn prefetch_remote<R>(r: &dyn CellRouter, model: &Model, compiled: &Compiled, f: impl Fn() -> R) -> R {
    if !collecting() && remembering() {
        let times = if compiled.reads_in_turn() { CONDITIONS_DEEP } else { 1 };
        let _ = (0..times).all(|_| read_ahead(r, model, &f));
    }
    f()
}

/// The cells `f` reads of other nodes and that are not known yet, noted and
/// fetched (see [`prefetch_remote`]): whether there were any and all came.
fn read_ahead<R>(r: &dyn CellRouter, model: &Model, f: &impl Fn() -> R) -> bool {
    let wanted = collecting_pass(|| drop(f()));
    // (Each cube's places as one block: the noted lists go as they are
    // taken in, not copied cell by cell for the message.)
    let mut asks: Vec<(&Arc<Cube>, crate::places::Places)> = Vec::with_capacity(wanted.len());
    for (name, mut coords) in wanted {
        let Ok(cube) = model.cube(&name) else { continue };
        coords.sort_unstable();
        coords.dedup();
        let Ok(places) = crate::places::Places::of(&coords) else { continue };
        drop(coords);
        asks.push((cube, places));
    }
    // (What is not had here is asked for again as it is read: an error
    // now is not the work's.)
    let right = FOR_A_RIGHT.with(Cell::get);
    let ahead = |cube: &Cube, coords: &crate::places::Places| {
        crate::unreached::apart(|| ask(r, model, cube, coords.clone(), right).ok())
    };
    // The cubes are asked for at the same time: each is a round trip to
    // the node that leads it, and none waits for another's. (In turn, a
    // block whose rules read three cubes of other nodes waited for three
    // round trips one after the other.)
    let answers: Vec<Option<Vec<(CellValue, Rests)>>> = if asks.len() > 1 {
        let answers = crate::par::together(asks.iter().collect(), |(cube, coords)| ahead(cube, coords));
        answers.into_iter().map(|a| a.ok().flatten()).collect()
    } else {
        asks.iter().map(|(cube, coords)| ahead(cube, coords)).collect()
    };
    let more = !answers.is_empty() && answers.iter().all(Option::is_some);
    REMOTE_MEMO.with(|m| {
        if let Some(m) = m.borrow_mut().as_mut() {
            for ((cube, coords), values) in asks.iter().zip(answers) {
                let Some(values) = values else { continue };
                for (k, v) in coords.rows().zip(values) {
                    m.insert((cube.instance() as usize, k.to_vec()), v);
                }
            }
        }
    });
    more
}

/// Cells of another node asked for in one request, at most.
pub(super) const ELSEWHERE_BLOCK: usize = 1 << 16;

/// How often what a block of conditions reads next is asked for together: one
/// condition within another, each of a cell of another node, takes two.
const CONDITIONS_DEEP: usize = 4;

impl Compiled {
    /// Whether what one cell of another cube holds decides which one is read
    /// next: a condition on it over a formula that reads one, or its place
    /// named by it.
    fn reads_in_turn(&self) -> bool {
        let reads = |e: &CExpr| e.any(&mut |x| matches!(x, CExpr::Db(..)));
        let goes_on = |e: &CExpr| e.any(&mut |x| matches!(x, CExpr::Db(..) | CExpr::Continue));
        self.statements.iter().any(|s| {
            s.expr.any(&mut |e| match e {
                CExpr::Call(f, args) if f.kind == FuncKind::If && !args.is_empty() => {
                    reads(&args[0]) && args[1..].iter().any(goes_on)
                }
                CExpr::Bin(Op::And | Op::Or, a, b) => reads(a) && reads(b),
                CExpr::Db(cube, args) => reads(cube) || args.iter().any(reads),
                _ => false,
            })
        })
    }
}

/// Whether what the rules of `cube` hold a cell by is asked of other nodes: a
/// statement may leave a cell to what is stored, and the rules read a cube
/// that is not here.
pub(crate) fn conditions_elsewhere(model: &Model, cube: &Cube, compiled: &Compiled) -> bool {
    is_routed()
        && compiled.statements.iter().any(|s| s.passes)
        && routed(|r| r.is_some_and(|r| reaches_remote(r, model, cube, compiled)))
}

/// [`applies`] for many cells of a cube: the cells of other nodes that the
/// rules' conditions read are asked for together. (Each was a round trip.)
pub(crate) fn applies_to_many(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    cells: &[&[ElementId]],
) -> Vec<Result<bool>> {
    // (Once a node did not answer, it is not waited for again for each cell
    // that is left.)
    let each = |cells: &[&[ElementId]]| -> Vec<Result<bool>> {
        let mut gone: Option<Error> = None;
        let one = |k: &&[ElementId]| match gone.as_ref().and_then(crate::unreached::same) {
            Some(e) => Err(e),
            None => applies(model, cube, compiled, dims, k).inspect_err(|e| gone = crate::unreached::same(e)),
        };
        cells.iter().map(one).collect()
    };
    if cells.len() < PREFETCH_MIN_CELLS || collecting() || !conditions_elsewhere(model, cube, compiled) {
        return each(cells);
    }
    let block = |cells: &[&[ElementId]]| {
        routed(|r| {
            if let Some(r) = r {
                // (What a condition reads may depend on what another one gave.)
                let _ = (0..CONDITIONS_DEEP).all(|_| read_ahead(r, model, &|| each(cells)));
            }
        });
        each(cells)
    };
    let all = || cells.chunks(ELSEWHERE_BLOCK).flat_map(block).collect();
    match remembering() {
        true => all(),
        false => with_remote_memo(all),
    }
}

/// Whether remote cells are being noted, not read (see `prefetch_remote`).
pub(super) fn collecting() -> bool {
    COLLECTING.with(|c| c.borrow().is_some())
}

/// Whether the rules of a cube read a cube that another node leads.
pub(super) fn reaches_remote(r: &dyn CellRouter, model: &Model, cube: &Cube, compiled: &Compiled) -> bool {
    match reach(model, cube, compiled) {
        Some(reach) => reach.cubes.iter().filter_map(|d| model.cube(d).ok()).any(|c| !r.local(c)),
        None => model.cubes().any(|c| !r.local(c)),
    }
}

/// Whether the rules that judge a write of `cube` (its own, or those of
/// the attribute cube it is) read a cube that `r` does not serve here:
/// the write is then checked with those reads sent where the cube is
/// served (see `Database::validate_shard_write`). No for a cube without
/// rules, or whose rules do not compile.
pub(crate) fn rules_read_elsewhere(r: &dyn CellRouter, model: &Model, cube: &Cube) -> bool {
    let compiled = model.compiled_rules(cube).or_else(|| model.compiled_attribute_rules(cube));
    compiled.as_deref().and_then(|c| c.as_ref().ok()).is_some_and(|c| reaches_remote(r, model, cube, c))
}

/// Whether everything the rules of a cube read is on this node: a database
/// on its own, or one of a cluster that serves the reads of the cube and
/// of every cube its rules lead to. The cube's cells and theirs are then
/// read as a single database reads them (kernels across cubes, kept sets
/// and totals brought up to date after a write); where any of them is led
/// by another node its cells change unseen, and none of that holds. (Asked
/// of the router alone, every cube of a clustered database took the slow
/// paths, the ones whose cubes were all on one node too.)
pub(super) fn reads_here(model: &Model, cube: &Cube, compiled: Option<&Compiled>) -> bool {
    routed(|r| match r {
        None => true,
        Some(r) => {
            let here = r.local(cube) && compiled.is_none_or(|c| !reaches_remote(r, model, cube, c));
            if here {
                CHECKED_HERE.with(|c| c.set(true));
            }
            here
        }
    })
}

/// Runs `f` remembering the cells rules read from other nodes, so each is
/// fetched once (one query reads one snapshot).
pub fn with_remote_memo<R>(f: impl FnOnce() -> R) -> R {
    crate::scoped_ref(&REMOTE_MEMO, Some(FxHashMap::default()), f)
}

/// Whether the cells rules read from other nodes are remembered now.
pub(super) fn remembering() -> bool {
    REMOTE_MEMO.with(|m| m.borrow().is_some())
}

/// Reads a cell through the router, remembering cells of other nodes.
pub(super) fn routed_read(r: &dyn CellRouter, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
    if r.local(cube) {
        return r.read(model, cube, coords);
    }
    let key = (cube.instance() as usize, coords.to_vec());
    // (Known of a query, and asked for a right now: asked again, what it
    // rests on was not told.)
    let known = REMOTE_MEMO.with(|m| m.borrow().as_ref().and_then(|m| m.get(&key).cloned()));
    if let Some((v, _)) = known.filter(|k| may_take(k.1)) {
        return Ok(v);
    }
    let noted = COLLECTING.with(|c| {
        c.borrow_mut().as_mut().map(|w| w.entry(cube.name().to_string()).or_default().push(coords.to_vec())).is_some()
    });
    if noted {
        return Ok(CellValue::Number(0.0));
    }
    let read = if FOR_A_RIGHT.with(Cell::get) {
        let one = ask(r, model, cube, crate::places::Places::one(coords), true)?.pop();
        one.ok_or_else(|| Error::Remote("remote read returned no value".into()))?
    } else {
        (r.read(model, cube, coords)?, Rests::Unknown)
    };
    REMOTE_MEMO.with(|m| {
        if let Some(m) = m.borrow_mut().as_mut() {
            m.insert(key, read.clone());
        }
    });
    let (v, rests) = read;
    // (Told, or not known, to what is worked out from it: as where kept.)
    may_take(rests);
    Ok(v)
}

/// Reads a cell at totals made for a query through the router. (One of
/// another node is read when it is come to: while the cells to read ahead
/// are noted it is none of them, and what is worked out then is not kept.)
pub(super) fn routed_total(
    r: &dyn CellRouter,
    model: &Model,
    cube: &Cube,
    coords: &[ElementId],
    totals: &Totals,
) -> Result<CellValue> {
    if r.local(cube) {
        return r.read_total(model, cube, coords, totals);
    }
    if COLLECTING.with(|c| c.borrow().is_some()) {
        return Ok(CellValue::Number(0.0));
    }
    // (What it rests on is told or not known, as in `routed_read`.)
    if !FOR_A_RIGHT.with(Cell::get) {
        let v = r.read_total(model, cube, coords, totals)?;
        may_take(Rests::Unknown);
        return Ok(v);
    }
    let (v, undefined) = r.read_total_telling(model, cube, coords, totals)?;
    if undefined {
        note_undefined();
    }
    Ok(v)
}

/// How often the rules of one cube read cells of another that is led by
/// another node, as this node saw it (by cube instance): what rebalancing
/// weighs the edge between the two cubes with.
pub(super) static CROSS_READS: std::sync::LazyLock<parking_lot::Mutex<FxHashMap<(usize, usize), u64>>> =
    std::sync::LazyLock::new(Default::default);

pub(super) fn note_cross_read(reader: &Cube, source: &Cube) {
    let mut seen = CROSS_READS.lock();
    // (Cubes that are gone leave entries behind: start over now and then.)
    if seen.len() > 100_000 {
        seen.clear();
    }
    *seen.entry((reader.instance() as usize, source.instance() as usize)).or_default() += 1;
}

/// Cells of `source` the rules of `reader` read across nodes so far.
pub fn cross_reads(reader: &Cube, source: &Cube) -> u64 {
    CROSS_READS.lock().get(&(reader.instance() as usize, source.instance() as usize)).copied().unwrap_or(0)
}

/// Runs `f` with the router serving `DB()` reads on this thread, if there
/// is one. (Lent for the call only: it is the borrow `with_router` was
/// given, which outlives nothing but that call.)
pub(crate) fn routed<R>(f: impl FnOnce(Option<&dyn CellRouter>) -> R) -> R {
    // SAFETY: the pointer is set only by `with_router`, which holds the
    // borrow it was made from until it has put the previous value back; it
    // is on this thread's stack below this call, so the borrow is live for
    // all of `f`, and the reference does not leave `f`.
    f(ROUTER.with(|r| r.get()).map(|p| unsafe { &*p }))
}

pub(super) static UNCACHEABLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 62);

/// Whether a dependency stamp can be cached by (one of `UNCACHEABLE` cannot:
/// the data of other nodes changes unseen, and what the clock gives).
pub(crate) fn cacheable(stamp: u64) -> bool {
    stamp < 1 << 62
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, DatabaseConfig, Op};

    /// The cubes of other nodes, each asked for by the thread it is noted with.
    struct Asked(parking_lot::Mutex<Vec<std::thread::ThreadId>>);

    impl CellRouter for Asked {
        fn read(&self, _: &Model, _: &Cube, _: &[ElementId]) -> Result<CellValue> {
            self.0.lock().push(std::thread::current().id());
            Ok(CellValue::Number(7.0))
        }
        fn read_total(&self, _: &Model, _: &Cube, _: &[ElementId], _: &Totals) -> Result<CellValue> {
            Ok(CellValue::Number(7.0))
        }
        fn local(&self, _: &Cube) -> bool {
            false
        }
    }

    /// Cells read ahead from two cubes of other nodes make no thread for each
    /// cube: whoever reads asks for one itself, and a thread that is kept for
    /// the other. (A thread made for each began after 50 ms and more on a
    /// machine whose processors were taken.)
    #[test]
    fn cubes_read_ahead_make_no_thread_for_each() {
        const OF: usize = 100;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(DatabaseConfig::in_dir("Ahead", dir.path())).unwrap();
        let mut ops: Vec<Op> = ["D", "M"].map(|d| Op::CreateDimension { name: d.into() }).into();
        ops.extend(["A", "B"].map(|c| Op::CreateCube { name: c.into(), dimensions: vec!["D".into(), "M".into()] }));
        ops.push(Op::SetRules { cube: "A".into(), rules: Some("[] = N: 1;".into()) });
        db.execute(ops).unwrap();
        let (model, router) = (db.model(), Asked(Default::default()));
        let compiled = model.compiled_rules(model.cube("A").unwrap()).unwrap();
        let compiled = compiled.as_ref().as_ref().unwrap();
        let reads = || {
            COLLECTING.with(|c| {
                let mut wanted = c.borrow_mut();
                let Some(wanted) = wanted.as_mut() else { return false };
                ["A", "B"].iter().for_each(|cube| wanted.entry(cube.to_string()).or_default().push(vec![0, 0]));
                true
            })
        };
        for _ in 0..OF {
            let known = with_remote_memo(|| {
                assert!(!prefetch_remote(&router, &model, compiled, reads), "not run again once the cells are there");
                REMOTE_MEMO.with(|m| m.borrow().as_ref().map(|m| m.values().map(|v| v.0.clone()).collect::<Vec<_>>()))
            });
            assert_eq!(known, Some(vec![CellValue::Number(7.0); 2]));
        }
        let from = router.0.into_inner();
        assert_eq!(from.len(), OF * 2);
        let here = from.iter().filter(|id| **id == std::thread::current().id()).count();
        assert!(here >= OF, "{here} of {OF} asked for a cube themselves");
        let threads = from.iter().collect::<std::collections::HashSet<_>>().len();
        assert!(threads <= OF / 2, "{threads} threads for {OF} reads");
    }
}
