//! Profiles one MDX query against an existing database directory: wall time
//! and rule-engine counters. Nothing model-specific lives here; the database
//! and query come from the environment:
//! `SALTYDB_PROFILE_DIR` (data directory), `SALTYDB_PROFILE_MDX` (a file
//! holding the query; several, separated by `;`, run in turn). Run with
//! `cargo test --release -p saltydb-core --test profile_query -- --ignored --nocapture`.

// The server's allocator: the system one makes threads wait on each other
// where the server's do not.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use saltydb_core::config::SyncMode;
use saltydb_core::mdx::{self, AllowAll, MdxOptions};
use saltydb_core::{Database, DatabaseConfig};

#[test]
#[ignore = "needs SALTYDB_PROFILE_DIR and SALTYDB_PROFILE_MDX"]
fn profile_query() {
    let (Ok(dir), Ok(file)) = (std::env::var("SALTYDB_PROFILE_DIR"), std::env::var("SALTYDB_PROFILE_MDX")) else {
        eprintln!("SALTYDB_PROFILE_DIR / SALTYDB_PROFILE_MDX not set");
        return;
    };
    let mut cfg = DatabaseConfig::in_dir("profiled", &dir);
    cfg.storage.sync_mode = SyncMode::Never;
    cfg.engine.mdx_strict_names = false;
    // `SALTYDB_PROFILE_KERNEL_MIN`: the smallest block the kernels take (tuning).
    if let Some(n) = std::env::var("SALTYDB_PROFILE_KERNEL_MIN").ok().and_then(|v| v.parse().ok()) {
        saltydb_core::rules::tuning::KERNEL_MIN_CELLS.store(n, std::sync::atomic::Ordering::Relaxed);
    }
    // `SALTYDB_PROFILE_KERNEL_PARALLEL`: the smallest block kernels evaluate
    // on several threads (a large number: one thread).
    if let Some(n) = std::env::var("SALTYDB_PROFILE_KERNEL_PARALLEL").ok().and_then(|v| v.parse().ok()) {
        saltydb_core::rules::tuning::KERNEL_PARALLEL_CELLS.store(n, std::sync::atomic::Ordering::Relaxed);
    }
    // `SALTYDB_PROFILE_SPARSE_CELLS`: the size of a grid past which NON EMPTY
    // finds its tuples from the cells that can be non-zero (tuning).
    if let Some(n) = std::env::var("SALTYDB_PROFILE_SPARSE_CELLS").ok().and_then(|v| v.parse().ok()) {
        saltydb_core::mdx::eval::SPARSE_NON_EMPTY_CELLS.store(n, std::sync::atomic::Ordering::Relaxed);
    }
    let t = std::time::Instant::now();
    let db = Database::open(cfg).expect("open");
    println!("opened in {:?}", t.elapsed());
    // Several files, separated by `;`, run one after the other in the same
    // database (what a later query finds already worked out).
    let opts = MdxOptions { strict_names: false, ..Default::default() };
    for file in file.split(';') {
        let text = std::fs::read_to_string(file).unwrap();
        let query = mdx::parse_query(&text).expect("parse");
        println!("{file}");
        for round in 1..=2 {
            let _ = saltydb_core::rules::stats::take();
            let t = std::time::Instant::now();
            let r = mdx::execute(&db.model(), &query, opts, &AllowAll).expect("execute");
            let elapsed = t.elapsed();
            let s = saltydb_core::rules::stats::take();
            println!("round {round}: {elapsed:?}, {} cells", r.cells.len());
            println!("  {s:?}");
        }
    }
}
