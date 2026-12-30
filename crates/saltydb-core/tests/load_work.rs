//! What a load in one transaction works out about the rules of its model, in
//! counts, not in time: elements, their attributes and their cells in turn,
//! in models of few and of many cubes with rules. What a cube's rules lead to
//! is found once, and no rules are compiled again, however many elements are
//! added; and what each step does look at again does not grow with the cubes.
//! (Every element had all of it done again: eight times as long a load over
//! 30 cubes, two hundred times with rules of 500 statements.)

use saltydb_core::config::SyncMode;
use saltydb_core::rules::stats;
use saltydb_core::{AttrValue, AttributeKind, CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

fn element(dimension: &str, name: String) -> Op {
    let hierarchy = String::new();
    Op::AddElement { dimension: dimension.into(), hierarchy, name, element_type: ElementType::Numeric }
}

/// A database with `cubes` cubes, each of whose rules read the next.
fn open(cubes: usize, dir: &std::path::Path) -> std::sync::Arc<Database> {
    let mut config = DatabaseConfig::in_dir("Work", dir);
    config.storage.sync_mode = SyncMode::Never;
    let db = Database::open(config).unwrap();
    let mut ops = ["D", "M"].map(|d| Op::CreateDimension { name: d.into() }).to_vec();
    ops.push(element("D", "d0".into()));
    ops.push(Op::AddElement {
        dimension: "D".into(),
        hierarchy: String::new(),
        name: "All".into(),
        element_type: ElementType::Consolidated,
    });
    ops.extend(["v", "w", "x"].map(|m| element("M", m.into())));
    for (name, kind) in [("Rate", AttributeKind::Numeric), ("Also", AttributeKind::Alias)] {
        ops.push(Op::AddAttribute { dimension: "D".into(), name: name.into(), kind });
    }
    for c in 0..cubes {
        ops.push(Op::CreateCube { name: format!("C{c}"), dimensions: vec!["D".into(), "M".into()] });
        let read = if c + 1 == cubes { "['v']".into() } else { format!("DB('C{}', !D, 'w')", c + 1) };
        let text = format!("['w'] = N: {read} + 1;\n['x'] = N: IF(['v'] > 1000000, 1, CONTINUE);");
        ops.push(Op::SetRules { cube: format!("C{c}"), rules: Some(text) });
    }
    db.execute(ops).unwrap();
    db
}

/// What `steps` elements, each with an edge, an attribute as the operation,
/// one as a cell, an alias and a cell of `C0`, had worked out; `reads`: a cell
/// of `C0` that leads through every cube read after each, too.
fn load(cubes: usize, steps: u32, reads: bool) -> [u64; 5] {
    let dir = tempfile::tempdir().unwrap();
    let db = open(cubes, dir.path());
    stats::take();
    let mut tx = db.begin();
    let (dimension, hierarchy) = (|| "D".to_string(), String::new);
    for i in 0..steps {
        let (name, id) = (format!("n{i}"), 2 + i);
        let set = |attribute: &str, value| Op::SetAttribute {
            dimension: dimension(),
            hierarchy: hierarchy(),
            element: name.clone(),
            attribute: attribute.into(),
            value: Some(value),
        };
        let cell = |cube: &str, at, value| Op::WriteCells {
            cube: cube.into(),
            cells: vec![CellWrite { coords: vec![id, at], value: CellValue::Number(value) }],
        };
        for op in [
            element("D", name.clone()),
            Op::AddEdge {
                dimension: dimension(),
                hierarchy: hierarchy(),
                parent: "All".into(),
                child: name.clone(),
                weight: 1.0,
            },
            set("Rate", AttrValue::Number(2.0)),
            cell("}ElementAttributes_D", 0, 3.0),
            set("Also", AttrValue::Text(format!("also {i}"))),
            cell("C0", 2, 4.0),
        ] {
            tx.execute(vec![op]).unwrap();
        }
        if reads {
            let model = tx.model();
            let got = model.read_cell(model.cube("C0").unwrap(), &[id, 1]).unwrap();
            assert_eq!(got, CellValue::Number(cubes as f64));
        }
    }
    tx.commit().unwrap();
    let s = stats::take();
    [s.rules_compiled, s.reaches_found, s.reach_cubes, s.structures_found, s.structure_dims]
}

#[test]
fn a_load_works_out_what_rules_lead_to_once() {
    for cubes in [5u64, 60] {
        let [compiled, reaches, gone_through, structures, dims] = load(cubes as usize, 100, false);
        let what = format!("{cubes} cubes: {compiled} {reaches} {gone_through} {structures} {dims}");
        // (Once for the cube written, all it leads to gone through.)
        assert!(compiled <= 1 && reaches <= 1 && gone_through < cubes, "{what}");
        // (At a write, whether rules give the cell: of its two dimensions.)
        assert!(structures <= 100 + 5 && dims <= 2 * structures, "{what}");
    }
}

/// Nor where each step reads through all of them: once a cube.
#[test]
fn a_load_that_reads_compiles_nothing_again() {
    for cubes in [5u64, 60] {
        let few = load(cubes as usize, 10, true);
        let many = load(cubes as usize, 100, true);
        assert_eq!((few[..3].to_vec(), many[0]), (many[..3].to_vec(), cubes), "{cubes} cubes: {few:?}, {many:?}");
        assert!(many[3] <= 100 * (cubes + 2) + 5 && many[4] <= 2 * many[3], "{cubes} cubes: {many:?}");
    }
}

/// Nor where rules give attributes of the dimension. Aliases among them are
/// those of the database's model: rules are compiled again once a transaction
/// is committed, not at every step of it.
#[test]
fn a_load_over_attributes_given_by_rules_compiles_nothing_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(5, dir.path());
    let give = |text: &str| Op::SetRules { cube: "}ElementAttributes_D".into(), rules: Some(text.into()) };
    let cell = |id: u32, value| Op::WriteCells {
        cube: "C0".into(),
        cells: vec![CellWrite { coords: vec![id, 2], value: CellValue::Number(value) }],
    };
    let read = |model: &saltydb_core::Model| {
        let got = model.read_cell(model.cube("C0").unwrap(), &[0, 1]).unwrap();
        assert_eq!(got, CellValue::Number(5.0));
    };
    db.execute(vec![give("['Rate'] = N: 2;")]).unwrap();
    let mut tx = db.begin();
    read(&tx.model());
    stats::take();
    for i in 0..50 {
        tx.execute(vec![element("D", format!("n{i}"))]).unwrap();
        tx.execute(vec![cell(2 + i, 4.0)]).unwrap();
        read(&tx.model());
    }
    tx.commit().unwrap();
    read(&db.model());
    assert_eq!(stats::take().rules_compiled, 0);

    db.execute(vec![give("['Also'] = S: IF(!D @= 'n1', 'first', '');")]).unwrap();
    read(&db.model());
    stats::take();
    let mut tx = db.begin();
    for i in 0..50 {
        tx.execute(vec![element("D", format!("o{i}"))]).unwrap();
        tx.execute(vec![cell(2 + i, 5.0)]).unwrap();
        read(&tx.model());
    }
    assert_eq!(stats::take().rules_compiled, 0);
    tx.commit().unwrap();
    (0..50).for_each(|_| read(&db.model()));
    // (And those that give the alias.)
    assert_eq!(stats::take().rules_compiled, 6);
}

/// Loads of one transaction an element, as a client's calls are, find nothing
/// out again either.
#[test]
fn elements_added_a_transaction_each_compile_nothing_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(30, dir.path());
    let step = |i: u32| {
        db.execute(vec![element("D", format!("n{i}"))]).unwrap();
        let cells = vec![CellWrite { coords: vec![2 + i, 2], value: CellValue::Number(4.0) }];
        db.execute(vec![Op::WriteCells { cube: "C0".into(), cells }]).unwrap();
    };
    step(0);
    stats::take();
    (1..50).for_each(step);
    let s = stats::take();
    assert_eq!((s.rules_compiled, s.reaches_found), (0, 0));
}

/// A reader of the model as it is and a load that goes on in a transaction
/// take turns: neither has the other's rules compiled again.
#[test]
fn a_reader_beside_a_load_compiles_nothing_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(5, dir.path());
    let (model, mut tx) = (db.model(), db.begin());
    let read = || model.read_cell(model.cube("C0").unwrap(), &[0, 1]).unwrap();
    read();
    stats::take();
    for i in 0..100u32 {
        tx.execute(vec![element("D", format!("n{i}"))]).unwrap();
        let cells = vec![CellWrite { coords: vec![2 + i, 2], value: CellValue::Number(4.0) }];
        tx.execute(vec![Op::WriteCells { cube: "C0".into(), cells }]).unwrap();
        assert_eq!(read(), CellValue::Number(5.0));
    }
    assert_eq!(stats::take().rules_compiled, 0);
}
