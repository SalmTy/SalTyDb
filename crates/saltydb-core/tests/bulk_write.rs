//! How fast large cell writes land in one cube (a port's bulk load): 250,000
//! cells a write, written one after another and from several threads.
//! Run with `cargo test --release -p saltydb-core --test bulk_write -- --ignored --nocapture`.

use saltydb_core::config::SyncMode;
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

const SIDE: u32 = 200;
const BATCH: usize = 250_000;

fn build(db: &Database) {
    let mut ops = Vec::new();
    for d in ["A", "B", "C"] {
        ops.push(Op::CreateDimension { name: d.into() });
        for i in 0..SIDE {
            ops.push(Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name: format!("{d}{i}"),
                element_type: ElementType::Numeric,
            });
        }
    }
    ops.push(Op::CreateCube { name: "Load".into(), dimensions: vec!["A".into(), "B".into(), "C".into()] });
    db.execute(ops).unwrap();
}

/// The batches: the cube's cells in a scrambled order, cut into writes.
fn batches(db: &Database, count: usize) -> Vec<Vec<CellWrite>> {
    let model = db.model();
    let cube = model.cube("Load").unwrap();
    let mut out = Vec::new();
    let total = (SIDE * SIDE * SIDE) as u64;
    let mut at = 0u64;
    for _ in 0..count {
        let mut cells = Vec::with_capacity(BATCH);
        for _ in 0..BATCH {
            // A scramble of the cells (an odd multiplier mod 2^k covers
            // them once; the space is cut down to the cube's).
            let n = (at.wrapping_mul(2_654_435_761)) % total;
            at += 1;
            let (a, b, c) =
                ((n / (SIDE * SIDE) as u64) as u32, ((n / SIDE as u64) % SIDE as u64) as u32, (n % SIDE as u64) as u32);
            let coords = model
                .resolve(
                    cube,
                    &[
                        format!("A{a}").as_str().into(),
                        format!("B{b}").as_str().into(),
                        format!("C{c}").as_str().into(),
                    ],
                )
                .unwrap();
            cells.push(CellWrite { coords, value: CellValue::Number(n as f64 + 0.5) });
        }
        out.push(cells);
    }
    out
}

#[test]
#[ignore = "measurement"]
fn bulk_writes_into_one_cube() {
    let threads: usize = std::env::var("SALTYDB_BULK_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let count: usize = std::env::var("SALTYDB_BULK_BATCHES").ok().and_then(|v| v.parse().ok()).unwrap_or(16);
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DatabaseConfig::in_dir("Bulk", dir.path());
    cfg.storage.sync_mode = SyncMode::Never;
    let db = Database::open(cfg).unwrap();
    build(&db);
    let work = std::sync::Mutex::new(batches(&db, count));
    let started = std::time::Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let Some(cells) = work.lock().unwrap().pop() else { break };
                let t = std::time::Instant::now();
                db.execute(vec![Op::WriteCells { cube: "Load".into(), cells }]).unwrap();
                println!("  a write: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            });
        }
    });
    let secs = started.elapsed().as_secs_f64();
    println!(
        "{} cells in {secs:.2} s: {:.2} million a second ({threads} threads)",
        count * BATCH,
        (count * BATCH) as f64 / secs / 1e6
    );
}

/// How long a large dimension takes to build: `SALTYDB_DIM_ELEMENTS`
/// leaves (default 1,000,000), a hundred under each parent, in parts of
/// 250,000 elements, then the edges in parts.
#[test]
#[ignore = "measurement"]
fn large_dimension_build() {
    let leaves: usize = std::env::var("SALTYDB_DIM_ELEMENTS").ok().and_then(|v| v.parse().ok()).unwrap_or(1_000_000);
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DatabaseConfig::in_dir("Dim", dir.path());
    cfg.storage.sync_mode = SyncMode::Never;
    let db = Database::open(cfg).unwrap();
    db.execute(vec![Op::CreateDimension { name: "Big".into() }]).unwrap();
    let add = |name: String, element_type| Op::AddElement {
        dimension: "Big".into(),
        hierarchy: String::new(),
        name,
        element_type,
    };
    let mut elements = vec![add("Total".into(), ElementType::Consolidated)];
    let mut edges = Vec::new();
    for p in 0..leaves.div_ceil(100) {
        elements.push(add(format!("Group {p:06}"), ElementType::Consolidated));
        edges.push(Op::AddEdge {
            dimension: "Big".into(),
            hierarchy: String::new(),
            parent: "Total".into(),
            child: format!("Group {p:06}"),
            weight: 1.0,
        });
    }
    for l in 0..leaves {
        elements.push(add(format!("Item {l:08}"), ElementType::Numeric));
        edges.push(Op::AddEdge {
            dimension: "Big".into(),
            hierarchy: String::new(),
            parent: format!("Group {:06}", l / 100),
            child: format!("Item {l:08}"),
            weight: 1.0,
        });
    }
    let started = std::time::Instant::now();
    for (what, ops) in [("elements", elements), ("edges", edges)] {
        let mut ops = ops;
        while !ops.is_empty() {
            let part: Vec<Op> = ops.drain(..ops.len().min(250_000)).collect();
            let t = std::time::Instant::now();
            let mut txn = db.begin();
            txn.execute(part).unwrap();
            let staged = t.elapsed();
            txn.commit().unwrap();
            println!(
                "  250,000 {what}: {:.0} ms ({:.0} ms staged)",
                t.elapsed().as_secs_f64() * 1000.0,
                staged.as_secs_f64() * 1000.0
            );
        }
    }
    println!("built in {:.2} s", started.elapsed().as_secs_f64());
}
