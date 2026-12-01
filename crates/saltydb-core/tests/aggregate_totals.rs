//! `Aggregate` over a cube with rules, on a made-up ledger: ratios that a
//! rule gives at every level, "days" figures whose rule depends on the
//! level of the period (a total of periods takes the figure of its last
//! one; a period works it out with the two periods before it, found by an
//! attribute), and statements that tell what a rule sees at an aggregate
//! (the element's name, its level, its children, its index, a cell of the
//! same cube and of another one).
//!
//! `data/quay_ledger.txt` holds the reference server's answers to the
//! queries it answers the same every time and in every setup: an aggregate
//! is the cell at a total of the set's members that the dimension does not
//! hold, worked out as a consolidated cell is. The tests after it are the
//! cases the reference server answers by its setup or not at all.

use std::sync::Arc;

use saltydb_core::config::SyncMode;
use saltydb_core::mdx::{self, AllowAll, MdxOptions};
use saltydb_core::{
    AttrValue, AttributeKind, CellValue, CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op,
};

const ANSWERS: &str = include_str!("data/quay_ledger.txt");
const RULES: &str = include_str!("data/quay_ledger_rules.txt");
const ORDER: [&str; 4] = ["Moor", "Spell", "Slip", "Reckon"];
const PROBES: [&str; 13] =
    ["pN", "pC", "pNC", "pAny", "pLev", "pKids", "pArea", "pIx", "pAnc", "pOwn", "pFar", "pFarQ", "pKidSum"];

fn add(dim: &str, name: &str, t: ElementType) -> Op {
    Op::AddElement { dimension: dim.into(), hierarchy: String::new(), name: name.into(), element_type: t }
}

fn edge(dim: &str, p: &str, c: &str, w: f64) -> Op {
    Op::AddEdge { dimension: dim.into(), hierarchy: String::new(), parent: p.into(), child: c.into(), weight: w }
}

fn months() -> Vec<String> {
    (1..=12).map(|m| format!("s{m:02}")).collect()
}

/// Moor (versions): Every Moor{Sailed, Charted}. Spell (periods): Whole
/// Spell{Spell Q1{s01..s03}..Spell Q4}, each month's `Earlier` attribute
/// naming the month before it. Slip: All Slips{Leeward{k1, k2},
/// Windward{k3, k4}} and Net Slips = Leeward - Windward. Reckon: four
/// stored amounts, the figures rules give, the probes. Charted holds
/// nothing for k4 and nothing after s09; an eleventh of the cells is empty.
fn db() -> (tempfile::TempDir, Arc<Database>) {
    use ElementType::{Consolidated as C, Numeric as N, String as S};
    let dir = tempfile::tempdir().unwrap();
    let mut config = DatabaseConfig::in_dir("Quay", dir.path());
    config.storage.sync_mode = SyncMode::Never;
    let db = Database::open(config).unwrap();
    let months = months();
    let mut ops: Vec<Op> = ORDER.iter().map(|d| Op::CreateDimension { name: (*d).into() }).collect();
    for (name, t) in [("Sailed", N), ("Charted", N), ("Every Moor", C)] {
        ops.push(add("Moor", name, t));
    }
    ops.push(edge("Moor", "Every Moor", "Sailed", 1.0));
    ops.push(edge("Moor", "Every Moor", "Charted", 1.0));
    for m in &months {
        ops.push(add("Spell", m, N));
    }
    for q in 1..=4 {
        ops.push(add("Spell", &format!("Spell Q{q}"), C));
    }
    ops.push(add("Spell", "Whole Spell", C));
    for (i, m) in months.iter().enumerate() {
        ops.push(edge("Spell", &format!("Spell Q{}", i / 3 + 1), m, 1.0));
    }
    for q in 1..=4 {
        ops.push(edge("Spell", "Whole Spell", &format!("Spell Q{q}"), 1.0));
    }
    for (name, t) in [
        ("k1", N),
        ("k2", N),
        ("k3", N),
        ("k4", N),
        ("Leeward", C),
        ("Windward", C),
        ("All Slips", C),
        ("Net Slips", C),
    ] {
        ops.push(add("Slip", name, t));
    }
    for (p, c, w) in [
        ("Leeward", "k1", 1.0),
        ("Leeward", "k2", 1.0),
        ("Windward", "k3", 1.0),
        ("Windward", "k4", 1.0),
        ("All Slips", "Leeward", 1.0),
        ("All Slips", "Windward", 1.0),
        ("Net Slips", "Leeward", 1.0),
        ("Net Slips", "Windward", -1.0),
    ] {
        ops.push(edge("Slip", p, c, w));
    }
    for name in ["Owed", "Vended", "Cargo", "Outlay", "Owed Days", "Cargo Days", "Leftover", "Leftover %", "Idle"] {
        ops.push(add("Reckon", name, N));
    }
    for name in PROBES {
        ops.push(add("Reckon", name, N));
    }
    ops.push(add("Reckon", "pName", S));
    ops.push(add("Reckon", "Trade Funds", C));
    ops.push(add("Reckon", "Day Ratios", C));
    for (p, c) in
        [("Trade Funds", "Owed"), ("Trade Funds", "Cargo"), ("Day Ratios", "Owed Days"), ("Day Ratios", "Cargo Days")]
    {
        ops.push(edge("Reckon", p, c, 1.0));
    }
    ops.push(Op::AddAttribute { dimension: "Spell".into(), name: "Earlier".into(), kind: AttributeKind::String });
    for pair in months.windows(2) {
        ops.push(Op::SetAttribute {
            dimension: "Spell".into(),
            hierarchy: String::new(),
            element: pair[1].clone(),
            attribute: "Earlier".into(),
            value: Some(AttrValue::Text(pair[0].clone())),
        });
    }
    ops.push(Op::CreateCube {
        name: "Quay Ledger".into(),
        dimensions: ORDER.iter().map(|d| (*d).to_string()).collect(),
    });
    ops.push(Op::CreateCube { name: "Quay Rates".into(), dimensions: vec!["Moor".into(), "Spell".into()] });
    db.execute(ops).unwrap();
    let model = db.model();
    let cube = model.cube("Quay Ledger").unwrap();
    let mut cells = Vec::new();
    let mut n = 0u64;
    for moor in ["Sailed", "Charted"] {
        for (i, spell) in months.iter().enumerate() {
            for slip in ["k1", "k2", "k3", "k4"] {
                for (reckon, share) in [("Owed", 3.0), ("Vended", 4.0), ("Cargo", 2.0), ("Outlay", 2.5)] {
                    n += 1;
                    if (moor == "Charted" && (slip == "k4" || i >= 9)) || (n * 7919).is_multiple_of(11) {
                        continue;
                    }
                    let base = 50.0 + f64::from((n * 2_654_435_761) as u32 % 400);
                    let spec: Vec<ElementSpec> = [moor, spell, slip, reckon].map(ElementSpec::new).to_vec();
                    cells.push(CellWrite {
                        coords: model.resolve(cube, &spec).unwrap(),
                        value: ((base * share * 2.0).round() / 2.0).into(),
                    });
                }
            }
        }
    }
    assert_eq!(cells.len(), 273);
    db.execute(vec![Op::WriteCells { cube: "Quay Ledger".into(), cells }]).unwrap();
    let rates = model.cube("Quay Rates").unwrap();
    let mut cells = Vec::new();
    for (i, spell) in months.iter().enumerate() {
        for (moor, scale) in [("Sailed", 1.0), ("Charted", 100.0)] {
            let coords = model.resolve(rates, &[ElementSpec::new(moor), ElementSpec::new(spell.as_str())]).unwrap();
            cells.push(CellWrite { coords, value: ((i + 1) as f64 * scale).into() });
        }
    }
    db.execute(vec![Op::WriteCells { cube: "Quay Rates".into(), cells }]).unwrap();
    db.execute(vec![Op::SetRules { cube: "Quay Ledger".into(), rules: Some(RULES.into()) }]).unwrap();
    (dir, db)
}

fn run(db: &Database, q: &str) -> mdx::CellsetResult {
    let model = db.model();
    let query = mdx::parse_query(q).unwrap_or_else(|e| panic!("{e}"));
    mdx::execute(&model, &query, MdxOptions { strict_names: false, ..Default::default() }, &AllowAll)
        .unwrap_or_else(|e| panic!("{e}\n{q}"))
}

fn names(r: &mdx::CellsetResult, axis: usize) -> Vec<String> {
    r.axes[axis].tuples.iter().map(|t| t.iter().map(|m| m.name.to_string()).collect::<Vec<_>>().join("|")).collect()
}

/// The cells as the fixture writes them, row by row: nothing for an empty
/// cell, text in quotes.
fn shown(r: &mdx::CellsetResult) -> Vec<Vec<String>> {
    let cols = r.axes[0].tuples.len();
    let cells: Vec<String> = r
        .cells
        .iter()
        .map(|c| match &c.value {
            CellValue::String(s) if s.is_empty() => String::new(),
            CellValue::String(s) => format!("\"{s}\""),
            CellValue::Number(_) if c.is_null => String::new(),
            CellValue::Number(n) => n.to_string(),
        })
        .collect();
    cells.chunks(cols.max(1)).map(<[String]>::to_vec).collect()
}

/// The cells as numbers (empty: 0), row by row.
fn grid(r: &mdx::CellsetResult) -> Vec<Vec<f64>> {
    let cols = r.axes[0].tuples.len();
    let values: Vec<f64> =
        r.cells.iter().map(|c| if c.is_null { 0.0 } else { c.value.as_number().unwrap_or(f64::NAN) }).collect();
    values.chunks(cols.max(1)).map(<[f64]>::to_vec).collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

fn same(a: &str, b: &str) -> bool {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(a), Ok(b)) => close(a, b),
        _ => a == b,
    }
}

/// One cell of the ledger, read by itself.
fn at(db: &Database, moor: &str, spell: &str, slip: &str, reckon: &str) -> f64 {
    let address: Vec<ElementSpec> = [moor, spell, slip, reckon].map(ElementSpec::new).to_vec();
    db.read_cell("Quay Ledger", &address).unwrap().as_number().unwrap_or(0.0)
}

const SPELL: &str = "[Spell].[Spell]";
const RECKON: &str = "[Reckon].[Reckon]";

/// Every query of the fixture gives the reference server's columns, rows
/// and cells: aggregates of months, of quarters, of slips, of versions, of
/// the figures themselves, of two dimensions at once and of two dimensions
/// crossing, beside the sums of the same sets and the totals the
/// dimensions hold.
#[test]
fn the_reference_servers_answers() {
    let (_dir, db) = db();
    let mut queries = 0;
    let mut lines = ANSWERS.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty());
    while let Some(line) = lines.next() {
        let q = line.strip_prefix("MDX\t").unwrap_or_else(|| panic!("a query, not {line}"));
        let split = |l: &str| l.split('\t').skip(1).map(String::from).collect::<Vec<_>>();
        let cols = split(lines.next().unwrap());
        let mut rows = Vec::new();
        let mut cells = Vec::new();
        for l in lines.by_ref().take_while(|l| *l != "END") {
            let mut row = split(l);
            rows.push(row.remove(0));
            row.resize(cols.len(), String::new());
            cells.push(row);
        }
        let r = run(&db, q);
        assert_eq!(names(&r, 0), cols, "{q}");
        assert_eq!(names(&r, 1), rows, "{q}");
        for ((row, ours), theirs) in rows.iter().zip(shown(&r)).zip(&cells) {
            for ((col, a), b) in cols.iter().zip(&ours).zip(theirs) {
                assert!(same(a, b), "{row} / {col}: {a}, the reference server {b}\n{q}");
            }
        }
        queries += 1;
    }
    assert_eq!(queries, 14);
}

/// Checked by hand against the cells themselves: a ratio rule at an
/// aggregate is the ratio of the aggregated amounts (the sum of the set
/// adds the months' ratios up), and the days rule, which takes a total it
/// does not know for a period, works the figure out from the aggregated
/// amounts with no period before it.
#[test]
fn a_rule_at_an_aggregate_reads_the_aggregated_cells() {
    let (_dir, db) = db();
    let set = format!("{{{SPELL}.[s04], {SPELL}.[s05], {SPELL}.[s06]}}");
    let r = run(
        &db,
        &format!(
            "WITH MEMBER {SPELL}.[Agg] AS Aggregate({set}) MEMBER {SPELL}.[Sum] AS Sum({set}) \
             SELECT {{{SPELL}.[Agg], {SPELL}.[Sum], {SPELL}.[Spell Q2]}} ON 0, \
             {{{RECKON}.[Leftover %], {RECKON}.[Owed Days], {RECKON}.[Vended]}} ON 1 \
             FROM [Quay Ledger] WHERE ([Moor].[Moor].[Sailed], [Slip].[Slip].[Leeward])"
        ),
    );
    let g = grid(&r);
    let total =
        |reckon: &str| ["s04", "s05", "s06"].iter().map(|m| at(&db, "Sailed", m, "Leeward", reckon)).sum::<f64>();
    let (vended, outlay, owed) = (total("Vended"), total("Outlay"), total("Owed"));
    assert!(vended > 0.0 && outlay > 0.0 && owed > 0.0);
    assert!(close(g[0][0], (vended - outlay) / vended), "{}", g[0][0]);
    let ratios: f64 = ["s04", "s05", "s06"].iter().map(|m| at(&db, "Sailed", m, "Leeward", "Leftover %")).sum();
    assert!(close(g[0][1], ratios) && !close(g[0][0], ratios));
    // The quarter the dimension holds is the same ratio, by the same rule.
    assert!(close(g[0][2], g[0][0]));
    assert!(close(g[1][0], owed * 90.0 / vended), "{}", g[1][0]);
    // The quarter takes its last month's figure instead.
    assert!(close(g[1][2], at(&db, "Sailed", "s06", "Leeward", "Owed Days")));
    assert!(!close(g[1][0], g[1][2]));
    assert!(close(g[2][0], vended) && close(g[2][1], vended) && close(g[2][2], vended));
}

/// A rule that passes a cell on (`CONTINUE` at the total of the versions)
/// leaves an aggregate crossing it the sum of the leaf cells under both,
/// as it leaves a consolidation. (The reference server gives that with
/// `SKIPCHECK` and feeders, and the rule's figure for one version without.)
#[test]
fn a_rule_that_passes_leaves_the_sum_of_the_leaves() {
    let (_dir, db) = db();
    let r = run(
        &db,
        &format!(
            "WITH MEMBER {SPELL}.[Late] AS Aggregate({{{SPELL}.[s10], {SPELL}.[s11], {SPELL}.[s12]}}) \
             SELECT {{[Moor].[Moor].[Every Moor], [Moor].[Moor].[Sailed]}} ON 0, \
             {{[Slip].[Slip].[k1], [Slip].[Slip].[All Slips], [Slip].[Slip].[Net Slips]}} ON 1 \
             FROM [Quay Ledger] WHERE ({SPELL}.[Late], {RECKON}.[Owed Days])"
        ),
    );
    let g = grid(&r);
    let leaves = |slips: &[(&str, f64)]| {
        let mut sum = 0.0;
        for moor in ["Sailed", "Charted"] {
            for spell in ["s10", "s11", "s12"] {
                for (slip, w) in slips {
                    sum += w * at(&db, moor, spell, slip, "Owed Days");
                }
            }
        }
        sum
    };
    assert!(close(g[0][0], leaves(&[("k1", 1.0)])), "{}", g[0][0]);
    assert!(close(g[1][0], leaves(&[("k1", 1.0), ("k2", 1.0), ("k3", 1.0), ("k4", 1.0)])), "{}", g[1][0]);
    assert!(close(g[2][0], leaves(&[("k1", 1.0), ("k2", 1.0), ("k3", -1.0), ("k4", -1.0)])), "{}", g[2][0]);
    // One version: the rule's figure from the aggregated amounts.
    let total = |reckon: &str| ["s10", "s11", "s12"].iter().map(|m| at(&db, "Sailed", m, "k1", reckon)).sum::<f64>();
    assert!(close(g[0][1], total("Owed") * 90.0 / total("Vended")), "{}", g[0][1]);
    assert!(!close(g[0][0], g[0][1]));
}

/// Sets the reference server does not aggregate are summed: tuples that
/// are not every combination of their members (it gives an empty cell),
/// and a set with a calculated member (it gives that member alone).
#[test]
fn sets_that_are_no_total_are_summed() {
    let (_dir, db) = db();
    let ragged = format!("{{({SPELL}.[s01], [Slip].[Slip].[k1]), ({SPELL}.[s02], [Slip].[Slip].[k3])}}");
    let r = run(
        &db,
        &format!(
            "WITH MEMBER {SPELL}.[Agg] AS Aggregate({ragged}) MEMBER {SPELL}.[Sum] AS Sum({ragged}) \
             MEMBER {SPELL}.[Twice] AS {SPELL}.[s01] * 2 \
             MEMBER {SPELL}.[AggCalc] AS Aggregate({{{SPELL}.[Twice], {SPELL}.[s02]}}) \
             SELECT {{{SPELL}.[Agg], {SPELL}.[Sum], {SPELL}.[AggCalc]}} ON 0, \
             {{{RECKON}.[Vended], {RECKON}.[Leftover %]}} ON 1 \
             FROM [Quay Ledger] WHERE ([Moor].[Moor].[Sailed], [Slip].[Slip].[k1])"
        ),
    );
    let g = grid(&r);
    let vended = at(&db, "Sailed", "s01", "k1", "Vended") + at(&db, "Sailed", "s02", "k3", "Vended");
    assert!(vended > 0.0 && close(g[0][0], vended) && close(g[0][1], vended), "{g:?}");
    let ratios = at(&db, "Sailed", "s01", "k1", "Leftover %") + at(&db, "Sailed", "s02", "k3", "Leftover %");
    assert!(close(g[1][0], ratios) && close(g[1][1], ratios), "{g:?}");
    let with_calc = 2.0 * at(&db, "Sailed", "s01", "k1", "Vended") + at(&db, "Sailed", "s02", "k1", "Vended");
    assert!(close(g[0][2], with_calc), "{g:?}");
}

/// `NON EMPTY` keeps an aggregate by its cells, like any member: one over
/// members without values goes, and so does one over no members (which
/// the reference server keeps, every cell of it empty). Every run gives
/// the same rows.
#[test]
fn non_empty_keeps_an_aggregate_by_its_cells() {
    let (_dir, db) = db();
    let slip = "[Slip].[Slip]";
    let q = format!(
        "WITH MEMBER {slip}.[AggL] AS Aggregate({{{slip}.[k1], {slip}.[k2]}}) \
         MEMBER {slip}.[AggW] AS Aggregate({{{slip}.[k3], {slip}.[k4]}}) \
         MEMBER {slip}.[Agg4] AS Aggregate({{{slip}.[k4]}}) MEMBER {slip}.[AggNone] AS Aggregate({{}}) \
         SELECT NON EMPTY {{{SPELL}.[s08], {SPELL}.[s10], {SPELL}.[Spell Q4], {SPELL}.[Whole Spell]}} ON 0, \
         NON EMPTY {{{slip}.[AggL], {slip}.[AggW], {slip}.[Agg4], {slip}.[AggNone], {slip}.[k4]}} \
         * {{{RECKON}.[Vended], {RECKON}.[Owed Days], {RECKON}.[Leftover %], {RECKON}.[Idle]}} ON 1 \
         FROM [Quay Ledger] WHERE ([Moor].[Moor].[Charted])"
    );
    let first = run(&db, &q);
    assert_eq!(names(&first, 0), ["s08", "Whole Spell"]);
    assert_eq!(
        names(&first, 1),
        ["AggL|Vended", "AggL|Owed Days", "AggL|Leftover %", "AggW|Vended", "AggW|Owed Days", "AggW|Leftover %"]
    );
    for _ in 0..5 {
        let again = run(&db, &q);
        assert_eq!(names(&again, 1), names(&first, 1));
        assert_eq!(grid(&again), grid(&first));
    }
}

/// A rollup defined in the query is an aggregate of its set: it stands in
/// rows and columns like a consolidation, with the rules' figures of one.
#[test]
fn a_rollup_defined_in_the_query_is_an_aggregate() {
    let (_dir, db) = db();
    let set = format!("{{{SPELL}.[s01], {SPELL}.[s02], {SPELL}.[s03]}}");
    let r = run(
        &db,
        &format!(
            "WITH MEMBER {SPELL}.[First Three] AS Aggregate({set}) MEMBER {SPELL}.[Agg] AS Aggregate({set}) \
             SELECT {{{SPELL}.[First Three], {SPELL}.[Agg], {SPELL}.[Spell Q1]}} ON 0, \
             {{{RECKON}.[Vended], {RECKON}.[Leftover %], {RECKON}.[pLev]}} ON 1 \
             FROM [Quay Ledger] WHERE ([Moor].[Moor].[Sailed], [Slip].[Slip].[k1])"
        ),
    );
    assert_eq!(names(&r, 0), ["First Three", "Agg", "Spell Q1"]);
    let g = grid(&r);
    for row in &g {
        assert!(close(row[0], row[1]), "{g:?}");
    }
    assert!(close(g[0][0], g[0][2]) && close(g[1][0], g[1][2]));
    // The rollup has no level and no name for the rules; the quarter has.
    assert!(close(g[2][0], 1000.0) && close(g[2][2], 1010.0), "{g:?}");
}
