//! Aliases that rules give are worked out from cells and rules of the
//! database's model, on the thread of whoever looks one up: what is compiled
//! and read on the way does not know them yet, and nobody else is given it;
//! and a model is published with its own aliases, to its sandboxes too.

use crate::kit::{clean, edge, open, read, rules, sandbox_write, seen_in, Kit};
use saltydb_core::{AttributeKind, ElementType, Op};

fn element(name: &str) -> Op {
    let (dimension, hierarchy) = ("Q".into(), String::new());
    Op::AddElement { dimension, hierarchy, name: name.into(), element_type: ElementType::Numeric }
}

/// Q (q1, q2) with an alias attribute that `given` gives, and cubes X, Y and Z.
fn aliased(name: &str, given: &str) -> Kit {
    let kit = open(name, &["q1", "q2"], &["X", "Y", "Z"]);
    kit.run(vec![
        Op::AddAttribute { dimension: "Q".into(), name: "Also".into(), kind: AttributeKind::Alias },
        rules(crate::keys::RATES, given),
    ]);
    kit
}

/// The alias comes from a cell of Y, whose own rules name it: Y compiled to
/// work the aliases out does not find it, and is not what the readers of Y
/// are given, nor are the totals worked out so.
#[test]
fn rules_compiled_to_work_an_alias_out_are_not_those_of_their_cube() {
    for source in ["DB('Y', !Q, 'v') > 0", "DB('Y', !Q, 'v') > 0 & DB('Y', 'QT', 'w') < 1000"] {
        let kit = aliased("Within", &format!("['Also'] = S: IF(!Q @= 'q1' & {source}, 'first', '');"));
        kit.put("Y", ["q1", "v"], 1.0);
        kit.run(vec![
            rules("X", "['first', 'w'] = N: 5;\n['w'] = N: 1;"),
            rules("Y", "['first', 'w'] = N: 3;\n['w'] = N: 1;"),
            rules("Z", "['w'] = N: DB('Y', !Q, 'w') * 10;"),
        ]);
        let shown = |what: &str| {
            // (X first: the alias is looked up for its rules, not for Y's.)
            assert_eq!(["q1", "q2", "QT"].map(|q| kit.query("X", [q, "w"])), [5.0, 1.0, 6.0], "X {what}, {source}");
            assert_eq!(["q1", "q2", "QT"].map(|q| kit.query("Y", [q, "w"])), [3.0, 1.0, 4.0], "Y {what}, {source}");
            assert_eq!(["q1", "q2", "QT"].map(|q| kit.query("Z", [q, "w"])), [30.0, 10.0, 40.0], "Z {what}, {source}");
            clean();
        };
        shown("at first");
        kit.run(vec![Op::CreateDimension { name: "Other".into() }]);
        shown("after a change of the model");
        kit.put("Y", ["q1", "v"], 2.0);
        shown("after a write");
    }
}

/// An alias looked up in the middle of an evaluation, by a name put together
/// there: the cells read to work it out, where such a name is not found yet,
/// are not taken by the cell that asked.
#[test]
fn cells_read_to_work_an_alias_out_are_not_those_of_the_evaluation() {
    let kit = aliased("Amid", "['Also'] = S: IF(!Q @= 'q1' & DB('Y', !Q, 'w') < 1000, 'first', '');");
    let named = "DB('Z', 'fir' | 'st', 'v')";
    kit.run(vec![
        rules("X", &format!("['w'] = N: {named} + DB('Y', !Q, 'w');")),
        rules("Y", &format!("['w'] = N: {named} + ['x'];\n['x'] = N: ['v'] + 1;")),
    ]);
    // (After each write the alias is worked out again; the first time as the
    // rules are compiled, from then on amid the cell.)
    for value in [100.0, 200.0, 300.0] {
        kit.put("Z", ["q1", "v"], value);
        let x = ["q1", "q2"].map(|q| read(&kit.db.model(), "X", [q, "w"]));
        assert_eq!(x, [value * 2.0 + 1.0; 2]);
        assert_eq!(["q1", "q2"].map(|q| kit.query("Y", [q, "w"])), [value + 1.0; 2]);
    }
    clean();
}

/// `first` is q2's until n1 is there, q1's from then on.
const MOVES: &str = "['Also'] = S: IF(DIMIX('Q', 'n1') = 0, IF(!Q @= 'q2', 'first', ''), IF(!Q @= 'q1', 'first', ''));";

/// A sandbox with cells of X written at q1 and q2.
fn planned(kit: &Kit) {
    kit.sandbox("rowan", "Plan");
    for (q, value) in [("q1", 5.0), ("q2", 7.0)] {
        kit.run(vec![sandbox_write(&kit.db.model(), "rowan", "Plan", "X", [q, "w"], value)]);
    }
}

/// X at w in the sandbox, and how many changed cells that holds.
fn plan(db: &saltydb_core::Database) -> ([f64; 2], usize) {
    let model = db.model();
    let seen = seen_in(&model, "rowan", "Plan");
    (["q1", "q2"].map(|q| read(&seen, "X", [q, "w"])), model.sandbox("rowan", "Plan").unwrap().changed_cells())
}

/// The cells a sandbox holds are looked at by the aliases of the model that
/// is published: one a rule calculates from there on goes, one that no rule
/// calculates stays, and it is the same where the log is replayed.
#[test]
fn a_sandbox_keeps_the_cells_no_rule_calculates_by_the_aliases_of_the_model() {
    let text = "['first', 'w'] = N: 3;";
    let moves = || vec![element("n1"), edge("QT", "n1", 1.0)];
    // (The rules set in the change that moves the alias; or before it, by an
    // alias of no element, so that they do not compile.)
    let later = MOVES.replace("IF(!Q @= 'q2', 'first', '')", "''");
    for (given, before, change) in [
        (MOVES, vec![], [moves(), vec![rules("X", text)]].concat()),
        (MOVES, vec![], [vec![rules("X", text)], moves()].concat()),
        (&later, vec![rules("X", text)], moves()),
    ] {
        let kit = aliased("Fitted", given);
        kit.run([before, vec![Op::CreateDimension { name: "Other".into() }]].concat());
        planned(&kit);
        assert_eq!(plan(&kit.db), ([5.0, 7.0], 2));
        kit.run(change);
        assert_eq!(plan(&kit.db), ([3.0, 7.0], 1));
        // For good: it does not come back with the rules gone.
        kit.run(vec![rules("X", "")]);
        assert_eq!(plan(&kit.db), ([0.0, 7.0], 1));
        let again = kit.reopened();
        assert_eq!(plan(&again.db), ([0.0, 7.0], 1), "replayed");
        clean();
    }
}

/// Where a cell another cube holds gives the alias: the change of the model
/// after the write, of whatever kind, brings the alias to the rules and to
/// the sandbox's cells alike.
#[test]
fn a_sandbox_follows_an_alias_that_comes_from_a_cell() {
    let kit = aliased("Follows", "['Also'] = S: IF(!Q @= 'q1' & DB('Z', !Q, 'v') > 0, 'first', '');");
    kit.run(vec![rules("X", "['first', 'w'] = N: 3;")]);
    planned(&kit);
    kit.put("Z", ["q1", "v"], 1.0);
    kit.run(vec![Op::CreateDimension { name: "Other".into() }]);
    assert_eq!(kit.query("X", ["q1", "w"]), 3.0);
    assert_eq!(plan(&kit.db), ([3.0, 7.0], 1));
    clean();
}

/// The cells a query reads of another node are asked for ahead, all together,
/// by a pass in which each reads as empty: rules compiled in that pass that
/// name an alias which comes from such a cell find it all the same.
#[test]
fn an_alias_that_comes_from_another_node_is_found_while_cells_are_read_ahead() {
    let kit = aliased("Ahead", "['Also'] = S: IF(!Q @= 'q1' & DB('Z', !Q, 'v') > 0, 'first', '');");
    kit.put("Z", ["q1", "v"], 1.0);
    kit.run(vec![
        rules(
            "X",
            "['M':'w'] = N: DB('Y', !Q, 'w') + DB('Z', !Q, 'v');\n['M':'x'] = N: DB('Y', !Q, 'w') - DB('Z', !Q, 'v');",
        ),
        rules("Y", "['first', 'w'] = N: 3;\n['w'] = N: 1;"),
    ]);
    let there = crate::faults::Elsewhere::of("Z");
    for step in 1..4 {
        // (Another model, and another number of the aliases: compiled anew.)
        kit.put("Z", ["q1", "v"], f64::from(step));
        kit.run(vec![Op::CreateDimension { name: format!("Other{step}") }]);
        let model = kit.db.model();
        let cube = model.cube("X").unwrap();
        let at = |q: &str, m: &str| model.resolve(cube, &[q.into(), m.into()]).unwrap();
        let cells = [at("q1", "w"), at("q2", "w"), at("q1", "x"), at("q2", "x")];
        let cells: Vec<&[saltydb_core::ElementId]> = cells.iter().map(Vec::as_slice).collect();
        let got = saltydb_core::rules::with_router(&there, || {
            saltydb_core::rules::with_remote_memo(|| model.read_many(cube, &cells).unwrap())
        });
        let v = f64::from(step);
        assert_eq!(got, [3.0 + v, 1.0, 3.0 - v, 1.0].map(saltydb_core::CellValue::Number));
        assert_eq!(["q1", "q2"].map(|q| kit.query("Y", [q, "w"])), [3.0, 1.0]);
        clean();
    }
}
