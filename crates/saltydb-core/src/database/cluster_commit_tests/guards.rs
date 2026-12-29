//! The cubes that restrict the cells of another go with it, whatever the
//! order in which nodes proposed that they are made and that it is deleted.

use super::*;

const GUARDS: [&str; 2] = ["}CellSecurity_Sales", "}SecurityOverlayGlobal_Sales"];

/// A database of a cluster, with what the guards of Sales are made over.
fn sales(dir: &Path) -> (Arc<Database>, Vec<String>) {
    let db = region(dir, true);
    db.execute(vec![
        Op::CreateGroup { name: "Crew".into() },
        Op::CreateDimension { name: "}SecurityOverlay".into() },
        Op::AddElement {
            dimension: "}SecurityOverlay".into(),
            hierarchy: String::new(),
            name: "OverlayData".into(),
            element_type: ElementType::String,
        },
    ])
    .unwrap();
    let dimensions = db.model().cube("Sales").unwrap().dimensions().to_vec();
    (db, dimensions)
}

fn guard(name: &str, of: &[String]) -> Op {
    let last = if name == GUARDS[0] { "}Groups" } else { "}SecurityOverlay" };
    Op::CreateCube { name: name.into(), dimensions: of.iter().cloned().chain([last.to_string()]).collect() }
}

fn there(db: &Database) -> Vec<String> {
    let names = std::iter::once("Sales").chain(GUARDS);
    names.filter(|c| db.model().cube(c).is_ok()).map(str::to_string).collect()
}

fn reopened(db: Arc<Database>) -> Arc<Database> {
    let config = db.config().clone();
    db.shutdown().unwrap();
    drop(db);
    Database::open(config).unwrap()
}

/// A cell security and an overlay whose making is taken into the catalog's log
/// after the deletion of their cube was proposed, and before it, are deleted
/// with the cube on every node, one by one and together, and stay so when
/// the node's log is read back. (Left behind, they held for the next cube of
/// the name.)
#[test]
fn a_guard_made_as_its_cube_is_deleted_goes_with_it() {
    for made in [&GUARDS[..1], &GUARDS[1..], &GUARDS[..]] {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let nodes = dirs.each_ref().map(|d| sales(d.path()));
        let (leader, of) = &nodes[0];
        // (Both proposed on the model as it is; the guards are first in the log.)
        let making: Vec<Vec<Op>> = made.iter().map(|g| leader.prepare_catalog(vec![guard(g, of)]).unwrap()).collect();
        let deleting = leader.prepare_catalog(vec![Op::DeleteCube { name: "Sales".into() }]).unwrap();
        for (db, _) in nodes {
            for ops in making.iter().chain([&deleting]) {
                db.apply_catalog_entry(db.last_lsn() + 1, 1, ops).unwrap().unwrap();
            }
            assert_eq!(there(&db), [""; 0], "{made:?}");
            assert_eq!(there(&reopened(db)), [""; 0], "{made:?}, opened again");
        }
    }
}

/// One that is locked by then keeps its cube, as one that was there keeps it;
/// and one the same entry makes after the deletion is there for the next cube.
#[test]
fn a_guard_that_is_locked_or_made_after_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (db, of) = sales(dir.path());
    let delete = || Op::DeleteCube { name: "Sales".into() };
    let deleting = db.prepare_catalog(vec![delete()]).unwrap();
    db.execute(vec![guard(GUARDS[0], &of)]).unwrap();
    let lock = |owner: Option<&str>| Op::SetLock {
        target: crate::ops::LockTarget::Cube(GUARDS[0].into()),
        owner: owner.map(String::from),
    };
    db.execute(vec![lock(Some("ann"))]).unwrap();
    let apply = |ops: &[Op]| db.apply_catalog_entry(db.last_lsn() + 1, 1, ops).unwrap();
    assert!(apply(&deleting).is_err());
    assert_eq!(there(&db), ["Sales", GUARDS[0]]);
    db.execute(vec![lock(None)]).unwrap();
    apply(&[delete(), guard(GUARDS[0], &of)]).unwrap();
    assert_eq!(there(&db), [GUARDS[0]]);
}

/// The log of a release that left them behind gives what it gave: a record
/// that deletes the cube alone, and one that makes another beside its cell
/// security. Deleted now, that goes with it.
#[test]
fn a_log_that_left_a_guard_behind_is_read_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let (db, of) = sales(dir.path());
    db.execute(vec![guard(GUARDS[0], &of)]).unwrap();
    let delete = || Op::DeleteCube { name: "Sales".into() };
    let record = |db: &Database, op: Op| {
        db.wal.append_record(&LogRecord::new(db.last_lsn() + 1, now_ms() * 1000, vec![op], 0)).unwrap();
    };
    record(&db, delete());
    let db = reopened(db);
    assert_eq!(there(&db), [GUARDS[0]]);
    let other = vec!["}Groups".to_string(), of[0].clone()];
    record(&db, Op::CreateCube { name: "Sales".into(), dimensions: other });
    let db = reopened(db);
    assert_eq!(there(&db), ["Sales", GUARDS[0]]);
    let deleting = db.prepare_catalog(vec![delete()]).unwrap();
    db.apply_catalog_entry(db.last_lsn() + 1, 1, &deleting).unwrap().unwrap();
    assert_eq!(there(&db), [""; 0]);
}
