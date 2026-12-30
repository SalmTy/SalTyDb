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

/// Where rules give the aliases that others name, those are compiled again
/// after a change of the model that the aliases may come from, and after no
/// other, nor by a write. (They were after every change: an element of another
/// dimension, a subset, a sandbox.)
#[test]
fn rules_over_given_aliases_are_compiled_again_where_those_may_change() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(2, dir.path());
    let rules = |cube: &str, text: &str| Op::SetRules { cube: cube.into(), rules: Some(text.into()) };
    let cube = |name: &str| Op::CreateCube { name: name.into(), dimensions: vec!["D".into(), "M".into()] };
    db.execute(vec![
        Op::CreateDimension { name: "E".into() },
        cube("Source"),
        cube("Named"),
        rules("}ElementAttributes_D", "['Also'] = S: IF(!D @= 'd0' & DB('Source', !D, 'v') > 0, 'first', '');"),
        rules("Named", "['first', 'w'] = N: 3;\n['w'] = N: 1;"),
    ])
    .unwrap();
    let write = |cube: &str, value| {
        let cells = vec![CellWrite { coords: vec![0, 0], value: CellValue::Number(value) }];
        db.execute(vec![Op::WriteCells { cube: cube.into(), cells }]).unwrap();
    };
    let compiled = |cell: f64| {
        let model = db.model();
        let got = model.read_cell(model.cube("Named").unwrap(), &[0, 1]).unwrap();
        assert_eq!(got, CellValue::Number(cell));
        stats::take().rules_compiled
    };
    ["Source", "C0", "Named"].into_iter().for_each(|cube| write(cube, 1.0));
    compiled(3.0);
    // What no alias comes from.
    let sandbox = || ("rowan".to_string(), "Plan".to_string());
    let subset = Op::CreateSubset {
        dimension: "D".into(),
        hierarchy: String::new(),
        name: "Some".into(),
        expression: None,
        elements: vec!["d0".into()],
    };
    let cells = vec![CellWrite { coords: vec![0, 2], value: CellValue::Number(5.0) }];
    for ops in [
        vec![element("E", "e0".into())],
        vec![element("E", "e1".into()), element("E", "e2".into())],
        vec![subset],
        vec![Op::CreateDimension { name: "F".into() }],
        vec![Op::CreateSandbox { owner: sandbox().0, name: sandbox().1 }],
        vec![Op::SandboxWrite { owner: sandbox().0, name: sandbox().1, cube: "Named".into(), cells }],
        vec![Op::DeleteSandbox { owner: sandbox().0, name: sandbox().1 }],
        vec![rules("C1", "['w'] = N: 7;")],
    ] {
        let what = format!("{ops:?}");
        db.execute(ops).unwrap();
        assert_eq!(compiled(3.0), 0, "{what}");
    }
    for cube in ["C0", "Named", "Source"] {
        write(cube, 2.0);
        assert_eq!(compiled(3.0), 0, "a write into {cube}");
    }
    // What one may come from: a cell of the cube they are read from, once the
    // model is another; an element of the dimension; the rules themselves.
    // (The rules that give the alias go on as they are, but for the last.)
    for (ops, cell, again) in [
        (vec![element("E", "e3".into())], 3.0, 1),
        (vec![element("E", "e4".into())], 3.0, 0),
        (vec![element("D", "d1".into())], 3.0, 1),
        (vec![rules("}ElementAttributes_D", "['Also'] = S: IF(!D @= 'd1', 'first', '');")], 1.0, 2),
        (vec![element("E", "e5".into())], 1.0, 0),
    ] {
        let what = format!("{ops:?}");
        db.execute(ops).unwrap();
        assert_eq!(compiled(cell), again, "{what}");
    }
}

/// A cube the aliases come from whose own rules name one has them compiled
/// for the work on the aliases and for its readers: neither takes the place
/// of the other, as cells of it are written.
#[test]
fn a_cube_aliases_come_from_keeps_its_rules_beside_the_work_on_them() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(1, dir.path());
    let rules = |cube: &str, text: &str| Op::SetRules { cube: cube.into(), rules: Some(text.into()) };
    db.execute(vec![
        rules("}ElementAttributes_D", "['Also'] = S: IF(!D @= 'd0' & DB('C0', !D, 'v') > 0, 'first', '');"),
        rules("C0", "['first', 'w'] = N: 3;\n['w'] = N: 1;"),
    ])
    .unwrap();
    let write = |value: f64| {
        let cells = vec![CellWrite { coords: vec![0, 0], value: CellValue::Number(value) }];
        db.execute(vec![Op::WriteCells { cube: "C0".into(), cells }]).unwrap();
    };
    let step = |value: f64| {
        write(value);
        let model = db.model();
        // (By the alias: worked out again, as what it comes from was written.)
        let d = model.dimension("D").unwrap();
        assert_eq!(d.lookup_default("first"), Some(0));
        assert_eq!(model.read_cell(model.cube("C0").unwrap(), &[0, 1]).unwrap(), CellValue::Number(3.0));
    };
    // (The write that gives the alias, and a change of the model after it.)
    write(1.0);
    db.execute(vec![Op::CreateDimension { name: "F".into() }]).unwrap();
    step(2.0);
    stats::take();
    (3..20).for_each(|n| step(f64::from(n)));
    assert_eq!(stats::take().rules_compiled, 0);
}

/// Where it cannot be told whether an alias has changed, rules that name one
/// are compiled again after every change of the model: aliases that go by the
/// clock, and by the cells of a shard that not every node of a cluster holds.
#[test]
fn rules_over_aliases_that_may_change_unseen_are_compiled_again() {
    let compiled = |given: &str, holders: Option<Vec<u64>>| {
        let dir = tempfile::tempdir().unwrap();
        let db = open(1, dir.path());
        let rules = |cube: &str, text: &str| Op::SetRules { cube: cube.into(), rules: Some(text.into()) };
        db.execute(vec![
            rules("}ElementAttributes_D", given),
            Op::CreateCube { name: "Named".into(), dimensions: vec!["D".into(), "M".into()] },
            rules("Named", "['first', 'w'] = N: 3;\n['w'] = N: 1;"),
        ])
        .unwrap();
        if let Some(on) = holders {
            let node = |id| saltydb_core::MemberNode { id, name: format!("n{id}"), address: String::new() };
            let nodes = vec![node(1), node(2)];
            let membership =
                saltydb_core::ClusterMembership { cluster: 1, next: 3, nodes, shards: vec![on], lost: Vec::new() };
            db.execute(vec![Op::SetClusterMembership { membership }]).unwrap();
        }
        let read = || {
            let model = db.model();
            let got = model.read_cell(model.cube("Named").unwrap(), &[0, 1]).unwrap();
            assert_eq!(got, CellValue::Number(3.0));
        };
        read();
        stats::take();
        db.execute(vec![Op::CreateDimension { name: "F".into() }]).unwrap();
        read();
        stats::take().rules_compiled
    };
    let by = |condition: &str| format!("['Also'] = S: IF(!D @= 'd0' & {condition}, 'first', '');");
    let (cells, clock) = (by("DB('C0', !D, 'v') = 0"), by("NOW() > 1"));
    assert_eq!(compiled(&cells, None), 0);
    assert_eq!(compiled(&cells, Some(vec![1, 2])), 0);
    assert!(compiled(&cells, Some(vec![1])) > 0);
    assert!(compiled(&clock, None) > 0);
}
