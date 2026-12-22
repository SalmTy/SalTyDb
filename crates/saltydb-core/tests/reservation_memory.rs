//! What checking a write against a cube's data reservations holds (in a
//! file of its own: it counts every allocation of the test binary).

use saltydb_core::config::{DatabaseConfig, SyncMode};
use saltydb_core::ops::Op;
use saltydb_core::security::CUBE_PROPERTIES;
use saltydb_core::{CellValue, Database, ElementSpec, ElementType};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// What `f` held at most beyond what was held before it.
fn held<T>(f: impl FnOnce() -> T) -> (usize, T) {
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let out = f();
    (PEAK.load(Ordering::Relaxed).saturating_sub(before), out)
}

/// A cube of regions (`leaves` of them under All Regions, in ten groups)
/// by versions (`versions` of them), in DATARESERVATIONMODE Required, each
/// version reserved on All Regions by a user of its own.
fn planning(leaves: usize, versions: usize) -> (tempfile::TempDir, std::sync::Arc<Database>) {
    use ElementType::{Consolidated as C, Numeric as N};
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("R", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let add = |dim: &str, name: String, t: ElementType| Op::AddElement {
        dimension: dim.into(),
        hierarchy: String::new(),
        name,
        element_type: t,
    };
    let edge = |dim: &str, parent: String, child: String| Op::AddEdge {
        dimension: dim.into(),
        hierarchy: String::new(),
        parent,
        child,
        weight: 1.0,
    };
    let mut ops = vec![Op::CreateDimension { name: "Region".into() }, add("Region", "All Regions".into(), C)];
    for g in 0..10 {
        ops.push(add("Region", format!("group {g}"), C));
        ops.push(edge("Region", "All Regions".into(), format!("group {g}")));
    }
    for i in 0..leaves {
        ops.push(add("Region", format!("r{i}"), N));
        ops.push(edge("Region", format!("group {}", i % 10), format!("r{i}")));
    }
    ops.push(Op::CreateDimension { name: "Version".into() });
    for v in 0..versions {
        ops.push(add("Version", format!("v{v}"), N));
    }
    ops.push(add("Version", "unreserved".into(), N));
    for v in 0..versions {
        ops.push(Op::CreateUser {
            name: format!("planner {v}"),
            friendly_name: None,
            password_hash: None,
            enabled: true,
        });
    }
    ops.push(Op::CreateCube { name: "Plan".into(), dimensions: vec!["Region".into(), "Version".into()] });
    db.execute(ops).unwrap();
    db.write_cell(
        CUBE_PROPERTIES,
        &[ElementSpec::new("Plan"), ElementSpec::new("DATARESERVATIONMODE")],
        CellValue::String("REQUIRED".into()),
    )
    .unwrap();
    let reserve = (0..versions)
        .map(|v| Op::ReserveData {
            cube: "Plan".into(),
            user: format!("planner {v}"),
            address: vec!["All Regions".into(), format!("v{v}")],
            force: false,
            time: 1,
        })
        .collect();
    db.execute(reserve).unwrap();
    (dir, db)
}

/// Checking a one-cell write against reservations on a total walks up from
/// the cell's elements: it holds nothing that grows with the elements under
/// the reserved total or with the number of reservations (a set of every
/// element under the total, built once per reservation, held 40 sets of
/// 20,000 regions, several MB, for each write), and it still tells which
/// cells the reservations cover.
#[test]
fn a_write_is_checked_without_holding_the_elements_under_a_reserved_total() {
    let (leaves, versions) = (20_000, 40);
    let (_dir, db) = planning(leaves, versions);
    let m = db.model();
    let dims = m.cube_dimensions(m.cube("Plan").unwrap()).unwrap();
    let id = |d: usize, n: &str| dims[d].lookup_in(dims[d].default_hierarchy().unwrap(), n).unwrap();
    let (r, g, v0, v1, free) = (id(0, "r12345"), id(0, "group 5"), id(1, "v0"), id(1, "v1"), id(1, "unreserved"));
    let (bytes, answers) = held(|| {
        let checker = m.reservation_checker("Plan", &dims, "planner 0").unwrap();
        [
            checker.conflict(&[r, v0]),
            checker.conflict(&[g, v0]),
            checker.conflict(&[r, v1]),
            checker.conflict(&[r, free]),
        ]
    });
    assert_eq!(
        answers,
        [None, None, Some(saltydb_core::Denial::ReservationNeeded), Some(saltydb_core::Denial::ReservationNeeded)],
        "own reservation (leaf and group), another planner's (none of ours), and none at all"
    );
    assert!(bytes < 64 * 1024, "checking one write held {bytes} bytes");
}
