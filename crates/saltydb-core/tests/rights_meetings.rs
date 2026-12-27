//! Rights whose rules read cells at which members of two hierarchies of a
//! dimension meet: none where a cell without a value lies beneath, however
//! it is led to, and wherever the cube with it is led.

use saltydb_core::config::SyncMode;
use saltydb_core::security::{Level, Principal};
use saltydb_core::{CellValue, Database, DatabaseConfig, ElementType, Op};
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
