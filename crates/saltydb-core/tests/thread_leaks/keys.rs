//! What a thread keeps from one work for the next is kept under a key that
//! says everything it depends on: works one after another on one thread, each
//! of another model, transaction, sandbox or database, read what they would
//! on a thread of their own.

use crate::kit::{clean, edge, open, read, rules, sandbox_write, seen_in, write};
use saltydb_core::rules::with_router;
use saltydb_core::Op;

fn weight(child: &str, weight: f64) -> Op {
    let Op::AddEdge { dimension, hierarchy, parent, child, .. } = edge("QT", child, weight) else { unreachable!() };
    Op::UpdateEdge { dimension, hierarchy, parent, child, weight }
}

/// (It was read as before the weight was changed.)
#[test]
fn a_total_read_by_a_rule_is_not_the_one_of_the_dimension_as_it_was() {
    let kit = open("Weights", &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y','QT','v');")]);
    kit.put("Y", ["q1", "v"], 1.0);
    kit.put("Y", ["q2", "v"], 2.0);
    assert_eq!(kit.query("X", ["q1", "w"]), 3.0);
    kit.run(vec![weight("q2", 10.0)]);
    assert_eq!(kit.query("X", ["q1", "w"]), 21.0);
    clean();
}

/// (The same of a cube whose rules do not compile, read as it is stored, and
/// of an element that comes under the total or leaves it.)
#[test]
fn a_total_read_by_a_rule_follows_the_elements_under_it() {
    let kit = open("Under", &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y','QT','v');")]);
    kit.put("Y", ["q1", "v"], 1.0);
    kit.put("Y", ["q2", "v"], 2.0);
    assert_eq!(kit.query("X", ["q1", "w"]), 3.0);
    let Op::AddEdge { dimension, hierarchy, parent, child, .. } = edge("QT", "q2", 1.0) else { unreachable!() };
    kit.run(vec![Op::DeleteEdge { dimension, hierarchy, parent, child }]);
    assert_eq!(kit.query("X", ["q1", "w"]), 1.0);
    kit.run(vec![edge("QT", "q2", 3.0)]);
    assert_eq!(kit.query("X", ["q1", "w"]), 7.0);
    clean();
}

/// (What the rules of X lead to was found on the model of the transaction,
/// which has the number of the one it began on: the total was worked out as
/// if the rules of Y were gone, and stayed so.)
#[test]
fn what_rules_lead_to_in_a_transaction_rolled_back_is_not_kept_for_the_model_it_left() {
    let kit = open("Staged", &["q1", "q2"], &["X", "Y", "Z"]);
    kit.run(vec![
        rules("X", "['w'] = N: DB('Y', !Q, 'v');\n['x'] = N: IF(['QT','w'] > 100, 1, CONTINUE);"),
        rules("Y", "['v'] = N: DB('Z', !Q, 'v');"),
    ]);
    kit.put("Z", ["q1", "v"], 1.0);
    // Another work on this thread takes the rules of Y away, writes a cell
    // of X (whose rules are asked whether they give it) and is rolled back.
    {
        let mut tx = kit.db.begin();
        tx.execute(vec![rules("Y", "")]).unwrap();
        let op = write(&tx.model(), "X", ["q1", "x"], 5.0);
        tx.execute(vec![op]).unwrap();
    }
    assert_eq!(read(&kit.db.model(), "X", ["QT", "w"]), 1.0);
    kit.put("Z", ["q1", "v"], 7.0);
    assert_eq!(read(&kit.db.model(), "X", ["QT", "w"]), 7.0);
    clean();
}

/// The same where the transaction fails in the middle, and where it adds what
/// it is then without.
#[test]
fn a_transaction_that_fails_leaves_nothing_of_its_model() {
    let kit = open("Failed", &["q1", "q2"], &["X", "Y", "Z"]);
    let to_x = "['w'] = N: DB('Y', !Q, 'v');\n['x'] = N: IF(['QT','w'] > 100, 1, CONTINUE);";
    kit.run(vec![rules("X", to_x)]);
    kit.put("Y", ["q1", "v"], 1.0);
    kit.put("Z", ["q1", "v"], 40.0);
    {
        let mut tx = kit.db.begin();
        let ops = vec![
            rules("Y", "['v'] = N: DB('Z', !Q, 'v');"),
            weight("q1", 3.0),
            write(&kit.db.model(), "X", ["q1", "x"], 5.0),
            Op::DeleteCube { name: "Nowhere".into() },
        ];
        assert!(tx.execute(ops).is_err());
    }
    assert_eq!(read(&kit.db.model(), "X", ["QT", "w"]), 1.0);
    kit.put("Y", ["q1", "v"], 2.0);
    assert_eq!(read(&kit.db.model(), "X", ["QT", "w"]), 2.0);
    clean();
}

/// What a sandbox shows is not kept from a transaction's model for the one
/// everybody reads.
#[test]
fn a_sandbox_looked_at_in_a_transaction_is_not_the_one_of_the_model_it_left() {
    let kit = open("Shown", &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y','QT','v');")]);
    kit.put("Y", ["q1", "v"], 1.0);
    kit.sandbox("rowan", "S");
    kit.run(vec![sandbox_write(&kit.db.model(), "rowan", "S", "Y", ["q2", "v"], 2.0)]);
    {
        let mut tx = kit.db.begin();
        tx.execute(vec![rules("X", "['w'] = N: 77;")]).unwrap();
        assert_eq!(read(&seen_in(&tx.model(), "rowan", "S"), "X", ["q1", "w"]), 77.0);
        tx.execute(vec![Op::PublishSandbox { owner: "rowan".into(), name: "S".into(), at_revision: None }]).unwrap();
    }
    assert_eq!(read(&seen_in(&kit.db.model(), "rowan", "S"), "X", ["q1", "w"]), 3.0);
    assert_eq!(read(&kit.db.model(), "X", ["q1", "w"]), 1.0);
    clean();
}

/// A cube deleted and made again under its name, written as often.
#[test]
fn a_cube_made_again_is_not_the_one_before() {
    let kit = open("Again", &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y', !Q, 'v') + DB('Y','QT','v');")]);
    for value in [5.0, 6.0, 7.0] {
        kit.put("Y", ["q1", "v"], value);
        assert_eq!(kit.query("X", ["q1", "w"]), 2.0 * value);
        assert_eq!(kit.query("X", ["QT", "w"]), 3.0 * value);
        kit.run(vec![Op::DeleteCube { name: "Y".into() }]);
        kit.run(vec![Op::CreateCube { name: "Y".into(), dimensions: vec!["Q".into(), "M".into()] }]);
    }
    clean();
}

/// Two databases with cubes, dimensions and elements of the same names, at
/// the same number of changes, read in turns.
#[test]
fn a_database_is_not_read_as_another_of_the_same_names() {
    let kits = [open("North", &["q1", "q2"], &["X", "Y", "Z"]), open("South", &["q1", "q2"], &["X", "Y", "Z"])];
    for (n, kit) in kits.iter().enumerate() {
        kit.run(vec![
            rules("X", "['w'] = N: DB('Y', !Q, 'v') + DB('Y','QT','v');"),
            rules("Y", ["['v'] = N: DB('Z', !Q, 'v');", "['v'] = N: DB('Z', !Q, 'v') * 10;"][n]),
        ]);
    }
    for round in 1..5 {
        for (n, kit) in kits.iter().enumerate() {
            let (z, k) = (f64::from(round) + n as f64 * 100.0, [1.0, 10.0][n]);
            kit.put("Z", ["q1", "v"], z);
            assert_eq!(kit.db.model().generation, kits[0].db.model().generation);
            for kit in &kits {
                let _ = (kit.query("X", ["q1", "w"]), kit.query("X", ["QT", "w"]));
            }
            assert_eq!(kit.query("X", ["q1", "w"]), 2.0 * k * z, "{n}, round {round}");
            assert_eq!(kit.query("X", ["QT", "w"]), 3.0 * k * z, "{n}, round {round}");
        }
    }
    clean();
}

/// Rules that compute a cube's name may read any: whether any reads the clock
/// is asked of each database.
#[test]
fn whether_rules_read_the_clock_is_asked_of_each_database() {
    let kits = [open("Clock", &["q1"], &["X", "Y"]), open("Still", &["q1"], &["X", "Y"])];
    for (n, kit) in kits.iter().enumerate() {
        kit.run(vec![
            rules("X", "['w'] = N: DB('' | 'Y', !Q, 'v');"),
            rules("Y", ["['v'] = N: NOW();", "['v'] = N: 4;"][n]),
        ]);
    }
    for _ in 0..3 {
        let was = kits[0].query("X", ["QT", "w"]);
        assert_eq!(kits[1].query("X", ["QT", "w"]), 4.0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_ne!(kits[0].query("X", ["QT", "w"]), was, "the clock stands still");
    }
    clean();
}

/// Two users' sandboxes and the base data, read in turns.
#[test]
fn a_sandbox_is_not_anothers_nor_the_base_data() {
    let kit = open("Sands", &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y', !Q, 'v') + DB('Y','QT','v');")]);
    kit.put("Y", ["q1", "v"], 1.0);
    kit.sandbox("rowan", "Plan");
    kit.sandbox("sorrel", "Plan");
    for round in 1..4 {
        let (r, s) = (f64::from(round) * 10.0, f64::from(round) * 100.0);
        kit.run(vec![sandbox_write(&kit.db.model(), "rowan", "Plan", "Y", ["q1", "v"], r)]);
        kit.run(vec![sandbox_write(&kit.db.model(), "sorrel", "Plan", "Y", ["q1", "v"], s)]);
        for (who, v) in [("rowan", r), ("sorrel", s), ("rowan", r), ("", 1.0), ("sorrel", s)] {
            let model = kit.db.model();
            let model = if who.is_empty() { model } else { seen_in(&model, who, "Plan") };
            assert_eq!(kit.query_of(&model, "X", ["q1", "w"]), 2.0 * v, "{who:?}");
            assert_eq!(kit.query_of(&model, "X", ["QT", "w"]), 3.0 * v, "{who:?}");
        }
    }
    clean();
}

/// Rules changed for others, there and back.
#[test]
fn rules_are_the_ones_there_now() {
    let kit = open("Rules", &["q1", "q2"], &["X", "Y", "Z"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y','QT','v');")]);
    kit.put("Y", ["q1", "v"], 1.0);
    kit.put("Z", ["q1", "v"], 5.0);
    for _ in 0..3 {
        kit.run(vec![rules("Y", "['v'] = N: DB('Z', !Q, 'v');")]);
        assert_eq!(kit.query("X", ["QT", "w"]), 10.0);
        kit.run(vec![rules("Y", "")]);
        assert_eq!(kit.query("X", ["QT", "w"]), 2.0);
    }
    clean();
}

/// An older snapshot read after a newer one on the same thread, and the
/// newer again.
#[test]
fn a_snapshot_reads_its_own_time() {
    let kit = open("Times", &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y', !Q, 'v') + DB('Y','QT','v');")]);
    let model = kit.db.model();
    let cubes: Vec<_> = model.cubes().cloned().collect();
    let mut taken = Vec::new();
    for v in 1..5 {
        kit.put("Y", ["q1", "v"], f64::from(v));
        taken.push((f64::from(v), saltydb_core::cube::Snapshot::capture(&cubes)));
    }
    assert_eq!(kit.query("X", ["QT", "w"]), 12.0);
    for (v, taken) in taken.into_iter().rev() {
        let _snapshot = taken.install();
        assert_eq!(read(&model, "X", ["QT", "w"]), 3.0 * v);
    }
    assert_eq!(kit.query("X", ["QT", "w"]), 12.0);
    clean();
}

/// What a node read of another node's cube for one query is not the next
/// query's.
#[test]
fn a_cell_of_another_node_is_asked_for_again_by_the_next_query() {
    let kit = open("Remote", &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![rules("X", "['w'] = N: DB('Y', !Q, 'v');")]);
    for v in 1..5 {
        kit.put("Y", ["q1", "v"], f64::from(v));
        let there = crate::faults::Elsewhere::of("Y");
        let got = with_router(&there, || {
            saltydb_core::rules::with_remote_memo(|| {
                let model = kit.db.model();
                (read(&model, "X", ["q1", "w"]), read(&model, "X", ["q1", "w"]))
            })
        });
        assert_eq!(got, (f64::from(v), f64::from(v)));
        assert_eq!(there.asked(), 1, "asked for once a query");
    }
    clean();
}

pub const RATES: &str = "}ElementAttributes_Q";

/// Cubes X and Y whose total goes by attribute `Rate` of the elements.
fn rated(name: &str) -> crate::kit::Kit {
    let kit = open(name, &["q1", "q2"], &["X", "Y"]);
    kit.run(vec![
        Op::AddAttribute { dimension: "Q".into(), name: "Rate".into(), kind: saltydb_core::AttributeKind::Numeric },
        rules(
            "X",
            "['w'] = N: DB('Y', !Q, 'v') * ATTRN('Q', !Q, 'Rate');\n['x'] = N: IF(['QT','w'] > 1000, 1, CONTINUE);",
        ),
    ]);
    kit.put("Y", ["q1", "v"], 1.0);
    kit.put(RATES, ["q1", "Rate"], 2.0);
    kit
}

/// An attribute written as a cell of its attribute cube changes the dimension,
/// not a cell: a transaction that writes one, then a cell whose rules look at a
/// total, and is rolled back, leaves nobody that total. (The model it staged had
/// the number of the one it began on. The total worked out with its rate was kept
/// for this thread, and, where the thread had read another cell of the cube
/// before, in the cube for everyone.)
#[test]
fn an_attribute_written_as_a_cell_and_rolled_back_is_in_no_total() {
    for read_before in [None, Some(["QT", "w"]), Some(["q1", "w"]), Some(["QT", "x"])] {
        for one_by_one in [true, false] {
            let what = format!("read before: {read_before:?}, one by one: {one_by_one}");
            let kit = rated("Rated");
            if let Some(at) = read_before {
                read(&kit.db.model(), "X", at);
            }
            {
                let model = kit.db.model();
                let ops = [write(&model, RATES, ["q1", "Rate"], 50.0), write(&model, "X", ["q1", "x"], 5.0)];
                let mut tx = kit.db.begin();
                for ops in ops.chunks(if one_by_one { 1 } else { 2 }) {
                    tx.execute(ops.to_vec()).unwrap();
                }
                assert_eq!(read(&tx.model(), "X", ["QT", "w"]), 50.0, "{what}");
            }
            let model = kit.db.model();
            let elsewhere = std::thread::spawn(move || read(&model, "X", ["QT", "w"])).join().unwrap();
            let here = read(&kit.db.model(), "X", ["QT", "w"]);
            assert_eq!((here, elsewhere), (2.0, 2.0), "{what}: on this thread, on another");
            kit.put(RATES, ["q1", "Rate"], 3.0);
            assert_eq!(read(&kit.db.model(), "X", ["QT", "w"]), 3.0, "{what}");
            clean();
        }
    }
}

/// The same where the transaction fails after it.
#[test]
fn an_attribute_written_by_a_transaction_that_fails_is_in_no_total() {
    let kit = rated("Unrated");
    assert_eq!(read(&kit.db.model(), "X", ["q1", "w"]), 2.0);
    let model = kit.db.model();
    let ops = vec![
        write(&model, RATES, ["q1", "Rate"], 50.0),
        write(&model, "X", ["q1", "x"], 5.0),
        Op::DeleteCube { name: "Nowhere".into() },
    ];
    assert!(kit.db.execute(ops).is_err());
    assert_eq!(read(&kit.db.model(), "X", ["QT", "w"]), 2.0);
    clean();
}
