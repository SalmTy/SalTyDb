//! Summarizes a transaction log: records and operations by kind, with their
//! encoded size. `SALTYDB_LOG_DIR` names the directory holding the log.
//! Run with `cargo test --release -p saltydb-core --test log_stats -- --ignored --nocapture`.

use std::collections::BTreeMap;

#[test]
#[ignore = "needs SALTYDB_LOG_DIR"]
fn log_stats() {
    let Ok(dir) = std::env::var("SALTYDB_LOG_DIR") else {
        eprintln!("SALTYDB_LOG_DIR not set");
        return;
    };
    let mut kinds: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut records = 0u64;
    let started = std::time::Instant::now();
    let dir = std::path::Path::new(&dir);
    // (From the first segment there: those before it went with a checkpoint.)
    let after = saltydb_core::wal::list_segments(dir).unwrap().first().map_or(0, |(first, _)| first - 1);
    saltydb_core::wal::replay(dir, after, |rec| {
        records += 1;
        for op in &rec.ops {
            let name = format!("{op:?}").split([' ', '{', '(']).next().unwrap_or("?").to_string();
            let mut buf = Vec::new();
            ciborium::into_writer(op, &mut buf).unwrap();
            let e = kinds.entry(name).or_default();
            e.0 += 1;
            e.1 += buf.len() as u64;
        }
        Ok(())
    })
    .unwrap();
    println!("{records} records read in {:?}", started.elapsed());
    let mut v: Vec<_> = kinds.into_iter().collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1 .1));
    for (k, (n, bytes)) in v {
        println!("{k:<24} {n:>9} ops {:>10.1} MB", bytes as f64 / 1e6);
    }
}
