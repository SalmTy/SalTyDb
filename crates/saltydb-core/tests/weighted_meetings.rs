//! Cells at which members of two hierarchies of a dimension meet at leaves
//! that count by weights: the cube's rules are worked out once, at the
//! weighted total, in every form such a cell is read in. (The values are
//! worked out by hand from the tables below, and are the reference
//! server's where it answers.)

use saltydb_core::config::SyncMode;
use saltydb_core::mdx::{AllowAll, MdxOptions};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};
use std::sync::Arc;

struct Db {
    db: Arc<Database>,
    _dir: tempfile::TempDir,
}

/// P:   T (X (a, -b), Y (c, 2d))          Alt: N (S (3a, c), -R (b, d))
/// Q:   U (E (i, 2j), -F (k))             Alt: V (G (2i, j, k))
/// C of P, Q, M: va is a 1, b 2, c 4, d 8 times i 1, j 10, k 100; wa the
/// same two numbers added; t a text, "bi" at b and i. D of P, Q, L: l3 as
/// va. O of L and M, for queries of a cube without P.
fn build() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Weighted", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = Vec::new();
    let mut hierarchy = |d: &str, h: &str, texts: &str, names: &str, edges: &[(&str, &str, f64)]| {
        ops.push(match h {
            "" => Op::CreateDimension { name: d.into() },
            _ => Op::CreateHierarchy { dimension: d.into(), name: h.into() },
        });
        for n in names.split(' ') {
            let element_type = match n {
                _ if edges.iter().any(|(p, ..)| *p == n) => ElementType::Consolidated,
                _ if texts.split(' ').any(|t| t == n) => ElementType::String,
                _ => ElementType::Numeric,
            };
            ops.push(Op::AddElement { dimension: d.into(), hierarchy: h.into(), name: n.into(), element_type });
        }
        for (p, c, w) in edges {
            ops.push(Op::AddEdge {
                dimension: d.into(),
                hierarchy: h.into(),
                parent: p.to_string(),
                child: c.to_string(),
                weight: *w,
            });
        }
    };
    let p = [("T", "X", 1.0), ("T", "Y", 1.0), ("X", "a", 1.0), ("X", "b", -1.0), ("Y", "c", 1.0), ("Y", "d", 2.0)];
    let alt = [("N", "S", 1.0), ("N", "R", -1.0), ("S", "a", 3.0), ("S", "c", 1.0), ("R", "b", 1.0), ("R", "d", 1.0)];
    hierarchy("P", "", "", "T X Y a b c d", &p);
    hierarchy("P", "Alt", "", "N S R a c b d", &alt);
    hierarchy(
        "Q",
        "",
        "",
        "U E F i j k",
        &[("U", "E", 1.0), ("U", "F", -1.0), ("E", "i", 1.0), ("E", "j", 2.0), ("F", "k", 1.0)],
    );
    hierarchy("Q", "Alt", "", "V G i j k", &[("V", "G", 1.0), ("G", "i", 2.0), ("G", "j", 1.0), ("G", "k", 1.0)]);
    hierarchy("M", "", "t rt", "va wa one cn ra no plus nn stet pp far alt altc kids avg min count x y t rt", &[]);
    hierarchy("L", "", "", "l l2 l3 x", &[]);
    for (name, dimensions) in [("C", ["P", "Q", "M"].as_slice()), ("D", &["P", "Q", "L"]), ("O", &["L", "M"])] {
        ops.push(Op::CreateCube { name: name.into(), dimensions: dimensions.iter().map(|d| d.to_string()).collect() });
    }
    let rules = "['one'] = 1; ['cn'] = N: 1; ['cn'] = C: 3; ['ra'] = ['va'] \\ ['wa']; ['no'] = N: ['va'] * 2;
        ['plus'] = C: ['va'] + 1; ['nn'] = N: ['va'] + 1; ['stet'] = N: ['va'] + 1; ['stet'] = C: STET;
        ['pp'] = ['ra'] * 100; ['far'] = DB('D', !P, !Q, 'l2'); ['alt'] = ['P':'Alt':'S', 'va'];
        ['altc'] = ['P':'Alt':'S', 'cn']; ['kids'] = C: ConsolidateChildren('P'); ['kids'] = N: ['va'];
        ['avg'] = C: ConsolidatedAvg(1, 'C', !P, !Q, 'va'); ['min'] = C: ConsolidatedMin(1, 'C', !P, !Q, 'va');
        ['count'] = C: ConsolidatedCount(0, 'C', !P, !Q, 'va');
        ['rt'] = S: 'x' | STR(['va'], 8, 2);";
    ops.push(Op::SetRules { cube: "C".into(), rules: Some(rules.into()) });
    let rules = "['l'] = DB('C', !P, !Q, 'va'); ['l2'] = N: ['l3'] * 2; ['l2'] = C: DB('C', !P, !Q, 'ra');";
    ops.push(Op::SetRules { cube: "D".into(), rules: Some(rules.into()) });
    db.execute(ops).unwrap();
    for (p, x) in [("a", 1.0), ("b", 2.0), ("c", 4.0), ("d", 8.0)] {
        for (q, y) in [("i", 1.0), ("j", 10.0), ("k", 100.0)] {
            write(&db, "C", [p, q, "va"], x * y);
            write(&db, "C", [p, q, "wa"], x + y);
            write(&db, "C", [p, q, "t"], format!("{p}{q}"));
            write(&db, "D", [p, q, "l3"], x * y);
        }
    }
    Db { db, _dir: dir }
}

fn write<const N: usize>(db: &Database, cube: &str, at: [&str; N], v: impl Into<CellValue>) {
    let model = db.model();
    let coords = model.resolve(model.cube(cube).unwrap(), &at.map(Into::into)).unwrap();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }]).unwrap();
}

impl Db {
    /// The cells of a query, by the paths that take steps together and one
    /// by one, which must agree: a row a line, `-` for an empty cell.
    fn rows(&self, q: &str) -> Vec<String> {
        let shown = |cell_by_cell| {
            let opts = MdxOptions { cell_by_cell, ..Default::default() };
            let r = saltydb_core::mdx::parse_query(q)
                .and_then(|q| saltydb_core::mdx::execute(&self.db.model(), &q, opts, &AllowAll))
                .unwrap_or_else(|e| panic!("{q}: {e}"));
            let one = |i: usize| {
                let c = r.cells.get(i).unwrap();
                match c.value {
                    CellValue::String(s) if !s.is_empty() => s.replace(' ', ""),
                    CellValue::Number(n) if !c.is_null => format!("{}", (n * 1e6).round() / 1e6),
                    _ => "-".to_string(),
                }
            };
            let cells: Vec<String> = (0..r.cells.len()).map(one).collect();
            cells.chunks(r.axes[0].tuples.len().max(1)).map(|c| c.join(" ")).collect::<Vec<_>>()
        };
        let got = shown(false);
        assert_eq!(got, shown(true), "one by one: {q}");
        got
    }
}

/// `X&N` as a tuple of a member of the dimension's own hierarchy and one of
/// Alt.
fn pair(d: &str, both: &str) -> String {
    let (own, alt) = both.split_once('&').unwrap();
    format!("[{d}].[{d}].[{own}],[{d}].[Alt].[{alt}]")
}

const MEASURES: [&str; 14] =
    ["va", "wa", "one", "cn", "ra", "no", "plus", "nn", "stet", "pp", "far", "altc", "t", "rt"];

/// Where P meets, by the members and the leaves under both with their
/// weights: each measure at i of Q. (T and N: 3a, b, c, -2d; X and S: 3a,
/// a total of one leaf; b and N, X and b: the leaf b itself, at -1.)
/// ra is va / wa of the totals, nn has a rule for leaves alone, so that
/// its total adds the leaves' up; a leaf's cell is by the rules of leaves,
/// of its weighted numbers. (altc names S, which Y shares c alone with, once.)
const AT_I: [(&str, &str); 9] = [
    ("T&N", "-7 -4 1 3 1.75 -14 -6 -4 -4 175 1.75 3 - x-7.00"),
    ("T&S", "7 11 1 3 0.636364 14 8 11 11 63.636364 0.636364 3 - x7.00"),
    ("X&N", "5 9 1 3 0.555556 10 6 9 9 55.555556 0.555556 3 - x5.00"),
    ("X&S", "3 6 1 3 0.5 6 4 6 6 50 0.5 3 - x3.00"),
    ("X&R", "-2 -3 1 3 0.666667 -4 -1 -3 -3 66.666667 0.666667 3 - x-2.00"),
    ("Y&N", "-12 -13 1 3 0.923077 -24 -11 -13 -13 92.307692 0.923077 1 - x-12.00"),
    ("Y&R", "16 18 1 3 0.888889 32 17 18 18 88.888889 0.888889 1 - x16.00"),
    ("b&N", "-2 -3 1 1 0.666667 -4 - -1 -1 66.666667 -4 3 bi x-2.00"),
    ("X&b", "-2 -3 1 1 0.666667 -4 - -1 -1 66.666667 -4 3 bi x-2.00"),
];

/// Both dimensions meet, or Q stands at a total (E: i and 2j).
const OF_BOTH: [(&str, &str, &str); 7] = [
    // (2i, 2j) and (3a, b): 5 * 22, and the sums of w * (x + y).
    ("X&N", "E&V", "110 108 1 3 1.018519 220 111"),
    // (2i, 2j, -k)
    ("X&N", "U&G", "-390 -297 1 3 1.313131 -780 -389"),
    ("Y&R", "F&G", "1600 216 1 3 7.407407 3200 1601"),
    ("T&N", "E&V", "-154 38 1 3 -4.052632 -308 -153"),
    // A leaf of P beside a total of Q is a total.
    ("b&N", "E&V", "-44 -30 1 3 1.466667 -88 -43"),
    // A leaf of each: a leaf's cell. (F and G share k alone, once.)
    ("b&N", "F&G", "-200 -102 1 1 1.960784 -400 -"),
    ("b&N", "j&G", "-20 -12 1 1 1.666667 -40 -"),
];

fn columns(measures: &[&str]) -> String {
    measures.iter().map(|m| format!("[M].[M].[{m}]")).collect::<Vec<_>>().join(",")
}

#[test]
fn rules_are_worked_out_at_the_weighted_total() {
    let db = build();
    let rows: Vec<String> = AT_I.iter().map(|(at, _)| format!("({})", pair("P", at))).collect();
    let q = format!("SELECT {{{}}} ON 0, {{{}}} ON 1 FROM [C] WHERE ([Q].[Q].[i])", columns(&MEASURES), rows.join(","));
    let got = db.rows(&q);
    for ((at, want), got) in AT_I.iter().zip(&got) {
        assert_eq!(got, want, "{at}");
    }
    // One of the two in the slicer, and both on axes of their own.
    for (at, want) in AT_I {
        let (own, alt) = at.split_once('&').unwrap();
        let sliced = format!(
            "SELECT {{{}}} ON 0, {{[P].[Alt].[{alt}]}} ON 1 FROM [C] WHERE ([P].[P].[{own}],[Q].[Q].[i])",
            columns(&MEASURES)
        );
        assert_eq!(db.rows(&sliced), [want], "{at}");
    }
    let measures = &MEASURES[..7];
    let rows: Vec<String> = OF_BOTH.iter().map(|(p, q, _)| format!("({},{})", pair("P", p), pair("Q", q))).collect();
    let got = db.rows(&format!("SELECT {{{}}} ON 0, {{{}}} ON 1 FROM [C]", columns(measures), rows.join(",")));
    for ((p, q, want), got) in OF_BOTH.iter().zip(&got) {
        assert_eq!(got, want, "{p} {q}");
    }
    // Q at E of the default hierarchy alone: i and 2j, 21 times P's.
    let q = "SELECT {[M].[M].[va],[M].[M].[wa],[M].[M].[cn],[M].[M].[ra],[M].[M].[no]} ON 0, \
             {([P].[P].[T],[P].[Alt].[N]),([P].[P].[b],[P].[Alt].[N])} ON 1 FROM [C] WHERE ([Q].[Q].[E])";
    assert_eq!(db.rows(q), ["-147 42 3 -3.5 -294", "-42 -27 3 1.555556 -84"]);
}

/// The same cells named with their cube, from the cube itself, from
/// another with the dimensions and from one without, in a set by itself,
/// in a calculated member's arithmetic, through a rule of another cube and
/// at an aggregate.
#[test]
fn every_form_reads_the_same_weighted_total() {
    let db = build();
    for (at, want) in AT_I {
        let want: Vec<&str> = want.split(' ').collect();
        let both = pair("P", at);
        for (m, want) in MEASURES.iter().zip(&want) {
            let cell = format!("[C].({both},[Q].[Q].[i],[M].[M].[{m}])");
            // Of D: named, and as the row's.
            let q = format!("WITH MEMBER [L].[L].[z] AS {cell} SELECT {{[L].[L].[z]}} ON 0 FROM [D]");
            assert_eq!(db.rows(&q), [*want], "{q}");
            let q = format!(
                "WITH MEMBER [L].[L].[z] AS [C].([M].[M].[{m}]) SELECT {{[L].[L].[z]}} ON 0, {{({both})}} ON 1 \
                 FROM [D] WHERE ([Q].[Q].[i])"
            );
            assert_eq!(db.rows(&q), [*want], "{q}");
            for from in ["O", "C"] {
                let q = format!("WITH MEMBER [M].[M].[z] AS {cell} SELECT {{[M].[M].[z]}} ON 0 FROM [{from}]");
                assert_eq!(db.rows(&q), [*want], "{q}");
            }
            // In a set by itself: a condition with the value, and with
            // another.
            let Ok(n) = want.parse::<f64>() else { continue };
            for (low, high, kept) in [(n - 0.001, n + 0.001, 1), (n + 0.001, n + 1.0, 0)] {
                let set = format!("Filter({{({both})}}, [C].([Q].[Q].[i],[M].[M].[{m}]) > {low} AND [C].([Q].[Q].[i],[M].[M].[{m}]) < {high})");
                let r = saltydb_core::mdx::execute_set(&db.db.model(), &set, MdxOptions::default(), &AllowAll);
                assert_eq!(r.unwrap().tuples.len(), kept, "{set}");
            }
        }
        // Another cube whose rules read this one at the same members: the
        // stored numbers of D are those of va.
        let q = format!(
            "SELECT {{[L].[L].[l],[L].[L].[l2],[L].[L].[l3]}} ON 0, {{({both})}} ON 1 FROM [D] WHERE ([Q].[Q].[i])"
        );
        assert_eq!(db.rows(&q), [format!("{} {} {}", want[0], want[10], want[0])], "{q}");
        // An aggregate of measures there is the sum of the two totals.
        let sum = want[0].parse::<f64>().unwrap() + want[1].parse::<f64>().unwrap();
        let q = format!(
            "WITH MEMBER [M].[M].[z] AS Aggregate({{[M].[M].[va],[M].[M].[wa]}}) SELECT {{[M].[M].[z]}} ON 0, \
             {{({both})}} ON 1 FROM [C] WHERE ([Q].[Q].[i])"
        );
        assert_eq!(db.rows(&q), [format!("{sum}")], "{q}");
    }
}

/// A rule's reference to a consolidation of another hierarchy than the
/// cell's own total is at the weighted leaves of both: S has 3a and c, so
/// `cn` there is that of a total (3) at T and X, and of S itself at the
/// leaves, and va 3 + 4 and 3. (Y and S share c alone, once: the leaf's own
/// cell, 1 and 4.) A rule that adds up the children of a total made
/// so adds its leaves, each by its weight.
#[test]
fn a_rules_reference_meets_its_cells_total_by_the_weights() {
    let db = build();
    let q = "SELECT {[M].[M].[alt],[M].[M].[altc]} ON 0, {[P].[P].[T],[P].[P].[X],[P].[P].[Y],[P].[P].[a]} ON 1 \
             FROM [C] WHERE ([Q].[Q].[i])";
    assert_eq!(db.rows(q), ["7 3", "3 3", "4 1", "7 3"]);
    let q = "SELECT {[M].[M].[kids]} ON 0, {([P].[P].[T],[P].[Alt].[N]),([P].[P].[X],[P].[Alt].[N]), \
             ([P].[P].[b],[P].[Alt].[N])} ON 1 FROM [C] WHERE ([Q].[Q].[i])";
    assert_eq!(db.rows(q), ["-7", "5", "-2"]);
}

/// A reference to an element of one of the hierarchies that meet takes the
/// place of that one's member and meets the other: `['P':'Alt':'S']` at X
/// and N is X and S (3a), at Y and N c; and the average, least and count of
/// a total's leaves are those of the leaves that meet, by their weights
/// (-7 / 4, and 8 at -2).
#[test]
fn a_rule_at_members_that_meet_reads_the_leaves_they_share() {
    let db = build();
    let q = "SELECT {[M].[M].[alt],[M].[M].[avg],[M].[M].[min],[M].[M].[count]} ON 0, \
             {([P].[P].[T],[P].[Alt].[N]),([P].[P].[X],[P].[Alt].[N]),([P].[P].[X],[P].[Alt].[R]), \
             ([P].[P].[Y],[P].[Alt].[N]),([P].[P].[X],[P].[Alt].[S])} ON 1 FROM [C] WHERE ([Q].[Q].[i])";
    assert_eq!(db.rows(q), ["7 -1.75 -16 4", "3 2.5 2 2", "3 -2 -2 1", "4 -6 -16 2", "3 3 3 1"]);
    // Of each hierarchy a member named: T and S, at the cell of X and N.
    let q = "WITH MEMBER [M].[M].[z] AS [C].([P].[P].[T],[P].[Alt].[S],[M].[M].[alt]) SELECT {[M].[M].[z]} ON 0, \
             {([P].[P].[X],[P].[Alt].[N])} ON 1 FROM [C] WHERE ([Q].[Q].[i])";
    assert_eq!(db.rows(q), ["7"]);
}

/// Leaves that count once keep what they had: a cell of one leaf is that
/// leaf's, whichever members meet there.
#[test]
fn a_leaf_that_counts_once_is_read_as_itself() {
    let db = build();
    // Y and S meet at c, b and R at b.
    let q = "SELECT {[M].[M].[va],[M].[M].[cn],[M].[M].[nn],[M].[M].[t]} ON 0, \
             {([P].[P].[Y],[P].[Alt].[S]),([P].[P].[b],[P].[Alt].[R]),([P].[P].[b],[P].[Alt].[S])} ON 1 \
             FROM [C] WHERE ([Q].[Q].[i])";
    assert_eq!(db.rows(q), ["4 1 5 ci", "2 1 3 bi", "- - - -"]);
}

/// A rule round in a circle at such a cell, or at an aggregate, leaves that
/// cell without a value, as it does an element's own cell: the query is
/// answered, its other cells with theirs. (It failed the whole query.)
#[test]
fn a_circle_where_members_meet_is_a_cell_without_a_value() {
    let db = build();
    let rules = "['one'] = N: ['one'] + 1; ['cn'] = C: ['cn'] + 1; ['ra'] = C: ['no'] + 1; ['no'] = C: ['ra'];
        ['plus'] = C: ['P':'Alt':'S', 'plus'] + 1;";
    db.db.execute(vec![Op::SetRules { cube: "C".into(), rules: Some(rules.into()) }]).unwrap();
    let columns = ["va", "one", "cn", "ra", "plus"].map(|m| format!("[M].[M].[{m}]")).join(",");
    let rows = [("X&R", "-2 NaN NaN NaN NaN"), ("Y&N", "-12 NaN NaN NaN 1"), ("b&N", "-2 NaN - - -")];
    for (both, want) in rows {
        let q = format!("SELECT {{{columns}}} ON 0, {{({})}} ON 1 FROM [C] WHERE ([Q].[Q].[i])", pair("P", both));
        assert_eq!(db.rows(&q), [want], "{both}");
    }
    let q = format!(
        "WITH MEMBER [P].[P].[sum] AS Aggregate({{[P].[P].[a], [P].[P].[c]}}) \
         SELECT {{{columns}}} ON 0, {{[P].[P].[sum]}} ON 1 FROM [C] WHERE ([Q].[Q].[i])"
    );
    assert_eq!(db.rows(&q), ["5 NaN NaN NaN NaN"]);
}
