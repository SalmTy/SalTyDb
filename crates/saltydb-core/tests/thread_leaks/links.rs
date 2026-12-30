//! What a cube's rules lead to, and the rules compiled, are kept while
//! elements are added, attributes set and cells written, also from one model
//! to the next: by which cubes and rules there are and by what the rules ask
//! of the dimensions. Each test here is of one of those parts: a model that
//! differs from the one before in it alone is read as it is. (Left out of
//! the key, each fails.)

use crate::kit::{clean, edge, open, read, rules, sandbox_write, seen_in, write, Kit};
use saltydb_core::rules::stats;
use saltydb_core::{AttributeKind, ElementType, Model, Op, Transaction};

fn element(dimension: &str, name: &str) -> Op {
    let hierarchy = String::new();
    Op::AddElement { dimension: dimension.into(), hierarchy, name: name.into(), element_type: ElementType::Numeric }
}

fn dimension(name: &str, elements: &[&str]) -> Vec<Op> {
    let mut ops = vec![Op::CreateDimension { name: name.into() }];
    ops.extend(elements.iter().map(|e| element(name, e)));
    ops
}

fn cube(name: &str, dimensions: &[&str]) -> Op {
    Op::CreateCube { name: name.into(), dimensions: dimensions.iter().map(ToString::to_string).collect() }
}

fn delete(name: &str) -> Op {
    Op::DeleteCube { name: name.into() }
}

fn alias(element: &str, name: &str) -> Op {
    Op::SetAttribute {
        dimension: "Q".into(),
        hierarchy: String::new(),
        element: element.into(),
        attribute: "Also".into(),
        value: (!name.is_empty()).then(|| saltydb_core::AttrValue::Text(name.into())),
    }
}

/// Does `ops` in a transaction, one after another, looks at its model and
/// rolls it back.
fn given_up<R>(kit: &Kit, ops: Vec<Op>, look: impl FnOnce(&mut Transaction, &Model) -> R) -> R {
    let mut tx = kit.db.begin();
    ops.into_iter().for_each(|op| tx.execute(vec![op]).unwrap());
    let model = tx.model();
    look(&mut tx, &model)
}

/// A cube that rules name and that is not there is made: in a transaction
/// given up, and then for good. Its cells are followed from then on.
#[test]
fn a_cube_rules_name_is_there_once_it_is_made() {
    let kit = open("Made", &["q1", "q2"], &["X", "Z"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y', !Q, 'v') + DB('Z', !Q, 'v') * 10;")]);
    kit.put("Z", ["q1", "v"], 1.0);
    assert_eq!(kit.query("X", ["QT", "w"]), 10.0);
    let there = given_up(&kit, vec![cube("Y", &["Q", "M"])], |tx, model| {
        tx.execute(vec![write(model, "Y", ["q1", "v"], 5.0)]).unwrap();
        read(&tx.model(), "X", ["QT", "w"])
    });
    assert_eq!(there, 15.0);
    assert_eq!(kit.query("X", ["QT", "w"]), 10.0);
    kit.run(vec![cube("Y", &["Q", "M"])]);
    for v in [2.0, 3.0] {
        kit.put("Y", ["q1", "v"], v);
        assert_eq!(kit.query("X", ["QT", "w"]), 10.0 + v);
    }
    // One goes as the other comes, over the same dimensions: which is there
    // is another now.
    kit.run(vec![delete("Y")]);
    assert_eq!(kit.query("X", ["QT", "w"]), 10.0);
    kit.run(vec![delete("Z"), cube("Y", &["Q", "M"])]);
    kit.put("Y", ["q2", "v"], 4.0);
    assert_eq!(kit.query("X", ["QT", "w"]), 4.0);
    clean();
}

/// A cube before the one read goes, in a transaction given up and for good:
/// the others move up, and the rules read the one they name.
#[test]
fn a_cube_is_found_where_it_is_after_another_goes() {
    let kit = open("Places", &["q1"], &["A", "B", "Y", "Z", "X"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y', !Q, 'v');")]);
    let mut value = 0.0;
    let mut follow = |kit: &Kit| {
        for _ in 0..3 {
            value += 1.0;
            kit.put("Y", ["q1", "v"], value);
            assert_eq!(kit.query("X", ["QT", "w"]), value);
        }
    };
    follow(&kit);
    assert_eq!(given_up(&kit, vec![delete("A")], |_, model| read(model, "X", ["QT", "w"])), 3.0);
    follow(&kit);
    kit.run(vec![delete("B")]);
    follow(&kit);
    clean();
}

/// A cube made again over one dimension more, which the rules know from
/// elsewhere: they name one element more than it had, which they pass over, and
/// need it now.
#[test]
fn a_cube_made_again_over_other_dimensions_is_read_by_them() {
    let kit = open("Over", &["q1", "q2"], &["Y"]);
    let mut ops = dimension("P", &["p1"]);
    ops.push(cube("X", &["Q", "P", "M"]));
    ops.push(rules("X", "['w'] = N: DB('Y', !Q, 'v', !P) + 1;"));
    kit.run(ops);
    kit.put("Y", ["q1", "v"], 6.0);
    let get = |model: &Model| {
        let cube = model.cube("X").unwrap();
        let at = model.resolve(cube, &["q1", "p1", "w"].map(saltydb_core::ElementSpec::from)).unwrap();
        model.read_cell(cube, &at).unwrap()
    };
    let number = saltydb_core::CellValue::Number;
    assert_eq!(get(&kit.db.model()), number(7.0));
    let again = vec![delete("Y"), cube("Y", &["Q", "M", "P"])];
    let written = |model: &Model| {
        let at = model.resolve(model.cube("Y").unwrap(), &["q1", "v", "p1"].map(saltydb_core::ElementSpec::from));
        let cells = vec![saltydb_core::CellWrite { coords: at.unwrap(), value: number(9.0) }];
        vec![Op::WriteCells { cube: "Y".into(), cells }]
    };
    let there = given_up(&kit, again.clone(), |tx, model| {
        tx.execute(written(model)).unwrap();
        get(&tx.model())
    });
    assert_eq!(there, number(10.0));
    assert_eq!(get(&kit.db.model()), number(7.0));
    kit.run(again);
    assert_eq!(get(&kit.db.model()), number(1.0));
    kit.run(written(&kit.db.model()));
    assert_eq!(get(&kit.db.model()), number(10.0));
    clean();
}

/// Rules that name an element that is not there do not hold; they do once it
/// is added, and in a transaction that adds it alone where it is given up.
/// What those rules lead to is followed as soon as they hold.
#[test]
fn rules_hold_once_the_element_they_name_is_added() {
    let kit = open("Named", &["q1", "q2"], &["X", "Y", "Z"]);
    kit.run(vec![
        rules("X", "['w'] = N: DB('Y', !Q, 'v');"),
        rules("Y", "['v'] = N: DB('Z', !Q, 'v') + 1;\n['n1', 'w'] = N: 3;"),
    ]);
    kit.put("Y", ["q1", "v"], 100.0);
    kit.put("Z", ["q1", "v"], 1.0);
    assert_eq!(kit.query("X", ["q1", "w"]), 100.0);
    for other in ["m1", "n1", "m2", "N 1"] {
        let got = given_up(&kit, vec![element("Q", other)], |_, model| read(model, "X", ["q1", "w"]));
        assert_eq!(got, if other.starts_with('m') { 100.0 } else { 2.0 }, "{other}");
        assert_eq!(kit.query("X", ["q1", "w"]), 100.0, "{other}");
    }
    kit.run(vec![element("Q", "n1")]);
    for z in [4.0, 5.0] {
        kit.put("Z", ["q1", "v"], z);
        assert_eq!(kit.query("X", ["q1", "w"]), z + 1.0);
    }
    clean();
}

/// Two transactions that each add an element, as many as each other: what is
/// known of the names of one is not taken for the other's. (Only the second
/// adds the name the rules ask for.)
#[test]
fn a_dimension_changed_twice_from_one_state_is_two_dimensions() {
    let kit = open("Twice", &["q1"], &["X"]);
    kit.run(vec![rules("X", "['n1', 'w'] = N: 3;\n['w'] = N: 1;")]);
    assert_eq!(kit.query("X", ["q1", "w"]), 0.0);
    for more in 0..3 {
        let with = |name: &str| {
            let mut ops = vec![element("Q", name)];
            ops.extend((0..more).map(|i| element("Q", &format!("o{i}"))));
            given_up(&kit, ops, |_, model| read(model, "X", ["q1", "w"]))
        };
        assert_eq!([with("m1"), with("n1"), with("m1")], [0.0, 1.0, 0.0], "{more}");
    }
    clean();
}

/// More elements than a dimension keeps the names of, the one the rules ask
/// for the first of them, or the last.
#[test]
fn an_element_named_by_rules_is_seen_among_many() {
    for at in [0, 99] {
        let kit = open("Many", &["q1"], &["X"]);
        kit.run(vec![rules("X", "['n1', 'w'] = N: 3;\n['w'] = N: 1;")]);
        assert_eq!(kit.query("X", ["q1", "w"]), 0.0);
        let ops = (0..100).map(|i| element("Q", &if i == at { "n1".into() } else { format!("o{i}") })).collect();
        assert_eq!(given_up(&kit, ops, |_, model| read(model, "X", ["n1", "w"])), 3.0);
        assert_eq!(kit.query("X", ["q1", "w"]), 0.0);
        clean();
    }
}

/// An alias the rules name, given to one element, to another, and to none; as
/// the operation and as a cell of the attribute cube; and a name with its
/// hierarchy before it.
#[test]
fn an_alias_rules_name_means_the_element_that_has_it() {
    let kit = open("Aliased", &["q1", "q2"], &["X"]);
    kit.run(vec![
        Op::AddAttribute { dimension: "Q".into(), name: "Also".into(), kind: AttributeKind::Alias },
        rules("X", "['Q':'Q:first', 'w'] = N: 3;\n['w'] = N: 1;"),
    ]);
    let both = |model: &Model| ["q1", "q2"].map(|q| read(model, "X", [q, "w"]));
    let now = || both(&kit.db.model());
    assert_eq!(now(), [0.0, 0.0]);
    assert_eq!(given_up(&kit, vec![alias("q1", "first")], |_, m| both(m)), [3.0, 1.0]);
    assert_eq!(now(), [0.0, 0.0]);
    kit.run(vec![alias("q2", "first")]);
    assert_eq!(now(), [1.0, 3.0]);
    let moved = given_up(&kit, vec![alias("q2", ""), alias("q1", "First")], |_, m| both(m));
    assert_eq!((moved, now()), ([3.0, 1.0], [1.0, 3.0]));
    // (As a cell: the text written over it takes the name away.)
    let model = kit.db.model();
    let Op::WriteCells { cube, mut cells } = write(&model, crate::keys::RATES, ["q2", "Also"], 0.0) else {
        unreachable!()
    };
    cells[0].value = saltydb_core::CellValue::String("second".into());
    let renamed = vec![Op::WriteCells { cube, cells }];
    assert_eq!((given_up(&kit, renamed.clone(), |_, m| both(m)), now()), ([0.0, 0.0], [1.0, 3.0]));
    kit.run(renamed);
    assert_eq!(now(), [0.0, 0.0]);
    clean();
}

/// Where rules give the aliases, an element added has one that nobody gave it:
/// the rules that name it find it.
#[test]
fn an_alias_given_by_rules_comes_with_an_element() {
    let kit = open("Aliases", &["q1"], &["X"]);
    kit.run(vec![
        Op::AddAttribute { dimension: "Q".into(), name: "Also".into(), kind: AttributeKind::Alias },
        rules(crate::keys::RATES, "['Also'] = S: IF(!Q @= 'n1', 'first', '');"),
        rules("X", "['first', 'w'] = N: 3;\n['w'] = N: 1;"),
    ]);
    assert_eq!(kit.query("X", ["q1", "w"]), 0.0);
    kit.run(vec![element("Q", "m1")]);
    assert_eq!(kit.query("X", ["q1", "w"]), 0.0);
    kit.run(vec![element("Q", "n1")]);
    assert_eq!(["q1", "n1"].map(|q| kit.query("X", [q, "w"])), [1.0, 3.0]);
    clean();
}

/// Q with an alias that `given` gives, and cubes X, whose rules name one, W,
/// which reads X, and T, which nothing reads yet.
fn aliased(name: &str, given: &str) -> Kit {
    let kit = open(name, &["q1"], &["X", "W", "T"]);
    kit.run(vec![
        Op::AddAttribute { dimension: "Q".into(), name: "Also".into(), kind: AttributeKind::Alias },
        rules(crate::keys::RATES, given),
        rules("X", "['first', 'w'] = N: 3;\n['w'] = N: 1;"),
        rules("W", "['w'] = N: DB('X', !Q, 'w') * 10;"),
    ]);
    assert_eq!(kit.query("W", ["QT", "w"]), 0.0);
    kit
}

/// The aliases rules give are those of the database's model: rules compiled
/// in the transaction that adds the element do not find its alias, and do
/// once it is committed, whatever had them compiled meanwhile.
#[test]
fn an_alias_given_by_rules_is_found_after_the_transaction_that_brings_it() {
    let given = "['Also'] = S: IF(!Q @= 'n1', 'first', '');";
    for how in ["written", "read", "at once", "rules too"] {
        let kit = aliased("Brought", if how == "rules too" { "['Also'] = S: '';" } else { given });
        let mut tx = kit.db.begin();
        let mut start = vec![element("Q", "n1"), edge("QT", "n1", 1.0)];
        if how == "rules too" {
            start.push(rules(crate::keys::RATES, given));
            start.push(rules("X", "['w'] = N: IF(!Q @= 'q1', 1, 0);\n['first', 'x'] = N: 3;\n['x'] = N: 1;"));
        }
        if how == "at once" {
            // (Its number is the next: QT, q1, n1.)
            let cells =
                vec![saltydb_core::CellWrite { coords: vec![2, 0], value: saltydb_core::CellValue::Number(5.0) }];
            start.push(Op::WriteCells { cube: "X".into(), cells });
        }
        tx.execute(start).unwrap();
        if how != "at once" {
            let model = tx.model();
            read(&model, "W", ["QT", "w"]);
            if how != "read" {
                tx.execute(vec![write(&model, "X", ["n1", "v"], 5.0)]).unwrap();
            }
        }
        tx.commit().unwrap();
        let at = if how == "rules too" { "x" } else { "w" };
        assert_eq!(["q1", "n1"].map(|q| kit.query("X", [q, at])), [1.0, 3.0], "{how}");
        assert_eq!(kit.query("W", ["QT", "w"]), if how == "rules too" { 10.0 } else { 40.0 }, "{how}");
        clean();
    }
}

/// Rules that hold before and after, by an alias that goes from one element
/// to another with one added: read in the transaction, they still mean the
/// one that has it once it is committed; and the totals kept go with them.
#[test]
fn an_alias_given_by_rules_that_moves_is_followed_after_the_transaction() {
    let given = "['Also'] = S: IF(!Q @= 'n1', 'first', IF(!Q @= 'q1' & DIMIX('Q', 'n1') = 0, 'first', ''));";
    let kit = open("Moves", &["q1"], &["X", "W"]);
    kit.run(vec![
        Op::AddAttribute { dimension: "Q".into(), name: "Also".into(), kind: AttributeKind::Alias },
        rules(crate::keys::RATES, given),
    ]);
    kit.run(vec![rules("X", "['first', 'w'] = N: 3;\n['w'] = N: 1;"), rules("W", "['w'] = N: DB('X', !Q, 'w') * 10;")]);
    assert_eq!((kit.query("X", ["q1", "w"]), kit.query("W", ["QT", "w"])), (3.0, 30.0));
    let mut tx = kit.db.begin();
    tx.execute(vec![element("Q", "n1"), edge("QT", "n1", 1.0)]).unwrap();
    let model = tx.model();
    read(&model, "W", ["QT", "w"]);
    tx.execute(vec![write(&model, "X", ["n1", "v"], 5.0)]).unwrap();
    tx.commit().unwrap();
    assert_eq!(["q1", "n1"].map(|q| kit.query("X", [q, "w"])), [1.0, 3.0]);
    assert_eq!((kit.query("W", ["q1", "w"]), kit.query("W", ["QT", "w"])), (10.0, 40.0));
    clean();
}

/// An alias that comes from a cell of another cube, written later: the rules
/// that name it find it at the next change of the model, of whatever kind.
#[test]
fn an_alias_given_by_rules_from_a_cell_is_found_at_the_next_model() {
    let kit = aliased("Cells", "['Also'] = S: IF(!Q @= 'q1' & DB('T', !Q, 'v') > 0, 'first', '');");
    kit.put("T", ["q1", "v"], 1.0);
    kit.run(vec![Op::CreateDimension { name: "Other".into() }]);
    assert_eq!((kit.query("X", ["q1", "w"]), kit.query("W", ["QT", "w"])), (3.0, 30.0));
    clean();
}

/// A sandbox with changed cells is looked at with each new model just before
/// that is published: rules compiled there do not know its aliases yet, and
/// are not those of its readers (also where their cubes are worked out).
#[test]
fn an_alias_given_by_rules_is_found_beside_a_sandbox() {
    for reads in ["", " + DB('' | 'T', !Q, 'v')"] {
        let kit = aliased("Beside", "['Also'] = S: IF(!Q @= 'n1', 'first', '');");
        kit.run(vec![rules("X", &format!("['first', 'w'] = N: 3{reads};\n['w'] = N: 1{reads};"))]);
        kit.sandbox("rowan", "Plan");
        kit.run(vec![sandbox_write(&kit.db.model(), "rowan", "Plan", "X", ["q1", "v"], 5.0)]);
        kit.run(vec![element("Q", "n1")]);
        assert_eq!(["q1", "n1"].map(|q| kit.query("X", [q, "w"])), [1.0, 3.0], "{reads}");
        clean();
    }
}

/// A name after a `!` may hold an operator where the cube has that dimension:
/// what such rules lead to is told by the cube's dimensions as well.
#[test]
fn rules_that_name_a_dimension_with_an_operator_lead_where_they_do() {
    let kit = open("Hyphen", &["q1"], &[]);
    let set = |text: &str| kit.run(vec![rules("Y", text)]);
    let mut ops = dimension("Cost-Center", &["c1", "c2"]);
    ops.extend(["X", "Y"].map(|name| cube(name, &["Cost-Center", "M"])));
    ops.push(rules("X", "['w'] = N: DB('Y', !Cost-Center, 'w') * 10;"));
    kit.run(ops);
    for step in 1..4 {
        set(&format!("['w'] = N: {step};"));
        assert_eq!(["c1", "c2"].map(|c| kit.query("X", [c, "w"])), [f64::from(step) * 10.0; 2]);
    }
    kit.run(vec![rules("Y", ""), write(&kit.db.model(), "Y", ["c2", "w"], 7.0)]);
    assert_eq!(["c1", "c2"].map(|c| kit.query("X", [c, "w"])), [0.0, 70.0]);
    kit.run(vec![delete("Y")]);
    assert_eq!(kit.query("X", ["c2", "w"]), 0.0);
    clean();
}

/// A condition of a cube the rules read that goes by the cells of a third:
/// one that goes from one value to another there makes a cell where there was
/// none, and it is among those listed for the first, and in its totals.
#[test]
fn a_condition_two_cubes_away_follows_the_cells_it_reads() {
    let kit = open("Below", &["q1", "q2"], &["X", "Y", "T"]);
    kit.run(vec![
        rules("X", "['w'] = N: IF(DB('Y', !Q, 'w') > 0, DB('Y', !Q, 'w') ^ 2, 0);"),
        rules("Y", "['w'] = N: MAX(0, ['v'] - DB('T', !Q, 'v') - 2);"),
    ]);
    kit.put("T", ["q1", "v"], 5.0);
    kit.put("T", ["q2", "v"], 5.0);
    kit.put("Y", ["q2", "v"], 9.0);
    // (Elements 1 and 2 of Q, 1 of M.)
    let listed = || {
        let (model, mut found) = (kit.db.model(), Vec::new());
        let region = [vec![1, 2], vec![1]].map(|ids| ids.into_iter().collect());
        let each = &mut |cells: &[u32]| {
            found.extend(cells.chunks(2).map(|c| c[0]));
            Ok(())
        };
        assert!(saltydb_core::rules::nonempty_leaves(&model, model.cube("X").unwrap(), &region, each).unwrap());
        found.contains(&1)
    };
    assert_eq!((kit.query("X", ["QT", "w"]), listed()), (4.0, false));
    kit.put("T", ["q1", "v"], -7.0);
    assert!(listed(), "the cell of q1 is not listed");
    assert_eq!(kit.query("X", ["QT", "w"]), 29.0);
    clean();
}

/// An element the rules read as a leaf becomes a total: its name and number
/// stay, what it is does not.
#[test]
fn an_element_that_becomes_a_total_is_read_as_one() {
    let kit = open("Totals", &["q1"], &["X"]);
    kit.run(vec![rules("X", "['w'] = N: 2;\n['x'] = N: ['v'] * 10;")]);
    kit.put("X", ["q1", "v"], 5.0);
    assert_eq!(kit.query("X", ["QT", "x"]), 50.0);
    let under = Op::AddEdge {
        dimension: "M".into(),
        hierarchy: String::new(),
        parent: "v".into(),
        child: "w".into(),
        weight: 1.0,
    };
    let seen = given_up(&kit, vec![under.clone()], |_, model| {
        stats::take();
        (read(model, "X", ["QT", "x"]), stats::take().rules_compiled)
    });
    // (Compiled for what the element is now: told as a leaf, it is read from
    // where leaves are stored wherever that is quicker.)
    assert_eq!(seen, (20.0, 1));
    assert_eq!(kit.query("X", ["QT", "x"]), 50.0);
    kit.run(vec![under]);
    assert_eq!(kit.query("X", ["QT", "x"]), 20.0);
    clean();
}

/// Rules that work out which dimension's attribute they read go by whether
/// any attribute is given by rules: those of a dimension they do not name.
#[test]
fn attributes_given_by_rules_are_read_from_them_once_they_are() {
    let kit = open("Given", &["q1"], &["X"]);
    let mut ops = dimension("P", &["p1"]);
    ops.push(Op::AddAttribute { dimension: "P".into(), name: "Tag".into(), kind: AttributeKind::String });
    ops.push(rules("X", "['w'] = N: LONG(ATTRS('' | 'P', 'p1', 'Tag')) + 1;"));
    kit.run(ops);
    kit.put("}ElementAttributes_P", ["p1", "Tag"], 12.0);
    let given = rules("}ElementAttributes_P", "['Tag'] = S: 'abcde';");
    assert_eq!(kit.query("X", ["q1", "w"]), 3.0);
    assert_eq!(given_up(&kit, vec![given.clone()], |_, model| read(model, "X", ["q1", "w"])), 6.0);
    assert_eq!(kit.query("X", ["q1", "w"]), 3.0);
    kit.run(vec![given]);
    stats::take();
    assert_eq!(kit.query("X", ["q1", "w"]), 6.0);
    // (Those of the attribute, and those that read it: as a value that may
    // change with any cell from now on.)
    assert_eq!(stats::take().rules_compiled, 2);
    kit.run(vec![rules("}ElementAttributes_P", "")]);
    assert_eq!(kit.query("X", ["q1", "w"]), 3.0);
    clean();
}

/// Rules that work out the name of a cube may read the clock as soon as any
/// rules do: once such are set, and not before.
#[test]
fn rules_that_may_read_any_cube_read_the_clock_once_rules_do() {
    let kit = open("Ticks", &["q1"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('' | 'Y', !Q, 'v');"), rules("Y", "['v'] = N: 4;")]);
    assert_eq!(kit.query("X", ["QT", "w"]), 4.0);
    kit.run(vec![rules("Y", "['v'] = N: NOW();")]);
    let was = kit.query("X", ["QT", "w"]);
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_ne!(kit.query("X", ["QT", "w"]), was, "the clock stands still");
    clean();
}

/// Works by chance on a model of twelve cubes whose rules lead to each other,
/// name elements that come and go and cubes that do, and work names out: on
/// two databases of the same names in turns, in transactions committed, given
/// up or failed half way. What each model shows (the database's, the
/// transaction's, a sandbox's) is what a database shows that did nothing else
/// than what stands, on a thread of its own.
mod by_chance {
    use super::*;

    const CUBES: usize = 12;
    const NAMES: [&str; 7] = ["q1", "q2", "q3", "n1", "n2", "n3", "a1"];
    const MEASURES: [&str; 4] = ["v", "w", "x", "k1"];

    struct Chance(u64);

    impl Chance {
        fn of(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    fn first() -> Vec<Op> {
        let mut ops = vec![
            Op::AddAttribute { dimension: "Q".into(), name: "Rate".into(), kind: AttributeKind::Numeric },
            Op::AddAttribute { dimension: "Q".into(), name: "Also".into(), kind: AttributeKind::Alias },
            Op::CreateSandbox { owner: "rowan".into(), name: "Plan".into() },
        ];
        ops.extend((0..CUBES).map(|c| rules(&format!("C{c}"), &text(c, c))));
        ops
    }

    fn fresh(name: &str) -> Kit {
        let cubes: Vec<String> = (0..CUBES).map(|c| format!("C{c}")).collect();
        open(name, &["q1", "q2", "q3"], &cubes.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// Rules of cube `c`, which read cubes after it alone.
    fn text(c: usize, by: usize) -> String {
        let next = |n: usize| c + 1 + n % (CUBES - c - 1).max(1);
        let read = match by % 7 {
            _ if c + 1 == CUBES => "['v'] * 2".to_string(),
            0 => format!("DB('C{}', !Q, 'v')", next(by)),
            1 => format!("DB('C{}', !Q, 'w') + DB('C{}', 'QT', 'v')", next(by), next(by / 7)),
            2 => format!("DB('C{}', 'n1', 'w') + ['v']", next(by)),
            3 => format!("DB('C{}', !Q, 'w') * ATTRN('Q', !Q, 'Rate')", next(by)),
            4 => format!("DB('C' | '{}', !Q, 'w')", next(by)),
            5 => format!("IF(['v'] > 20, DB('C{}', 'a1', 'w'), 1)", next(by)),
            _ => format!("DB('C{}', 'QT', 'w')", next(by)),
        };
        let own = ["", "['n2', 'w'] = N: 3;\n", "['a1', 'w'] = N: 4;\n", "['k1'] = N: ['w'] + 1;\n"][by / 7 % 4];
        format!("{own}['w'] = N: {read};\n['x'] = N: IF(['QT','w'] > 1000000000, 1, CONTINUE);")
    }

    fn change(model: &Model, chance: &mut Chance) -> Option<Op> {
        let q = NAMES[chance.of(NAMES.len() - 1)];
        let c = chance.of(CUBES);
        let name = format!("C{c}");
        let value = (1 + chance.of(40)) as f64;
        let cell = |cube: &str, at: [&str; 2]| {
            let on = model.cube(cube).ok()?;
            model.resolve(on, &at.map(saltydb_core::ElementSpec::from)).ok()?;
            Some(write(model, cube, at, value))
        };
        Some(match chance.of(14) {
            0 | 1 => element("Q", ["n1", "n2", "n3"][chance.of(3)]),
            2 => Op::DeleteElement { dimension: "Q".into(), hierarchy: String::new(), name: q.into() },
            3 => edge("QT", q, value),
            4 => cell(crate::keys::RATES, [q, "Rate"])?,
            5 => alias(q, ["a1", "a2", ""][chance.of(3)]),
            6 | 7 => rules(&name, &text(c, chance.of(28))),
            8 => delete(&name),
            9 => cube(&name, &["Q", "M"]),
            10 => element("M", "k1"),
            11 => match cell(&name, [q, "v"])? {
                Op::WriteCells { cube, cells } => {
                    Op::SandboxWrite { owner: "rowan".into(), name: "Plan".into(), cube, cells }
                }
                _ => unreachable!(),
            },
            12 => cell(&name, [q, "x"])?,
            _ => cell(&name, [q, "v"])?,
        })
    }

    /// The cells of a few cubes, by name, or why there are none.
    fn shown(model: &Model, asked: &[(usize, usize, usize)]) -> Vec<String> {
        let one = |&(c, q, m): &(usize, usize, usize)| {
            let cube = model.cube(&format!("C{c}")).map_err(|e| e.to_string())?;
            let at = [["QT"].iter().chain(&NAMES).nth(q).unwrap(), MEASURES[m]];
            let at = model.resolve(cube, &at.map(saltydb_core::ElementSpec::from)).map_err(|e| e.to_string())?;
            model.read_cell(cube, &at).map(|v| format!("{v:?}")).map_err(|e| e.to_string())
        };
        asked.iter().map(|a| one(a).unwrap_or_else(|e| e)).collect()
    }

    fn check(model: &std::sync::Arc<Model>, done: &[Op], chance: &mut Chance, what: &str) {
        let asked: Vec<_> = (0..12).map(|_| (chance.of(CUBES), chance.of(8), chance.of(4))).collect();
        let sandboxed = chance.of(3) == 0;
        let here = |m: &std::sync::Arc<Model>| match sandboxed {
            true => shown(&seen_in(m, "rowan", "Plan"), &asked),
            false => shown(m, &asked),
        };
        let alone = std::thread::scope(|s| {
            let alone = s.spawn(|| {
                let kit = fresh("Alone");
                kit.run(done.to_vec());
                here(&kit.db.model())
            });
            alone.join().unwrap()
        });
        assert_eq!(
            here(model),
            alone,
            "{what}: {asked:?}, in a sandbox: {sandboxed}, after {:#?}",
            &done[first().len()..]
        );
    }

    /// `given`: rules give the alias. It is found in the database's model
    /// alone: what a transaction shows is read, and has rules compiled, but
    /// is not what a database shows that has it all.
    fn run(seed: u64, steps: usize, given: bool) {
        let mut chance = Chance(seed);
        let kits = [fresh("East"), fresh("West")];
        let mut start = first();
        if given {
            start.push(rules(crate::keys::RATES, "['Also'] = S: IF(!Q @= 'n1' % !Q @= 'n3', 'a1', CONTINUE);"));
        }
        let mut done = [start.clone(), start.clone()];
        kits.iter().for_each(|k| k.run(start.clone()));
        for step in 0..steps {
            let what = format!("seed {seed}, step {step}");
            let of = chance.of(2);
            let mut now = done[of].clone();
            let mut tx = kits[of].db.begin();
            for _ in 0..1 + chance.of(6) {
                let Some(op) = change(&tx.model(), &mut chance) else { continue };
                if chance.of(5) == 0 {
                    // (A set of which one fails: nothing of it is done.)
                    assert!(tx.execute(vec![op, delete("Nowhere")]).is_err());
                } else if tx.execute(vec![op.clone()]).is_ok() {
                    now.push(op);
                }
                if given {
                    let asked: Vec<_> = (0..6).map(|_| (chance.of(CUBES), chance.of(8), chance.of(4))).collect();
                    shown(&tx.model(), &asked);
                } else if chance.of(4) == 0 {
                    check(&tx.model(), &now, &mut chance, &format!("{what}, in the transaction"));
                }
            }
            match chance.of(3) {
                0 => drop(tx),
                _ => {
                    tx.commit().unwrap();
                    done[of] = now;
                }
            }
            clean();
            let of = chance.of(2);
            check(&kits[of].db.model(), &done[of], &mut chance, &what);
            clean();
        }
    }

    #[test]
    fn works_on_many_cubes_show_what_stands() {
        for seed in [5, 71, 606, 4_242, 90_001, 777_777] {
            run(seed, 40, false);
        }
    }

    #[test]
    fn works_on_many_cubes_show_what_stands_where_rules_give_aliases() {
        for seed in [6, 72, 607, 4_243, 90_002, 777_778] {
            run(seed, 40, true);
        }
    }
}
