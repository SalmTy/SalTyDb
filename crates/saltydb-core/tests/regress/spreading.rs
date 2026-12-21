//! Spreading through the engine: commands over several dimensions, weights,
//! shared leaves, second hierarchies, holds and rounding.

use saltydb_core::spread::{self, HoldAction, HoldChange, LocalSource};
use saltydb_core::{CellWrite, Op};

use crate::*;

/// Writes a command at a cell and applies what it comes to.
fn spread_at(db: &Database, at: &[&str], command: &str, user: Option<&str>) -> saltydb_core::Result<()> {
    let model = db.model();
    let c = model.cube("C").unwrap();
    let holds = user.and_then(|u| model.holds(u, "C").cloned());
    let coords = ids(db, "C", at);
    let x = spread::expand(
        &model,
        &LocalSource(&model),
        c,
        coords,
        CellValue::String(command.into()),
        holds.as_deref(),
        None,
    )?;
    match x.holds {
        Some(change) => {
            db.execute(vec![Op::SetHolds { user: user.unwrap_or("ann").into(), cube: "C".into(), change }])?;
        }
        None => {
            db.execute(vec![Op::WriteCells { cube: "C".into(), cells: x.writes }])?;
        }
    }
    Ok(())
}

fn seed(db: &Database, cells: &[(&str, &str, f64)]) {
    let writes = cells
        .iter()
        .map(|(a, m, v)| CellWrite { coords: ids(db, "C", &[a, m]), value: CellValue::Number(*v) })
        .collect();
    db.execute(vec![Op::WriteCells { cube: "C".into(), cells: writes }]).unwrap();
}

fn row(db: &Database, m: &str) -> [f64; 3] {
    ["a", "b", "c"].map(|a| num(db, "C", &[a, m]))
}

/// A cube `C` of A (T{a, b, c}, D{a, b*2}) and M (v, w, vw{v, w}).
fn plain() -> Db {
    let db = open();
    dim(&db, "A", "T:C D:C a b c", "T>a T>b T>c D>a D>b*2");
    dim(&db, "M", "v w vw:C", "vw>v vw>w");
    cube(&db, "C", &["A", "M"]);
    db
}

/// Proportional over two totals at once: 4 cells of 1, 2, 3 and 4 (10 in
/// all) made 100.
#[test]
fn proportional_over_two_dimensions() {
    let db = plain();
    seed(&db, &[("a", "v", 1.0), ("b", "v", 2.0), ("a", "w", 3.0), ("c", "w", 4.0)]);
    spread_at(&db, &["T", "vw"], "P100", None).unwrap();
    assert_eq!(row(&db, "v"), [10.0, 20.0, 0.0]);
    assert_eq!(row(&db, "w"), [30.0, 0.0, 40.0]);
}

/// Equal over leaves that hold a value: 60 over 3 x 2 cells.
#[test]
fn equal_over_every_leaf() {
    let db = plain();
    for m in ["v", "w"] {
        seed(&db, &[("a", m, 1.0), ("b", m, 2.0), ("c", m, 3.0)]);
    }
    spread_at(&db, &["T", "vw"], "LS60", None).unwrap();
    assert_eq!(row(&db, "v"), [10.0; 3]);
    assert_eq!(row(&db, "w"), [10.0; 3]);
}

/// The weight of a child counts: D is a + 2b; proportional 30 over
/// 10 + 2 x 5 = 20 multiplies each by 1.5.
#[test]
fn proportional_over_weights() {
    let db = plain();
    seed(&db, &[("a", "v", 10.0), ("b", "v", 5.0), ("c", "v", 7.0)]);
    spread_at(&db, &["D", "v"], "P30", None).unwrap();
    assert_eq!(row(&db, "v"), [15.0, 7.5, 7.0]);
    assert_eq!(num(&db, "C", &["D", "v"]), 30.0);
}

/// Held leaves keep their value under a proportional spread; the rest takes
/// what is left: 10 held, 90 over 20 and 70.
#[test]
fn held_leaves_are_passed_over() {
    let db = plain();
    seed(&db, &[("a", "v", 10.0), ("b", "v", 20.0), ("c", "v", 70.0)]);
    spread_at(&db, &["a", "v"], "H", Some("ann")).unwrap();
    spread_at(&db, &["T", "v"], "P190", Some("ann")).unwrap();
    // 180 over 20 and 70 in proportion
    assert_eq!(row(&db, "v"), [10.0, 40.0, 140.0]);
    // Another user is not held back.
    spread_at(&db, &["T", "v"], "P95", Some("bob")).unwrap();
    assert_eq!(row(&db, "v"), [5.0, 20.0, 70.0]);
}

/// With every leaf held there is nowhere to spread to.
#[test]
fn nothing_can_be_spread_over_held_leaves_alone() {
    let db = plain();
    seed(&db, &[("a", "v", 10.0), ("b", "v", 20.0)]);
    spread_at(&db, &["T", "v"], "H", Some("ann")).unwrap();
    assert!(spread_at(&db, &["T", "v"], "P60", Some("ann")).is_err());
    assert_eq!(row(&db, "v"), [10.0, 20.0, 0.0]);
}

/// Releasing beneath a total frees the leaves under it and no others.
#[test]
fn a_release_frees_what_is_beneath() {
    let db = plain();
    let change = |action, at: &[&str]| Op::SetHolds {
        user: "ann".into(),
        cube: "C".into(),
        change: HoldChange { action, cells: vec![ids(&db, "C", at)] },
    };
    db.execute(vec![change(HoldAction::Hold, &["T", "vw"])]).unwrap();
    assert_eq!(db.model().holds("ann", "C").unwrap().leaves.len(), 6);
    db.execute(vec![change(HoldAction::Release, &["D", "v"])]).unwrap();
    assert_eq!(db.model().holds("ann", "C").unwrap().leaves.len(), 4);
    db.execute(vec![change(HoldAction::Release, &["T", "vw"])]).unwrap();
    assert!(db.model().holds("ann", "C").is_none_or(|h| h.is_empty()));
}

/// A spread at a total of the second hierarchy reaches the leaves under it.
#[test]
fn a_spread_in_a_second_hierarchy() {
    let db = plain();
    hierarchy(&db, "A", "Alt", "X:C b c", "X>b X>c");
    seed(&db, &[("a", "v", 1.0), ("b", "v", 1.0), ("c", "v", 3.0)]);
    let model = db.model();
    let c = model.cube("C").unwrap();
    let at = model.resolve(c, &specs(&["Alt::X", "v"])).unwrap();
    let x = spread::expand(&model, &LocalSource(&model), c, at, CellValue::String("P40".into()), None, None).unwrap();
    db.execute(vec![Op::WriteCells { cube: "C".into(), cells: x.writes }]).unwrap();
    assert_eq!(row(&db, "v"), [1.0, 10.0, 30.0]);
}

/// Codes without a number, with too much, or of no meaning are refused and
/// write nothing.
#[test]
fn malformed_commands_write_nothing() {
    let db = plain();
    seed(&db, &[("a", "v", 1.0)]);
    for c in ["P", "S", "Sx", "S1:2", "GR5", "SL", "C5", "H7", "Z10", "P%", "S10 20", "LSx"] {
        assert!(spread_at(&db, &["T", "v"], c, Some("ann")).is_err(), "{c}");
    }
    assert_eq!(row(&db, "v"), [1.0, 0.0, 0.0]);
}

/// Shares of a third add up to the whole: 100 over three leaves is 100 at
/// the total, to the last digits.
#[test]
fn shares_add_up_to_the_whole() {
    let db = plain();
    seed(&db, &[("a", "v", 1.0), ("b", "v", 1.0), ("c", "v", 1.0)]);
    spread_at(&db, &["T", "v"], "LS100", None).unwrap();
    close(num(&db, "C", &["T", "v"]), 100.0);
    let [a, b, c] = row(&db, "v");
    assert!((a - b).abs() < 1e-9 && (b - c).abs() < 1e-9);
}

/// A cube `C` of A (Tot{S1{a, b}, S2{c, d}, w*2}) and M (v): 10, 20, 30, 40
/// and 5 (110 in all, 30 of it S1).
fn weighted(rule: &str) -> Db {
    let db = open();
    dim(&db, "A", "Tot:C S1:C S2:C a b c d w", "S1>a S1>b S2>c S2>d Tot>S1 Tot>S2 Tot>w*2");
    dim(&db, "M", "v", "");
    cube(&db, "C", &["A", "M"]);
    seed(&db, &[("a", "v", 10.0), ("b", "v", 20.0), ("c", "v", 30.0), ("d", "v", 40.0), ("w", "v", 5.0)]);
    if !rule.is_empty() {
        rules(&db, "C", rule);
    }
    db
}

fn leaves(db: &Database) -> Vec<f64> {
    ["a", "b", "c", "d", "w"].map(|a| (num(db, "C", &[a, "v"]) * 1e6).round() / 1e6).to_vec()
}

/// What a command at a total leaves in a, b, c, d and w.
fn spread_to(rule: &str, at: &str, command: &str) -> Vec<f64> {
    let db = weighted(rule);
    spread_at(&db, &[at, "v"], command, None).unwrap_or_else(|e| panic!("{at} {command}: {e}"));
    leaves(&db)
}

/// Each case is the reference server's.
#[test]
fn commands_at_a_total_of_filled_leaves() {
    for (at, command, expect) in [
        ("S1", "LR4", [4.0, 4.0, 30.0, 40.0, 5.0]),
        ("S1", "LR+4", [14.0, 24.0, 30.0, 40.0, 5.0]),
        ("S1", "LR~4", [6.0, 16.0, 30.0, 40.0, 5.0]),
        ("S1", "LR0", [0.0, 0.0, 30.0, 40.0, 5.0]),
        ("S1", "GR10:5", [3.333333, 6.666667, 30.0, 40.0, 5.0]),
        ("S1", "SL1:5", [0.333333, 0.666667, 30.0, 40.0, 5.0]),
        ("S1", "GR+10:5", [13.333333, 26.666667, 30.0, 40.0, 5.0]),
        ("S1", "SL~1:5", [9.666667, 19.333333, 30.0, 40.0, 5.0]),
        // An equal share each, whatever the leaves weigh.
        ("Tot", "LS300", [60.0; 5]),
        ("Tot", "LS+300", [70.0, 80.0, 90.0, 100.0, 65.0]),
    ] {
        assert_eq!(spread_to("", at, command), expect, "{at} {command}");
    }
}

/// The leaves a rule gives stay, and the others make up what they lack of
/// a new total. Each case is the reference server's.
#[test]
fn commands_beside_a_rule_leaf() {
    for (at, command, expect) in [
        ("S1", "S100", [1.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "R100", [1.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "RP100", [1.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "S+100", [110.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "P~100", [-90.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "P%50", [-44.5, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "P%+50", [64.5, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "C", [0.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "LR4", [4.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "LS100", [100.0, 99.0, 30.0, 40.0, 5.0]),
        ("S1", "GR10:5", [-89.0, 99.0, 30.0, 40.0, 5.0]),
        ("Tot", "P300", [22.333333, 99.0, 67.0, 89.333333, 11.166667]),
        ("Tot", "LS300", [75.0, 99.0, 75.0, 75.0, 75.0]),
        ("Tot", "P%50", [-0.5, 99.0, -1.5, -2.0, -0.25]),
        ("Tot", "C", [0.0, 99.0, 0.0, 0.0, 0.0]),
    ] {
        let after = spread_to("['b', 'v'] = N: 99;", at, command);
        assert_eq!(after, expect, "{at} {command}");
    }
    // What is stored under the rule is left alone too.
    let db = weighted("['b', 'v'] = N: 99;");
    spread_at(&db, &["Tot", "v"], "C", None).unwrap();
    db.execute(vec![Op::SetRules { cube: "C".into(), rules: None }]).unwrap();
    assert_eq!(leaves(&db), [0.0, 20.0, 0.0, 0.0, 0.0]);
}

/// Nothing can be written: refused, except what leaves everything as it is.
#[test]
fn commands_where_rules_give_every_leaf() {
    for command in ["P300", "S300", "R5", "LS5", "P%50", "GR1:5"] {
        let db = weighted("['v'] = N: 7;");
        let e = refused(spread_at(&db, &["S1", "v"], command, None));
        assert!(matches!(e, saltydb_core::Error::NotUpdatable(_)), "{command}: {e}");
    }
    for command in ["C", "LR4"] {
        assert_eq!(spread_to("['v'] = N: 7;", "S1", command), [7.0; 5], "{command}");
    }
    // A leaf a rule gives, itself.
    let db = weighted("['b', 'v'] = N: 99;");
    refused(spread_at(&db, &["b", "v"], "P3", None));
    spread_at(&db, &["b", "v"], "C", None).unwrap();
}

/// A total a rule gives cannot be made another; its leaves can be written.
#[test]
fn commands_at_a_total_a_rule_gives() {
    for command in ["P300", "S300", "R300", "RP30", "P%50", "GR10:5", "SL1:5", "S+5"] {
        let db = weighted("['S1', 'v'] = C: 7;");
        let e = refused(spread_at(&db, &["S1", "v"], command, None));
        assert!(matches!(e, saltydb_core::Error::SpreadConsolidationRule), "{command}: {e}");
    }
    for (command, expect) in [("C", [0.0, 0.0]), ("LR4", [4.0, 4.0]), ("LS300", [150.0, 150.0])] {
        assert_eq!(spread_to("['S1', 'v'] = C: 7;", "S1", command)[..2], expect, "{command}");
    }
    // One above it is the sum of the leaves all the same.
    assert_eq!(spread_to("['S1', 'v'] = C: 7;", "Tot", "P%50"), [5.0, 10.0, 15.0, 20.0, 2.5]);
}

/// Where the leaves cancel or are empty, and commands that are none there.
#[test]
fn commands_refused_at_a_total_or_a_leaf() {
    let of = |cells: &[(&str, &str, f64)]| {
        let db = weighted("");
        seed(&db, &["a", "b", "c", "d", "w"].map(|e| (e, "v", 0.0)));
        seed(&db, cells);
        db
    };
    for command in ["P%50", "P%+50", "S5", "S0", "GR1:5", "SL1:5"] {
        for cells in [&[][..], &[("a", "v", 10.0), ("b", "v", -10.0)]] {
            let e = refused(spread_at(&of(cells), &["S1", "v"], command, None));
            assert!(matches!(e, saltydb_core::Error::NotUpdatable(_)), "{command}: {e}");
        }
    }
    let empty = of(&[]);
    spread_at(&empty, &["S1", "v"], "LR4", None).unwrap();
    assert_eq!(leaves(&empty), [0.0; 5]);
    for command in ["LR4", "LR+4", "LS3", "RP3", "GR10", "SL10"] {
        refused(spread_at(&weighted(""), &["a", "v"], command, None));
    }
    for command in ["LR>4", "LS>4", "RP>4"] {
        refused(spread_at(&weighted(""), &["S1", "v"], command, None));
    }
    for (command, expect) in [("GR10:5", 10.0), ("SL1:5", 1.0), ("GR+10:5", 20.0), ("SL~1:5", 9.0)] {
        assert_eq!(spread_to("", "a", command)[0], expect, "{command}");
    }
}

/// Held leaves beside rule leaves: neither is written, and a leaf alone is
/// held by `H`, not by `HC`.
#[test]
fn held_leaves_beside_a_rule_leaf() {
    let held = |rule: &str, hold: &str, command: &str| {
        let db = weighted(rule);
        spread_at(&db, &["a", "v"], hold, Some("ann")).unwrap();
        spread_at(&db, &["S1", "v"], command, Some("ann")).map(|()| leaves(&db))
    };
    assert_eq!(held("", "H", "P%50").unwrap()[..2], [10.0, 5.0]);
    assert_eq!(held("", "H", "LS300").unwrap()[..2], [10.0, 300.0]);
    assert_eq!(held("", "H", "GR10:5").unwrap()[..2], [10.0, 0.0]);
    assert_eq!(held("", "HC", "LR4").unwrap()[..2], [4.0, 4.0]);
    let rule = "['b', 'v'] = N: 99;";
    refused(held(rule, "H", "P%50"));
    refused(held(rule, "H", "LS300"));
    assert_eq!(held(rule, "H", "LR4").unwrap()[..2], [10.0, 99.0]);
}

/// A process spreads beside a rule leaf as a command does.
#[test]
fn a_process_spreads_beside_a_rule_leaf() {
    for (at, expect) in [("S1", [201.0, 99.0, 30.0, 40.0, 5.0]), ("Tot", [22.333333, 99.0, 67.0, 89.333333, 11.166667])]
    {
        let db = weighted("['b', 'v'] = N: 99;");
        run_ok(&db, &format!("CellPutProportionalSpread(300, 'C', '{at}', 'v');"));
        assert_eq!(leaves(&db), expect, "{at}");
    }
}
