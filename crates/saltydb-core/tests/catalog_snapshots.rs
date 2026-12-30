//! The catalog's collections (users, sandboxes, public and private views,
//! public and private subsets, processes, chores, locks, holds and
//! reservations) are shared between a model and its copies until one of
//! them is changed: a snapshot taken before a transaction reads as it did
//! whether the transaction is rolled back or committed; a transaction's own
//! snapshots keep what they showed while it goes on; the catalog comes back
//! the same from a checkpoint and the log after it; and a process that
//! changes them and then fails leaves the model as it was.
//!
//! Ignored (performance measurement):
//! `cargo test --release -p saltydb-core --test catalog_snapshots -- --ignored --nocapture --test-threads=1`.

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use saltydb_core::config::SyncMode;
use saltydb_core::model::Model;
use saltydb_core::ops::LockTarget;
use saltydb_core::security::ADMIN;
use saltydb_core::spread::{HoldAction, HoldChange};
use saltydb_core::view::{View, ViewKind};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementId, ElementSpec, ElementType, Op};
use saltydb_ti::{self as ti, Status};

fn config(dir: &Path) -> DatabaseConfig {
    let mut c = DatabaseConfig::in_dir("T", dir);
    c.storage.sync_mode = SyncMode::Never;
    c
}

fn reopen(db: Arc<Database>, dir: &Path) -> Arc<Database> {
    db.shutdown().unwrap();
    drop(db);
    Database::open(config(dir)).unwrap()
}

fn element(d: &str, n: &str, t: ElementType) -> Op {
    Op::AddElement { dimension: d.into(), hierarchy: String::new(), name: n.into(), element_type: t }
}

fn user(name: &str) -> Op {
    Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true }
}

fn mdx_view(name: &str, cube: &str) -> View {
    View { name: name.into(), kind: ViewKind::mdx(format!("SELECT {{[R].[R].[a]}} ON 0 FROM [{cube}]")) }
}

fn subset(name: &str, elements: &[&str]) -> Op {
    Op::CreateSubset {
        dimension: "R".into(),
        hierarchy: "R".into(),
        name: name.into(),
        expression: None,
        elements: elements.iter().map(|e| e.to_string()).collect(),
    }
}

fn private_subset(user: &str, name: &str, elements: &[&str]) -> Op {
    Op::CreatePrivateSubset {
        user: user.into(),
        dimension: "R".into(),
        hierarchy: "R".into(),
        name: name.into(),
        expression: None,
        elements: elements.iter().map(|e| e.to_string()).collect(),
    }
}

fn lock(target: LockTarget, owner: Option<&str>) -> Op {
    Op::SetLock { target, owner: owner.map(String::from) }
}

fn reserve(cube: &str, user: &str, address: &[&str]) -> Op {
    Op::ReserveData {
        cube: cube.into(),
        user: user.into(),
        address: address.iter().map(|a| a.to_string()).collect(),
        force: false,
        time: 1_700_000_000,
    }
}

fn ids(db: &Database, cube: &str, at: &[&str]) -> Vec<ElementId> {
    let m = db.model();
    let specs: Vec<ElementSpec> = at.iter().map(|e| ElementSpec::new(*e)).collect();
    m.resolve(m.cube(cube).unwrap(), &specs).unwrap()
}

fn holds(db: &Database, user: &str, cube: &str, action: HoldAction, at: &[&str]) -> Op {
    Op::SetHolds { user: user.into(), cube: cube.into(), change: HoldChange { action, cells: vec![ids(db, cube, at)] } }
}

fn sandbox_write(db: &Database, owner: &str, name: &str, at: &[&str], value: f64) -> Op {
    Op::SandboxWrite {
        owner: owner.into(),
        name: name.into(),
        cube: "K".into(),
        cells: vec![CellWrite { coords: ids(db, "K", at), value: CellValue::Number(value) }],
    }
}

/// `R`: Tot { a, b }; `M`: x, y; the cubes `K` and `Old` of both. The
/// users admin (an administrator), ann and bob; of every kind of catalog
/// object some: sandboxes (S0 and S1 of ann's, S1 with a cell written;
/// S2 of bob's), public views (K/V1, Old/VO), private views (ann's K/PV1
/// and Old/PVO, admin's K/PVA), public subsets (P1), private subsets
/// (ann's PS1, admin's PSA), a process (Proc1) and a chore (Ch1), locks
/// (K and Old by bob and ann, R/b by ann), holds (ann's on K and Old) and
/// reservations (ann's and admin's on K, bob's on Old).
fn build(db: &Database) {
    let mut ops = vec![Op::CreateDimension { name: "R".into() }];
    ops.push(element("R", "a", ElementType::Numeric));
    ops.push(element("R", "b", ElementType::Numeric));
    ops.push(element("R", "Tot", ElementType::Consolidated));
    for c in ["a", "b"] {
        ops.push(Op::AddEdge {
            dimension: "R".into(),
            hierarchy: String::new(),
            parent: "Tot".into(),
            child: c.into(),
            weight: 1.0,
        });
    }
    ops.push(Op::CreateDimension { name: "M".into() });
    ops.push(element("M", "x", ElementType::Numeric));
    ops.push(element("M", "y", ElementType::Numeric));
    for cube in ["K", "Old"] {
        ops.push(Op::CreateCube { name: cube.into(), dimensions: vec!["R".into(), "M".into()] });
    }
    ops.extend([user("admin"), user("ann"), user("bob")]);
    ops.push(Op::SetUserGroups { user: "admin".into(), groups: vec![ADMIN.into()] });
    db.execute(ops).unwrap();
    db.execute(vec![
        Op::CreateSandbox { owner: "ann".into(), name: "S0".into() },
        Op::CreateSandbox { owner: "ann".into(), name: "S1".into() },
        Op::CreateSandbox { owner: "bob".into(), name: "S2".into() },
    ])
    .unwrap();
    db.execute(vec![sandbox_write(db, "ann", "S1", &["a", "x"], 5.0)]).unwrap();
    let mut chore = saltydb_core::ti::Chore::new("Ch1", 0);
    chore.active = false;
    db.execute(vec![
        Op::CreateView { cube: "K".into(), view: mdx_view("V1", "K") },
        Op::CreateView { cube: "Old".into(), view: mdx_view("VO", "Old") },
        Op::CreatePrivateView { user: "ann".into(), cube: "K".into(), view: mdx_view("PV1", "K") },
        Op::CreatePrivateView { user: "ann".into(), cube: "Old".into(), view: mdx_view("PVO", "Old") },
        Op::CreatePrivateView { user: "admin".into(), cube: "K".into(), view: mdx_view("PVA", "K") },
        subset("P1", &["a"]),
        private_subset("ann", "PS1", &["b"]),
        private_subset("admin", "PSA", &["a", "b"]),
        Op::SetProcess { process: saltydb_core::ti::Process::new("Proc1") },
        Op::SetChore { chore },
        lock(LockTarget::Cube("K".into()), Some("bob")),
        // (Goes with bob, who is deleted before the cube is.)
        lock(LockTarget::Cube("Old".into()), Some("bob")),
        lock(LockTarget::Element { dimension: "R".into(), element: "b".into() }, Some("ann")),
        holds(db, "ann", "K", HoldAction::Hold, &["Tot", "x"]),
        holds(db, "ann", "Old", HoldAction::Hold, &["a", "x"]),
        reserve("K", "ann", &["a", ""]),
        reserve("K", "admin", &["b", "y"]),
        reserve("Old", "bob", &["b", ""]),
    ])
    .unwrap();
}

/// A change of every catalog collection: things created, changed and
/// deleted (bob and the cube Old with what is theirs).
fn changes(db: &Database) -> Vec<Op> {
    let mut chore = saltydb_core::ti::Chore::new("Ch2", 0);
    chore.active = false;
    vec![
        user("cid"),
        Op::UpdateUser {
            name: "ann".into(),
            friendly_name: Some("Ann Other".into()),
            password_hash: None,
            enabled: None,
            earlier_kept: 0,
        },
        Op::CreateSandbox { owner: "cid".into(), name: "S3".into() },
        Op::ShareSandbox { owner: "ann".into(), name: "S1".into(), users: vec!["cid".into()] },
        lock(LockTarget::Cube("K".into()), None),
        sandbox_write(db, "ann", "S1", &["a", "y"], 7.0),
        Op::DeleteSandbox { owner: "ann".into(), name: "S0".into() },
        Op::CreateView { cube: "K".into(), view: mdx_view("V2", "K") },
        Op::DeleteView { cube: "K".into(), name: "V1".into() },
        Op::CreatePrivateView { user: "cid".into(), cube: "K".into(), view: mdx_view("PV2", "K") },
        Op::DeletePrivateView { user: "ann".into(), cube: "K".into(), name: "PV1".into() },
        subset("P2", &["b"]),
        Op::DeleteSubset { dimension: "R".into(), hierarchy: "R".into(), name: "P1".into() },
        private_subset("cid", "PS2", &["a"]),
        Op::DeletePrivateSubset {
            user: "ann".into(),
            dimension: "R".into(),
            hierarchy: "R".into(),
            name: "PS1".into(),
        },
        Op::SetProcess { process: saltydb_core::ti::Process::new("Proc2") },
        Op::SetChore { chore },
        Op::DeleteChore { name: "Ch1".into() },
        Op::DeleteProcess { name: "Proc1".into() },
        lock(LockTarget::Dimension("M".into()), Some("cid")),
        holds(db, "ann", "K", HoldAction::Release, &["Tot", "x"]),
        holds(db, "cid", "K", HoldAction::Hold, &["a", "y"]),
        reserve("K", "cid", &["b", "x"]),
        Op::ReleaseData { cube: "K".into(), user: "ann".into(), address: vec!["a".into(), String::new()], all: false },
        Op::DeleteUser { name: "bob".into() },
        Op::DeleteCube { name: "Old".into() },
    ]
}

/// Every name a catalog object of the tests here belongs to, the deleted
/// ones included.
const PEOPLE: [&str; 4] = ["admin", "ann", "bob", "cid"];

/// The catalog collections of a model as lines, in the model's order.
/// (A user's times are left to `stamps`.)
fn catalog(m: &Model) -> Vec<String> {
    let mut out = Vec::new();
    for u in m.users() {
        let (name, friendly, enabled) = (&u.name, &u.friendly_name, u.enabled);
        let (hash, tokens, earlier) = (&u.password_hash, &u.tokens, &u.earlier_passwords);
        out.push(format!("user {name} {friendly} {enabled} {hash:?} {tokens:?} {earlier:?}"));
    }
    for s in m.sandboxes() {
        out.push(format!("sandbox {} {} {:?} {} {:?}", s.name, s.owner, s.shared_with, s.revision(), s.changes()));
    }
    for p in m.processes() {
        out.push(format!("process {p:?}"));
    }
    for c in m.chores() {
        out.push(format!("chore {c:?}"));
    }
    for d in m.dimensions() {
        for h in d.hierarchies() {
            for s in h.subsets() {
                out.push(format!("subset {} / {} {s:?}", d.name(), h.name()));
            }
            for who in PEOPLE {
                for s in m.private_subsets(who, d.name(), h.name()) {
                    out.push(format!("private subset of {who} {} / {} {s:?}", d.name(), h.name()));
                }
            }
        }
        let target = LockTarget::Dimension(d.name().to_string());
        if let Some(owner) = m.lock_owner(&target) {
            out.push(format!("lock {target:?} {owner}"));
        }
        if let Some(h) = d.default_hierarchy() {
            for id in h.members() {
                let target = LockTarget::Element { dimension: d.name().into(), element: d.element_name(id).into() };
                if let Some(owner) = m.lock_owner(&target) {
                    out.push(format!("lock {target:?} {owner}"));
                }
            }
        }
    }
    for c in m.cubes() {
        for v in m.views(c) {
            out.push(format!("view {} {v:?}", c.name()));
        }
        for who in PEOPLE {
            for v in m.private_views(who, c) {
                out.push(format!("private view of {who} {} {v:?}", c.name()));
            }
            if let Some(h) = m.holds(who, c.name()) {
                let mut leaves: Vec<_> = h.leaves.iter().collect();
                let mut consolidated: Vec<_> = h.consolidated.iter().collect();
                leaves.sort();
                consolidated.sort();
                out.push(format!("holds of {who} {} {leaves:?} {consolidated:?}", c.name()));
            }
        }
        for r in m.reservations(c.name()) {
            out.push(format!("reservation {r:?}"));
        }
        let target = LockTarget::Cube(c.name().to_string());
        if let Some(owner) = m.lock_owner(&target) {
            out.push(format!("lock {target:?} {owner}"));
        }
    }
    out.push(format!("locks: {}", m.has_locks()));
    out
}

/// The users' times (last in use, password set), by name.
fn stamps(m: &Model) -> Vec<(String, u64, Option<u64>)> {
    m.users().map(|u| (u.name.clone(), u.last_active_ms, u.password_set_ms)).collect()
}

/// The users' times as `was` had them: exactly from a checkpoint; from
/// the log, up to the time a transaction took to commit (a user's change
/// is stamped with the time its transaction began, replayed with the time
/// of its log record).
#[track_caller]
fn same_stamps(what: &str, was: &[(String, u64, Option<u64>)], now: &[(String, u64, Option<u64>)], exact: bool) {
    assert_eq!(was.len(), now.len(), "{what}: {was:?} {now:?}");
    for (w, n) in was.iter().zip(now) {
        let near = |a: u64, b: u64| if exact { a == b } else { a.abs_diff(b) < 5_000 };
        let set = match (w.2, n.2) {
            (Some(a), Some(b)) => near(a, b),
            (a, b) => a == b,
        };
        assert!(w.0 == n.0 && near(w.1, n.1) && set, "{what}: {w:?} became {n:?}");
    }
}

#[track_caller]
fn same(what: &str, was: &[String], now: &[String]) {
    let gone: Vec<_> = was.iter().filter(|l| !now.contains(l)).collect();
    let new: Vec<_> = now.iter().filter(|l| !was.contains(l)).collect();
    assert!(was == now, "{what}: no longer there {gone:#?}, new {new:#?}");
}

/// Every change of `changes` is there in a model.
#[track_caller]
fn changed(m: &Model, what: &str) {
    let k = m.cube("K").unwrap().clone();
    let has = |line: &str| catalog(m).iter().any(|l| l.contains(line));
    assert!(m.user("cid").is_some() && m.user("bob").is_none(), "{what}: users");
    assert_eq!(m.user("ann").unwrap().friendly_name, "Ann Other", "{what}");
    let sandboxes: Vec<(String, String)> = m.sandboxes().map(|s| (s.owner.clone(), s.name.clone())).collect();
    assert_eq!(sandboxes, [("ann".to_string(), "S1".to_string()), ("cid".into(), "S3".into())], "{what}");
    let s1 = m.sandbox("ann", "S1").unwrap();
    assert_eq!((&s1.shared_with[..], s1.revision(), s1.changed_cells()), (&["cid".to_string()][..], 2, 2), "{what}");
    let names = |vs: Vec<Arc<View>>| vs.iter().map(|v| v.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(m.views(&k)), ["V2"], "{what}");
    assert_eq!(names(m.private_views("cid", &k)), ["PV2"], "{what}");
    assert!(m.private_views("ann", &k).is_empty(), "{what}");
    assert_eq!(names(m.private_views("admin", &k)), ["PVA"], "{what}");
    let r = m.dimension("R").unwrap();
    let h = r.hierarchy("R").unwrap();
    assert_eq!(h.subsets().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["P2"], "{what}");
    assert!(m.private_subset("ann", "R", "R", "PS1").is_none(), "{what}");
    assert!(m.private_subset("cid", "R", "R", "PS2").is_some(), "{what}");
    assert_eq!(m.processes().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Proc2"], "{what}");
    assert_eq!(m.chores().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Ch2"], "{what}");
    assert_eq!(m.lock_owner(&LockTarget::Cube("K".into())), None, "{what}");
    assert_eq!(m.lock_owner(&LockTarget::Dimension("M".into())), Some("cid"), "{what}");
    assert!(m.holds("ann", "K").is_none() && m.holds("cid", "K").is_some(), "{what}");
    let reservations: Vec<&str> = m.reservations("K").map(|r| r.user.as_str()).collect();
    assert_eq!(reservations, ["cid", "admin"], "{what}");
    assert!(m.cube("Old").is_err() && !has("Old") && !has("bob"), "{what}: {:#?}", catalog(m));
}

/// Hazard: a change staged on a copy of the model reaches a collection the
/// copy shares with the model it was taken from (a snapshot readers hold,
/// the database's own model), so a rolled back transaction leaves its
/// changes behind and a committed one changes what older readers see.
#[test]
fn snapshots_keep_their_catalog_through_a_rollback_and_a_commit() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(config(dir.path())).unwrap();
    build(&db);
    let snapshot = db.model();
    let before = catalog(&snapshot);
    // Rolled back: each change through its own call, the transaction's
    // snapshots kept as they go (but the one before the sandbox write: a
    // snapshot nobody holds is brought up to date in place).
    {
        let mut tx = db.begin();
        let mut seen: Vec<(Arc<Model>, Vec<String>)> = Vec::new();
        for op in changes(&db) {
            let sandbox_write = matches!(op, Op::SandboxWrite { .. });
            if sandbox_write {
                let m = tx.model();
                let lines = catalog(&m);
                drop(m);
                tx.execute(vec![op]).unwrap();
                let m = tx.model();
                assert_ne!(catalog(&m), lines, "the transaction sees its sandbox write");
                same("the snapshot of before the sandbox write", &before, &catalog(&snapshot));
                continue;
            }
            tx.execute(vec![op]).unwrap();
            let m = tx.model();
            let lines = catalog(&m);
            seen.push((m, lines));
            same("the snapshot of before the transaction", &before, &catalog(&snapshot));
            same("the database's model", &before, &catalog(&db.model()));
        }
        changed(&tx.model(), "inside the transaction");
        for (i, (m, lines)) in seen.iter().enumerate() {
            same(&format!("the transaction's snapshot {i}"), lines, &catalog(m));
        }
        drop(tx);
    }
    same("the snapshot after a rollback", &before, &catalog(&snapshot));
    same("the database after a rollback", &before, &catalog(&db.model()));
    // Committed, all the changes in one call.
    let mut tx = db.begin();
    tx.execute(changes(&db)).unwrap();
    tx.commit().unwrap();
    same("the snapshot after a commit", &before, &catalog(&snapshot));
    changed(&db.model(), "after the commit");
}

/// Hazard: a catalog collection restored from a checkpoint or replayed
/// from the log comes back different from the one written (a collection
/// left out, its order changed).
#[test]
fn the_catalog_comes_back_the_same_from_the_log_and_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Database::open(config(dir.path())).unwrap();
    build(&db);
    let built = catalog(&db.model());
    let times = stamps(&db.model());
    db = reopen(db, dir.path());
    same("from the log", &built, &catalog(&db.model()));
    same_stamps("from the log", &times, &stamps(&db.model()), false);
    let times = stamps(&db.model());
    db.checkpoint().unwrap();
    db = reopen(db, dir.path());
    same("from a checkpoint", &built, &catalog(&db.model()));
    same_stamps("from a checkpoint", &times, &stamps(&db.model()), true);
    let mut tx = db.begin();
    tx.execute(changes(&db)).unwrap();
    tx.commit().unwrap();
    let after = catalog(&db.model());
    let times = stamps(&db.model());
    changed(&db.model(), "after the commit");
    db = reopen(db, dir.path());
    same("from a checkpoint and the log after it", &after, &catalog(&db.model()));
    same_stamps("from a checkpoint and the log after it", &times, &stamps(&db.model()), false);
    changed(&db.model(), "from a checkpoint and the log after it");
    let times = stamps(&db.model());
    db.checkpoint().unwrap();
    db = reopen(db, dir.path());
    same("from the second checkpoint", &after, &catalog(&db.model()));
    same_stamps("from the second checkpoint", &times, &stamps(&db.model()), true);
}

/// Runs a process as admin whose Prolog changes users, sandboxes, public
/// and private views and subsets and reservations, and whose Epilog
/// destroys a cube (its views, private views, holds, locks and
/// reservations with it) before `stop`.
fn run_changing(db: &Database, dir: &Path, stop: &str) -> ti::Outcome {
    let mut p = ti::Process::new("zChange");
    p.prolog = "AddClient('cid');\n\
                DeleteClient('bob');\n\
                ServerSandboxesDelete('client:=:ann', 'sandbox:=:S0');\n\
                SubsetCreate('R', 'P2'); SubsetElementInsert('R', 'P2', 'b', 1);\n\
                SubsetDestroy('R', 'P1');\n\
                ViewCreate('K', 'V2');\n\
                ViewDestroy('K', 'V1');\n\
                PublishView('K', 'PVA', 1, 1);\n\
                PublishSubset('R', 'PSA', 1);\n\
                CubeDataReservationRelease('K', 'ann', 'a|');\n\
                CubeDataReservationAcquire('K', 'admin', 0, 'a|y');"
        .into();
    p.epilog = format!("CubeDestroy('Old');\n{stop}");
    let env = ti::Env {
        file_root: dir.to_path_buf(),
        user: "admin".into(),
        max_depth: 16,
        security_access: true,
        acting: None,
        hash_password: None,
        verify_password: None,
        sandbox: None,
        hooks: None,
        allow_commands: false,
        commands_inherit_environment: true,
        files_anywhere: false,
        refuse: None,
    };
    ti::execute_definition(db, &p, &[], &env).unwrap()
}

/// Hazard: a process run that fails after changing catalog collections
/// keeps some of the changes (in the database's model, or after a
/// restart), or changes what a snapshot taken before it shows.
#[test]
fn a_failed_process_leaves_the_catalog_as_it_was() {
    // The run, ended well: every change is there.
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(config(dir.path())).unwrap();
    build(&db);
    let before = catalog(&db.model());
    let o = run_changing(&db, dir.path(), "");
    assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log.map(|l| l.lines));
    let m = db.model();
    let k = m.cube("K").unwrap().clone();
    assert!(m.user("cid").is_some() && m.user("bob").is_none());
    assert!(m.sandbox("ann", "S0").is_none() && m.sandbox("ann", "S1").is_some());
    let views: Vec<String> = m.views(&k).iter().map(|v| v.name.clone()).collect();
    assert_eq!(views, ["V2", "PVA"]);
    assert!(m.private_views("admin", &k).is_empty() && m.private_subset("admin", "R", "R", "PSA").is_none());
    let subsets: Vec<String> =
        m.dimension("R").unwrap().hierarchy("R").unwrap().subsets().map(|s| s.name.clone()).collect();
    assert_eq!(subsets, ["P2", "PSA"]);
    let reservations: Vec<(&str, &[String])> = m.reservations("K").map(|r| (r.user.as_str(), &r.address[..])).collect();
    assert_eq!(reservations, [("admin", &["a".to_string(), "y".into()][..]), ("admin", &["b".into(), "y".into()][..])]);
    assert!(m.cube("Old").is_err() && m.lock_owner(&LockTarget::Cube("Old".into())).is_none());
    assert!(m.holds("ann", "Old").is_none());
    assert_ne!(catalog(&m), before);
    // Failed in the Epilog, after the Prolog's changes were made.
    for stop in ["ProcessError;", "ProcessRollback;"] {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open(config(dir.path())).unwrap();
        build(&db);
        let snapshot = db.model();
        let before = catalog(&snapshot);
        let o = run_changing(&db, dir.path(), stop);
        assert_ne!(o.status, Status::CompletedSuccessfully, "{stop}");
        same(&format!("{stop}: the snapshot"), &before, &catalog(&snapshot));
        same(&format!("{stop}: the database"), &before, &catalog(&db.model()));
        drop(snapshot);
        db = reopen(db, dir.path());
        same(&format!("{stop}: after a restart"), &before, &catalog(&db.model()));
    }
}

/// Catalog transactions (a public subset created, then deleted, each its
/// own transaction) beside a large catalog: 500 users with a sandbox and a
/// private subset each, 500 public views, 500 processes and 200
/// reservations. A copy of the model made for each transaction copies
/// none of the collections it leaves alone.
#[test]
#[ignore = "performance measurement"]
fn subset_transactions_beside_a_large_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(config(dir.path())).unwrap();
    let mut ops = vec![Op::CreateDimension { name: "R".into() }, Op::CreateDimension { name: "M".into() }];
    ops.push(element("M", "x", ElementType::Numeric));
    for i in 0..500 {
        ops.push(element("R", &format!("e{i}"), ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "K".into(), dimensions: vec!["R".into(), "M".into()] });
    db.execute(ops).unwrap();
    let mut ops = Vec::new();
    for i in 0..500 {
        let u = format!("u{i}");
        ops.push(user(&u));
        ops.push(Op::CreateSandbox { owner: u.clone(), name: "S".into() });
        ops.push(private_subset(&u, "Mine", &["e0"]));
        ops.push(Op::CreateView { cube: "K".into(), view: mdx_view(&format!("V{i}"), "K") });
        ops.push(Op::SetProcess { process: saltydb_core::ti::Process::new(&format!("P{i}")) });
        if i < 200 {
            ops.push(reserve("K", &u, &[&format!("e{i}"), ""]));
        }
    }
    db.execute(ops).unwrap();
    let mut best = Duration::MAX;
    for _ in 0..5 {
        let start = Instant::now();
        for i in 0..100 {
            let name = format!("T{i}");
            db.execute(vec![subset(&name, &["e1"])]).unwrap();
            db.execute(vec![Op::DeleteSubset { dimension: "R".into(), hierarchy: "R".into(), name }]).unwrap();
        }
        best = best.min(start.elapsed());
    }
    println!(
        "200 subset transactions beside a catalog of 500 users, sandboxes, views and processes: {:.1} µs each",
        best.as_secs_f64() * 1e6 / 200.0
    );
}
