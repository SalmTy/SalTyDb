//! Rule shapes found in large planning models, on a made-up model: areas
//! with unquoted dimension qualifiers and element sets, statements wrapped
//! across lines, conditions on hierarchy membership, cells read at computed
//! coordinates and through attribute cubes, text rules, and figures over
//! the leaf cells under a consolidation. What each cell must show is worked
//! out here from the stored inputs.

use std::sync::Arc;

use saltydb_core::config::SyncMode;
use saltydb_core::{
    AttrValue, AttributeKind, CellValue, CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op,
};

const RULES: &str = "
#Region System
SKIPCHECK;
#EndRegion

### A share of the total for the goods of live scenarios; elsewhere the
### statements below apply. (No qualifier, and the division that gives 0.)
[{'I1', 'I2'}, 'Share'] = IF( ELISANC('Scenario', 'Live', !Scenario) = 1 & !Unit @<> 'U3',
	['Amount'] \\ ['Total', 'Amount'],
	Continue);

['Share'] = N: 0.5;

### A rate looked up through an attribute of the unit; the dimension
### reference is wrapped onto the next line.
[Scenario:{'Plan', 'Outlook'}, Figure:'Rate'] = N: DB('Lookup', DB('}ElementAttributes_Unit', !

Unit, 'Parent unit'), 'Rate') * ATTRN('Unit', !Unit, 'Factor');

### The outlook doubles a value read at a scenario worked out per unit.
[ Scenario: 'Outlook', Figure: 'Amount' ] = N:
	DB('Ledger', IF(!Unit @= 'U1', 'Plan', ATTRS('Unit', !Unit, 'Source')), !Unit, !Item, 'Amount') * 2;

### Membership in a hierarchy an attribute names.
['Score'] = N: IF( ELISANC('Unit:' | ATTRS('Scenario', !Scenario, 'Tree'), 'West', !Unit) = 1, 10, 1)
	+ ELLEV('Item', ELPAR('Item', !Item, 1)) * 100;

### Text.
['Tag'] = S: IF( SCAN('-', DB('Lookup', !Unit, 'Tag')) > 0,
	SUBST(DB('Lookup', !Unit, 'Tag'), 1, SCAN('-', DB('Lookup', !Unit, 'Tag')) - 1),
	DELET(DB('Lookup', !Unit, 'Tag'), 1, 1));
['Code'] = S: ELPAR('Item', !Item, 1) | '/' | ELCOMP('Item', 'Total', 2) | '/' | !Unit;

### Figures over the leaf cells under a consolidation.
['Mean'] = C: ConsolidatedAvg(2, 'Ledger', !Scenario, !Unit, !Item, 'Amount');
['Filled'] = C: ConsolidatedCount(2, 'Ledger', !Scenario, !Unit, !Item, 'Amount');
### (Too late for the leaves: the first statement for an area decides.)
['Mean'] = N: ['Amount'];

FEEDERS;
['Amount'] => ['Share'], ['Mean'];
[Scenario:'Plan', Figure:'Amount'] => DB('Ledger', 'Outlook', !Unit, !Item, 'Amount');
";

const UNITS: [&str; 3] = ["U1", "U2", "U3"];
const ITEMS: [&str; 3] = ["I1", "I2", "I3"];

fn add(dim: &str, hier: &str, name: &str, t: ElementType) -> Op {
    Op::AddElement { dimension: dim.into(), hierarchy: hier.into(), name: name.into(), element_type: t }
}

fn edge(dim: &str, hier: &str, p: &str, c: &str) -> Op {
    Op::AddEdge { dimension: dim.into(), hierarchy: hier.into(), parent: p.into(), child: c.into(), weight: 1.0 }
}

/// The stored amount of a leaf cell (0: none).
fn stored(scenario: &str, unit: usize, item: usize) -> f64 {
    let s = match scenario {
        "Booked" => 1,
        "Draft" => 2,
        "Plan" => 3,
        _ => return 0.0,
    };
    let x = (s * 5 + unit * 7 + item * 3) % 8;
    if x < 2 {
        0.0
    } else {
        (x * 25) as f64
    }
}

/// Scenario: Live{Booked, Draft}, Plan, Outlook; attribute Tree.
/// Unit: All{U1, U2, U3}; hierarchy Regions: West{U1, U2}, East{U3};
/// attributes Parent unit, Source, Factor.
/// Item: Total{Goods{I1, I2}, Service{I3}}.
/// Figure: Amount, Rate, Share, Score, Mean, Filled, Tag (text), Code (text).
/// Cubes Ledger (Scenario, Unit, Item, Figure) and Lookup (Unit, Key).
fn db() -> (tempfile::TempDir, Arc<Database>) {
    use ElementType::{Consolidated as C, Numeric as N, String as S};
    let dir = tempfile::tempdir().unwrap();
    let mut config = DatabaseConfig::in_dir("RuleShapes", dir.path());
    config.storage.sync_mode = SyncMode::Never;
    let db = Database::open(config).unwrap();
    let mut ops: Vec<Op> = ["Scenario", "Unit", "Item", "Figure", "Key"]
        .iter()
        .map(|d| Op::CreateDimension { name: (*d).into() })
        .collect();
    ops.push(add("Scenario", "", "Live", C));
    for s in ["Booked", "Draft"] {
        ops.push(add("Scenario", "", s, N));
        ops.push(edge("Scenario", "", "Live", s));
    }
    ops.push(add("Scenario", "", "Plan", N));
    ops.push(add("Scenario", "", "Outlook", N));
    ops.push(add("Unit", "", "All", C));
    for u in UNITS {
        ops.push(add("Unit", "", u, N));
        ops.push(edge("Unit", "", "All", u));
    }
    ops.push(Op::CreateHierarchy { dimension: "Unit".into(), name: "Regions".into() });
    for (region, units) in [("West", ["U1", "U2"].as_slice()), ("East", ["U3"].as_slice())] {
        ops.push(add("Unit", "Regions", region, C));
        for u in units {
            ops.push(add("Unit", "Regions", u, N));
            ops.push(edge("Unit", "Regions", region, u));
        }
    }
    for c in ["Total", "Goods", "Service"] {
        ops.push(add("Item", "", c, C));
    }
    ops.push(edge("Item", "", "Total", "Goods"));
    ops.push(edge("Item", "", "Total", "Service"));
    for (i, item) in ITEMS.iter().enumerate() {
        ops.push(add("Item", "", item, N));
        ops.push(edge("Item", "", if i < 2 { "Goods" } else { "Service" }, item));
    }
    for f in ["Amount", "Rate", "Share", "Score", "Mean", "Filled"] {
        ops.push(add("Figure", "", f, N));
    }
    ops.push(add("Figure", "", "Tag", S));
    ops.push(add("Figure", "", "Code", S));
    ops.push(add("Key", "", "Rate", N));
    ops.push(add("Key", "", "Tag", S));
    for (dim, name, kind) in [
        ("Scenario", "Tree", AttributeKind::String),
        ("Unit", "Parent unit", AttributeKind::String),
        ("Unit", "Source", AttributeKind::String),
        ("Unit", "Factor", AttributeKind::Numeric),
    ] {
        ops.push(Op::AddAttribute { dimension: dim.into(), name: name.into(), kind });
    }
    let set = |dim: &str, element: &str, attribute: &str, value: AttrValue| Op::SetAttribute {
        dimension: dim.into(),
        hierarchy: String::new(),
        element: element.into(),
        attribute: attribute.into(),
        value: Some(value),
    };
    for (s, tree) in [("Booked", "Unit"), ("Draft", "Regions"), ("Plan", "Regions"), ("Outlook", "Unit")] {
        ops.push(set("Scenario", s, "Tree", AttrValue::Text(tree.into())));
    }
    for (u, parent, source, factor) in
        [("U1", "U2", "Booked", 1.0), ("U2", "U2", "Booked", 2.0), ("U3", "U1", "Draft", 0.5)]
    {
        ops.push(set("Unit", u, "Parent unit", AttrValue::Text(parent.into())));
        ops.push(set("Unit", u, "Source", AttrValue::Text(source.into())));
        ops.push(set("Unit", u, "Factor", AttrValue::Number(factor)));
    }
    ops.push(Op::CreateCube {
        name: "Ledger".into(),
        dimensions: ["Scenario", "Unit", "Item", "Figure"].map(String::from).to_vec(),
    });
    ops.push(Op::CreateCube { name: "Lookup".into(), dimensions: ["Unit", "Key"].map(String::from).to_vec() });
    db.execute(ops).unwrap();
    let model = db.model();
    let ledger = model.cube("Ledger").unwrap();
    let mut cells = Vec::new();
    for scenario in ["Booked", "Draft", "Plan"] {
        for (u, unit) in UNITS.iter().enumerate() {
            for (i, item) in ITEMS.iter().enumerate() {
                let v = stored(scenario, u, i);
                if v != 0.0 {
                    let coords = model
                        .resolve(ledger, &[scenario.into(), (*unit).into(), (*item).into(), "Amount".into()])
                        .unwrap();
                    cells.push(CellWrite { coords, value: v.into() });
                }
            }
        }
    }
    let lookup = model.cube("Lookup").unwrap();
    let mut keys = Vec::new();
    for (unit, rate, tag) in [("U1", 4.0, "north-7"), ("U2", 6.0, "xsouth"), ("U3", 0.0, "zeast")] {
        if rate != 0.0 {
            keys.push(CellWrite {
                coords: model.resolve(lookup, &[unit.into(), "Rate".into()]).unwrap(),
                value: rate.into(),
            });
        }
        keys.push(CellWrite {
            coords: model.resolve(lookup, &[unit.into(), "Tag".into()]).unwrap(),
            value: CellValue::String(tag.into()),
        });
    }
    drop(model);
    db.execute(vec![
        Op::WriteCells { cube: "Ledger".into(), cells },
        Op::WriteCells { cube: "Lookup".into(), cells: keys },
    ])
    .unwrap();
    (dir, db)
}

fn cell(db: &Database, scenario: &str, unit: &str, item: &str, figure: &str) -> CellValue {
    db.read_cell(
        "Ledger",
        &[ElementSpec::new(scenario), ElementSpec::new(unit), ElementSpec::new(item), ElementSpec::new(figure)],
    )
    .unwrap()
}

fn num(db: &Database, scenario: &str, unit: &str, item: &str, figure: &str) -> f64 {
    cell(db, scenario, unit, item, figure).as_number().unwrap_or(0.0)
}

fn text(db: &Database, scenario: &str, unit: &str, item: &str, figure: &str) -> String {
    match cell(db, scenario, unit, item, figure) {
        CellValue::String(s) => s,
        CellValue::Number(n) => panic!("a number ({n}) where text was expected"),
    }
}

/// The amount of a leaf cell with the rules applied.
fn amount(scenario: &str, unit: usize, item: usize) -> f64 {
    match scenario {
        // U1 reads the plan; the others their source scenario.
        "Outlook" => 2.0 * stored(["Plan", "Booked", "Draft"][unit], unit, item),
        s => stored(s, unit, item),
    }
}

fn leaf_scenarios(scenario: &str) -> Vec<&str> {
    if scenario == "Live" {
        vec!["Booked", "Draft"]
    } else {
        vec![scenario]
    }
}

#[test]
fn the_rules_compile_as_written() {
    let (_d, db) = db();
    let model = db.model();
    let errors = saltydb_core::rules::check(RULES, &model, model.cube("Ledger").unwrap());
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn rule_shapes_calculate_what_they_say() {
    let (_d, db) = db();
    db.execute(vec![Op::SetRules { cube: "Ledger".into(), rules: Some(RULES.into()) }]).unwrap();

    // Amounts: stored, or the doubled source for the outlook; totals add up.
    for scenario in ["Booked", "Draft", "Plan", "Outlook"] {
        let mut total = 0.0;
        for (u, unit) in UNITS.iter().enumerate() {
            for (i, item) in ITEMS.iter().enumerate() {
                assert_eq!(
                    num(&db, scenario, unit, item, "Amount"),
                    amount(scenario, u, i),
                    "{scenario} {unit} {item}"
                );
                total += amount(scenario, u, i);
            }
        }
        assert_eq!(num(&db, scenario, "All", "Total", "Amount"), total, "{scenario}");
        assert!(total > 0.0);
    }

    // Shares: goods of live scenarios outside U3 are a share of the total;
    // every other leaf is 0.5; consolidations add their leaves up.
    let share = |scenario: &str, u: usize, i: usize| {
        let live = scenario == "Booked" || scenario == "Draft";
        if live && i < 2 && u != 2 {
            let total: f64 = (0..3).map(|k| amount(scenario, u, k)).sum();
            if total == 0.0 {
                0.0
            } else {
                amount(scenario, u, i) / total
            }
        } else {
            0.5
        }
    };
    for scenario in ["Booked", "Draft", "Plan", "Outlook"] {
        for (u, unit) in UNITS.iter().enumerate() {
            let mut goods = 0.0;
            for (i, item) in ITEMS.iter().enumerate() {
                let want = share(scenario, u, i);
                assert!((num(&db, scenario, unit, item, "Share") - want).abs() < 1e-12, "{scenario} {unit} {item}");
                if i < 2 {
                    goods += want;
                }
            }
            assert!((num(&db, scenario, unit, "Goods", "Share") - goods).abs() < 1e-12, "{scenario} {unit}");
        }
    }
    let live_total: f64 = ["Booked", "Draft"]
        .iter()
        .flat_map(|s| (0..3).flat_map(move |u| (0..3).map(move |i| (*s, u, i))))
        .map(|(s, u, i)| share(s, u, i))
        .sum();
    assert!((num(&db, "Live", "All", "Total", "Share") - live_total).abs() < 1e-9);

    // Rates: the parent unit's rate times the unit's factor, for the plan
    // and the outlook only.
    let rate = [6.0 * 1.0, 6.0 * 2.0, 4.0 * 0.5];
    for (u, unit) in UNITS.iter().enumerate() {
        for scenario in ["Plan", "Outlook"] {
            assert_eq!(num(&db, scenario, unit, "I1", "Rate"), rate[u], "{scenario} {unit}");
        }
        assert_eq!(num(&db, "Booked", unit, "I1", "Rate"), 0.0);
    }

    // Scores: 10 inside West of the hierarchy the scenario's attribute
    // names (only Regions has a West), plus 100 per level of the parent.
    for (scenario, regions) in [("Booked", false), ("Draft", true), ("Plan", true), ("Outlook", false)] {
        for (u, unit) in UNITS.iter().enumerate() {
            let west = regions && u < 2;
            assert_eq!(
                num(&db, scenario, unit, "I3", "Score"),
                if west { 10.0 } else { 1.0 } + 100.0,
                "{scenario} {unit}"
            );
        }
    }

    // Text: up to the dash, or without the first character; codes from
    // the item's place in its dimension.
    for (unit, tag) in [("U1", "north"), ("U2", "south"), ("U3", "east")] {
        assert_eq!(text(&db, "Plan", unit, "I1", "Tag"), tag);
    }
    assert_eq!(text(&db, "Plan", "U2", "I1", "Code"), "Goods/Service/U2");
    assert_eq!(text(&db, "Booked", "U3", "I3", "Code"), "Service/Service/U3");

    // Means and counts over the filled leaf cells under a consolidation.
    for scenario in ["Live", "Plan", "Outlook"] {
        for (unit, units) in [("All", vec![0usize, 1, 2]), ("U2", vec![1])] {
            for (item, items) in [("Total", vec![0usize, 1, 2]), ("Goods", vec![0, 1])] {
                let filled: Vec<f64> = leaf_scenarios(scenario)
                    .iter()
                    .flat_map(|s| {
                        units.iter().flat_map(|u| items.iter().map(|i| amount(s, *u, *i))).collect::<Vec<_>>()
                    })
                    .filter(|v| *v != 0.0)
                    .collect();
                let mean = if filled.is_empty() { 0.0 } else { filled.iter().sum::<f64>() / filled.len() as f64 };
                assert!((num(&db, scenario, unit, item, "Mean") - mean).abs() < 1e-9, "{scenario} {unit} {item}");
                assert_eq!(num(&db, scenario, unit, item, "Filled"), filled.len() as f64, "{scenario} {unit} {item}");
            }
        }
    }
    // A statement for totals is passed over by a leaf: the leaves of Mean
    // take the later statement that names them.
    assert!(amount("Plan", 0, 1) != 0.0);
    assert_eq!(num(&db, "Plan", "U1", "I2", "Mean"), amount("Plan", 0, 1));

    // The figures follow a write.
    let before = num(&db, "Live", "All", "Total", "Filled");
    let model = db.model();
    let coords = model
        .resolve(model.cube("Ledger").unwrap(), &["Booked".into(), "U1".into(), "I1".into(), "Amount".into()])
        .unwrap();
    drop(model);
    let was = stored("Booked", 0, 0);
    db.execute(vec![Op::WriteCells {
        cube: "Ledger".into(),
        cells: vec![CellWrite { coords, value: (if was == 0.0 { 40.0 } else { 0.0 }).into() }],
    }])
    .unwrap();
    let after = num(&db, "Live", "All", "Total", "Filled");
    assert_eq!(after, if was == 0.0 { before + 1.0 } else { before - 1.0 });
}

/// Leaf cells read through rules with many statements, each for one
/// element (`cargo test --release -p saltydb-core --test rule_shapes many_statements -- --ignored --nocapture`;
/// `SALTYDB_NO_RULE_INDEX=1` walks the statements instead of using the index).
#[test]
#[ignore = "measurement"]
fn many_statements_read_times() {
    if std::env::var_os("SALTYDB_NO_RULE_INDEX").is_some() {
        saltydb_core::rules::tuning::STATEMENT_INDEX.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("M", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let n = 2000usize;
    let mut ops = vec![Op::CreateDimension { name: "Line".into() }, Op::CreateDimension { name: "Kind".into() }];
    ops.push(add("Line", "", "Every line", ElementType::Consolidated));
    for g in 0..100 {
        ops.push(add("Line", "", &format!("G{g}"), ElementType::Consolidated));
        ops.push(edge("Line", "", "Every line", &format!("G{g}")));
    }
    for i in 0..n {
        ops.push(add("Line", "", &format!("L{i}"), ElementType::Numeric));
        ops.push(edge("Line", "", &format!("G{}", i % 100), &format!("L{i}")));
    }
    for k in ["Base", "Calc"] {
        ops.push(add("Kind", "", k, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "Lines".into(), dimensions: vec!["Line".into(), "Kind".into()] });
    db.execute(ops).unwrap();
    let rules: String = (0..n).map(|i| format!("['L{i}', 'Calc'] = N: ['L{i}', 'Base'] * {};\n", i % 7 + 2)).collect();
    db.execute(vec![Op::SetRules { cube: "Lines".into(), rules: Some(rules) }]).unwrap();
    let model = db.model();
    let cube = model.cube("Lines").unwrap().clone();
    let base = model.resolve(&cube, &["L0".into(), "Base".into()]).unwrap();
    let cells: Vec<CellWrite> = (0..n as u32)
        .map(|i| CellWrite { coords: vec![base[0] + i, base[1]], value: CellValue::Number(f64::from(i + 1)) })
        .collect();
    db.execute(vec![Op::WriteCells { cube: "Lines".into(), cells }]).unwrap();
    let model = db.model();
    let cube = model.cube("Lines").unwrap().clone();
    let calc = model.resolve(&cube, &["L0".into(), "Calc".into()]).unwrap();
    for round in 0..3 {
        let t = std::time::Instant::now();
        let mut sum = 0.0;
        let reads = 200_000u32;
        for j in 0..reads {
            let i = (j.wrapping_mul(2_654_435_761)) % n as u32;
            sum += model.read_cell(&cube, &[calc[0] + i, calc[1]]).unwrap().as_number().unwrap();
        }
        println!(
            "round {round}: {reads} rule cells over {n} statements in {:?} ({:.0} ns each, checksum {sum})",
            t.elapsed(),
            t.elapsed().as_nanos() as f64 / f64::from(reads)
        );
    }
    // Consolidations read for the first time: of stored cells (no statement
    // covers them) and of rule cells.
    for kind in ["Base", "Calc"] {
        let t = std::time::Instant::now();
        let mut sum = 0.0;
        for g in 0..100 {
            let at = model.resolve(&cube, &[format!("G{g}").as_str().into(), kind.into()]).unwrap();
            sum += model.read_cell(&cube, &at).unwrap().as_number().unwrap();
        }
        println!(
            "100 consolidations of 20 lines, {kind}: {:?} ({:.1} µs each, checksum {sum})",
            t.elapsed(),
            t.elapsed().as_micros() as f64 / 100.0
        );
    }
}

/// Consolidations over rules with many statements, each for one element:
/// a consolidation asks only the statements its region can overlap (those
/// naming one of its elements) for their cells. What every total must show
/// is worked out here from the stored cells.
#[test]
fn consolidations_over_many_statements() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("M", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let (lines, groups, depots) = (300usize, 10usize, 8usize);
    let mut ops = vec![
        Op::CreateDimension { name: "Line".into() },
        Op::CreateDimension { name: "Depot".into() },
        Op::CreateDimension { name: "Kind".into() },
        add("Line", "", "Every line", ElementType::Consolidated),
        add("Depot", "", "Every depot", ElementType::Consolidated),
    ];
    for g in 0..groups {
        ops.push(add("Line", "", &format!("G{g}"), ElementType::Consolidated));
        ops.push(edge("Line", "", "Every line", &format!("G{g}")));
    }
    for i in 0..lines {
        ops.push(add("Line", "", &format!("L{i}"), ElementType::Numeric));
        ops.push(edge("Line", "", &format!("G{}", i % groups), &format!("L{i}")));
    }
    for d in 0..depots {
        ops.push(add("Depot", "", &format!("D{d}"), ElementType::Numeric));
        ops.push(edge("Depot", "", "Every depot", &format!("D{d}")));
    }
    for k in ["Base", "Calc", "Fixed"] {
        ops.push(add("Kind", "", k, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "Lines".into(), dimensions: vec!["Line".into(), "Depot".into(), "Kind".into()] });
    db.execute(ops).unwrap();
    // A statement per line, and one that names no line (it leaves the
    // indexed position open) after them.
    let factor = |i: usize| (i % 7 + 2) as f64;
    let mut rules: String =
        (0..lines).map(|i| format!("['L{i}', 'Calc'] = N: ['L{i}', 'Base'] * {};\n", factor(i))).collect();
    rules.push_str("['Fixed'] = N: IF(['Base'] > 100, 1, 0);\n");
    db.execute(vec![Op::SetRules { cube: "Lines".into(), rules: Some(rules) }]).unwrap();
    // Base cells for two lines in three, at some depots.
    let model = db.model();
    let cube = model.cube("Lines").unwrap().clone();
    let at = |l: &str, d: &str, k: &str| model.resolve(&cube, &[l.into(), d.into(), k.into()]).unwrap();
    let value = |i: usize, d: usize| (i * 3 + d + 1) as f64;
    let stored = |i: usize, d: usize| !i.is_multiple_of(3) && (i + d).is_multiple_of(2);
    let mut cells = Vec::new();
    for i in 0..lines {
        for d in 0..depots {
            if stored(i, d) {
                cells.push(CellWrite {
                    coords: at(&format!("L{i}"), &format!("D{d}"), "Base"),
                    value: CellValue::Number(value(i, d)),
                });
            }
        }
    }
    db.execute(vec![Op::WriteCells { cube: "Lines".into(), cells }]).unwrap();
    // Read before and after the store's cells are sorted into a run.
    for settled in [false, true] {
        if settled {
            db.model().cube("Lines").unwrap().compact_now();
        }
        let model = db.model();
        let cube = model.cube("Lines").unwrap().clone();
        let read = |l: &str, d: &str, k: &str| {
            model
                .read_cell(&cube, &model.resolve(&cube, &[l.into(), d.into(), k.into()]).unwrap())
                .unwrap()
                .as_number()
                .unwrap()
        };
        let expect = |in_line: &dyn Fn(usize) -> bool, in_depot: &dyn Fn(usize) -> bool, kind: &str| -> f64 {
            let mut sum = 0.0;
            for i in (0..lines).filter(|i| in_line(*i)) {
                for d in (0..depots).filter(|d| in_depot(*d) && stored(i, *d)) {
                    sum += match kind {
                        "Calc" => value(i, d) * factor(i),
                        "Fixed" => f64::from(u8::from(value(i, d) > 100.0)),
                        _ => value(i, d),
                    };
                }
            }
            sum
        };
        for kind in ["Base", "Calc", "Fixed"] {
            assert_eq!(
                read("Every line", "Every depot", kind),
                expect(&|_| true, &|_| true, kind),
                "{kind} settled {settled}"
            );
            for g in 0..groups {
                let name = format!("G{g}");
                assert_eq!(
                    read(&name, "Every depot", kind),
                    expect(&|i| i % groups == g, &|_| true, kind),
                    "{name} {kind} settled {settled}"
                );
                assert_eq!(
                    read(&name, "D3", kind),
                    expect(&|i| i % groups == g, &|d| d == 3, kind),
                    "{name} D3 {kind} settled {settled}"
                );
            }
            assert_eq!(
                read("Every line", "D5", kind),
                expect(&|_| true, &|d| d == 5, kind),
                "{kind} settled {settled}"
            );
            assert_eq!(
                read("L7", "Every depot", kind),
                expect(&|i| i == 7, &|_| true, kind),
                "L7 {kind} settled {settled}"
            );
            assert_eq!(
                read("L9", "Every depot", kind),
                expect(&|i| i == 9, &|_| true, kind),
                "L9 {kind} settled {settled}"
            );
        }
    }
}
