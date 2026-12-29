//! The rights of a user's groups on elements and cells are what the stored
//! rights say, one by one, however many are asked about, whoever asked
//! before and whatever was kept for them: held against a list of the
//! rights the test keeps itself, over random rights, groups and changes.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use saltydb_core::config::SyncMode;
use saltydb_core::security::{work, Level, Principal};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Model, Op};

/// (Passes are counted for the process: one test at a time.)
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

const ITEMS: usize = 640;
const KINDS: usize = 3;
const ELEMENTS: &str = "}ElementSecurity_Item";
/// The security cube of each data cube, and the dimensions it is over: all
/// of the data cube's in another order, the first, and the second.
const CUBES: [(&str, &[&str]); 3] = [("Stock", &["Kind", "Item"]), ("Shelf", &["Item"]), ("Bin", &["Kind"])];

fn open(dir: &std::path::Path) -> Arc<Database> {
    let mut c = DatabaseConfig::in_dir("Store", dir);
    c.storage.sync_mode = SyncMode::Never;
    Database::open(c).unwrap()
}

fn security_of(cube: &str) -> Op {
    let (name, over) = match CUBES.iter().find(|c| c.0 == cube) {
        Some((c, over)) => (format!("}}CellSecurity_{c}"), over.to_vec()),
        None => (cube.to_string(), vec!["Item"]),
    };
    let dimensions = over.into_iter().chain(["}Groups"]).map(String::from).collect();
    Op::CreateCube { name, dimensions }
}

fn made(dir: &std::path::Path, groups: usize) -> Arc<Database> {
    let db = open(dir);
    let mut ops = vec![Op::CreateDimension { name: "Item".into() }, Op::CreateDimension { name: "Kind".into() }];
    for (d, prefix, n) in [("Item", "i", ITEMS), ("Kind", "k", KINDS)] {
        ops.extend((0..n).map(|e| Op::AddElement {
            dimension: d.into(),
            hierarchy: String::new(),
            name: format!("{prefix}{e}"),
            element_type: ElementType::Numeric,
        }));
    }
    ops.extend((0..groups).map(|g| Op::CreateGroup { name: format!("g{g}") }));
    for (cube, _) in CUBES {
        ops.push(Op::CreateCube { name: cube.into(), dimensions: vec!["Item".into(), "Kind".into()] });
    }
    db.execute(ops).unwrap();
    db.execute(CUBES.iter().map(|c| security_of(c.0)).chain([security_of(ELEMENTS)]).collect()).unwrap();
    db
}

/// Rights by the test's own list: per security cube, the text at a place
/// for a group.
type Rights = BTreeMap<(String, Vec<String>, String), String>;

fn write(db: &Database, rights: &mut Rights, new: Vec<((String, Vec<String>, String), String)>) {
    let model = db.model();
    let mut by_cube: BTreeMap<String, Vec<CellWrite>> = BTreeMap::new();
    for ((cube, place, group), text) in new {
        let of = model.cube(&cube).unwrap();
        let at: Vec<_> = place.iter().chain([&group]).map(|n| n.as_str().into()).collect();
        let value = CellValue::String(text.clone());
        by_cube.entry(cube.clone()).or_default().push(CellWrite { coords: model.resolve(of, &at).unwrap(), value });
        rights.insert((cube, place, group), text);
    }
    for (cube, cells) in by_cube {
        db.execute(vec![Op::WriteCells { cube, cells }]).unwrap();
    }
}

/// What some groups have at a place, by the list.
fn listed(rights: &Rights, cube: &str, place: &[String], groups: &[String]) -> Option<Level> {
    let text = |g: &String| rights.get(&(cube.to_string(), place.to_vec(), g.clone()));
    groups.iter().filter_map(text).filter(|t| !t.trim().is_empty()).map(|t| Level::parse(t)).max()
}

fn someone(groups: &[String]) -> Principal {
    Principal::new("someone".into(), groups.to_vec(), false)
}

/// Asks as a request does, about a few places or all, and holds the answers
/// against the list.
#[track_caller]
fn agrees(model: &Model, rights: &Rights, groups: &[String], few: Option<usize>, what: &str) {
    let items = match few {
        Some(from) => (0..9).map(|n| (from + n * 71) % ITEMS).collect::<Vec<_>>(),
        None => (0..ITEMS).collect(),
    };
    let id = |d: &str, n: String| model.dimension(d).unwrap().lookup_default(&n).unwrap();
    let p = someone(groups);
    for &i in &items {
        let want = listed(rights, ELEMENTS, &[format!("i{i}")], groups).unwrap_or(Level::None);
        let e = id("Item", format!("i{i}"));
        assert_eq!(p.element_allows(model, "Item", e, Level::Read), want.can_read(), "{what}: i{i} {groups:?}");
        assert_eq!(p.element_level(model, "Item", e), want, "{what}: i{i} {groups:?}");
        assert_eq!(p.element_allows(model, "Item", e, Level::Write), want.can_write(), "{what}: i{i} {groups:?}");
    }
    for (cube, over) in CUBES {
        let sec = format!("}}CellSecurity_{cube}");
        let of = model.cube(cube).unwrap();
        let place = |i: usize, k: usize| -> Vec<String> {
            over.iter().map(|d| if *d == "Item" { format!("i{i}") } else { format!("k{k}") }).collect()
        };
        for ahead in [false, true] {
            let p = someone(groups);
            let s = p.cell_security(model, of).unwrap();
            let lowest = || {
                let places = (0..ITEMS).flat_map(|i| (0..KINDS).map(move |k| place(i, k)));
                places.filter_map(|p| listed(rights, &sec, &p, groups)).min()
            };
            if ahead && few.is_none() {
                for need in [Level::Read, Level::Write, Level::Admin] {
                    assert_eq!(s.restricts(need), lowest().is_some_and(|l| l < need), "{what}: {cube} {groups:?}");
                }
            }
            for &i in &items {
                for k in 0..KINDS {
                    let want = listed(rights, &sec, &place(i, k), groups);
                    let at = [id("Item", format!("i{i}")), id("Kind", format!("k{k}"))];
                    let open = want.is_none_or(|l| l >= Level::Read);
                    assert_eq!(s.allows(&at, Level::Read), open, "{what}: {cube} i{i} k{k} {groups:?}");
                    assert_eq!(s.level(&at), want, "{what}: {cube} i{i} k{k} {groups:?}");
                }
            }
        }
    }
}

/// A small generator of the test's own: the same steps every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }
}

const TEXTS: [&str; 10] = ["NONE", "READ", "WRITE", "RESERVE", "LOCK", "ADMIN", "none", " read ", "whatever", " "];

/// Rights of many groups at once: a few groups have many, most have few.
fn many(dice: &mut Dice, groups: usize) -> Vec<((String, Vec<String>, String), String)> {
    let mut all = Vec::new();
    for g in 0..groups {
        let n = if g % 3 == 0 { 900 + dice.below(300) } else { dice.below(20) };
        for _ in 0..n {
            all.push(one(dice, g));
        }
    }
    all
}

fn one(dice: &mut Dice, group: usize) -> ((String, Vec<String>, String), String) {
    let (i, k) = (format!("i{}", dice.below(ITEMS)), format!("k{}", dice.below(KINDS)));
    let (cube, place) = match dice.below(8) {
        0..=3 => (ELEMENTS.to_string(), vec![i]),
        4..=6 => ("}CellSecurity_Stock".to_string(), vec![k, i]),
        _ if dice.below(3) > 0 => ("}CellSecurity_Shelf".to_string(), vec![i]),
        _ => ("}CellSecurity_Bin".to_string(), vec![k]),
    };
    ((cube, place, format!("g{group}")), TEXTS[dice.below(TEXTS.len())].to_string())
}

#[test]
fn rights_are_those_of_the_list_whatever_was_asked_and_changed_before() {
    let _turn = turn();
    const GROUPS: usize = 21;
    for seed in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        let db = made(dir.path(), GROUPS);
        let mut dice = Dice(seed + 100);
        let mut rights = Rights::new();
        let new = many(&mut dice, GROUPS);
        write(&db, &mut rights, new);
        // Sets of groups that come again, in another order too.
        let mut sets: Vec<Vec<String>> = Vec::new();
        for _ in 0..7 {
            let n = [1, 2, 3, 12, GROUPS][dice.below(5)];
            let mut set: Vec<String> = (0..n).map(|_| format!("g{}", dice.below(GROUPS))).collect();
            set.sort();
            set.dedup();
            sets.push(set);
        }
        sets.push(Vec::new());
        for step in 0..14 {
            let kind = dice.below(9);
            let what = format!("seed {seed}, step {step}, kind {kind}");
            match kind {
                0..=3 => {
                    let new = (0..1 + dice.below(3)).map(|_| dice.below(GROUPS)).collect::<Vec<_>>();
                    let new = new.into_iter().map(|g| one(&mut dice, g)).collect();
                    write(&db, &mut rights, new);
                }
                // Rights taken away.
                4 => {
                    let keys: Vec<_> = rights.keys().filter(|_| dice.below(9) == 0).cloned().collect();
                    write(&db, &mut rights, keys.into_iter().map(|k| (k, String::new())).collect());
                }
                // A group deleted, and made again under its name.
                5 => {
                    let g = format!("g{}", dice.below(GROUPS));
                    db.execute(vec![Op::DeleteGroup { name: g.clone() }]).unwrap();
                    db.execute(vec![Op::CreateGroup { name: g.clone() }]).unwrap();
                    rights.retain(|k, _| k.2 != g);
                }
                // A cube deleted and made again, and written.
                6 => {
                    let cube = ["Stock", "Shelf", "Bin", ELEMENTS][dice.below(4)];
                    let made = security_of(cube);
                    let Op::CreateCube { name, .. } = &made else { unreachable!() };
                    db.execute(vec![Op::DeleteCube { name: name.clone() }]).unwrap();
                    rights.retain(|k, _| k.0 != *name);
                    db.execute(vec![made]).unwrap();
                    let new = many(&mut dice, GROUPS);
                    write(&db, &mut rights, new);
                }
                7 => db.model().cubes().for_each(|c| c.drop_kept()),
                _ => {}
            }
            for _ in 0..3 {
                let mut set = sets[dice.below(sets.len())].clone();
                if dice.below(2) == 0 {
                    set.reverse();
                }
                let few = (dice.below(3) == 0).then(|| dice.below(ITEMS));
                agrees(&db.model(), &rights, &set, few, &what);
            }
            // A transaction's rights are its own.
            if step % 4 == 0 {
                let mut own = rights.clone();
                let ((cube, place, group), _) = one(&mut dice, 3);
                let mut tx = db.begin();
                let model = tx.model();
                let at: Vec<_> = place.iter().chain([&group]).map(|n| n.as_str().into()).collect();
                let coords = model.resolve(model.cube(&cube).unwrap(), &at).unwrap();
                let cells = vec![CellWrite { coords, value: CellValue::String("LOCK".into()) }];
                tx.execute(vec![Op::WriteCells { cube: cube.clone(), cells }]).unwrap();
                own.insert((cube, place, group), "LOCK".into());
                for _ in 0..2 {
                    agrees(&tx.model(), &own, &["g3".into(), "g4".into()], None, &format!("{what}, in a transaction"));
                }
                drop(tx);
                agrees(&db.model(), &rights, &["g3".into(), "g4".into()], None, &format!("{what}, given up"));
            }
        }
    }
}

/// Rights read at an earlier moment are those of then, though what is kept
/// is of now, and are kept for nobody.
#[test]
fn a_reader_of_an_earlier_moment_has_the_rights_of_then() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), 5);
    let mut rights = Rights::new();
    let new = many(&mut Dice(9), 5);
    write(&db, &mut rights, new);
    let model = db.model();
    let cubes: Vec<_> = model.cubes().filter(|c| c.name().contains("Security_")).cloned().collect();
    let sets = [vec!["g0".to_string()], vec!["g1".into(), "g3".into()], vec!["g2".into(), "g4".into()]];
    let all = |rights: &Rights, what: &str| sets.iter().for_each(|s| agrees(&model, rights, s, None, what));
    std::thread::scope(|s| {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (told, heard) = std::sync::mpsc::channel::<()>();
        let (then, all, cubes) = (rights.clone(), &all, &cubes);
        s.spawn(move || {
            let _then = saltydb_core::cube::Snapshot::take(cubes);
            told.send(()).unwrap();
            wait.recv().unwrap();
            for _ in 0..2 {
                all(&then, "then");
                told.send(()).unwrap();
                wait.recv().unwrap();
            }
        });
        heard.recv().unwrap();
        let mut now = rights.clone();
        let taken = now.keys().cloned().map(|k| (k, "READ".to_string())).collect();
        write(&db, &mut now, taken);
        for _ in 0..2 {
            go.send(()).unwrap();
            heard.recv().unwrap();
            all(&now, "now");
        }
        go.send(()).unwrap();
    });
}

/// Rules give one group's rights; the others' stored ones are kept as they
/// are where no rule is, before, beside and after the rules.
#[test]
fn rights_beside_those_a_rule_gives() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), 6);
    let mut rights = Rights::new();
    let new = many(&mut Dice(4), 6);
    write(&db, &mut rights, new);
    let sets = [vec!["g0".to_string(), "g1".into()], vec!["g1".into(), "g3".into()], vec!["g1".into()], vec![]];
    let rule = |text: Option<&str>| {
        db.execute(vec![Op::SetRules { cube: ELEMENTS.into(), rules: text.map(String::from) }]).unwrap();
    };
    let all = |rights: &Rights, what: &str| {
        for _ in 0..2 {
            sets.iter().for_each(|s| agrees(&db.model(), rights, s, None, what));
        }
    };
    all(&rights, "stored");
    rule(Some("['g1'] = S: 'WRITE';"));
    let mut ruled = rights.clone();
    for i in 0..ITEMS {
        ruled.insert((ELEMENTS.into(), vec![format!("i{i}")], "g1".into()), "WRITE".into());
    }
    all(&ruled, "ruled");
    let new = vec![((ELEMENTS.to_string(), vec!["i7".to_string()], "g3".to_string()), "ADMIN".to_string())];
    write(&db, &mut rights, new.clone());
    ruled.extend(new);
    all(&ruled, "a right written beside the rule");
    rule(None);
    all(&rights, "without the rule");
}

/// Writers each change a right of their own group and ask at once, among
/// others who ask about all of them: each is told what was written.
#[test]
fn a_right_taken_away_is_gone_with_the_write() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), 40);
    let mut rights = Rights::new();
    let new = many(&mut Dice(5), 40);
    write(&db, &mut rights, new);
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        let writers: Vec<_> = (0..3)
            .map(|w| {
                let (db, mut own) = (&db, rights.clone());
                s.spawn(move || {
                    let group = format!("g{w}");
                    for n in 0..60 {
                        let i = format!("i{}", n % 5);
                        let text = ["READ", "NONE", "", "WRITE"][n % 4].to_string();
                        let new = [(ELEMENTS, vec![i.clone()]), ("}CellSecurity_Stock", vec!["k0".into(), i])];
                        let new = new.map(|(c, place)| ((c.to_string(), place, group.clone()), text.clone()));
                        write(db, &mut own, new.to_vec());
                        // (Few and many: one by one, by a pass, and kept.)
                        let model = db.model();
                        for few in [Some(n % 5), None, Some(n % 5)] {
                            agrees(&model, &own, std::slice::from_ref(&group), few, &format!("write {n}"));
                        }
                    }
                })
            })
            .collect();
        for r in 0..2 {
            let (db, rights, done) = (&db, &rights, &done);
            s.spawn(move || {
                let mut g = r;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    g = 3 + (g + 1) % 37;
                    agrees(&db.model(), rights, &[format!("g{g}"), "g36".into()], None, "beside the writers");
                }
            });
        }
        let ended: Vec<bool> = writers.into_iter().map(|w| w.join().is_ok()).collect();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(ended, [true; 3]);
    });
}

/// `groups` groups with a right each at some places of `Stock`, those `at`
/// says, by item and kind.
fn stocked(db: &Database, groups: std::ops::Range<usize>, at: impl Fn(usize) -> Vec<(usize, usize, &'static str)>) {
    let new = groups.flat_map(|g| {
        at(g).into_iter().map(move |(i, k, text)| {
            let place = vec![format!("k{k}"), format!("i{i}")];
            (("}CellSecurity_Stock".to_string(), place, format!("g{g}")), text.to_string())
        })
    });
    write(db, &mut Rights::new(), new.collect());
}

/// The rights of `groups` on the cells of `Stock`, as a request asks: does
/// it hide anything, and may the first `cells` be read.
fn asks(db: &Database, groups: &[String], cells: usize) -> (bool, usize) {
    let model = db.model();
    let p = someone(groups);
    let s = p.cell_security(&model, model.cube("Stock").unwrap()).unwrap();
    let ids = |d: &str| -> Vec<u32> { model.dimension(d).unwrap().default_hierarchy().unwrap().members().collect() };
    let hides = s.restricts(Level::Read);
    let (items, kinds) = (ids("Item"), ids("Kind"));
    let places = items.iter().flat_map(|i| kinds.iter().map(move |k| [*i, *k]));
    (hides, places.take(cells).filter(|at| s.allows(at, Level::Read)).count())
}

fn done(f: impl FnOnce()) -> work::Work {
    let before = work::taken();
    f();
    work::taken().since(before)
}

/// Of a cube with many rights, a query of one cell reads that cell's: it
/// goes through nothing, also where enough was gone through for the rights
/// to be put in order by the next who asks about many.
#[test]
fn one_cell_among_many_rights_is_read_by_itself() {
    let _turn = turn();
    const GROUPS: usize = 40;
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), GROUPS);
    let everywhere = || (0..ITEMS).flat_map(|i| (0..KINDS).map(move |k| (i, k, "NONE"))).collect::<Vec<_>>();
    stocked(&db, 0..GROUPS, |_| everywhere());
    assert!(db.model().cube("}CellSecurity_Stock").unwrap().stored_cells().1 > 1 << 16);
    // One who asks about all of them, for eight groups each.
    let eight: Vec<String> = (0..8).map(|g| format!("g{g}")).collect();
    assert_eq!(done(|| assert_eq!(asks(&db, &eight, ITEMS * KINDS), (true, 0))).passes, 1);
    let one = done(|| {
        for g in 8..20 {
            assert_eq!(asks(&db, &[format!("g{g}")], 1), (true, 0));
        }
    });
    assert_eq!((one.passes, one.gathered, one.cells), (0, 0, 12), "{one:?}");
    // One who goes on asking has them put in order, for the others too.
    assert_eq!(done(|| assert_eq!(asks(&db, &["g20".into()], 200), (true, 0))).passes, 1);
    let kept = done(|| assert_eq!(asks(&db, &["g20".into()], 200), (true, 0)));
    assert_eq!((kept.passes, kept.cells, kept.gathered), (0, 0, 0), "{kept:?}");
    // In order by group, one cell is still read by itself: the table of a
    // group's many rights is made for who asks about many.
    let one = done(|| {
        for g in 21..30 {
            assert_eq!(asks(&db, &[format!("g{g}")], 1), (true, 0));
        }
    });
    assert_eq!((one.passes, one.gathered, one.cells), (0, 0, 9), "{one:?}");
    let many = done(|| assert_eq!(asks(&db, &["g21".into()], 200), (true, 0)));
    assert_eq!((many.passes, many.gathered), (0, (ITEMS * KINDS) as u64), "{many:?}");
    assert_eq!(done(|| assert_eq!(asks(&db, &["g21".into()], 1), (true, 0))).cells, 0);
}

/// Users of one large group who ask at the same moment: its table is made
/// once, the others take it.
#[test]
fn a_large_groups_table_is_made_once_for_all_who_ask_together() {
    let _turn = turn();
    const GROUPS: usize = 40;
    const TOGETHER: usize = 8;
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), GROUPS);
    stocked(&db, 0..GROUPS, |_| (0..ITEMS).flat_map(|i| (0..KINDS).map(move |k| (i, k, "NONE"))).collect());
    // (One pass for eight groups; then all of them in order.)
    let eight: Vec<String> = (0..8).map(|g| format!("g{g}")).collect();
    asks(&db, &eight, ITEMS * KINDS);
    asks(&db, &["g8".into()], ITEMS * KINDS);
    let start = std::sync::Barrier::new(TOGETHER);
    let made = done(|| {
        std::thread::scope(|s| {
            for _ in 0..TOGETHER {
                s.spawn(|| {
                    for g in 9..GROUPS {
                        start.wait();
                        assert_eq!(asks(&db, &[format!("g{g}")], ITEMS * KINDS), (true, 0));
                    }
                });
            }
        });
    });
    assert_eq!((made.passes, made.gathered), (0, ((GROUPS - 9) * ITEMS * KINDS) as u64), "{made:?}");
}

/// Users in one group of many rights and a small one of their own: whether
/// anything is hidden from them is told without going over what the large
/// one has, for each of them.
#[test]
fn what_everybody_has_is_not_gone_over_for_each_user() {
    let _turn = turn();
    const USERS: usize = 50;
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), USERS + 1);
    // (Closed to everybody at three places, which half the users' own
    // groups open.)
    let all = |i: usize, k: usize| if k == 0 && i % 200 == 5 && i < 600 { "NONE" } else { "READ" };
    stocked(&db, 0..USERS, |u| {
        let own = if u % 2 == 0 { 3 } else { 2 };
        (0..own).map(|n| (n * 200 + 5, 0, "WRITE")).chain([(9, 1, "READ")]).collect()
    });
    stocked(&db, USERS..USERS + 1, |_| (0..ITEMS).flat_map(|i| (0..KINDS).map(move |k| (i, k, all(i, k)))).collect());
    let everybody = || {
        for u in 0..USERS {
            let (hides, open) = asks(&db, &[format!("g{u}"), format!("g{USERS}")], ITEMS * KINDS);
            assert_eq!((hides, open), (u % 2 == 1, ITEMS * KINDS - u % 2), "u{u}");
        }
    };
    everybody();
    let again = done(everybody);
    // (Each user's own three or four, twice: put together, and compared.)
    assert_eq!((again.passes, again.gathered), (0, 2 * 7 * USERS as u64 / 2), "{again:?}");
}

/// Users in ten sets of many groups each ask in turn: what a set has is put
/// together for the first of them, of large groups as of small ones, and of
/// two large ones what they hide together is told once. So it is of thirty
/// sets whose groups have their rights at places of their own, each set
/// with three quarters of all.
#[test]
fn what_takes_long_to_put_together_is_kept_for_the_set() {
    let _turn = turn();
    // The rights of each group, the groups, those of each set, and the sets.
    for (rights, groups, of, sets) in
        [(300, 40, 30, 10), (150, 40, 30, 10), (1500, 11, 2, 10), (ITEMS * KINDS / 40, 40, 30, 30)]
    {
        let dir = tempfile::tempdir().unwrap();
        let db = made(dir.path(), groups);
        stocked(&db, 0..groups, |g| {
            let apart = sets > 10;
            let place = |n: usize| if apart { g * rights + n } else { (n * 7 + g * 31) % (ITEMS * KINDS) };
            (0..rights).map(|n| (place(n) / KINDS, place(n) % KINDS, "NONE")).collect()
        });
        let in_turn = || {
            for s in 0..sets {
                let set: Vec<String> = (0..of).map(|n| format!("g{}", (s + n) % groups)).collect();
                assert!(asks(&db, &set, ITEMS * KINDS).0);
            }
        };
        in_turn();
        in_turn();
        let again = done(in_turn);
        assert_eq!((again.passes, again.gathered), (0, 0), "{of} groups of {rights} rights: {again:?}");
    }
}

/// Five hundred users in five hundred sets of groups ask about every
/// element and every cell once one right was written: the rights are gone
/// through for the first, once more to be put in order by group, and by
/// nobody after. A right written before each asks no more than a pass for
/// each; what is kept is counted, takes no more than some times the rights
/// stored, whatever the users, and is let go when told to.
#[test]
fn many_users_in_groups_of_their_own_share_what_is_gone_through() {
    let _turn = turn();
    const USERS: usize = 500;
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), USERS + 1);
    let mut rights = Rights::new();
    let all = format!("g{USERS}");
    let mut new: Vec<_> =
        (0..ITEMS).map(|i| ((ELEMENTS.into(), vec![format!("i{i}")], all.clone()), "READ".into())).collect();
    for u in 0..USERS {
        let (i, g) = (format!("i{}", u % ITEMS), format!("g{u}"));
        new.push(((ELEMENTS.into(), vec![i.clone()], g.clone()), "WRITE".into()));
        for k in 0..KINDS {
            new.push((("}CellSecurity_Stock".into(), vec![format!("k{k}"), i.clone()], g.clone()), "NONE".into()));
        }
    }
    write(&db, &mut rights, new);
    let model = db.model();
    let (stock, item) = (model.cube("Stock").unwrap(), model.dimension("Item").unwrap());
    let kinds: Vec<u32> = model.dimension("Kind").unwrap().default_hierarchy().unwrap().members().collect();
    let ask = |u: usize| {
        let p = someone(&[format!("g{u}"), all.clone()]);
        let s = p.cell_security(&model, stock).unwrap();
        assert!(s.restricts(Level::Read));
        let (mut writable, mut hidden) = (0, 0);
        for e in item.default_hierarchy().unwrap().members() {
            writable += usize::from(p.element_allows(&model, "Item", e, Level::Write));
            hidden += kinds.iter().filter(|k| !s.allows(&[e, **k], Level::Read)).count();
        }
        assert_eq!((writable, hidden), (1, KINDS), "u{u}");
    };
    let passes = |f: &dyn Fn()| {
        let before = work::taken();
        f();
        work::taken().since(before).passes
    };
    let everybody = || (0..USERS).for_each(ask);
    let write_one = |n: usize| {
        let mut unused = Rights::new();
        let text = if n.is_multiple_of(2) { "READ" } else { "LOCK" };
        let item = vec![format!("i{}", ITEMS - 1)];
        let cell = vec!["k1".to_string(), format!("i{}", ITEMS - 1)];
        write(
            &db,
            &mut unused,
            vec![
                ((ELEMENTS.into(), item, all.clone()), "READ".into()),
                (("}CellSecurity_Stock".into(), cell, all.clone()), text.into()),
            ],
        );
    };
    write_one(0);
    // (Two security cubes: two passes each.)
    assert_eq!(passes(&everybody), 4);
    assert_eq!(passes(&everybody), 0);
    let kept = |cube: &str| {
        let c = model.cube(cube).unwrap();
        let bytes = c.kept_parts().iter().find(|p| p.0 == "rights by group").unwrap().1;
        assert_eq!(c.kept_bytes(), bytes);
        (bytes, c.stored_cells().1)
    };
    for cube in [ELEMENTS, "}CellSecurity_Stock"] {
        let (bytes, stored) = kept(cube);
        assert!(bytes > stored * 5 && bytes < stored * 40, "{cube}: {bytes} bytes for {stored} rights");
        assert!(model.cube(cube).unwrap().kept_cost() > std::time::Duration::ZERO);
        model.cube(cube).unwrap().drop_kept();
        assert_eq!(kept(cube).0, 0);
    }
    let each = passes(&|| {
        for u in 0..20 {
            write_one(u);
            ask(u);
        }
    });
    assert_eq!(each, 2 * 20);
    // Users of one set of groups, one after another: one pass for them all.
    write_one(1);
    assert_eq!(passes(&|| (0..5).for_each(|_| ask(3))), 2);
}
