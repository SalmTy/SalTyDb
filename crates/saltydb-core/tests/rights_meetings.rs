//! Rights whose rules read cells at which members of two hierarchies of a
//! dimension meet: none where a cell without a value lies beneath, however
//! it is led to, and wherever the cube with it is led.

use saltydb_core::config::SyncMode;
use saltydb_core::rules::{self, CellRouter, Totals};
use saltydb_core::security::{Level, Principal};
use saltydb_core::{CellValue, Cube, Database, DatabaseConfig, ElementType, Model, Op, Result};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// P: T (X (a, b), Y (c, d)); in Alt: Both (a, b, c, d), Pick (a, c). Month: Year (m1, m2). Far and Near of P x M, Stock of
/// P x Month x M; Deck (Slot s1..s3) is what is secured, for Crew.
fn wharf(dir: &std::path::Path) -> Arc<Database> {
    let mut c = DatabaseConfig::in_dir("Met", dir);
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = Vec::new();
    let mut hierarchy = |d: &str, h: &str, names: &str, edges: &str| {
        ops.push(match h {
            "" => Op::CreateDimension { name: d.into() },
            _ => Op::CreateHierarchy { dimension: d.into(), name: h.into() },
        });
        for name in names.split(' ') {
            let total = name.chars().next().is_some_and(char::is_uppercase);
            let element_type = if total { ElementType::Consolidated } else { ElementType::Numeric };
            ops.push(Op::AddElement { dimension: d.into(), hierarchy: h.into(), name: name.into(), element_type });
        }
        for (parent, child) in edges.split_whitespace().map(|e| e.split_once('>').unwrap()) {
            ops.push(Op::AddEdge {
                dimension: d.into(),
                hierarchy: h.into(),
                parent: parent.into(),
                child: child.into(),
                weight: 1.0,
            });
        }
    };
    hierarchy("P", "", "T X Y a b c d", "T>X T>Y X>a X>b Y>c Y>d");
    hierarchy("P", "Alt", "Both Pick a b c d", "Both>a Both>b Both>c Both>d Pick>a Pick>c");
    hierarchy("Month", "", "Year m1 m2", "Year>m1 Year>m2");
    hierarchy("M", "", "loop hide pass sum ring back on off", "");
    hierarchy("Slot", "", "s1 s2 s3", "");
    hierarchy("Part", "", "load", "");
    ops.push(Op::CreateGroup { name: "Crew".into() });
    for (name, dimensions) in [
        ("Far", ["P", "M"].as_slice()),
        ("Near", &["P", "M"]),
        ("Stock", &["P", "Month", "M"]),
        ("Deck", &["Slot", "Part"]),
        ("}CellSecurity_Deck", &["Slot", "}Groups"]),
    ] {
        ops.push(Op::CreateCube { name: name.into(), dimensions: dimensions.iter().map(|d| d.to_string()).collect() });
    }
    db.execute(ops).unwrap();
    db
}

#[track_caller]
fn rules(db: &Database, cube: &str, text: &str) {
    db.execute(vec![Op::SetRules { cube: cube.into(), rules: Some(text.into()) }]).unwrap();
    let model = db.model();
    assert!(!model.rules_broken(model.cube(cube).unwrap()), "{text}");
}

fn number(db: &Database, cube: &str, at: &[&str]) -> f64 {
    let model = db.model();
    let cube = model.cube(cube).unwrap();
    let at: Vec<_> = at.iter().map(|e| (*e).into()).collect();
    match model.read_cell(cube, &model.resolve(cube, &at).unwrap()).unwrap() {
        CellValue::Number(n) => n,
        other => panic!("{other:?}"),
    }
}

fn levels(db: &Database) -> [Option<Level>; 3] {
    let model = db.model();
    let deck = model.cube("Deck").unwrap();
    let user = Principal::new("u".into(), vec!["Crew".into()], false);
    let rights = user.cell_security(&model, deck).unwrap();
    ["s1", "s2", "s3"].map(|s| rights.level(&model.resolve(deck, &[s.into(), "load".into()]).unwrap()))
}

const TOLD: [Option<Level>; 3] = [Some(Level::None), Some(Level::None), Some(Level::Read)];

/// Rights that are READ whatever number they read: s1 and s2 the one at
/// `closed`, s3 the one at `open`.
fn secure(db: &Database, closed: &str, open: &str) {
    let right = |figure: &str| format!("S: IF({figure} > -1000000, 'READ', 'READ');");
    rules(db, "}CellSecurity_Deck", &format!("['s1'] = {0} ['s2'] = {0} ['s3'] = {1}", right(closed), right(open)));
}

/// The cell round in a circle, and one that passes over it.
const LOOP: &str = "['a', 'loop'] = N: ['loop'] + 1; ['hide'] = N: IF(['loop'] > 0, 9, 5);";

/// A node that does not lead Far.
#[derive(Default)]
struct Elsewhere {
    totals: AtomicU64,
    told: AtomicU64,
    asked: AtomicU64,
}

impl CellRouter for Elsewhere {
    fn read_telling(
        &self,
        model: &Model,
        cube: &Cube,
        at: saltydb_core::places::Places,
    ) -> Result<Vec<(CellValue, bool)>> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        rules::read_telling(model, cube, &at.refs())
    }
    fn read(&self, model: &Model, cube: &Cube, at: &[u32]) -> Result<CellValue> {
        model.read_cell(cube, at)
    }
    fn read_total(&self, model: &Model, cube: &Cube, at: &[u32], totals: &Totals) -> Result<CellValue> {
        self.totals.fetch_add(u64::from(!self.local(cube)), Ordering::Relaxed);
        // (Worked out there: nothing met on the way is known here.)
        std::thread::scope(|s| s.spawn(|| rules::read_total(model, cube, at, totals)).join().unwrap())
    }
    fn read_total_telling(&self, model: &Model, cube: &Cube, at: &[u32], totals: &Totals) -> Result<(CellValue, bool)> {
        self.told.fetch_add(1, Ordering::Relaxed);
        std::thread::scope(|s| s.spawn(|| rules::read_total_telling(model, cube, at, totals)).join().unwrap())
    }
    fn local(&self, cube: &Cube) -> bool {
        cube.name() != "Far"
    }
}

/// A rule at a total where members meet reads another cube there: a cell
/// without a value beneath is told by the node that leads that cube, as it
/// is on one node; also where a query read the cells in between before.
#[test]
fn a_total_where_members_meet_in_a_cube_of_another_node_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(&db, "Far", LOOP);
    // (A cell that reads another rule's cell is kept in an evaluation.)
    rules(
        &db,
        "Near",
        "['pass'] = C: DB('Far', !P, 'hide'); ['sum'] = C: ['P':'Alt':'Both', 'pass']; \
         ['back'] = C: ['sum'] + 0;",
    );
    assert_eq!((number(&db, "Near", &["T", "back"]), number(&db, "Near", &["Y", "back"])), (20.0, 10.0));
    secure(&db, "DB('Near', 'T', 'back')", "DB('Near', 'Y', 'back')");
    assert_eq!(levels(&db), TOLD, "on one node");
    let node = Elsewhere::default();
    rules::with_router(&node, || {
        assert_eq!(levels(&db), TOLD, "led by another");
        assert!(node.told.load(Ordering::Relaxed) > 0);
        let told = node.told.load(Ordering::Relaxed);
        {
            let _query = rules::evaluation();
            assert_eq!((number(&db, "Near", &["T", "back"]), number(&db, "Near", &["Y", "back"])), (20.0, 10.0));
            assert!(node.totals.load(Ordering::Relaxed) >= 2);
            assert_eq!(node.told.load(Ordering::Relaxed), told, "a query asks for no more than the value");
            assert_eq!(levels(&db), TOLD, "read by the query before");
        }
        rules::with_remote_memo(|| assert_eq!(levels(&db), TOLD, "in a query"));
    });
}

/// The rights at many cells, asked for ahead where the thread's reads go by a
/// router (a change set's), are one round trip to the node that leads the cube
/// their rules read, not one a cell.
#[test]
fn rights_at_many_cells_are_asked_of_another_node_together() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    let right = |at: &str| format!("S: IF(DB('Far', '{at}', 'on') > 0, 'NONE', 'READ');");
    rules(
        &db,
        "}CellSecurity_Deck",
        &format!("['s1'] = {} ['s2'] = {} ['s3'] = {}", right("a"), right("b"), right("c")),
    );
    db.execute(vec![Op::CreateGroup { name: "Hold".into() }]).unwrap();
    db.write_cell("Far", &["b".into(), "on".into()], 1.0).unwrap();
    let node = Elsewhere::default();
    rules::with_router(&node, || {
        let model = db.model();
        let deck = model.cube("Deck").unwrap();
        let user = Principal::new("u".into(), vec!["Crew".into(), "Hold".into()], false);
        let rights = user.cell_security(&model, deck).unwrap();
        let cells = ["s1", "s2", "s3"].map(|s| model.resolve(deck, &[s.into(), "load".into()]).unwrap());
        assert!(rights.asks_elsewhere());
        rights.read_ahead(cells.iter().map(Vec::as_slice));
        let levels = cells.each_ref().map(|c| rights.level(c));
        assert_eq!(levels, [Some(Level::Read), Some(Level::None), Some(Level::Read)]);
    });
    assert_eq!(node.asked.load(Ordering::Relaxed), 1);
}

/// A rule at a consolidation reads a leaf's own cell where the member it
/// names shares that leaf alone with it: what that cell
/// rests on closes a right over a total of cells that read the rule's, and
/// a circle that leads through such a cell is one.
#[test]
fn a_leaf_led_to_by_members_that_meet_is_followed_beneath_a_total() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(
        &db,
        "Stock",
        "['a', 'm1', 'loop'] = N: ['loop'] + 1;
         ['a', 'Year', 'hide'] = C: IF(['m1', 'loop'] > 0, 9, 5);
         ['sum'] = C: ['P':'Alt':'Pick', 'hide'];
         ['a', 'Year', 'ring'] = C: IF(['X', 'back'] > 0, 9, 5);
         ['back'] = C: ['P':'Alt':'Pick', 'ring'];",
    );
    assert_eq!(number(&db, "Stock", &["X", "Year", "sum"]), 5.0);
    for item in ["sum", "back"] {
        rules(
            &db,
            "Near",
            &format!(
                "['on'] = N: IF(DB('Stock', 'X', 'Year', '{item}') > 6, 1, 2);
                 ['off'] = N: IF(DB('Stock', 'Y', 'Year', '{item}') > 6, 1, 2);"
            ),
        );
        for (closed, open) in [("'b', 'on'", "'b', 'off'"), ("'T', 'on'", "'T', 'off'"), ("'Y', 'on'", "'X', 'off'")] {
            secure(&db, &format!("DB('Near', {closed})"), &format!("DB('Near', {open})"));
            assert_eq!(levels(&db), TOLD, "{item}: {closed}");
            assert_eq!(levels(&db), TOLD, "{item}: {closed}, again");
        }
    }
}

/// A right on a process, read once a request and kept for it: none where
/// it rests on a cell without a value, asked first and again; a request
/// begun after the cell has one, or after the user came into another
/// group, has the right of then.
#[test]
fn a_right_on_a_process_that_rests_on_a_circle_is_none_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(&db, "Far", LOOP);
    let mut ops: Vec<Op> = ["load", "count"]
        .iter()
        .map(|name| Op::AddElement {
            dimension: "}Processes".into(),
            hierarchy: String::new(),
            name: name.to_string(),
            element_type: ElementType::Numeric,
        })
        .collect();
    let dimensions = vec!["}Processes".into(), "}Groups".into()];
    ops.push(Op::CreateCube { name: "}ProcessSecurity".into(), dimensions });
    ops.push(Op::CreateGroup { name: "Guests".into() });
    ops.push(Op::CreateUser { name: "u".into(), friendly_name: None, password_hash: None, enabled: true });
    db.execute(ops).unwrap();
    rules(
        &db,
        "}ProcessSecurity",
        "['Guests'] = S: 'READ'; ['load'] = S: IF(DB('Far', 'X', 'hide') > 0, 'READ', 'READ'); \
         ['count'] = S: IF(DB('Far', 'Y', 'hide') > 0, 'READ', 'READ');",
    );
    let in_groups = |groups: &[&str]| {
        let groups = groups.iter().map(|g| g.to_string()).collect();
        db.execute(vec![Op::SetUserGroups { user: "u".into(), groups }]).unwrap();
    };
    let ask = || {
        let model = db.model();
        let u = Principal::for_user(&model, "u").unwrap();
        let levels = || ["load", "count"].map(|p| u.process_level(&model, p));
        let first = levels();
        assert_eq!(levels(), first, "asked again");
        first
    };
    in_groups(&["Crew"]);
    assert_eq!(ask(), [Level::None, Level::Read]);
    in_groups(&["Crew", "Guests"]);
    assert_eq!(ask(), [Level::Read, Level::Read]);
    in_groups(&["Crew"]);
    assert_eq!(ask(), [Level::None, Level::Read]);
    rules(&db, "Far", "['hide'] = N: 5;");
    assert_eq!(ask(), [Level::Read, Level::Read]);
}
