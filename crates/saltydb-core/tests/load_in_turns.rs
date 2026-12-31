//! What a load takes that adds elements, sets their attributes and writes
//! their cells in turn, in one transaction, as load processes do: in models
//! without rules, with rules over a chain of cubes, and with many cubes with
//! rules of which few use the dimension that changes. A line a case, the best
//! and the median of several runs; read of two builds in turn. Ignored
//! (performance measurement):
//! `cargo test --release -p saltydb-core --test load_in_turns -- --ignored --nocapture`.
//! `LOAD_STEPS` (1500), `LOAD_ROUNDS` (3) and `LOAD_ONLY` (part of a case's name).

/// The server binary's allocator.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use saltydb_core::config::SyncMode;
use saltydb_core::{AttrValue, AttributeKind, CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};
use saltydb_core::{Model, Transaction};
use std::sync::Arc;
use std::time::Instant;

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn element(dimension: &str, name: String) -> Op {
    let hierarchy = String::new();
    Op::AddElement { dimension: dimension.into(), hierarchy, name, element_type: ElementType::Numeric }
}

/// Cubes `C0` and on, the first `over` of them over dimension `D`, which
/// changes, and `M`; the others over `E` and `M`. Every one has rules; those
/// of `C0` lead to the first `reached`.
struct Shape {
    name: &'static str,
    cubes: usize,
    over: usize,
    reached: usize,
    rules: bool,
    /// Statements more in the rules of `C0`.
    long: usize,
}

const SHAPES: [Shape; 7] = [
    Shape { name: "no rules", cubes: 5, over: 5, reached: 0, rules: false, long: 0 },
    Shape { name: "chain of 5", cubes: 5, over: 5, reached: 5, rules: true, long: 0 },
    Shape { name: "chain of 5, 500 statements", cubes: 5, over: 5, reached: 5, rules: true, long: 500 },
    Shape { name: "30 cubes, 5 reached", cubes: 30, over: 3, reached: 5, rules: true, long: 0 },
    Shape { name: "30 cubes, all reached", cubes: 30, over: 3, reached: 30, rules: true, long: 0 },
    Shape { name: "200 cubes, 5 reached", cubes: 200, over: 3, reached: 5, rules: true, long: 0 },
    Shape { name: "200 cubes, all reached", cubes: 200, over: 3, reached: 200, rules: true, long: 0 },
];

fn open(shape: &Shape, dir: &std::path::Path) -> Arc<Database> {
    let mut config = DatabaseConfig::in_dir("Loads", dir);
    config.storage.sync_mode = SyncMode::Never;
    let db = Database::open(config).unwrap();
    let mut ops: Vec<Op> = ["D", "E", "M"].map(|d| Op::CreateDimension { name: d.into() }).into();
    ops.extend((0..200).flat_map(|i| [element("D", format!("d{i}")), element("E", format!("e{i}"))]));
    ops.extend((0..500).map(|i| element("M", format!("m{i}"))));
    ops.splice(3..3, ["v", "w", "x", "y"].map(|m| element("M", m.into())));
    for a in ["A1", "A2", "A3"] {
        ops.push(Op::AddAttribute { dimension: "D".into(), name: a.into(), kind: AttributeKind::Numeric });
    }
    let first = |c: usize| if c < shape.over { "D" } else { "E" };
    for c in 0..shape.cubes {
        ops.push(Op::CreateCube { name: format!("C{c}"), dimensions: vec![first(c).into(), "M".into()] });
    }
    db.execute(ops).unwrap();
    for c in (0..shape.cubes).filter(|_| shape.rules) {
        let next = if c + 1 == shape.reached || c + 1 == shape.cubes { None } else { Some(c + 1) };
        let mut text = match next {
            Some(n) if first(n) == first(c) => format!("['w'] = N: DB('C{n}', !{}, 'w') + 1;\n", first(c)),
            Some(n) => format!("['w'] = N: DB('C{n}', 'e1', 'w') + 1;\n"),
            None => "['w'] = N: ['v'] * 2;\n".to_string(),
        };
        // (What a write is asked about: whether the condition gives the cell.)
        text += "['y'] = N: IF(['w'] > 1000000, 1, CONTINUE);\n['x'] = N: ['v'] + ['w'];\n";
        if c < shape.over {
            text += "['v'] = N: IF(ATTRN('D', !D, 'A1') > 1000000, 1, CONTINUE);\n";
        }
        for i in (0..shape.long).filter(|_| c == 0) {
            text += &format!(
                "['m{i}'] = N: IF(['v'] > {i} & ATTRN('D', !D, 'A1') < 5, ['w'] * {i}, DB('C1', !D, 'm{i}'));\n"
            );
        }
        db.execute(vec![Op::SetRules { cube: format!("C{c}"), rules: Some(text) }]).unwrap();
    }
    db
}

#[derive(Clone, Copy, PartialEq)]
enum Attributes {
    None,
    Ordinary(usize),
    Cells(usize),
}

fn set_attributes(tx: &mut Transaction, name: &str, id: u32, how: Attributes) {
    match how {
        Attributes::None => {}
        Attributes::Ordinary(n) => {
            for a in 1..=n {
                let value = Some(AttrValue::Number(a as f64));
                let (dimension, element, attribute) = ("D".into(), name.to_string(), format!("A{a}"));
                tx.execute(vec![Op::SetAttribute { dimension, hierarchy: String::new(), element, attribute, value }])
                    .unwrap();
            }
        }
        Attributes::Cells(n) => {
            for a in 0..n as u32 {
                let cells = vec![CellWrite { coords: vec![id, a], value: CellValue::Number(f64::from(a + 1)) }];
                tx.execute(vec![Op::WriteCells { cube: "}ElementAttributes_D".into(), cells }]).unwrap();
            }
        }
    }
}

fn write(tx: &mut Transaction, id: u32) {
    tx.write_one("C0", vec![id, 0], CellValue::Number(f64::from(id)), false).unwrap();
}

fn read(model: &Model, id: u32) {
    let got = model.read_cell(model.cube("C0").unwrap(), &[id, 2]).unwrap();
    assert!(matches!(got, CellValue::Number(_)));
}

fn turns(db: &Arc<Database>, steps: usize, how: Attributes, reads: bool) {
    let mut tx = db.begin();
    for i in 0..steps {
        let (name, id) = (format!("n{i}"), 200 + i as u32);
        tx.execute(vec![element("D", name.clone())]).unwrap();
        set_attributes(&mut tx, &name, id, how);
        write(&mut tx, id);
        if reads {
            read(&tx.model(), id);
        }
    }
    tx.commit().unwrap();
}

fn elements_first(db: &Arc<Database>, steps: usize, how: Attributes) {
    let mut tx = db.begin();
    for i in 0..steps {
        let name = format!("n{i}");
        tx.execute(vec![element("D", name.clone())]).unwrap();
        set_attributes(&mut tx, &name, 200 + i as u32, how);
    }
    (0..steps).for_each(|i| write(&mut tx, 200 + i as u32));
    tx.commit().unwrap();
}

fn process(db: &Arc<Database>, steps: usize, dir: &std::path::Path) {
    let env = saltydb_ti::Env {
        file_root: dir.to_path_buf(),
        user: "admin".into(),
        max_depth: 16,
        security_access: true,
        acting: None,
        hash_password: None,
        verify_password: None,
        sandbox: None,
        hooks: None,
        allow_commands: false,
        commands_inherit_environment: false,
        files_anywhere: false,
        refuse: None,
    };
    let mut p = saltydb_ti::Process::new("Load");
    p.prolog = format!(
        "i = 0; WHILE(i < {steps}); e = 'n' | NumberToString(i); \
         DimensionElementInsertDirect('D', '', e, 'N'); AttrPutN(i, 'D', e, 'A2'); \
         CellPutN(i, 'C0', e, 'v'); i = i + 1; END;"
    );
    let out = saltydb_ti::execute_definition(db, &p, &[], &env).unwrap();
    assert_eq!(format!("{:?}", out.status), "CompletedSuccessfully", "{:?}", out);
}

#[test]
#[ignore = "performance measurement"]
fn elements_attributes_and_cells_in_turn() {
    type Load = (&'static str, fn(&Arc<Database>, usize, &std::path::Path));
    let loads: [Load; 9] = [
        ("element, cell", |db, n, _| turns(db, n, Attributes::None, false)),
        ("element, attribute, cell", |db, n, _| turns(db, n, Attributes::Ordinary(1), false)),
        ("element, 3 attributes, cell", |db, n, _| turns(db, n, Attributes::Ordinary(3), false)),
        ("element, attribute as a cell, cell", |db, n, _| turns(db, n, Attributes::Cells(1), false)),
        ("element, 3 attributes as cells, cell", |db, n, _| turns(db, n, Attributes::Cells(3), false)),
        ("element, attribute, cell, read", |db, n, _| turns(db, n, Attributes::Ordinary(1), true)),
        ("elements and attributes, then cells", |db, n, _| elements_first(db, n, Attributes::Ordinary(1))),
        ("elements and attributes as cells, then cells", |db, n, _| elements_first(db, n, Attributes::Cells(1))),
        ("a process", process),
    ];
    let (steps, rounds) = (setting("LOAD_STEPS", 1500), setting("LOAD_ROUNDS", 3));
    let only = std::env::var("LOAD_ONLY").unwrap_or_default();
    for shape in &SHAPES {
        for (name, load) in loads {
            let what = format!("{} | {name}", shape.name);
            if !what.contains(&only) {
                continue;
            }
            let mut ms: Vec<f64> = (0..rounds)
                .map(|_| {
                    let dir = tempfile::tempdir().unwrap();
                    let db = open(shape, dir.path());
                    let began = Instant::now();
                    load(&db, steps, dir.path());
                    began.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("LOAD | {what} | {steps} | {:.1}ms | {:.1}ms", ms[0], ms[ms.len() / 2]);
        }
    }
}

/// What a query takes after a change of the model, in models of few and many
/// cubes, each with rules of 500 statements over a dimension whose elements
/// rules give an alias, which every cube's rules name: a cell of one cube, and
/// one of each. (Run as the loads above; `LOAD_ONLY` picks cases here too.)
#[test]
#[ignore = "performance measurement"]
fn a_query_after_a_change_where_rules_give_aliases() {
    let only = std::env::var("LOAD_ONLY").unwrap_or_default();
    let rounds = setting("LOAD_ROUNDS", 3) * 7;
    for cubes in [5usize, 200] {
        for given in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let shape = Shape { name: "", cubes, over: cubes, reached: 0, rules: false, long: 0 };
            let db = open(&shape, dir.path());
            db.execute(vec![Op::AddAttribute {
                dimension: "D".into(),
                name: "Also".into(),
                kind: AttributeKind::Alias,
            }])
            .unwrap();
            let give = match given {
                true => Op::SetRules {
                    cube: "}ElementAttributes_D".into(),
                    rules: Some("['Also'] = S: IF(!D @= 'd7', 'first', '');".into()),
                },
                false => Op::SetAttribute {
                    dimension: "D".into(),
                    hierarchy: String::new(),
                    element: "d7".into(),
                    attribute: "Also".into(),
                    value: Some(AttrValue::Text("first".into())),
                },
            };
            db.execute(vec![give]).unwrap();
            for c in 0..cubes {
                let mut text = "['first', 'w'] = N: 3;\n['w'] = N: ['v'] * 2;\n".to_string();
                for i in 0..500 {
                    text += &format!("['m{i}'] = N: IF(['v'] > {i} & ATTRN('D', !D, 'A1') < 5, ['w'] * {i}, ['v']);\n");
                }
                db.execute(vec![Op::SetRules { cube: format!("C{c}"), rules: Some(text) }]).unwrap();
            }
            let query = |of: usize| {
                let model = db.model();
                for c in 0..of {
                    let got = model.read_cell(model.cube(&format!("C{c}")).unwrap(), &[7, 1]).unwrap();
                    assert_eq!(got, CellValue::Number(3.0));
                }
            };
            query(cubes);
            let changes: [(&str, fn(usize) -> Op); 4] = [
                ("nothing", |_| Op::WriteCells { cube: "C0".into(), cells: Vec::new() }),
                ("a cell written", |n| Op::WriteCells {
                    cube: "C0".into(),
                    cells: vec![CellWrite { coords: vec![3, 0], value: CellValue::Number(n as f64) }],
                }),
                ("an element of another dimension", |n| element("E", format!("x{n}"))),
                ("an element of the dimension", |n| element("D", format!("x{n}"))),
            ];
            let mut n = 0;
            for (change, op) in changes {
                for of in [1, cubes] {
                    let what = format!(
                        "{cubes} cubes, aliases {} | {change} | {of} read",
                        if given { "given by rules" } else { "written" }
                    );
                    if !what.contains(&only) {
                        continue;
                    }
                    let mut ms: Vec<f64> = (0..rounds)
                        .map(|_| {
                            n += 1;
                            db.execute(vec![op(n)]).unwrap();
                            let began = Instant::now();
                            query(of);
                            let took = began.elapsed().as_secs_f64() * 1e3;
                            query(cubes);
                            took
                        })
                        .collect();
                    ms.sort_by(f64::total_cmp);
                    println!("QUERY | {what} | {:.4} ms each | {:.4} ms each", ms[0], ms[ms.len() / 2]);
                }
            }
        }
    }
}
