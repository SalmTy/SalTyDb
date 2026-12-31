//! Totals over leaves whose rules read totals that rules give (`C:`, or a
//! statement for leaves and totals alike), beneath which nothing need be
//! held: each is the sum of its leaves, whatever was read and written
//! before.

use saltydb_core::config::SyncMode;
use saltydb_core::{AttrValue, AttributeKind, CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

fn element(d: &str, name: &str, element_type: ElementType) -> Op {
    Op::AddElement { dimension: d.into(), hierarchy: String::new(), name: name.into(), element_type }
}

fn under(d: &str, parent: &str, child: &str) -> Op {
    Op::AddEdge {
        dimension: d.into(),
        hierarchy: String::new(),
        parent: parent.into(),
        child: child.into(),
        weight: 1.0,
    }
}

const PORTS: [&str; 4] = ["p1", "p2", "p3", "p4"];
const TERMS: [&str; 3] = ["t1", "t2", "t3"];
/// Leaves of Route: totals of Port, a leaf of it, and a name it lacks.
const ROUTES: [&str; 5] = ["East", "West", "Coast", "p2", "Inland"];
const FIGS: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

/// Port (p1, p2 under East, p3, p4 under West, those two under Coast, and
/// Bare with nothing beneath it), Term (t1..t3 under Year; attribute Prior,
/// Year for t1), Route (under Whole), Fig (and the text Note). Cubes Quay
/// and Dock of Port x Term x Fig, Trip of Route x Term x Fig, Ferry of
/// Route x Port x Term x Fig.
fn harbour(dir: &std::path::Path) -> std::sync::Arc<Database> {
    let mut c = DatabaseConfig::in_dir("H", dir);
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops: Vec<Op> = ["Port", "Term", "Route", "Fig"].map(|d| Op::CreateDimension { name: d.into() }).into();
    for t in ["Coast", "East", "West", "Bare"] {
        ops.push(element("Port", t, ElementType::Consolidated));
    }
    ops.extend(PORTS.map(|p| element("Port", p, ElementType::Numeric)));
    for (t, c) in [("Coast", "East"), ("Coast", "West"), ("East", "p1"), ("East", "p2"), ("West", "p3"), ("West", "p4")]
    {
        ops.push(under("Port", t, c));
    }
    for (d, total, leaves) in [("Term", "Year", &TERMS[..]), ("Route", "Whole", &ROUTES)] {
        ops.push(element(d, total, ElementType::Consolidated));
        for l in leaves {
            ops.push(element(d, l, ElementType::Numeric));
            ops.push(under(d, total, l));
        }
    }
    ops.push(Op::AddAttribute { dimension: "Term".into(), name: "Prior".into(), kind: AttributeKind::String });
    for (t, prior) in [("t1", "Year"), ("t2", "t1"), ("t3", "t2")] {
        ops.push(Op::SetAttribute {
            dimension: "Term".into(),
            element: t.into(),
            hierarchy: String::new(),
            attribute: "Prior".into(),
            value: Some(AttrValue::Text(prior.into())),
        });
    }
    ops.extend(FIGS.map(|f| element("Fig", f, ElementType::Numeric)));
    ops.push(element("Fig", "Note", ElementType::String));
    for (cube, by) in [("Quay", "Port"), ("Dock", "Port"), ("Trip", "Route")] {
        ops.push(Op::CreateCube { name: cube.into(), dimensions: vec![by.into(), "Term".into(), "Fig".into()] });
    }
    let dimensions = ["Route", "Port", "Term", "Fig"].map(String::from).into();
    ops.push(Op::CreateCube { name: "Ferry".into(), dimensions });
    db.execute(ops).unwrap();
    db
}

fn write(db: &Database, cube: &str, at: &[&str], value: CellValue) {
    let model = db.model();
    let specs: Vec<_> = at.iter().map(|e| (*e).into()).collect();
    let coords = model.resolve(model.cube(cube).unwrap(), &specs).unwrap();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value }] }]).unwrap();
}

#[track_caller]
fn rules(db: &Database, cube: &str, text: &str) {
    db.execute(vec![Op::SetRules { cube: cube.into(), rules: Some(text.into()) }]).unwrap();
    let model = db.model();
    assert!(!model.rules_broken(model.cube(cube).unwrap()), "{text}");
}

fn number(db: &Database, cube: &str, at: &[&str]) -> f64 {
    let model = db.model();
    let cube = model.cube(cube).unwrap();
    let specs: Vec<_> = at.iter().map(|e| (*e).into()).collect();
    match model.read_cell(cube, &model.resolve(cube, &specs).unwrap()).unwrap() {
        CellValue::Number(n) => n,
        other => panic!("{other:?}"),
    }
}

/// The totals of a figure are the sums of its leaves (the totals read
/// first: nothing is kept of the leaves); the sum.
#[track_caller]
fn sums(db: &Database, cube: &str, fig: &str, what: &str) -> f64 {
    let (total, leaves): (&str, &[&str]) = if cube == "Trip" { ("Whole", &ROUTES) } else { ("Coast", &PORTS) };
    let all = number(db, cube, &[total, "Year", fig]);
    let year: Vec<f64> = TERMS.iter().map(|t| number(db, cube, &[total, t, fig])).collect();
    let of = |t: &str| leaves.iter().map(|l| number(db, cube, &[l, t, fig])).sum::<f64>();
    let want: Vec<f64> = TERMS.iter().map(|t| of(t)).collect();
    // (An error cell is one whatever it says.)
    let near = |a: f64, b: f64| {
        a == b || !a.is_finite() && !b.is_finite() || (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
    };
    assert!(
        year.iter().zip(&want).all(|(a, b)| near(*a, *b)),
        "{cube} {fig} by term {year:?}, leaves {want:?}: {what}"
    );
    let sum = want.iter().sum::<f64>();
    assert!(near(all, sum), "{cube} {fig} {all}, leaves {sum}: {what}");
    sum
}

/// Each way a rule gives a total something its leaves do not show, and each
/// way a leaf reads it.
#[test]
fn totals_over_leaves_that_read_what_rules_give_a_total() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbour(dir.path());
    let dock = |f: &str, p: &str, v: f64| write(&db, "Dock", &[p, "t2", f], v.into());
    let given = [
        // (Of leaves of its own, of two that differ, over nothing at all.)
        "['c'] = C: ['a'] * 2;",
        "['c'] = ['a'] * ['b'];",
        "['c'] = C: IF(['a'] > 0, ['a'] / ['b'], 0);",
        "['c'] = C: 5;",
        "['c'] = C: IF(!Port @= 'East', ['a'], 3);",
        // (To some totals alone, by their elements.)
        "['c'] = C: IF(ELLEV('Port', !Port) > 1, ['a'], CONTINUE); ['c'] = C: IF(!Term @= 't2', ['a'] + 1, 0);",
        "['Coast', 'c'] = C: ['East', 'a']; ['East', 'c'] = C: ['Coast', 'c'] + 1;",
        // (Through another total rules give, here and in another cube.)
        "['d'] = C: ['a'] * 3; ['c'] = C: ['d'] - 1;",
        "['c'] = C: DB('Quay', !Port, !Term, 'd');",
        "['c'] = C: DB('Quay', 'Coast', ATTRS('Term', !Term, 'Prior'), 'd');",
        "['c'] = C: DB('Trip', !Port, !Term, 'a');",
        // (Round in a circle: no value, nor has a total over it.)
        "['Coast', 'c'] = C: ['East', 'c']; ['East', 'c'] = C: ['Coast', 'c'];",
        // (Named by one position twice.)
        "['c'] = C: DB('Ferry', !Port, !Port, !Term, 'a');",
        "['c'] = C: MAX(0, ['a'] - DB('Quay', !Port, !Term, 'b'));",
    ];
    let trip = "['b'] = N: DB('Dock', !Route, !Term, 'c'); ['c'] = N: DB('Dock', 'East', !Term, 'c');\
                ['d'] = N: DB('Dock', 'Coast', ATTRS('Term', !Term, 'Prior'), 'c') * 2;\
                ['e'] = N: DB('Dock', 'Coast', 'Year', 'c') * ['a'];\
                ['f'] = N: IF(DB('Dock', !Route, 'Year', 'c') > 1, 1, 0);";
    rules(&db, "Quay", "['d'] = C: ['b'] + 1;");
    rules(&db, "Trip", trip);
    write(&db, "Trip", &["East", "t2", "a"], 4.0.into());
    write(&db, "Trip", &["Inland", "t1", "a"], 2.0.into());
    write(&db, "Quay", &["p4", "t2", "b"], (-2.5).into());
    // (Not at the first leaf of either total.)
    for total in ["East", "Coast"] {
        write(&db, "Ferry", &[total, "p2", "t2", "a"], 2.0.into());
    }
    let mut told = Vec::new();
    for given in given {
        rules(&db, "Dock", &format!("{given} ['e'] = N: ['East', 'c']; ['f'] = N: ['Coast', 'Year', 'c'] * 2;"));
        dock("a", "p1", 3.0);
        dock("b", "p2", 0.5);
        for (n, (f, p, v)) in [("a", "p1", 3.0), ("a", "p1", 7.0), ("b", "p2", 0.0), ("a", "p1", 0.0), ("a", "p3", 2.0)]
            .into_iter()
            .enumerate()
        {
            dock(f, p, v);
            let what = format!("{given} after write {n}");
            for f in ["e", "f"] {
                told.push(sums(&db, "Dock", f, &what));
            }
            for f in ["b", "c", "d", "e", "f"] {
                told.push(sums(&db, "Trip", f, &what));
            }
        }
        dock("a", "p3", 0.0);
    }
    assert!(told.iter().filter(|v| **v != 0.0).count() > told.len() / 2, "{told:?}");
}

/// Rules put together by chance, with writes in between.
#[test]
fn totals_over_leaves_that_read_what_chance_rules_give() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbour(dir.path());
    let mut seed = 0x0DD_BA11u64;
    let mut pick = |n: usize| {
        seed = saltydb_core::xorshift(seed);
        (seed >> 7) as usize % n
    };
    let (mut nonzero, mut all) = (0, 0);
    for round in 0..60 {
        // (Dock reads Quay, Quay itself, Trip both; each figure those before
        // it: no circles.)
        let mut texts = Vec::new();
        for (c, cube) in ["Quay", "Dock", "Trip"].into_iter().enumerate() {
            let mut text = String::new();
            for f in 2..6 {
                let mut term = || {
                    let from = FIGS[pick(f)];
                    if c > 0 && pick(2) == 0 {
                        let other = ["Quay", "Dock"][pick(c)];
                        let own = if cube == "Trip" { "!Route" } else { "!Port" };
                        let port = [own, own, "'East'", "'Coast'", "'p3'"][pick(5)];
                        let term = ["!Term", "!Term", "'Year'", "ATTRS('Term', !Term, 'Prior')"][pick(4)];
                        return format!("DB('{other}', {port}, {term}, '{}')", FIGS[pick(6)]);
                    }
                    let total = if cube == "Trip" { "Whole" } else { "Coast" };
                    match pick(4) {
                        0 => format!("['{total}', '{from}']"),
                        1 => format!("['Year', '{from}']"),
                        _ => format!("['{from}']"),
                    }
                };
                let (a, b, d) = (term(), term(), term());
                let expr = match pick(6) {
                    0 => a,
                    1 => format!("{a} * {b}"),
                    2 => format!("{a} + {b} * 2"),
                    3 => format!("IF({a} > 1, {b}, {d})"),
                    4 => format!("{a} \\ {b}"),
                    _ => format!("MAX({a}, {b}) - 1"),
                };
                let kind = ["N: ", "N: ", "C: ", ""][pick(4)];
                text.push_str(&format!("['{}'] = {kind}{expr};\n", FIGS[f]));
            }
            texts.push((cube, text));
        }
        for (cube, text) in &texts {
            rules(&db, cube, text);
        }
        for step in 0..4 {
            let cube = ["Quay", "Dock", "Trip"][pick(3)];
            let place = if cube == "Trip" { ROUTES[pick(5)] } else { PORTS[pick(4)] };
            let v = [0.0, 1.0, 2.0, 3.0][pick(4)];
            write(&db, cube, &[place, TERMS[pick(3)], FIGS[pick(2)]], v.into());
            for (cube, text) in &texts {
                for (f, line) in FIGS[2..].iter().zip(text.lines()) {
                    // (Totals that are the sums of their leaves.)
                    if line.contains("= N: ") {
                        let what = format!("round {round}, step {step}\n{texts:#?}");
                        nonzero += usize::from(sums(&db, cube, f, &what) != 0.0);
                        all += 1;
                    }
                }
            }
        }
    }
    assert!(nonzero > all / 4, "{nonzero} of {all} hold something");
}

/// The same over cells enough for what is listed and kept of large totals:
/// a rate that rules give a total from cells held elsewhere than it is read.
#[test]
fn a_large_total_over_a_rate_given_at_a_total() {
    const DAYS: usize = 150;
    const ITEMS: usize = 150;
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("L", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops: Vec<Op> = ["Day", "Item", "Fig"].map(|d| Op::CreateDimension { name: d.into() }).into();
    for (d, n) in [("Day", DAYS), ("Item", ITEMS)] {
        ops.push(element(d, "All", ElementType::Consolidated));
        for i in 0..n {
            ops.push(element(d, &format!("{d}{i}"), ElementType::Numeric));
            ops.push(under(d, "All", &format!("{d}{i}")));
        }
    }
    ops.extend(["qty", "x", "y", "rate", "v"].map(|f| element("Fig", f, ElementType::Numeric)));
    ops.push(Op::CreateCube { name: "Sold".into(), dimensions: ["Day", "Item", "Fig"].map(String::from).into() });
    db.execute(ops).unwrap();
    let put = |cells: Vec<(usize, usize, &str, f64)>| {
        let model = db.model();
        let cube = model.cube("Sold").unwrap();
        let cells = cells.into_iter().map(|(d, i, f, v)| {
            let at = [format!("Day{d}"), format!("Item{i}"), f.to_string()];
            let coords = model.resolve(cube, &at.each_ref().map(|e| e.as_str().into())).unwrap();
            CellWrite { coords, value: v.into() }
        });
        let cells = cells.collect();
        db.execute(vec![Op::WriteCells { cube: "Sold".into(), cells }]).unwrap();
    };
    put((0..DAYS * ITEMS).map(|n| (n / ITEMS, n % ITEMS, "qty", 1.0)).collect());
    // (What the rate is of: on other days than it divides by.)
    put((0..ITEMS).flat_map(|i| [(i % 7, i, "x", 2.0), (20 + i % 5, i, "y", 4.0)]).collect());
    for v in ["['qty'] * ['Day':'All', 'rate']", "['Day':'All', 'rate']", "['qty'] * DB('Sold', 'All', !Item, 'rate')"]
    {
        rules(&db, "Sold", &format!("['rate'] = C: ['x'] / ['y']; ['v'] = N: {v};"));
        let total = || number(&db, "Sold", &["All", "All", "v"]);
        let all = (DAYS * ITEMS) as f64 / 2.0;
        assert_eq!(total(), all, "{v}");
        put(vec![(22, 3, "y", 0.5)]);
        // (Of Item3, beside the 4 of another day.)
        let more = DAYS as f64 * (2.0 / 4.5 - 0.5);
        assert!((total() - all - more).abs() < 1e-6, "{v}: after a write");
        put(vec![(22, 3, "y", 0.0)]);
        assert_eq!(total(), all, "{v}: as it was");
    }
}

/// A rule that gives the totals of one level, by a condition on the
/// element, has nothing gone through where the totals read are of another.
#[test]
fn a_condition_on_the_total_leaves_out_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbour(dir.path());
    write(&db, "Dock", &["p1", "t2", "a"], 3.0.into());
    rules(&db, "Dock", "['c'] = C: IF(ELLEV('Term', !Term) > 0, ['a'], CONTINUE);");
    for (month, sum, gone_through) in [("!Term", 0.0, 0), ("'Year'", 45.0, 15)] {
        rules(&db, "Trip", &format!("['b'] = N: DB('Dock', 'East', {month}, 'c');"));
        saltydb_core::rules::stats::take();
        assert_eq!(number(&db, "Trip", &["Whole", "Year", "b"]), sum, "{month}");
        assert_eq!(saltydb_core::rules::stats::take().consolidated_cells, gone_through, "{month}");
    }
}

/// Text at a total, written there or given by a rule, is read as at a leaf.
#[test]
fn totals_over_leaves_that_read_text_at_a_total() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbour(dir.path());
    rules(&db, "Trip", "['b'] = N: LONG(DB('Dock', !Route, 'Year', 'Note')); ['c'] = N: IF(DB('Dock', 'Coast', !Term, 'Note') @= 'yes', 2, 0);");
    for note in ["yes", "", "no"] {
        write(&db, "Dock", &["East", "Year", "Note"], CellValue::String(note.into()));
        write(&db, "Dock", &["Coast", "t2", "Note"], CellValue::String(note.into()));
        assert_eq!(sums(&db, "Trip", "b", note), 3.0 * note.len() as f64);
        assert_eq!(sums(&db, "Trip", "c", note), if note == "yes" { 10.0 } else { 0.0 });
    }
}

/// Rules for leaves alone give no total: none is looked for among the cells
/// their sources stand at, at whatever total and after whatever write. With a
/// statement for a total they are, and the total counts what it gives. (They
/// were gone through for every source at every reading: of a total over 2,500
/// elements, a quarter of what reading it after a write took.)
#[test]
fn totals_are_looked_for_where_a_rule_can_give_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbour(dir.path());
    let looked = |fig: &str| {
        saltydb_core::rules::stats::take();
        let v = number(&db, "Quay", &["Coast", "Year", fig]);
        (v, saltydb_core::rules::stats::take().totals_looked_for)
    };
    rules(&db, "Quay", "['b'] = N: ['a'] * ['e'];\n['c'] = N: ['b'] - DB('Dock', !Port, !Term, 'a') / 5;");
    rules(&db, "Dock", "['b'] = N: ['a'] * 3;");
    for (n, port) in PORTS.iter().enumerate() {
        let n = n as f64 + 1.0;
        write(&db, "Quay", &[port, "t1", "a"], CellValue::Number(n));
        write(&db, "Quay", &[port, "t1", "e"], CellValue::Number(4.0));
        write(&db, "Dock", &[port, "t2", "a"], CellValue::Number(10.0 * n));
        let sum = n * (n + 1.0) / 2.0;
        assert_eq!([looked("b"), looked("c")], [(4.0 * sum, 0), (2.0 * sum, 0)], "{port}");
    }
    // The leaves of c read what a rule gives the total.
    rules(&db, "Quay", "['Coast', 'd'] = C: 7;\n['c'] = N: IF(['a'] > 0, ['Coast', 'd'], 0);");
    let (v, times) = looked("c");
    assert_eq!(v, 28.0);
    assert!(times > 0);
}
