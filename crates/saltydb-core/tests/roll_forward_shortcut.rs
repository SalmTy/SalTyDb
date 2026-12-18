//! Non-zero sets of chains through a cube's own cells, where a source read
//! at a named measure (or version) inside a set still being worked out is
//! taken as the cycle at once rather than unrolled: whatever the shape of
//! the reads around it (other measures named, statements over a part of an
//! item or a version, the same source read twice, another cube of the same
//! shape, a cube of the same name in another database), every total equals
//! the sum of its leaves each read alone.

#[path = "roll_forward/model.rs"]
mod model;

use model::*;
use saltydb_core::rules::stats;
use saltydb_core::{ElementSpec, Op};

const FIRST: &str = "DIMIX('Period', !Period) = 1";

fn orders4() -> Vec<Vec<D>> {
    orders(&[D::Item, D::Period, D::Version, D::Measure])
}

fn run(rules: impl Fn(&Model) -> String, measures: &[&str], what: &str) {
    for order in orders4() {
        for mode in [Mode::DEFAULT, Mode::blocks(9), Mode::threads(40, 5)] {
            let _held = mode.hold();
            let m = Model::build(&Shape { density: 40, ..Shape::new(&order, 6, 7) }, Rules::Classic);
            m.set_rules(&rules(&m));
            m.check_against_leaves(measures, &format!("{what} {order:?} {mode:?}"));
        }
    }
}

/// A measure off the chain reading another named measure of the period
/// before (Alt from last period's Flow and this period's Opening): its
/// totals are its leaves'.
#[test]
fn a_measure_named_off_the_chain_gives_the_leaves_sums() {
    let _one = serial();
    run(
        |m| {
            format!(
                "['Opening'] = N: IF({FIRST}, 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];\n\
                 ['Alt'] = N: IF({FIRST}, 0, {}) + ['Opening'];\n['Side'] = N: IF({FIRST}, 0, {}) * 2;",
                m.db("Closing", &[]),
                m.db("Flow", &[]),
                m.db("Alt", &[]),
            )
        },
        &["Opening", "Closing", "Alt", "Side"],
        "off the chain",
    );
}

/// Statements over one item or one version (a part of the area the chain
/// covers) beside those over all.
#[test]
fn statements_over_part_of_the_chain_give_the_leaves_sums() {
    let _one = serial();
    run(
        |m| {
            format!(
                "['i1', 'Closing'] = N: ['Opening'] + ['Flow'] * 2;\n\
                 ['Plan', 'Opening'] = N: IF({FIRST}, 0, {} * 0.5);\n\
                 ['Opening'] = N: IF({FIRST}, 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];",
                m.db("Closing", &[]),
                m.db("Closing", &[]),
            )
        },
        &["Opening", "Closing"],
        "part",
    );
}

/// Plan carried forward from Actual's balance (a version named in a
/// statement over Plan), and Flow only where the opening balance is 0.
#[test]
fn a_chain_read_across_a_named_version_gives_the_leaves_sums() {
    let _one = serial();
    run(
        |m| {
            format!(
                "['Actual', 'Opening'] = N: IF({FIRST}, 0, {});\n\
                 ['Plan', 'Opening'] = N: IF({FIRST}, 0, {});\n\
                 ['Closing'] = N: ['Opening'] + IF(['Opening'] = 0, ['Flow'], 0);",
                m.db("Closing", &[(D::Version, "'Actual'")]),
                m.db("Closing", &[(D::Version, "'Actual'")]),
            )
        },
        &["Opening", "Closing"],
        "across versions",
    );
}

/// The same source read twice in one statement, and read under a
/// condition in another; and filtered by a stored measure.
#[test]
fn a_source_read_twice_and_under_a_condition_gives_the_leaves_sums() {
    let _one = serial();
    run(
        |m| {
            let prev = m.db("Closing", &[]);
            format!(
                "['Opening'] = N: IF({FIRST}, 0, {prev} + {prev} * 0.5);\n\
                 ['Closing'] = N: ['Opening'] + ['Flow'];\n\
                 ['Alt'] = N: IF(['Flow'] > 0, IF({FIRST}, 0, {prev}), 0);\n\
                 ['Side'] = N: ['Flag'] * IF({FIRST}, 0, {prev});",
            )
        },
        &["Opening", "Closing", "Alt", "Side"],
        "twice",
    );
}

/// Another cube with the same dimensions in the same order, its own chain,
/// read by this cube's opening balance: the cycle is that cube's, not this
/// one's.
#[test]
fn a_cube_of_the_same_shape_read_for_the_balance_gives_the_leaves_sums() {
    let _one = serial();
    for order in orders4() {
        for mode in [Mode::DEFAULT, Mode::blocks(9)] {
            let _held = mode.hold();
            let m = Model::build(&Shape { density: 40, ..Shape::new(&order, 6, 7) }, Rules::Classic);
            let dims: Vec<String> = order.iter().map(|d| d.name().to_string()).collect();
            m.db.execute(vec![Op::CreateCube { name: "Twin".into(), dimensions: dims }]).unwrap();
            let twin = m.db("Closing", &[]).replace("DB('Bal'", "DB('Twin'");
            m.db.execute(vec![Op::SetRules {
                cube: "Twin".into(),
                rules: Some(format!(
                    "['Opening'] = N: IF({FIRST}, 0, {twin});\n['Closing'] = N: ['Opening'] + ['Flow'] + 1;"
                )),
            }])
            .unwrap();
            m.set_rules(&format!("['Opening'] = N: IF({FIRST}, 0, {twin});\n['Closing'] = N: ['Opening'] + ['Flow'];"));
            m.check_against_leaves(&["Opening", "Closing"], &format!("twin {order:?} {mode:?}"));
            // The twin's own totals too.
            let cell = m.cell("Closing", &[]);
            let specs: Vec<ElementSpec> = cell.iter().map(ElementSpec::new).collect();
            let total = number(m.db.read_cell("Twin", &specs).unwrap());
            let leaves: f64 = m
                .under(&[])
                .into_iter()
                .map(|l| {
                    let specs: Vec<ElementSpec> = m.names_of(l, "Closing").iter().map(ElementSpec::new).collect();
                    number(m.db.read_cell("Twin", &specs).unwrap())
                })
                .sum();
            assert_eq!(total, leaves, "twin's total {order:?}");
        }
    }
}

/// Cubes of one name in two databases (other sizes, so the same ids name
/// other elements), read in turn: each gives its own leaves' sums.
#[test]
fn cubes_of_one_name_in_two_databases_each_give_their_leaves_sums() {
    let _one = serial();
    for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Period, D::Item]] {
        let a = Model::build(&Shape::new(&order, 5, 8), Rules::Classic);
        let b = Model::build(&Shape { seed: 99, ..Shape::new(&order, 9, 6) }, Rules::Alternating);
        for round in 0..2 {
            a.check(round == 0, 10, "first database");
            b.check(round == 1, 10, "second database");
        }
    }
}

/// A chain over 60 periods, the measure first and last: the cycle is taken
/// at once (the sets listed stay few), with the totals the leaves' sums.
#[test]
fn a_long_chain_is_taken_as_a_cycle_at_once() {
    let _one = serial();
    for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Period, D::Item], [D::Period, D::Measure, D::Item]]
    {
        let m = Model::build(&Shape { density: 20, ..Shape::new(&order, 20, 60) }, Rules::Classic);
        stats::take();
        let cell = m.cell("Closing", &[(D::Period, "p40")]);
        assert_eq!(m.read_one(&cell), m.sum("Closing", &[(D::Period, "p40")]));
        let s = stats::take();
        // (5 sets with the cycle taken at once, 8 when unrolled.)
        assert!(s.nonzero_sets <= 6, "{order:?}: {} sets", s.nonzero_sets);
        m.check(true, 30, &format!("{order:?}"));
    }
}
