//! Slices (a query's grid of consolidations computed together) stay exact
//! while they are brought up to date incrementally: random writes, removals
//! and changes to a cube the rules read, checked against sums of the cells
//! written.

use std::collections::HashMap;

use saltydb_core::config::SyncMode;
use saltydb_core::mdx::{self, AllowAll, MdxOptions};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

const R: usize = 6;
const P: usize = 9;
const M: usize = 4;

fn setup(rules: bool) -> (tempfile::TempDir, std::sync::Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("S", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = Vec::new();
    let add = |d: &str, n: String, t| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n,
        element_type: t,
    };
    let edge = |d: &str, p: &str, c: String| Op::AddEdge {
        dimension: d.into(),
        hierarchy: String::new(),
        parent: p.into(),
        child: c,
        weight: 1.0,
    };
    for (d, n, total) in [("Region", R, "AllR"), ("Product", P, "AllP"), ("Month", M, "Year")] {
        ops.push(Op::CreateDimension { name: d.into() });
        ops.push(add(d, total.into(), ElementType::Consolidated));
        for i in 0..n {
            ops.push(add(d, format!("{}{i}", &d[..1]), ElementType::Numeric));
            ops.push(edge(d, total, format!("{}{i}", &d[..1])));
        }
    }
    ops.push(Op::CreateDimension { name: "Measure".into() });
    ops.push(add("Measure", "Units".into(), ElementType::Numeric));
    ops.push(add("Measure", "Sales".into(), ElementType::Numeric));
    ops.push(Op::CreateDimension { name: "PM".into() });
    ops.push(add("PM", "Price".into(), ElementType::Numeric));
    ops.push(Op::CreateCube { name: "Prices".into(), dimensions: vec!["Product".into(), "PM".into()] });
    ops.push(Op::CreateCube {
        name: "Sales".into(),
        dimensions: vec!["Region".into(), "Product".into(), "Month".into(), "Measure".into()],
    });
    if rules {
        ops.push(Op::SetRules {
            cube: "Sales".into(),
            rules: Some("['Sales'] = N: ['Units'] * DB('Prices', !Product, 'Price');\n".into()),
        });
    }
    db.execute(ops).unwrap();
    (dir, db)
}

fn id(db: &Database, cube: &str, names: &[String]) -> Vec<u32> {
    let m = db.model();
    m.resolve(m.cube(cube).unwrap(), &names.iter().map(|n| n.as_str().into()).collect::<Vec<_>>()).unwrap()
}

fn check(rules: bool) {
    let (_dir, db) = setup(rules);
    let mut prices = [0.0; P];
    let mut units: HashMap<(usize, usize, usize), f64> = HashMap::new();
    let mut sales: HashMap<(usize, usize, usize), f64> = HashMap::new();
    let mut seed = 42u64;
    let mut rnd = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let q = mdx::parse_query(
        "SELECT {[Measure].[Measure].[Units], [Measure].[Measure].[Sales]} ON 0, \
         {[Product].[Product].Members} ON 1 FROM [Sales] \
         WHERE ([Region].[Region].[AllR], [Month].[Month].[Year])",
    )
    .unwrap();
    // A view of some of the same cells: served from the kept slice.
    let q2 = mdx::parse_query(
        "SELECT {[Measure].[Measure].[Units], [Measure].[Measure].[Sales]} ON 0, \n         {[Product].[Product].[P1], [Product].[Product].[AllP]} ON 1 FROM [Sales] \n         WHERE ([Region].[Region].[AllR], [Month].[Month].[Year])",
    )
    .unwrap();
    // The wide view once, so the narrower one finds a kept slice to be served from.
    mdx::execute(&db.model(), &q, MdxOptions::default(), &AllowAll).unwrap();
    let _ = saltydb_core::rules::stats::take();
    for round in 0..300 {
        // Mostly Units writes (removals too); now and then a price change.
        if rnd(10) == 0 {
            let p = rnd(P);
            prices[p] = rnd(5) as f64;
            let coords = id(&db, "Prices", &[format!("P{p}"), "Price".into()]);
            db.execute(vec![Op::WriteCells {
                cube: "Prices".into(),
                cells: vec![CellWrite { coords, value: CellValue::Number(prices[p]) }],
            }])
            .unwrap();
        }
        let mut cells = Vec::new();
        for _ in 0..1 + rnd(4) {
            let k = (rnd(R), rnd(P), rnd(M));
            let v = if rnd(4) == 0 { 0.0 } else { (rnd(20) + 1) as f64 };
            let measure = if rules || rnd(2) == 0 { "Units" } else { "Sales" };
            let coords =
                id(&db, "Sales", &[format!("R{}", k.0), format!("P{}", k.1), format!("M{}", k.2), measure.into()]);
            cells.push(CellWrite { coords, value: CellValue::Number(v) });
            if measure == "Units" {
                units.insert(k, v);
            } else {
                sales.insert(k, v);
            }
        }
        db.execute(vec![Op::WriteCells { cube: "Sales".into(), cells }]).unwrap();
        let model = db.model();
        // The narrower view first: after a write it is answered from the
        // wider kept slice, brought up to date.
        let r2 = mdx::execute(&model, &q2, MdxOptions::default(), &AllowAll).unwrap();
        let r = mdx::execute(&model, &q, MdxOptions::default(), &AllowAll).unwrap();
        let got: Vec<f64> = r
            .cells
            .iter()
            .map(|c| match &c.value {
                CellValue::Number(n) => *n,
                _ => 0.0,
            })
            .collect();
        // Products: P0..P4 then AllP (Members order may vary: compare by name).
        let names: Vec<String> = r.axes[1].tuples.iter().map(|t| t[0].name.to_string()).collect();
        for (row, name) in names.iter().enumerate() {
            let ps: Vec<usize> = if name == "AllP" { (0..P).collect() } else { vec![name[1..].parse().unwrap()] };
            let u: f64 = units.iter().filter(|((_, p, _), _)| ps.contains(p)).map(|(_, v)| v).sum();
            let s: f64 = if rules {
                units.iter().filter(|((_, p, _), _)| ps.contains(p)).map(|((_, p, _), v)| v * prices[*p]).sum()
            } else {
                sales.iter().filter(|((_, p, _), _)| ps.contains(p)).map(|(_, v)| v).sum()
            };
            assert_eq!((got[row * 2], got[row * 2 + 1]), (u, s), "round {round}, {name}");
        }
        let got2: Vec<f64> = r2
            .cells
            .iter()
            .map(|c| match &c.value {
                CellValue::Number(n) => *n,
                _ => 0.0,
            })
            .collect();
        for (row, name) in r2.axes[1].tuples.iter().map(|t| t.first().unwrap().member.name.as_ref()).enumerate() {
            let big = names.iter().position(|n| n == name).unwrap();
            assert_eq!(
                (got2[row * 2], got2[row * 2 + 1]),
                (got[big * 2], got[big * 2 + 1]),
                "round {round}, {name} from the wider slice"
            );
        }
        // Consolidations read one at a time (cells the query does not
        // read) are brought up to date from the changed cells too.
        let total =
            |m: &str| match db.read_cell("Sales", &["AllR".into(), "AllP".into(), "M0".into(), m.into()]).unwrap() {
                CellValue::Number(n) => n,
                _ => 0.0,
            };
        let first = |cells: &HashMap<(usize, usize, usize), f64>, price: &dyn Fn(usize) -> f64| -> f64 {
            cells.iter().filter(|((_, _, m), _)| *m == 0).map(|((_, p, _), v)| v * price(*p)).sum()
        };
        let all_sales = if rules { first(&units, &|p| prices[p]) } else { first(&sales, &|_| 1.0) };
        assert_eq!((total("Units"), total("Sales")), (first(&units, &|_| 1.0), all_sales), "round {round}");
    }
    let s = saltydb_core::rules::stats::take();
    println!(
        "slices computed {} updated {} reused {}, single values updated {}",
        s.slices_computed, s.slices_updated, s.slices_reused, s.values_updated
    );
    assert!(s.slices_updated > 200, "slices brought up to date: {}", s.slices_updated);
    assert!(s.values_updated > 200, "single values brought up to date: {}", s.values_updated);
    if rules {
        assert!(s.slices_contained > 200, "views served from a wider slice: {}", s.slices_contained);
    }
}

#[test]
fn slices_stay_exact_without_rules() {
    check(false);
}

#[test]
fn slices_stay_exact_with_rules() {
    check(true);
}
