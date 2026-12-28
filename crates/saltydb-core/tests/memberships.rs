//! Who is in which group, as it is told of one user (sessions, tokens), of
//! many (listings) and of a group's users: always as the cells of
//! `}ClientGroups` are at that moment, whatever was kept of them before.

use std::sync::{Arc, Mutex, MutexGuard};

use saltydb_core::config::SyncMode;
use saltydb_core::security::{work, Memberships, Principal, CLIENTS, CLIENT_GROUPS, GROUPS};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, Model, Op};

/// (Passes are counted for the process: one test at a time.)
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

fn open(dir: &std::path::Path, name: &str) -> Arc<Database> {
    let mut c = DatabaseConfig::in_dir(name, dir.join(name));
    c.storage.sync_mode = SyncMode::Never;
    Database::open(c).unwrap()
}

fn user(name: &str) -> Op {
    Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true }
}

fn group(name: &str) -> Op {
    Op::CreateGroup { name: name.into() }
}

fn groups_are(name: &str, groups: &[&str]) -> Op {
    Op::SetUserGroups { user: name.into(), groups: groups.iter().map(|g| g.to_string()).collect() }
}

/// Users u0.. and groups g0.., nobody in any.
fn made(dir: &std::path::Path, name: &str, users: usize, groups: usize) -> Arc<Database> {
    let db = open(dir, name);
    let mut ops: Vec<Op> = (0..users).map(|u| user(&format!("u{u}"))).collect();
    ops.extend((0..groups).map(|g| group(&format!("g{g}"))));
    db.execute(ops).unwrap();
    db
}

/// The groups of a user, each cell of theirs read by itself.
fn by_cells(model: &Model, user: &str) -> Vec<String> {
    let (clients, groups) = (model.dimension(CLIENTS).unwrap(), model.dimension(GROUPS).unwrap());
    let Ok(cube) = model.cube(CLIENT_GROUPS) else { return Vec::new() };
    let Some(u) = clients.lookup_default(user) else { return Vec::new() };
    let member = |g: &u32| match model.read_cell(cube, &[u, *g]).unwrap() {
        CellValue::String(s) => !s.trim().is_empty(),
        CellValue::Number(n) => n != 0.0,
    };
    let all = groups.default_hierarchy().unwrap().members();
    all.filter(member).map(|g| groups.element_name(g).to_string()).collect()
}

/// Asked in every way, a model tells what its cells say.
#[track_caller]
fn agrees(model: &Model, asker: &Principal, what: &str) {
    let all = Memberships::of(model);
    let (clients, groups) = (model.dimension(CLIENTS).unwrap(), model.dimension(GROUPS).unwrap());
    let users: Vec<String> = model.users().map(|u| u.name.clone()).collect();
    for u in &users {
        let want = by_cells(model, u);
        for _ in 0..2 {
            assert_eq!(Principal::for_user(model, u).unwrap().groups, want, "{what}: {u}");
        }
        assert_eq!(Principal::among(model, u, &all).unwrap().groups, want, "{what}: {u} among all");
        let held = asker.memberships(model);
        assert_eq!(Principal::among(model, u, &held).unwrap().groups, want, "{what}: {u} in a request");
    }
    for g in groups.default_hierarchy().unwrap().members() {
        let mut said: Vec<&str> =
            all.users_in(g).filter(|u| clients.element(*u).is_some()).map(|u| clients.element_name(u)).collect();
        said.sort_unstable();
        let name = groups.element_name(g).to_string();
        let mut want: Vec<&str> =
            users.iter().filter(|u| by_cells(model, u).contains(&name)).map(String::as_str).collect();
        want.sort_unstable();
        assert_eq!(said, want, "{what}: the users of {name}");
    }
}

/// A small generator of the test's own: the same steps every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }
}

/// Memberships given and taken by cells (a blank text gives none) and by
/// their user, users and groups deleted and made again under their names,
/// the cube deleted and made again, what is kept let go: after each step
/// every way of asking tells what the cells say, and so does a transaction
/// of what it has written and nobody else does.
#[test]
fn asked_in_any_way_they_are_those_of_the_cells() {
    let _turn = turn();
    for seed in 0..6 {
        let dir = tempfile::tempdir().unwrap();
        let db = made(dir.path(), "Random", 7, 9);
        let mut dice = Dice(seed);
        // (One request that goes on through all of it.)
        let asker = Principal::new("asker".into(), Vec::new(), false);
        for step in 0..60 {
            let (u, g) = (format!("u{}", dice.below(7)), format!("g{}", dice.below(9)));
            let cell = |model: &Model, text: &str| {
                let cube = model.cube(CLIENT_GROUPS).unwrap();
                let coords = model.resolve(cube, &[u.as_str().into(), g.as_str().into()]).unwrap();
                let cells = vec![CellWrite { coords, value: CellValue::String(text.into()) }];
                Op::WriteCells { cube: CLIENT_GROUPS.into(), cells }
            };
            let model = db.model();
            let kind = dice.below(12);
            let ops = match kind {
                0..=4 => vec![cell(&model, &g)],
                5 | 6 => vec![cell(&model, if dice.below(2) == 0 { "" } else { "  " })],
                7 => vec![groups_are(&u, &[&g, "g0", "ADMIN"])],
                8 => vec![Op::DeleteUser { name: u.clone() }, user(&u)],
                9 => vec![Op::DeleteGroup { name: g.clone() }, group(&g)],
                10 => {
                    model.cube(CLIENT_GROUPS).unwrap().drop_kept();
                    vec![cell(&model, "any text")]
                }
                _ => vec![
                    Op::DeleteCube { name: CLIENT_GROUPS.into() },
                    Op::CreateCube { name: CLIENT_GROUPS.into(), dimensions: vec![CLIENTS.into(), GROUPS.into()] },
                ],
            };
            let what = format!("seed {seed}, step {step}, kind {kind}, {u} {g}");
            // Inside a transaction first: its own, and nobody else's.
            let before: Vec<Vec<String>> = (0..7).map(|u| by_cells(&model, &format!("u{u}"))).collect();
            if kind < 8 {
                let mut tx = db.begin();
                tx.execute(ops.clone()).unwrap();
                agrees(&tx.model(), &asker, &format!("{what}, in a transaction"));
                drop(tx);
                agrees(&db.model(), &asker, &format!("{what}, after a transaction given up"));
                let after: Vec<Vec<String>> = (0..7).map(|u| by_cells(&db.model(), &format!("u{u}"))).collect();
                assert_eq!(before, after, "{what}");
            }
            for op in ops {
                db.execute(vec![op]).unwrap();
            }
            agrees(&db.model(), &asker, &what);
        }
    }
}

/// The passes over the memberships and the bytes kept: one user asked about
/// at a version is one pass and keeps nothing, the second question keeps
/// them, and from then on nobody goes through them, a group's users
/// included, until one is written. Many users asked about at once are one
/// pass from the start; let go, they are read again.
#[test]
fn they_are_gone_through_once_a_version() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), "Passes", 50, 60);
    db.execute((0..50).map(|u| groups_are(&format!("u{u}"), &[&format!("g{u}"), "g59"])).collect()).unwrap();
    let model = db.model();
    let cube = model.cube(CLIENT_GROUPS).unwrap();
    let kept = || cube.kept_parts().iter().find(|p| p.0 == "memberships").unwrap().1;
    let passes = |f: &dyn Fn()| {
        let before = work::taken();
        f();
        work::taken().since(before).passes
    };
    let one = |u: usize| Principal::for_user(&model, &format!("u{u}")).unwrap();
    let everybody = || (0..50).for_each(|u| assert_eq!(one(u).groups, [format!("g{u}"), "g59".into()]));
    assert_eq!((passes(&|| drop(one(3))), kept()), (1, 0));
    assert_eq!(passes(&everybody), 1);
    assert!(kept() >= 100 * 8 && kept() < 4096, "{}", kept());
    assert_eq!(passes(&everybody), 0);
    let listed = || {
        let all = Memberships::of(&model);
        let last = model.dimension(GROUPS).unwrap().lookup_default("g59").unwrap();
        assert_eq!(all.users_in(last).count(), 50);
    };
    assert_eq!(passes(&listed), 0);
    // One written before each question: a pass for each, as ever.
    for n in 0..4 {
        db.execute(vec![groups_are("u7", if n % 2 == 0 { &["g1"] } else { &["g2"] })]).unwrap();
        assert_eq!(passes(&|| drop(one(3))), 1);
        assert_eq!(kept(), 0);
    }
    db.execute(vec![groups_are("u7", &["g7", "g59"])]).unwrap();
    assert_eq!((passes(&listed), passes(&everybody)), (1, 0));
    cube.drop_kept();
    assert_eq!(kept(), 0);
    assert_eq!((passes(&listed), passes(&everybody)), (1, 0));
    // A transaction's own: one pass for its request's many questions, and
    // nothing of it is anybody else's.
    let mut tx = db.begin();
    tx.execute(vec![groups_are("u7", &["g5"])]).unwrap();
    let inside = tx.model();
    let asker = Principal::new("asker".into(), Vec::new(), false);
    let ask = || {
        for u in 0..50 {
            let who = Principal::among(&inside, &format!("u{u}"), &asker.memberships(&inside)).unwrap();
            assert_eq!(who.groups.contains(&"g5".to_string()), u == 5 || u == 7);
        }
    };
    // (The writes are on top of the cube's own cells: a pass over both.)
    assert_eq!(passes(&ask), 1);
    let told = |u: usize| Principal::for_user(&inside, &format!("u{u}")).unwrap();
    assert_eq!(passes(&|| (0..3).for_each(|_| drop(told(7)))), 3);
    assert_eq!(inside.cube(CLIENT_GROUPS).unwrap().kept_bytes(), 0);
    assert_eq!(passes(&everybody), 0);
    assert_eq!(kept(), cube.kept_bytes());
}

/// Who asks while the memberships are read at an earlier moment has those
/// of that moment, and leaves nothing for the others.
#[test]
fn a_reader_of_an_earlier_moment_has_those_of_then() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), "Then", 3, 3);
    db.execute(vec![groups_are("u1", &["g1"])]).unwrap();
    let model = db.model();
    let cubes = [model.cube(CLIENT_GROUPS).unwrap().clone()];
    let now = |want: &str| assert_eq!(Principal::for_user(&model, "u1").unwrap().groups, [want]);
    std::thread::scope(|s| {
        let (written, write) = std::sync::mpsc::channel::<()>();
        let (read, reads) = std::sync::mpsc::channel::<()>();
        let (model, now, cubes) = (&model, &now, &cubes);
        s.spawn(move || {
            let _then = saltydb_core::cube::Snapshot::take(cubes);
            now("g1");
            read.send(()).unwrap();
            write.recv().unwrap();
            for _ in 0..3 {
                now("g1");
                let all = Memberships::of(model);
                assert_eq!(Principal::among(model, "u1", &all).unwrap().groups, ["g1"]);
            }
            read.send(()).unwrap();
            write.recv().unwrap();
        });
        reads.recv().unwrap();
        db.execute(vec![groups_are("u1", &["g2"])]).unwrap();
        written.send(()).unwrap();
        reads.recv().unwrap();
        assert_eq!(cubes[0].kept_bytes(), 0, "kept of an earlier moment");
        for _ in 0..3 {
            now("g2");
        }
        written.send(()).unwrap();
    });
}

/// Writers each give and take away their own user's memberships and ask at
/// once, others asking about everybody all the while: whoever wrote is told
/// what they wrote, every time.
#[test]
fn a_membership_taken_away_is_gone_with_the_write() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), "Writers", 400, 8);
    db.execute((0..400).map(|u| groups_are(&format!("u{u}"), &["g7"])).collect()).unwrap();
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let db = &db;
                s.spawn(move || {
                    let name = format!("u{w}");
                    for n in 0..300 {
                        let g = format!("g{}", n % 7);
                        db.execute(vec![groups_are(&name, &[&g])]).unwrap();
                        let model = db.model();
                        let want = [g];
                        assert_eq!(Principal::for_user(&model, &name).unwrap().groups, want);
                        let all = Memberships::of(&model);
                        assert_eq!(Principal::among(&model, &name, &all).unwrap().groups, want);
                        assert_eq!(Principal::for_user(&model, &name).unwrap().groups, want);
                    }
                })
            })
            .collect();
        for _ in 0..3 {
            s.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let model = db.model();
                    for u in 4..12 {
                        assert_eq!(Principal::for_user(&model, &format!("u{u}")).unwrap().groups, ["g7"]);
                    }
                }
            });
        }
        let ended: Vec<bool> = writers.into_iter().map(|w| w.join().is_ok()).collect();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(ended, [true; 4]);
    });
}

/// The configured administrator is one in no group, by either road, and one
/// user name in two databases is in each database's groups.
#[test]
fn an_administrator_by_name_and_a_name_in_two_databases() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let (east, west) = (made(dir.path(), "East", 2, 2), made(dir.path(), "West", 2, 2));
    for db in [&east, &west] {
        if db.model().user("Admin").is_none() {
            db.execute(vec![user("Admin")]).unwrap();
        }
        db.execute(vec![groups_are("Admin", &[])]).unwrap();
    }
    east.execute(vec![groups_are("u1", &["g0"])]).unwrap();
    west.execute(vec![groups_are("u1", &["g1", "ADMIN"])]).unwrap();
    for _ in 0..3 {
        for (db, groups, admin) in [(&east, vec!["g0"], false), (&west, vec!["ADMIN", "g1"], true)] {
            let model = db.model();
            let all = Memberships::of(&model);
            for who in [Principal::for_user(&model, "u1"), Principal::among(&model, "u1", &all)] {
                let who = who.unwrap();
                assert_eq!((who.groups, who.admin), (groups.iter().map(|g| g.to_string()).collect(), admin));
            }
            for who in [Principal::for_user(&model, "admin"), Principal::among(&model, "admin", &all)] {
                let who = who.unwrap();
                assert_eq!((who.groups.len(), who.admin), (0, model.is_admin_user("Admin")));
                assert!(who.admin);
            }
            assert!(Principal::for_user(&model, "nobody").is_none());
        }
    }
}

/// The cube deleted and made again counts its versions from the start: at
/// the version a request read it at, it is still another cube.
#[test]
fn a_cube_made_again_is_not_the_one_before_it() {
    let _turn = turn();
    let dir = tempfile::tempdir().unwrap();
    let db = made(dir.path(), "Again", 2, 3);
    let made_again = || {
        db.execute(vec![Op::DeleteCube { name: CLIENT_GROUPS.into() }]).unwrap();
        let dimensions = vec![CLIENTS.into(), GROUPS.into()];
        db.execute(vec![Op::CreateCube { name: CLIENT_GROUPS.into(), dimensions }]).unwrap();
    };
    let asker = Principal::new("asker".into(), Vec::new(), false);
    let mut versions = Vec::new();
    for g in ["g1", "g2"] {
        made_again();
        db.execute(vec![groups_are("u1", &[g])]).unwrap();
        let model = db.model();
        versions.push(model.cube(CLIENT_GROUPS).unwrap().data_version());
        for _ in 0..3 {
            assert_eq!(Principal::among(&model, "u1", &asker.memberships(&model)).unwrap().groups, [g]);
            assert_eq!(Principal::for_user(&model, "u1").unwrap().groups, [g]);
        }
    }
    assert_eq!(versions[0], versions[1], "the version alone does not tell them apart");
}
