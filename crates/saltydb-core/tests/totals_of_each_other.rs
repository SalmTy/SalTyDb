//! Cubes whose leaves need totals of each other, their own among them, by
//! way of the period before: what is standing in a season rests on what was
//! left of all that stood in the season before. No cell rests on itself, but
//! a kept set of totals that is brought up to date after a write works out
//! leaves that need totals of the same set. (Such a query was never answered:
//! it waited for the lock it held itself.)
//!
//! Every query runs under a watchdog, and every answer is compared with that
//! of a database just made with the same cells.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use saltydb_core::cancel::Token;
use saltydb_core::config::SyncMode;
use saltydb_core::cube::Snapshot;
use saltydb_core::dimension::ElementId;
use saltydb_core::rules::{stats, tuning};
use saltydb_core::{AttrValue, AttributeKind, CellValue, CellWrite, Database, DatabaseConfig, ElementType, Error, Op};

/// Runs `f` on a thread of its own and gives up on it after a while: a query
/// that is never answered fails the test.
fn answered<R: Send + 'static>(what: &str, f: impl FnOnce() -> R + Send + 'static) -> R {
    let (tell, told) = std::sync::mpsc::channel();
    let work = std::thread::Builder::new().stack_size(16 << 20).spawn(move || {
        let _ = tell.send(f());
    });
    let work = work.unwrap();
    match told.recv_timeout(Duration::from_secs(60)) {
        Ok(out) => out,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("never answered: {what}"),
        Err(_) => std::panic::resume_unwind(work.join().unwrap_err()),
    }
}

/// The numbers of one test's random choices.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn one<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.below(of.len())]
    }
}

/// The tests here change what the whole process goes by, and one's readers
/// take the processors another's times rest on: one at a time.
fn serial() -> parking_lot::MutexGuard<'static, ()> {
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    ONE.lock()
}

fn numbers(values: Vec<CellValue>) -> Vec<f64> {
    values.into_iter().map(|v| if let CellValue::Number(n) = v { n } else { panic!("text") }).collect()
}

/// A cube over some dimensions.
fn cube(name: &str, dims: &[&str]) -> Op {
    Op::CreateCube { name: name.into(), dimensions: dims.iter().map(|d| (*d).into()).collect() }
}

/// The attribute Before of a dimension: the leaf before each of its `n`.
fn before(ops: &mut Vec<Op>, d: &str, of: &str, n: usize) {
    ops.push(Op::AddAttribute { dimension: d.into(), name: "Before".into(), kind: AttributeKind::String });
    ops.extend((2..=n).map(|i| Op::SetAttribute {
        dimension: d.into(),
        hierarchy: String::new(),
        element: format!("{of}{i}"),
        attribute: "Before".into(),
        value: Some(AttrValue::Text(format!("{of}{}", i - 1))),
    }));
}

struct Db {
    db: Arc<Database>,
    _dir: tempfile::TempDir,
}

fn element(d: &str, name: &str, element_type: ElementType) -> Op {
    Op::AddElement { dimension: d.into(), hierarchy: String::new(), name: name.into(), element_type }
}

/// A dimension of leaves under one total, or under totals of `group` each
/// beneath it.
fn dimension(ops: &mut Vec<Op>, d: &str, total: &str, leaves: &[String], group: usize) {
    let under = |parent: &str, child: &str| Op::AddEdge {
        dimension: d.into(),
        hierarchy: String::new(),
        parent: parent.into(),
        child: child.into(),
        weight: 1.0,
    };
    ops.push(Op::CreateDimension { name: d.into() });
    ops.push(element(d, total, ElementType::Consolidated));
    ops.extend(leaves.iter().map(|l| element(d, l, ElementType::Numeric)));
    if group == 0 {
        ops.extend(leaves.iter().map(|l| under(total, l)));
        return;
    }
    for (g, part) in leaves.chunks(group).enumerate() {
        let name = format!("{total} {g}");
        ops.push(element(d, &name, ElementType::Consolidated));
        ops.push(under(total, &name));
        ops.extend(part.iter().map(|l| under(&name, l)));
    }
}

fn names(of: &str, n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("{of}{i}")).collect()
}

impl Db {
    fn open() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let mut c = DatabaseConfig::in_dir("Woods", dir.path());
        c.storage.sync_mode = SyncMode::Never;
        Db { db: Database::open(c).unwrap(), _dir: dir }
    }

    fn run(&self, ops: Vec<Op>) {
        self.db.execute(ops).unwrap();
    }

    fn rules(&self, cube: &str, text: &str) {
        self.run(vec![Op::SetRules { cube: cube.into(), rules: Some(text.into()) }]);
        let model = self.db.model();
        assert!(!model.rules_broken(model.cube(cube).unwrap()), "{text}");
    }

    fn place(&self, cube: &str, at: &[&str]) -> Vec<ElementId> {
        let model = self.db.model();
        let specs: Vec<_> = at.iter().map(|e| (*e).into()).collect();
        model.resolve(model.cube(cube).unwrap(), &specs).unwrap()
    }

    fn write(&self, cube: &str, at: &[&str], v: f64) {
        let coords = self.place(cube, at);
        self.run(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }]);
    }

    fn write_all(&self, cube: &str, cells: &[(Vec<String>, f64)]) {
        let places = self.places(cube, &cells.iter().map(|(at, _)| at.clone()).collect::<Vec<_>>());
        let cells = places.into_iter().zip(cells).map(|(coords, (_, v))| CellWrite { coords, value: (*v).into() });
        self.run(vec![Op::WriteCells { cube: cube.into(), cells: cells.collect() }]);
    }

    fn places(&self, cube: &str, cells: &[Vec<String>]) -> Vec<Vec<ElementId>> {
        cells.iter().map(|c| self.place(cube, &c.iter().map(String::as_str).collect::<Vec<_>>())).collect()
    }

    /// The cells as one query reads them: together, at one snapshot.
    fn read(&self, cube: &str, cells: &[Vec<String>]) -> Vec<f64> {
        self.try_read(cube, cells).unwrap()
    }

    fn try_read(&self, cube: &str, cells: &[Vec<String>]) -> Result<Vec<f64>, Error> {
        let places = self.places(cube, cells);
        let refs: Vec<&[ElementId]> = places.iter().map(|p| &p[..]).collect();
        let model = self.db.model();
        let cubes: Vec<_> = model.cubes().cloned().collect();
        let _at = Snapshot::capture_consistent(&cubes).install();
        let values = model.read_many(model.cube(cube).unwrap(), &refs)?;
        Ok(numbers(values))
    }
}

#[track_caller]
fn same(got: &[f64], want: &[f64], what: &str) {
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let near = g == w || !g.is_finite() && !w.is_finite() || (g - w).abs() <= 1e-9 * g.abs().max(w.abs()).max(1.0);
        assert!(near, "{what}: cell {i} is {g}, {w} worked out afresh");
    }
}

/// Every combination of some elements a position.
fn cross(at: &[Vec<String>]) -> Vec<Vec<String>> {
    at.iter().fold(vec![Vec::new()], |all, of| {
        all.iter().flat_map(|c| of.iter().map(move |e| c.iter().cloned().chain([e.clone()]).collect())).collect()
    })
}

const CASES: usize = 6;
const SEASONS: usize = 8;
const GROVES: usize = 16;
const PLOTS: usize = 12;
const SITES: usize = 8;

/// Each case of six for itself: Stand (Case, Season, Grove, Plot, Site, Tree) holds what stands: what was
/// planted, and what stood in the season before, less the share felled of
/// all that the grove held then; Book (Case, Season, Grove, Page) that share, from
/// the grove's total of Stand and of Fell (Case, Season, Grove, Ware, Cut), up
/// to what is wanted of a ware
fn woods() -> Db {
    let db = Db::open();
    let mut ops = Vec::new();
    dimension(&mut ops, "Case", "Every Case", &names("c", CASES), 0);
    dimension(&mut ops, "Season", "Every Season", &names("s", SEASONS), 0);
    dimension(&mut ops, "Grove", "Every Grove", &names("g", GROVES), 0);
    dimension(&mut ops, "Plot", "Every Plot", &names("p", PLOTS), 0);
    dimension(&mut ops, "Site", "Every Site", &names("w", SITES), 0);
    dimension(&mut ops, "Ware", "Every Ware", &names("k", 3), 0);
    for (d, of) in
        [("Tree", &["planted", "standing"][..]), ("Page", &["held", "felled", "left"]), ("Cut", &["wanted", "felled"])]
    {
        ops.push(Op::CreateDimension { name: d.into() });
        ops.extend(of.iter().map(|e| element(d, e, ElementType::Numeric)));
    }
    before(&mut ops, "Season", "s", SEASONS);
    ops.push(cube("Stand", &["Case", "Season", "Grove", "Plot", "Site", "Tree"]));
    ops.push(cube("Book", &["Case", "Season", "Grove", "Page"]));
    ops.push(cube("Fell", &["Case", "Season", "Grove", "Ware", "Cut"]));
    db.run(ops);
    db.rules(
        "Stand",
        "['standing'] = N: ['planted'] + DB('Stand', !Case, ATTRS('Season', !Season, 'Before'), !Grove, !Plot, !Site, 'standing')
           * DB('Book', !Case, ATTRS('Season', !Season, 'Before'), !Grove, 'left') * 1.02;",
    );
    db.rules(
        "Book",
        "['held'] = N: DB('Stand', !Case, !Season, !Grove, 'Every Plot', 'Every Site', 'standing');
         ['felled'] = N: DB('Fell', !Case, !Season, !Grove, 'Every Ware', 'felled');
         ['left'] = N: IF(['held'] = 0, 0, 1 - ['felled'] / ['held']);",
    );
    db.rules(
        "Fell",
        "['felled'] = N: MIN(DB('Fell', !Case, !Season, 'g1', !Ware, 'wanted'), DB('Book', !Case, !Season, !Grove, 'held') * 0.05);",
    );
    let mut cells = Vec::new();
    for g in 1..=GROVES {
        for p in 1..=PLOTS {
            for w in 1..=SITES {
                for c in 1..=CASES {
                    let at = [
                        format!("c{c}"),
                        format!("s{}", (g - 1) % 3 + 1),
                        format!("g{g}"),
                        format!("p{p}"),
                        format!("w{w}"),
                        "planted".into(),
                    ];
                    cells.push((at.to_vec(), (100 + g * 7 + p * 3 + w + c) as f64));
                }
            }
        }
    }
    db.write_all("Stand", &cells);
    for s in 1..=SEASONS {
        for k in 1..=3 {
            for c in 1..=CASES {
                let at = [&format!("c{c}"), &format!("s{s}"), "g1", &format!("k{k}"), "wanted"];
                db.write("Fell", &at, (400 + 50 * s + k) as f64);
            }
        }
    }
    db
}

/// The queries of the woods: single totals, several, some of those and a
/// grid, of each of the cubes.
fn queries() -> Vec<(&'static str, Vec<Vec<String>>)> {
    let one = |e: &str| vec![e.to_string()];
    let seasons = || names("s", SEASONS);
    let groves = || names("g", GROVES);
    let stand = |s: Vec<String>, g: Vec<String>, p: Vec<String>, w: Vec<String>| {
        ("Stand", cross(&[one("c1"), s, g, p, w, one("standing")]))
    };
    let mut out = vec![
        stand(seasons(), one("Every Grove"), one("Every Plot"), one("Every Site")),
        stand(seasons(), groves(), one("Every Plot"), one("Every Site")),
        stand(names("s", 3), names("g", 2), one("Every Plot"), one("Every Site")),
        stand(seasons(), groves(), names("p", PLOTS), one("Every Site")),
        ("Fell", cross(&[one("c1"), seasons(), one("Every Grove"), one("Every Ware"), one("felled")])),
        ("Fell", cross(&[one("c1"), seasons(), groves(), one("Every Ware"), one("felled")])),
        ("Book", cross(&[one("c1"), seasons(), one("Every Grove"), vec!["held".into(), "felled".into()]])),
    ];
    out.push(stand(one("s8"), one("Every Grove"), one("Every Plot"), one("Every Site")));
    out.push(stand(one("Every Season"), one("Every Grove"), one("Every Plot"), one("Every Site")));
    out
}

/// What is written before a round of queries: another number planted in three
/// groves of sixteen, whose seasons after it all change.
fn planted(db: &Db, round: usize) {
    let at = |g: &str| ["c1", "s1", g, "p1", "w1", "planted"].map(String::from).to_vec();
    let v = 300.0 + round as f64;
    db.write_all("Stand", &[(at("g14"), v), (at("g15"), v + 7.0), (at("g16"), v + 9.0)]);
}

/// After each write, each query (whatever was asked before it) is answered,
/// and gives what a database just made gives.
#[test]
fn a_leaf_that_needs_a_total_of_its_own_cube_does_not_wait_for_itself() {
    let _one = serial();
    let db = Arc::new(woods());
    let mut updated = 0;
    for round in 0..4usize {
        planted(&db, round);
        let new = Arc::new(woods());
        planted(&new, round);
        let mut order: Vec<_> = queries().into_iter().enumerate().collect();
        // (Another query first after each write: what one works out is kept
        // for the next.)
        order.rotate_left(round);
        for (i, (cube, cells)) in order {
            let what = format!("query {i} of {cube} after write {round}");
            let (db, new, of) = (db.clone(), new.clone(), what.clone());
            updated += answered(&what, move || {
                stats::take();
                let got = db.read(cube, &cells);
                let updated = stats::take().slices_updated;
                let want = new.read(cube, &cells);
                assert!(want.iter().any(|v| *v != 0.0), "{of}: nothing there");
                same(&got, &want, &of);
                updated
            });
        }
    }
    assert!(updated > 0, "no kept totals were brought up to date: nothing was tried");
}

/// Two queries of the totals of two cubes that need each other's leaves, at
/// once after a write: each brings up to date what the other needs.
#[test]
fn updates_of_two_cubes_that_need_each_other_do_not_wait_in_a_ring() {
    let _one = serial();
    let _pause = tuning::hold_time(&tuning::PAUSE_IN_UPDATE_US, 60_000);
    let db = Arc::new(woods());
    let of = |cube: &str, n: usize| queries().into_iter().filter(|q| q.0 == cube).nth(n).unwrap().1;
    for round in 0..4 {
        let (stand, fell) = (of("Stand", 1), of("Fell", 1));
        let new = woods();
        planted(&new, round);
        let want = (new.read("Stand", &stand), new.read("Fell", &fell));
        planted(&db, round);
        let db = db.clone();
        answered(&format!("both at once after write {round}"), move || {
            let start = Barrier::new(4);
            std::thread::scope(|s| {
                for reader in 0..4 {
                    let (db, start, want, stand, fell) = (&db, &start, &want, &stand, &fell);
                    s.spawn(move || {
                        start.wait();
                        match reader % 2 {
                            0 => same(&db.read("Stand", stand), &want.0, "Stand"),
                            _ => same(&db.read("Fell", fell), &want.1, "Fell"),
                        }
                    });
                }
            });
        });
    }
}

/// Queries of many shapes on several threads while cells are written: each
/// is answered, with the values of the state it reads.
#[test]
fn readers_beside_a_writer_get_the_values_of_the_state_they_read() {
    let _one = serial();
    const STATES: usize = 6;
    let mut want: Vec<Vec<Vec<f64>>> = Vec::new();
    for round in 0..STATES {
        let new = woods();
        planted(&new, round);
        want.push(queries().iter().map(|(cube, cells)| new.read(cube, cells)).collect());
    }
    let db = woods();
    planted(&db, 0);
    answered("readers beside a writer", move || {
        let done = AtomicBool::new(false);
        let (db, want, done) = (&db, &want, &done);
        std::thread::scope(|s| {
            s.spawn(move || {
                for round in 1..STATES * 4 {
                    std::thread::sleep(Duration::from_millis(60));
                    planted(db, round % STATES);
                }
                done.store(true, Ordering::Relaxed);
            });
            for reader in 0..5 {
                s.spawn(move || {
                    let mut rng = Rng(reader);
                    while !done.load(Ordering::Relaxed) {
                        let i = rng.below(queries().len());
                        let (cube, cells) = queries().swap_remove(i);
                        let model = db.db.model();
                        let cubes: Vec<_> = model.cubes().cloned().collect();
                        let _at = Snapshot::capture_consistent(&cubes).install();
                        let marker = db.place("Stand", &["c1", "s1", "g14", "p1", "w1", "planted"]);
                        let state = match model.read_cell(model.cube("Stand").unwrap(), &marker).unwrap() {
                            CellValue::Number(n) => (n - 300.0) as usize,
                            other => panic!("{other:?}"),
                        };
                        let places = db.places(cube, &cells);
                        let refs: Vec<&[ElementId]> = places.iter().map(|p| &p[..]).collect();
                        let got = numbers(model.read_many(model.cube(cube).unwrap(), &refs).unwrap());
                        same(&got, &want[state][i], &format!("query {i} of {cube} at state {state}"));
                    }
                });
            }
        });
    });
}

/// Of several readers of a slice after a write one brings it up to date and
/// the others wait for that and take it; one who is cancelled as it waits
/// stops at once, and the others go on.
#[test]
fn readers_wait_for_the_one_who_brings_totals_up_to_date_until_cancelled() {
    let _one = serial();
    let db = Arc::new(woods());
    let (_, wide) = queries().swap_remove(1);
    db.read("Stand", &wide);
    planted(&db, 0);
    let _pause = tuning::hold_time(&tuning::PAUSE_IN_UPDATE_US, 700_000);
    answered("one updates, two wait", move || {
        // (Of the same slice, other cells each: no two of them the same
        // request.)
        let parts = [wide.clone(), wide[..wide.len() - 3].to_vec(), wide[3..].to_vec()];
        let token = Token::new();
        std::thread::scope(|s| {
            let first = s.spawn(|| {
                stats::take();
                db.read("Stand", &parts[0]);
                stats::take()
            });
            std::thread::sleep(Duration::from_millis(250));
            let second = s.spawn(|| {
                stats::take();
                let got = db.read("Stand", &parts[1]);
                (got, stats::take())
            });
            let third = s.spawn(|| {
                let _token = saltydb_core::cancel::installed(Some(token.clone()));
                let got = db.try_read("Stand", &parts[2]);
                (got, std::time::Instant::now())
            });
            std::thread::sleep(Duration::from_millis(150));
            // (Without the cube's name: the waiting user may have no right to
            // it, where the rules of a cube they read lead there.)
            let waits = token.waiting().map(|(what, _)| what);
            assert_eq!(waits.as_deref(), Some("totals another query is bringing up to date"));
            let cancelled = std::time::Instant::now();
            token.cancel();
            let (got, stopped) = third.join().unwrap();
            assert!(matches!(got, Err(Error::Cancelled)), "{got:?}");
            assert!(stopped - cancelled < Duration::from_millis(200), "{:?}", stopped - cancelled);
            assert!(!first.is_finished(), "the update was over already: nobody waited");
            let first = first.join().unwrap();
            assert!(first.slices_updated > 0 && first.slices_waited == 0);
            let (got, second) = second.join().unwrap();
            assert!(second.slices_waited > 0, "it did not wait");
            assert_eq!((second.slices_updated, second.slices_computed), (0, 0), "work done twice");
            let new = woods();
            planted(&new, 0);
            same(&got, &new.read("Stand", &parts[1]), "who waited");
        });
    });
}

/// Rules that do lead back to themselves by way of the other cube's total
/// are error cells, before a write and after it.
#[test]
fn a_true_circle_is_told_as_one() {
    let _one = serial();
    let db = Arc::new(woods());
    db.rules(
        "Fell",
        "['felled'] = N: DB('Fell', !Case, !Season, 'g1', !Ware, 'wanted') * DB('Book', !Case, !Season, !Grove, 'left');",
    );
    let (_, cells) = queries().swap_remove(5);
    let deeper = queries().swap_remove(1).1;
    for round in 0..3 {
        planted(&db, round);
        for (cube, cells) in [("Fell", cells.clone()), ("Stand", deeper.clone())] {
            let db = db.clone();
            answered(&format!("a circle through {cube} after write {round}"), move || {
                let got = db.read(cube, &cells);
                let errors = got.iter().filter(|v| !v.is_finite()).count();
                // (Every total felled; of what stands all but the first
                // season's, which rests on nothing felled.)
                assert!(errors >= cells.len() / 2, "{cube}: {errors} of {}", cells.len());
            });
        }
    }
}

const PERIODS: usize = 5;
const UNITS: usize = 10;
const PLACES: usize = 8;
const CUBES: usize = 3;
const FIGURES: [&str; 3] = ["put in", "one", "two"];

/// A model of three cubes over the same dimensions whose rules need totals of
/// each other at random: of the period before any, of the same period only
/// those of a figure before theirs, so that none leads back to itself.
struct Chance {
    rules: Vec<String>,
    /// (Cube, case, period, unit, place) and value.
    cells: Vec<([usize; 5], f64)>,
}

impl Chance {
    fn new(rng: &mut Rng) -> Chance {
        let rank = |cube: usize, figure: usize| cube * 2 + figure;
        let rules = (0..CUBES).map(|cube| {
            let of = |figure: usize, rng: &mut Rng| {
                let before = "ATTRS('Period', !Period, 'Before')";
                let term = |rng: &mut Rng| {
                    let (other, fig) = (rng.below(CUBES), rng.below(2) + 1);
                    let earlier = rank(other, fig) < rank(cube, figure);
                    let period = if earlier && rng.below(2) == 0 { "!Period" } else { before };
                    let (unit, place) = *rng.one(&[
                        ("'Every Unit'", "'Every Place'"),
                        ("'Every Unit'", "'Every Place'"),
                        ("!Unit", "'Every Place'"),
                        ("!Unit", "!Place"),
                        ("'Every Unit'", "!Place"),
                    ]);
                    let factor = *rng.one(&["0.01", "0.02", "-0.01", "0.3"]);
                    let cell = format!("DB('Mill{other}', !Case, {period}, {unit}, {place}, '{}')", FIGURES[fig]);
                    match rng.below(4) {
                        0 => format!("IF({cell} > 500, {cell} * {factor}, ['put in'])"),
                        1 => format!("MAX({cell} * {factor}, -900)"),
                        _ => format!("{cell} * {factor}"),
                    }
                };
                let terms: Vec<String> = (0..rng.below(3) + 1).map(|_| term(rng)).collect();
                let own = *rng.one(&["['put in']", "['put in'] * 0.5", "IF(['put in'] > 40, ['put in'], 0)"]);
                format!("['{}'] = N: {own} + {};", FIGURES[figure], terms.join(" + "))
            };
            format!("{}\n{}", of(1, rng), of(2, rng))
        });
        let rules = rules.collect();
        let mut cells = Vec::new();
        for _ in 0..rng.below(300) + 40 {
            let at = [rng.below(CUBES), rng.below(5), rng.below(PERIODS), rng.below(UNITS), rng.below(PLACES)];
            cells.push((at, rng.below(100) as f64));
        }
        Chance { rules, cells }
    }

    fn write(db: &Db, cells: &[([usize; 5], f64)]) {
        for cube in 0..CUBES {
            let name = |of: &str, n: usize| format!("{of}{}", n + 1);
            let of = |([_, c, t, u, p], v): &([usize; 5], f64)| {
                (vec![name("c", *c), name("t", *t), name("u", *u), name("p", *p), FIGURES[0].to_string()], *v)
            };
            let cells: Vec<_> = cells.iter().filter(|(at, _)| at[0] == cube).map(of).collect();
            if !cells.is_empty() {
                db.write_all(&format!("Mill{cube}"), &cells);
            }
        }
    }

    fn made(&self) -> Db {
        let db = Db::open();
        let mut ops = Vec::new();
        dimension(&mut ops, "Case", "Every Case", &names("c", 5), 0);
        dimension(&mut ops, "Period", "Every Period", &names("t", PERIODS), 0);
        dimension(&mut ops, "Unit", "Every Unit", &names("u", UNITS), 5);
        dimension(&mut ops, "Place", "Every Place", &names("p", PLACES), 4);
        ops.push(Op::CreateDimension { name: "Figure".into() });
        ops.extend(FIGURES.iter().map(|e| element("Figure", e, ElementType::Numeric)));
        before(&mut ops, "Period", "t", PERIODS);
        let over = ["Case", "Period", "Unit", "Place", "Figure"];
        ops.extend((0..CUBES).map(|c| cube(&format!("Mill{c}"), &over)));
        db.run(ops);
        for (c, rules) in self.rules.iter().enumerate() {
            db.rules(&format!("Mill{c}"), rules);
        }
        Chance::write(&db, &self.cells);
        db
    }

    /// A few cells to write (and what they make of the model).
    fn change(&mut self, rng: &mut Rng) -> Vec<([usize; 5], f64)> {
        let mut change = Vec::new();
        for _ in 0..rng.below(3) + 1 {
            let at = [rng.below(CUBES), rng.below(5), rng.below(PERIODS), rng.below(UNITS), rng.below(PLACES)];
            change.push((at, rng.below(120) as f64));
        }
        self.cells.extend_from_slice(&change);
        change
    }

    fn query(rng: &mut Rng) -> (String, Vec<Vec<String>>) {
        let some = |of: Vec<String>, rng: &mut Rng| -> Vec<String> {
            let from = rng.below(of.len());
            let n = rng.below(of.len() - from) + 1;
            of[from..from + n].to_vec()
        };
        let case = if rng.below(3) == 0 { some(names("c", 5), rng) } else { vec!["c1".to_string()] };
        let period = match rng.below(4) {
            0 => vec!["Every Period".to_string()],
            _ => some(names("t", PERIODS), rng),
        };
        let unit = match rng.below(4) {
            0 => vec!["Every Unit 0".to_string(), "Every Unit 1".to_string()],
            1 => some(names("u", UNITS), rng),
            _ => vec!["Every Unit".to_string()],
        };
        let place = match rng.below(5) {
            0 => vec!["Every Place 0".to_string(), "Every Place 1".to_string()],
            1 => some(names("p", PLACES), rng),
            _ => vec!["Every Place".to_string()],
        };
        let figure = some(vec!["one".to_string(), "two".to_string()], rng);
        (format!("Mill{}", rng.below(CUBES)), cross(&[case, period, unit, place, figure]))
    }
}

/// Models whose rules need totals of each other at random, written and asked
/// in turn: every answer is the one of a database just made.
#[test]
fn models_that_need_totals_of_each_other_are_worked_out_as_afresh() {
    let _one = serial();
    let models = std::env::var("CHANCE_MODELS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(if cfg!(debug_assertions) { 8 } else { 40 });
    let from = std::env::var("CHANCE_FROM").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    let mut updated = 0;
    for seed in from..from + models {
        updated += answered(&format!("model {seed}"), move || {
            let mut rng = Rng(seed);
            let mut chance = Chance::new(&mut rng);
            let db = chance.made();
            let mut updated = 0;
            for step in 0..6 {
                let new = chance.made();
                let mut queries: Vec<_> = (0..4).map(|_| Chance::query(&mut rng)).collect();
                // (One again that was asked before the write: its totals are
                // kept.)
                queries.push(queries[0].clone());
                for (n, (cube, cells)) in queries.iter().enumerate() {
                    stats::take();
                    let got = db.read(cube, cells);
                    let did = stats::take();
                    updated += did.slices_updated + did.values_updated;
                    let rules = chance.rules.join("\n");
                    same(
                        &got,
                        &new.read(cube, cells),
                        &format!("model {seed}, step {step}, query {n} of {cube}:\n{rules}\n"),
                    );
                }
                let change = chance.change(&mut rng);
                Chance::write(&db, &change);
                // (Asked once more right after it.)
                let (cube, cells) = &queries[rng.below(queries.len())];
                let got = db.read(cube, cells);
                let want = chance.made().read(cube, cells);
                same(&got, &want, &format!("model {seed}, after step {step}, {cube}"));
            }
            updated
        });
    }
    assert!(updated > models, "few kept totals were brought up to date: {updated}");
}

/// The same with several readers at once after each write.
#[test]
fn models_that_need_totals_of_each_other_are_read_by_many_at_once() {
    let _one = serial();
    let models = std::env::var("CHANCE_MODELS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(if cfg!(debug_assertions) { 4 } else { 20 });
    for seed in 1_000..1_000 + models {
        answered(&format!("model {seed}"), move || {
            let mut rng = Rng(seed);
            let mut chance = Chance::new(&mut rng);
            let db = chance.made();
            let queries: Vec<_> = (0..5).map(|_| Chance::query(&mut rng)).collect();
            for step in 0..5 {
                let new = chance.made();
                let want: Vec<_> = queries.iter().map(|(cube, cells)| new.read(cube, cells)).collect();
                std::thread::scope(|s| {
                    for reader in 0..5 {
                        let (db, queries, want) = (&db, &queries, &want);
                        s.spawn(move || {
                            for n in 0..queries.len() {
                                let at = (n + reader) % queries.len();
                                let (cube, cells) = &queries[at];
                                same(
                                    &db.read(cube, cells),
                                    &want[at],
                                    &format!("model {seed}, step {step}, query {at}"),
                                );
                            }
                        });
                    }
                });
                let change = chance.change(&mut rng);
                Chance::write(&db, &change);
            }
        });
    }
}

/// Totals asked for together of a cube whose rules read another that reads
/// totals of it, those of the period before: a cell written to the cube
/// itself changes them by way of the other, though nothing was written there.
#[test]
fn a_change_that_comes_back_by_another_cube_reaches_the_totals() {
    let _one = serial();
    let made = |v: f64| {
        let chance =
            Chance { rules: Vec::new(), cells: (0..80).map(|i| ([i % 2, 0, i % 3, i % 10, i % 8], 5.0)).collect() };
        let db = chance.made();
        db.rules(
            "Mill0",
            "['one'] = N: MAX(DB('Mill1', !Case, !Period, !Unit, 'Every Place', 'one'), 0) + ['put in'];",
        );
        db.rules(
            "Mill1",
            "['one'] = N: MAX(DB('Mill0', !Case, ATTRS('Period', !Period, 'Before'), 'Every Unit', !Place, 'one'), 0);",
        );
        db.write("Mill0", &["c1", "t1", "u2", "p3", "put in"], v);
        db
    };
    let cells = cross(&[
        vec!["c1".into()],
        names("t", PERIODS),
        vec!["Every Unit".into()],
        vec!["Every Place".into()],
        vec!["one".into()],
    ]);
    let db = made(1.0);
    db.read("Mill0", &cells);
    for v in [50.0, 2.0, 700.0] {
        db.write("Mill0", &["c1", "t1", "u2", "p3", "put in"], v);
        same(&db.read("Mill0", &cells), &made(v).read("Mill0", &cells), "after a write");
    }
}

/// Leaves worked out for the last write are kept, and are what the next one
/// compares with: none is worked out as it was.
#[test]
fn leaves_kept_from_before_a_write_are_not_worked_out_as_they_were() {
    let _one = serial();
    let _every = tuning::hold_time(&tuning::KEPT_LEAF_NANOS, 0);
    let chance = Chance { rules: Vec::new(), cells: (0..80).map(|i| ([1, 0, i % 5, i % 10, i % 8], 5.0)).collect() };
    let db = chance.made();
    // (It names its own cube: the slice keeps no leaves of its own then.)
    db.rules(
        "Mill0",
        "['one'] = N: MAX(DB('Mill1', !Case, !Period, 'Every Unit', !Place, 'put in'), 0)
           + DB('Mill0', !Case, !Period, !Unit, 'p1', 'put in');",
    );
    let cells = cross(&[
        vec!["c1".into()],
        names("t", PERIODS),
        vec!["Every Unit".into()],
        vec!["Every Place".into()],
        vec!["one".into()],
    ]);
    db.read("Mill0", &cells);
    for round in 0..3 {
        db.write("Mill1", &["c1", "t2", "u3", "p4", "put in"], 30.0 + f64::from(round));
        stats::take();
        db.read("Mill0", &cells);
        let did = stats::take();
        assert!(did.slices_updated > 0, "round {round}: nothing brought up to date");
        // (Those one write changed are all that was kept for the next.)
        assert_eq!(did.leaves_as_they_were, 0, "round {round}");
    }
}

/// Work done by a query, in units that weigh a set of cells listed as some
/// hundred cells worked out.
fn work(s: &stats::Stats) -> u64 {
    s.reads + s.kernel_walked + s.consolidated_cells + 64 * s.nonzero_sets
}

/// Asked again after a write, totals over a chain of rules cost little more
/// than worked out afresh however the write reaches them: what may be done
/// in vain is bounded. (These models' queries took up to a hundred times as
/// long, one of them more than a minute.)
#[test]
fn totals_after_a_write_take_no_more_than_twice_what_they_take_afresh() {
    let _one = serial();
    for seed in [2, 5, 21] {
        let (after, afresh) = answered(&format!("model {seed}"), move || {
            let mut rng = Rng(seed);
            let mut chance = Chance::new(&mut rng);
            let db = chance.made();
            let queries: Vec<_> = (0..4).map(|_| Chance::query(&mut rng)).collect();
            queries.iter().for_each(|(cube, cells)| drop(db.read(cube, cells)));
            let (mut after, mut afresh) = (0, 0);
            for _ in 0..5 {
                let change = chance.change(&mut rng);
                Chance::write(&db, &change);
                let new = chance.made();
                for (cube, cells) in &queries {
                    for (db, sum) in [(&db, &mut after), (&new, &mut afresh)] {
                        stats::take();
                        db.read(cube, cells);
                        *sum += work(&stats::take());
                    }
                }
            }
            (after, afresh)
        });
        println!("model {seed}: {after} units after writes, {afresh} afresh");
        assert!(after <= 2 * afresh, "model {seed}: {after} units after writes, {afresh} afresh");
    }
}

/// A total of a figure that rests on another by way of more figures than a
/// change is followed through changes with it all the same.
#[test]
fn a_change_far_down_a_chain_of_figures_reaches_the_totals() {
    let _one = serial();
    for links in [24, 400] {
        chain_of(links);
    }
}

fn chain_of(links: usize) {
    let db = Db::open();
    let mut ops = Vec::new();
    dimension(&mut ops, "Lot", "Every Lot", &names("l", 40), 8);
    dimension(&mut ops, "Bay", "Every Bay", &names("b", 10), 0);
    ops.push(Op::CreateDimension { name: "Link".into() });
    ops.extend(names("k", links).iter().map(|e| element("Link", e, ElementType::Numeric)));
    ops.push(cube("Chain", &["Lot", "Bay", "Link"]));
    ops.push(cube("Beside", &["Lot", "Bay", "Link"]));
    db.run(ops);
    // (Not a product with a number alone, which is summed in closed form.)
    let rules: Vec<String> = (2..=links).map(|k| format!("['k{k}'] = N: MAX(['k{}'], 1) + 1;", k - 1)).collect();
    db.rules("Chain", &rules.join("\n"));
    db.rules("Beside", &format!("['k1'] = N: MAX(DB('Chain', !Lot, !Bay, 'k{links}'), 0);"));
    let last = format!("k{links}");
    let totals = |k: &str| {
        cross(&[(0..5).map(|n| format!("Every Lot {n}")).collect(), vec!["Every Bay".into()], vec![k.into()]])
    };
    let one = |k: &str| cross(&[vec!["Every Lot".into()], vec!["Every Bay".into()], vec![k.into()]]);
    for round in 1..6 {
        let v = f64::from(round * 100);
        db.write("Chain", &["l3", "b2", "k1"], v);
        // Every place holds 1 + the links after the first; the one written v.
        let rest = links as f64;
        let of = |places: f64| places * rest + v - 1.0;
        same(&db.read("Chain", &one(&last)), &[of(400.0)], "the total");
        same(&db.read("Beside", &one("k1")), &[of(400.0)], "the total beside");
        assert_eq!(db.read("Chain", &totals(&last))[0], of(80.0), "a part");
        assert_eq!(db.read("Beside", &totals("k1"))[0], of(80.0), "a part beside");
    }
}

/// Asked for a few cells of a wide kept slice after a write, a query does not
/// pay for all of it: bringing that up to date may take what the part asked
/// for is of it. The slice is still brought up to date for who asks for it.
#[test]
fn a_few_cells_of_a_wide_slice_cost_no_more_than_their_part() {
    let _one = serial();
    const LOTS: usize = 3000;
    const YEARS: usize = 20;
    let made = |v: f64| {
        let db = Db::open();
        let mut ops = Vec::new();
        dimension(&mut ops, "Lot", "Every Lot", &names("l", LOTS), 100);
        dimension(&mut ops, "Year", "Every Year", &names("y", YEARS), 0);
        before(&mut ops, "Year", "y", YEARS);
        ops.push(Op::CreateDimension { name: "Entry".into() });
        ops.extend(["in", "held"].map(|e| element("Entry", e, ElementType::Numeric)));
        ops.push(cube("Yard", &["Lot", "Year", "Entry"]));
        db.run(ops);
        // (Not a sum over the years before, which is given in closed form.)
        db.rules(
            "Yard",
            "['held'] = N: ['in'] + MAX(DB('Yard', !Lot, ATTRS('Year', !Year, 'Before'), 'held'), 0) * 0.99;",
        );
        put_in(&db, LOTS, 1.0);
        put_in(&db, LOTS / 3, v);
        db
    };
    fn put_in(db: &Db, lots: usize, v: f64) {
        let cells = (1..=lots).map(|l| (vec![format!("l{l}"), "y1".into(), "in".into()], v + l as f64));
        db.write_all("Yard", &cells.collect::<Vec<_>>());
    }
    let groups = |n: usize| (0..n).map(|g| format!("Every Lot {g}")).collect::<Vec<_>>();
    let wide = cross(&[groups(LOTS / 100), names("y", YEARS), vec!["held".into()]]);
    let few = cross(&[groups(1), names("y", 2), vec!["held".into()]]);
    let db = made(1.0);
    stats::take();
    db.read("Yard", &wide);
    let took = |s: &stats::Stats| work(s) + s.rule_leaves_computed;
    let whole = took(&stats::take());
    // (A third of the leaves change: less than bringing all of it up to date
    // may take, and more than that for a few cells.)
    put_in(&db, LOTS / 3, 2.0);
    stats::take();
    let got = db.read("Yard", &few);
    let did = stats::take();
    let new = made(2.0);
    stats::take();
    same(&got, &new.read("Yard", &few), "a few");
    let afresh = took(&stats::take());
    println!("all of it {whole} units, a few {} after a write, {afresh} afresh", took(&did));
    assert_eq!((did.slices_contained, did.leaves_as_they_were), (0, 0), "all of the slice brought up to date");
    assert!(took(&did) <= 2 * afresh, "{} units, {afresh} afresh, all {whole}", took(&did));
    stats::take();
    let got = db.read("Yard", &wide);
    assert_eq!(stats::take().slices_updated, 1, "the slice is not tried any more");
    same(&got, &new.read("Yard", &wide), "all of it");
}
