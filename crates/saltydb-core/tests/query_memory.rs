//! The limit on what queries hold in memory, set for this process alone.

use saltydb_core::config::{DatabaseConfig, SyncMode};
use saltydb_core::mdx::{self, AllowAll, MdxOptions};
use saltydb_core::ops::Op;
use saltydb_core::{Database, Error};

/// A query whose sets or cells would pass the limit fails, and leaves
/// nothing counted; one within it runs.
#[test]
fn queries_past_the_memory_limit_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("T", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = Vec::new();
    for (name, count) in [("R", 400), ("C", 100), ("M", 10)] {
        ops.push(Op::CreateDimension { name: name.into() });
        for i in 0..count {
            ops.push(Op::AddElement {
                dimension: name.into(),
                hierarchy: String::new(),
                name: format!("{name}{i}"),
                element_type: saltydb_core::ElementType::Numeric,
            });
        }
    }
    ops.push(Op::CreateCube { name: "Grid".into(), dimensions: vec!["R".into(), "C".into(), "M".into()] });
    db.execute(ops).unwrap();
    let run = |q: &str| {
        let q = mdx::parse_query(q).unwrap();
        mdx::execute(&db.model(), &q, MdxOptions::default(), &AllowAll).map(|r| r.cells.len())
    };
    let gauge = mdx::query_memory();
    let small = "SELECT {[M].[M].[M0]} ON 0, {[R].[R].Members} ON 1 FROM [Grid]";
    // 40,000 tuples, 400,000 cells.
    let rows = "SELECT {[M].[M].[M0]} ON 0, {[R].[R].Members} * {[C].[C].Members} ON 1 FROM [Grid]";
    let grid = "SELECT {[M].[M].Members} ON 0, {[R].[R].Members} * {[C].[C].Members} ON 1 FROM [Grid]";
    assert_eq!((run(small).unwrap(), run(rows).unwrap(), run(grid).unwrap()), (400, 40_000, 400_000));
    assert_eq!(gauge.held(), 0);
    // The cells pass the limit (17.6 MB), the rows do not (5.3 MB).
    gauge.set_limits(10 << 20, 0);
    assert_eq!((run(small).unwrap(), run(rows).unwrap()), (400, 40_000));
    assert!(matches!(run(grid), Err(Error::MemoryLimit(_))));
    // The rows do too.
    gauge.set_limits(1 << 20, 0);
    assert_eq!(run(small).unwrap(), 400);
    assert!(matches!(run(rows), Err(Error::MemoryLimit(_))));
    // All queries together.
    gauge.set_limits(0, 1 << 20);
    assert!(matches!(run(rows), Err(Error::MemoryLimit(_))));
    assert_eq!((run(small).unwrap(), gauge.held()), (400, 0));
    gauge.set_limits(0, 0);
    assert_eq!(run(grid).unwrap(), 400_000);
}
