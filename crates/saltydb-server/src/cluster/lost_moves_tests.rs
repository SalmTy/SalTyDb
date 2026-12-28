//! A node declared lost while cubes were being moved and transactions over
//! several shards were being committed: whichever part the node had in them,
//! every cube is on one shard after, takes writes, and has what was
//! acknowledged.

use super::founding_tests::*;
use super::lost_tests::*;
use super::number_tests::stopped;
use super::*;
use saltydb_core::ops::NamedCells;
use std::sync::atomic::AtomicU64;

/// Has `node` lead a group it has a member of.
pub(super) fn lead(all: &[&Node], node: &Node, group: Group) {
    let leads = |n: &Node| cluster(n).leading("P", group).is_ok();
    let to = cluster(node).me();
    let ask = || {
        for n in all.iter().filter(|n| leads(n) && !Arc::ptr_eq(n, node)) {
            let raft = cluster(n).raft("P", group).unwrap();
            let _ = cluster(n).run(async move { raft.trigger().transfer_leader(to).await });
            std::thread::sleep(Duration::from_millis(300));
        }
        leads(node)
    };
    wait_long(&format!("node {to} to lead {group:?}"), ask, || said(all));
}

pub(super) fn shard_of(node: &Node, cube: &str) -> u32 {
    node.get("P").unwrap().model().cube(cube).unwrap().shard()
}

/// A transaction's id as one begun now has it.
fn txid() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    format!("P-{nanos:x}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// All a move does up to its switch, by hand, as node `mover` does it: the
/// cube is copied to shard `to` and closed. Gives what decides it.
fn closed_for_a_move(mover: &Node, cube: &str, to: u32) -> Vec<Op> {
    let db = mover.get("P").unwrap();
    let from = shard_of(mover, cube);
    let staged = format!("{}{cube}", saltydb_core::database::MOVING_PREFIX);
    let owns = vec![saltydb_core::Owned { cube: cube.to_string(), at: u64::MAX }];
    let losses = cluster(mover).membership().lost.len();
    let holder = saltydb_core::Holder { tx: (cluster(mover).me() << 48) + 77, owns, losses };
    let long = Duration::from_secs(10);
    let asks: &dyn Remote = &**cluster(mover);
    again(|| asks.lock_cube("P", from, cube, holder.tx, long, long));
    let dimensions = vec!["D".into(), "M".into()];
    db.execute(vec![
        Op::CreateCube { name: staged.clone(), dimensions },
        Op::AssignShard { cube: staged.clone(), shard: to },
    ])
    .unwrap();
    let value = again(|| db.read_cell(cube, &["x".into(), "x".into()]));
    let cells = vec![saltydb_core::CellWrite { coords: vec![0, 0], value }];
    let pages = db.execute(vec![Op::WriteCells { cube: staged.clone(), cells }]).unwrap();
    let made = |c: &str| db.model().cube(c).unwrap().created_ms();
    let txid = txid();
    let close = Op::PrepareTx { txid: txid.clone(), shard: from, writes: vec![NamedCells::closing(cube, made(cube))] };
    asks.execute_as("P", Some(from), vec![close], &holder).unwrap();
    let made_ms = Some((made(cube), made(&staged)));
    vec![
        Op::MoveCube { cube: cube.into(), staged, pages, made_ms },
        Op::DecideTx { txid, commit: true, shards: vec![from], uncommitted: false },
    ]
}

/// Nothing is prepared any more on any of these nodes, and each cube is on the
/// same shard on all of them, has this value and takes writes.
#[track_caller]
fn all_goes_on(nodes: &[&Node], cubes: &[(&str, u32, f64)]) {
    for (cube, shard, value) in cubes {
        for n in nodes {
            wait_long(&format!("{cube} on shard {shard}"), || shard_of(n, cube) == *shard, || said(nodes));
            let read = || n.get("P").unwrap().read_cell(cube, &["x".into(), "x".into()]);
            wait_long(&format!("{value} in {cube}"), || again(read) == CellValue::Number(*value), || said(nodes));
        }
    }
    let ended = || nodes.iter().all(|n| n.get("P").unwrap().prepared_transactions() == 0);
    let left = || {
        let of = |n: &&Node| format!("{:?}", n.get("P").unwrap().prepared_transactions());
        nodes.iter().map(of).collect::<String>() + &said(nodes)
    };
    wait_long("the end of what was prepared", ended, left);
    for (cube, _, value) in cubes {
        write(nodes[0], "P", cube, value + 100.0);
        for n in nodes {
            let read = || n.get("P").unwrap().read_cell(cube, &["x".into(), "x".into()]);
            wait_long(cube, || again(read) == CellValue::Number(value + 100.0), || said(nodes));
        }
    }
}

/// Three nodes with two copies of each shard, one of them lost amid moves: it
/// had copied and closed one cube and no more; had switched the next one, and
/// not told its old shard; had put the switch of the third into its own log of
/// the catalog and no other. So with transactions over two shards: prepared
/// and no more; decided; decided in its own log only. (`leads`: the lost node
/// led the catalog and its shards, or none of them.)
fn a_mover_is_lost(leads: bool) {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let dims = || vec!["D".to_string(), "M".to_string()];
    for k in ["T0", "T1", "T2", "K3"] {
        again(|| match all[0].get("P").unwrap().execute(vec![Op::CreateCube { name: k.into(), dimensions: dims() }]) {
            Err(Error::AlreadyExists { .. }) => Ok(0),
            done => done,
        });
        write(&all[0], "P", k, 7.0);
    }
    let refs: Vec<&Node> = all.iter().collect();
    // Shards 0 and 1 have a copy on node b, 2 has none.
    let b = refs[1];
    let on = |cube: &str, shard: u32| again(|| refs[0].get("P").unwrap().move_cube(cube, shard));
    for (cube, shard) in [("K0", 0), ("K1", 1), ("K2", 2), ("K3", 1), ("T0", 0), ("T1", 1), ("T2", 0)] {
        on(cube, shard);
    }
    let to = |b_leads: bool, other: usize| if b_leads { b } else { refs[other] };
    lead(&refs, to(leads, 0), Some(0));
    lead(&refs, to(leads, 2), Some(1));
    lead(&refs, to(leads, 0), None);
    let known = |cube: &str, shard: u32| refs.iter().all(|n| shard_of(n, cube) == shard);
    wait_long("the cubes in their places", || known("K3", 1) && known("T2", 0), || said(&refs));

    let undecided = closed_for_a_move(b, "K0", 1);
    drop(undecided);
    let decided = closed_for_a_move(b, "K1", 2);
    let decided_away = closed_for_a_move(b, "K3", 0);
    let lost = closed_for_a_move(b, "K2", 0);
    let db = b.get("P").unwrap().clone();
    let nines = [saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(9.0) }];
    let prepared = |cube: &str| again(|| db.prepare_without_decision(cube, &nines));
    let (made, never, only_there) = (prepared("T0"), prepared("T1"), prepared("T2"));
    drop(never);
    let commit = |txid: String, shard| Op::DecideTx { txid, commit: true, shards: vec![shard], uncommitted: false };
    db.execute(decided.into_iter().chain(decided_away).chain([commit(made, 0)]).collect()).unwrap();
    wait_long("the switches known", || known("K1", 2) && known("K3", 0), || said(&refs));
    if leads {
        // (In the log of the node that is lost, and in no other.)
        [refs[0], refs[2]].iter().for_each(|n| cluster(n).hold_messages(None, true));
        let last = lost.into_iter().chain([commit(only_there, 0)]).collect();
        let cmd = crate::raft::write_cmd(now_us(), last);
        let raft = cluster(b).raft("P", None).unwrap();
        let logged = || cluster(b).catalog_logged("P").unwrap();
        let before = logged();
        cluster(b).handle.spawn(async move { raft.client_write(cmd).await.map(drop) });
        wait_long("the entry logged", || logged() > before, || said(&refs));
    }
    drop((db, refs));
    let b = all.remove(1);
    lose(b);
    let [a, c] = &all[..] else { unreachable!() };
    [a, c].iter().for_each(|n| cluster(n).hold_messages(None, false));
    let catalog = || [a, c].iter().any(|n| cluster(n).leading("P", None).is_ok());
    wait_long("a leader of the catalog", catalog, || said(&[a, c]));
    let done = declare(a, 2, SENTENCE).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(!done["Warnings"].to_string().contains("may lack"), "{done}");
    let cubes = [
        ("K0", 0, 7.0),
        ("K1", 2, 7.0),
        ("K2", 2, 7.0),
        ("K3", 0, 7.0),
        ("T0", 0, 9.0),
        ("T1", 1, 7.0),
        ("T2", 0, 7.0),
    ];
    all_goes_on(&[a, c], &cubes);
    two_copies_each(&[a, c], &["P"], &[1, 3]);
    // Moved from there on as ever.
    for (cube, to) in [("K0", 1), ("K2", 0)] {
        again(|| c.get("P").unwrap().move_cube(cube, to));
        all_goes_on(&[a, c], &[(cube, to, 107.0)]);
    }
    all.into_iter().for_each(stopped);
}

#[test]
fn a_node_lost_amid_moves_it_led_leaves_every_cube_on_one_shard() {
    a_mover_is_lost(true);
}

#[test]
fn a_node_lost_amid_moves_it_did_not_lead_leaves_every_cube_on_one_shard() {
    a_mover_is_lost(false);
}

/// The node left has the cells a move copied, in its log of the cube's new
/// shard, and was never told that they are committed; the switch is in its log
/// of the catalog. The catalog waits for the cells, and the shard has them
/// applied once it goes on alone, for which it waits for the catalog's word
/// that the other node is lost: neither came to it, and the request ended in
/// 503 for good. Of three nodes too, whichever leads the catalog and is asked.
#[test]
fn a_switch_whose_cells_are_not_known_to_be_committed_is_made() {
    for (led_by, through) in [(None, 0), (Some(0), 0), (Some(0), 1), (Some(1), 0), (Some(1), 1)] {
        let list: &[&'static str] = if led_by.is_none() { &["a", "b"] } else { &["a", "b", "c"] };
        let (_nodes, mut all) = cluster_of(list, 2, &["P"]);
        let refs: Vec<&Node> = all.iter().collect();
        let (a, b) = (refs[0], refs[1]);
        // (Shard 0 is on nodes a and b in both.)
        let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(a, k) != 0).unwrap();
        lead(&refs, b, Some(0));
        lead(&refs, b, None);
        cluster(a).hold_commits(Some(0), true);
        again(|| b.get("P").unwrap().move_cube(&k, 0));
        // (Whichever is to lead the catalog after has all of its log.)
        let logged = |n: &Node| cluster(n).catalog_logged("P").unwrap();
        wait_long("the catalog's log", || refs.iter().all(|n| logged(n) == logged(b)), || said(&refs));
        drop(refs);
        lose(all.remove(1));
        cluster(&all[0]).hold_commits(Some(0), false);
        let left: Vec<&Node> = all.iter().collect();
        if let Some(by) = led_by {
            let leads = || {
                left[by].get("P").is_some()
                    && cluster(left[by]).raft("P", None).is_some_and(|r| cluster(left[by]).is_leader(&r))
            };
            cluster(left[1 - by]).hold("P", None, true).unwrap();
            wait_long("a leader of the catalog", leads, || said(&left));
        }
        declare(left[through], 2, SENTENCE)
            .unwrap_or_else(|e| panic!("{led_by:?}, {through}: {}\n{}", e.message, said(&left)));
        left.iter().for_each(|n| cluster(n).hold("P", None, false).unwrap());
        all_goes_on(&left, &[(&k, 0, 7.0)]);
        drop(left);
        all.into_iter().for_each(stopped);
    }
}

const LONGER: &str = "b is lost for good and the last changes may be missing";

/// Node `me`'s folder of database P, as the machine's power cut leaves it.
fn kept(nodes: &Nodes, me: &str, name: &str) -> std::path::PathBuf {
    let to = nodes.dir.path().join(name);
    adding_tests::copied_running(&nodes.folder(me, "P"), &to);
    to
}

/// Puts such a folder back, with the logs of these groups as another had them.
fn put_back(nodes: &Nodes, me: &str, kept: &std::path::Path, logs: &std::path::Path, groups: &[&str]) {
    let folder = nodes.folder(me, "P");
    std::fs::remove_dir_all(&folder).unwrap();
    adding_tests::copied(kept, &folder);
    for g in groups {
        std::fs::remove_dir_all(folder.join("raft").join(g)).unwrap();
        adding_tests::copied(&logs.join("raft").join(g), &folder.join("raft").join(g));
    }
}

/// The node left lost its power as well, and with it the end of what it had
/// not written through: of a shard, whose log a cube's move in the catalog
/// names a position of; or of the catalog, on entries of which the shards'
/// were made. Declared so, with the sentence that says what may be missing,
/// everything goes on, and what is written from then on stays. (The one waited
/// for what never came, and the shards took no write any more.)
#[test]
fn a_copy_that_lacks_what_another_group_waits_for_goes_on() {
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &["P"]);
    let list = ["a", "b"];
    let refs: Vec<&Node> = all.iter().collect();
    let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(refs[0], k) != 0).unwrap();
    let far = shard_of(refs[0], &k);
    let before = kept(&nodes, "a", "before");
    let own = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(refs[0], k) == 0).unwrap();
    (0..20).for_each(|i| write(refs[0], "P", &own, 10.0 + f64::from(i)));
    for i in 0..5 {
        let made = vec![Op::CreateDimension { name: format!("Late{i}") }];
        again(|| match refs[0].get("P").unwrap().execute(made.clone()) {
            Err(Error::AlreadyExists { .. }) => Ok(0),
            done => done,
        });
    }
    again(|| refs[0].get("P").unwrap().move_cube(&k, 0));
    write(refs[0], "P", &own, 40.0);
    write(refs[0], "P", &k, 41.0);
    wait_long("the last cells", || cell(refs[0], "P", &k) == Some(CellValue::Number(41.0)), || said(&refs));
    let after = kept(&nodes, "a", "after");
    drop(refs);
    stopped(all.pop().unwrap());
    stopped(all.pop().unwrap());
    let shards: Vec<String> = std::fs::read_dir(before.join("raft"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("shard-"))
        .collect();
    let shards: Vec<&str> = shards.iter().map(String::as_str).collect();
    for (whole, moved) in [(&["catalog"][..], true), (&shards[..], false)] {
        put_back(&nodes, "a", &before, &after, whole);
        let a = begin(&nodes, "a", &list, &["P"]);
        let done = declare(&a, 2, LONGER);
        let done = done.unwrap_or_else(|e| panic!("{whole:?}: {}\n{}", e.message, said(&[&a])));
        assert!(done["Warnings"].to_string().contains("may lack the last changes"), "{done}");
        assert_eq!(shard_of(&a, &k), if moved { 0 } else { far }, "{whole:?}");
        for (cube, value) in [(&k, 51.0), (&own, 52.0)] {
            write(&a, "P", cube, value);
            assert_eq!(cell(&a, "P", cube), Some(CellValue::Number(value)), "{whole:?}: {cube}");
        }
        stopped(a);
        let a = begin(&nodes, "a", &list, &["P"]);
        wait_served(&[&a], &["P"]);
        for (cube, value) in [(&k, 51.0), (&own, 52.0)] {
            assert_eq!(cell(&a, "P", cube), Some(CellValue::Number(value)), "{whole:?}: {cube}, started again");
        }
        stopped(a);
    }
}

/// The node left lost its power as well, and each of its files the end of its
/// own: the catalog has the move of a cube, and further changes, and the log of
/// the shard the cube went to ends before the place the move names; or a
/// group's log ends before what the database has applied of it, a shard's or the
/// catalog's. Nothing waits for anything there, and what is written once the
/// group goes on is there, also after another start. (It was answered as made
/// and left out, until the log had come to that place.)
#[test]
fn a_copy_whose_log_ends_before_what_the_node_has_loses_no_new_write() {
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &["P"]);
    let list = ["a", "b"];
    let refs: Vec<&Node> = all.iter().collect();
    let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(refs[0], k) != 0).unwrap();
    let own = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(refs[0], k) == 0).unwrap();
    let made = |name: &str| vec![Op::CreateDimension { name: name.into() }];
    let make = |node: &Node, name: &str| {
        again(|| match node.get("P").unwrap().execute(made(name)) {
            Err(Error::AlreadyExists { .. }) => Ok(0),
            done => done,
        });
    };
    let before = kept(&nodes, "a", "before");
    (0..20).for_each(|i| write(refs[0], "P", &own, 10.0 + f64::from(i)));
    again(|| refs[0].get("P").unwrap().move_cube(&k, 0));
    (0..5).for_each(|i| make(refs[0], &format!("Late{i}")));
    write(refs[0], "P", &k, 41.0);
    wait_long("the last cells", || cell(refs[0], "P", &k) == Some(CellValue::Number(41.0)), || said(&refs));
    let after = kept(&nodes, "a", "after");
    drop(refs);
    stopped(all.pop().unwrap());
    stopped(all.pop().unwrap());
    // (The shard's log and what was applied of it; the log alone; the catalog's.)
    for (group, applied_too) in [("shard-0", true), ("shard-0", false), ("catalog", false)] {
        let what = format!("{group}, {applied_too}");
        put_back(&nodes, "a", &after, &before, &[group]);
        if applied_too {
            let shards = nodes.folder("a", "P").join("shards");
            std::fs::remove_dir_all(&shards).unwrap();
            adding_tests::copied(&before.join("shards"), &shards);
        }
        let a = begin(&nodes, "a", &list, &["P"]);
        assert_eq!(shard_of(&a, &k), 0, "{what}: the node does not have the move");
        declare(&a, 2, LONGER).unwrap_or_else(|e| panic!("{what}: {}\n{}", e.message, said(&[&a])));
        write(&a, "P", &k, 51.0);
        write(&a, "P", &own, 52.0);
        make(&a, "New");
        let has = |a: &Node, when: &str| {
            for (cube, value) in [(&k, 51.0), (&own, 52.0)] {
                assert_eq!(cell(a, "P", cube), Some(CellValue::Number(value)), "{what}, {when}: {cube}");
            }
            assert!(a.get("P").unwrap().model().dimension("New").is_ok(), "{what}, {when}: a new dimension is gone");
        };
        has(&a, "written");
        stopped(a);
        let a = begin(&nodes, "a", &list, &["P"]);
        wait_served(&[&a], &["P"]);
        has(&a, "started again");
        stopped(a);
    }
}

/// A transaction owns a cube at the leader that is lost, and the shard goes on
/// with a copy that lacks the last writes of the cube: what the transaction
/// read of it is gone, and its write is refused. So is the end of a move that
/// copied the cube before. Nobody waits for them. (They were taken up by the
/// copy as if it had all they had read.) So it is where the node with the copy
/// is started again once the shard goes on alone, before it has led it. (It knew
/// no more by then what the copy lacks.)
#[test]
fn what_was_owned_before_a_copy_lost_writes_is_owned_no_more() {
    [false, true].into_iter().for_each(owned_before_writes_were_lost);
}

fn owned_before_writes_were_lost(started_again: bool) {
    let (nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let list = ["a", "b", "c"];
    let refs: Vec<&Node> = all.iter().collect();
    let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(refs[0], k) == 0).unwrap();
    lead(&refs, refs[1], Some(0));
    let before = kept(&nodes, "a", "before");
    write(refs[1], "P", &k, 8.0);
    drop(refs);
    let c = all.pop().unwrap();
    let db = c.get("P").unwrap().clone();
    let mut t = db.begin();
    let nine = saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(9.0) };
    t.execute(vec![Op::WriteCells { cube: k.clone(), cells: vec![nine] }]).unwrap();
    let (b, a) = (all.pop().unwrap(), all.pop().unwrap());
    assert!(!db.owned_at_leader(0).is_empty(), "the cube is not owned");
    stopped(a);
    lose(b);
    put_back(&nodes, "a", &before, &before, &[]);
    let a = begin(&nodes, "a", &list, &["P"]);
    let catalog = || [&a, &c].iter().any(|n| cluster(n).leading("P", None).is_ok());
    wait_long("a leader of the catalog", catalog, || said(&[&a, &c]));
    let a = if started_again {
        // (It does not come to lead the shard until then.)
        cluster(&a).hold("P", Some(0), true).unwrap();
        cluster(&a).stop_before(Some(LossStep::Lead));
        let e = declare(&c, 2, LONGER).unwrap_err().message;
        assert!(e.contains("barred for good"), "{e}");
        let alone = cluster(&a).copies_here().copies.into_iter().find(|c| c.group == Some(0)).unwrap();
        assert_eq!(alone.voters, [BTreeSet::from([1])], "the shard has not gone on alone");
        stopped(a);
        begin(&nodes, "a", &list, &["P"])
    } else {
        a
    };
    again(|| declare(&c, 2, LONGER).map_err(|e| io_err(e.message)));
    let e = t.commit().unwrap_err().to_string();
    assert!(e.contains("no longer held"), "{e}");
    let began = Instant::now();
    write(&c, "P", &k, 10.0);
    assert!(began.elapsed() < Duration::from_secs(8), "a write waited for the owner: {:?}", began.elapsed());
    drop(db);
    [a, c].into_iter().for_each(stopped);
}

/// The node that moves a cube is there, and the one that led both shards and
/// the catalog is lost as the move copies the cells, closes the cube or asks for
/// the switch: what the lost node had not made certain is made or is not, the
/// move says which, and the cube is there with its cells and takes writes.
#[test]
fn a_move_whose_leaders_are_lost_under_it_ends() {
    for waits_for in [Some(1), Some(0), None] {
        let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
        let refs: Vec<&Node> = all.iter().collect();
        let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(refs[0], k) == 0).unwrap();
        for g in [Some(0), Some(1), None] {
            lead(&refs, refs[1], g);
        }
        let mover = refs[2].get("P").unwrap().clone();
        let staged = || saltydb_core::staging_of(&mover.model(), &k).pop();
        // (From when its cells are to be copied: nobody takes what the group's
        // leader sends.)
        let hold = |held: bool| [refs[0], refs[2]].iter().for_each(|n| cluster(n).hold_messages(waits_for, held));
        let moved = {
            let (mover, k) = (mover.clone(), k.clone());
            if waits_for.is_some() {
                hold(true);
            }
            std::thread::spawn(move || mover.move_cube(&k, 1))
        };
        if waits_for.is_none() {
            let copied = || {
                let cells = |c: String| mover.model().cube(&c).is_ok_and(|c| c.stored_cells().0 > 0);
                staged().is_some_and(cells) || moved.is_finished()
            };
            wait_long("the copy", copied, || said(&refs));
            hold(true);
        } else {
            wait_long("the staging cube", || staged().is_some(), || said(&refs));
            std::thread::sleep(Duration::from_millis(500));
        }
        drop(refs);
        lose(all.remove(1));
        let [a, c] = &all[..] else { unreachable!() };
        [a, c].iter().for_each(|n| cluster(n).hold_messages(waits_for, false));
        let catalog = || [a, c].iter().any(|n| cluster(n).leading("P", None).is_ok());
        wait_long("a leader of the catalog", catalog, || said(&[a, c]));
        declare(a, 2, SENTENCE).unwrap_or_else(|e| panic!("{waits_for:?}: {}", e.message));
        let ended = moved.join().unwrap();
        let is = shard_of(c, &k);
        match &ended {
            Ok(()) => assert_eq!(is, 1, "{waits_for:?}: answered as made"),
            Err(e) if e.to_string().contains("was not moved") => assert_eq!(is, 0, "{waits_for:?}: {e}"),
            Err(e) => assert!(matches!(e, Error::Cluster { .. }), "{waits_for:?}: {e}"),
        }
        all_goes_on(&[a, c], &[(&k, is, 7.0)]);
        drop(mover);
        all.into_iter().for_each(stopped);
    }
}

/// Runs that clear cubes and write them, on one shard and on two, while a node
/// is lost and declared so: a run that does not reach a shard ends with nothing
/// of it made, one answered as completed is there whole, and both copies of
/// every shard agree.
#[test]
fn runs_that_clear_cubes_while_a_node_is_lost_are_whole() {
    use saltydb_ti::{Env, Process, Status};
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let of = |all: &[Node], s: u32| (0..3).map(|k| format!("K{k}")).find(|k| shard_of(&all[0], k) == s).unwrap();
    let (k0, k1, k2) = (of(&all, 0), of(&all, 1), of(&all, 2));
    let b = all.remove(1);
    let [a, c] = &all[..] else { unreachable!() };
    let over = AtomicBool::new(false);
    let done = [const { AtomicU64::new(0) }; 2];
    /// Ends the runs, also where the test fails (which waited for them for ever).
    struct Ends<'a>(&'a AtomicBool);
    impl Drop for Ends<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    std::thread::scope(|s| {
        let ends = Ends(&over);
        let runs = |node, cubes: Vec<&str>, i: usize| {
            let node: &Node = node;
            let cubes: Vec<String> = cubes.into_iter().map(String::from).collect();
            let (db, over, done) = (node.get("P").unwrap(), &over, &done[i]);
            s.spawn(move || {
                let (mut tried, mut made, mut count, mut ended) = (100.0, 0.0, 0, 0);
                while !over.load(Ordering::Acquire) {
                    tried += 1.0;
                    let of = |k: &String| format!("CubeClearData('{k}'); CellPutN({tried}, '{k}', 'x', 'x'); ");
                    let p = Process { prolog: cubes.iter().map(of).collect(), ..Process::new("Clears") };
                    let env = Env::new(std::env::temp_dir(), "ann");
                    match saltydb_ti::execute_definition(db, &p, &[], &env) {
                        Ok(o) if o.status == Status::CompletedSuccessfully => {
                            (made, count) = (tried, count + 1);
                            done.fetch_add(1, Ordering::AcqRel);
                        }
                        Ok(o) => assert_eq!(o.status, Status::Aborted, "{:?}", o.log),
                        // (Refused too where the node was declared lost as it ran.)
                        Err(e) => {
                            assert!(
                                e.of_the_cluster() || e.to_string().contains("nothing of the work is written"),
                                "{e}"
                            )
                        }
                    }
                    ended += 1;
                    std::thread::sleep(Duration::from_millis(5));
                }
                (tried, made, count, ended)
            })
        };
        let two = runs(c, vec![&k0, &k1], 0);
        let one = runs(a, vec![&k2], 1);
        // (So many more made by each, however busy the machine: one that
        // stands still is seen.)
        let more = |what: &str| {
            let at = || done.each_ref().map(|n| n.load(Ordering::Acquire));
            let before = at();
            let go_on = || at().iter().zip(before).all(|(now, was)| *now >= was + 4);
            wait_long(what, go_on, || format!("{before:?}, then {:?}\n{}", at(), said(&[a, c])));
        };
        more("writes before the loss");
        stopped(b);
        std::thread::sleep(Duration::from_secs(1));
        declare(a, 2, SENTENCE).unwrap_or_else(|e| panic!("{}", e.message));
        more("writes after it");
        drop(ends);
        let (two, one) = (two.join().unwrap(), one.join().unwrap());
        two_copies_each(&[a, c], &["P"], &[1, 3]);
        let read = |n: &Node, k: &str| match again(|| n.get("P").unwrap().read_cell(k, &["x".into(), "x".into()])) {
            CellValue::Number(v) => v,
            other => panic!("{other:?}"),
        };
        let ended = || [a, c].iter().all(|n| n.get("P").unwrap().prepared_transactions() == 0);
        wait_long("the end of what was prepared", ended, || said(&[a, c]));
        for (cubes, (tried, made, count, ended)) in [(vec![&k0, &k1], two), (vec![&k2], one)] {
            let value = read(a, cubes[0]);
            assert!((made..=tried).contains(&value) && count > 5, "{value} of {made}..={tried}, {count} of {ended}");
            for k in cubes {
                assert_eq!(read(c, k), value, "half a run");
                let same = || [a, c].iter().all(|n| cell(n, "P", k) == Some(CellValue::Number(value)));
                wait_long("the copies alike", same, || said(&[a, c]));
            }
        }
    });
    all.into_iter().for_each(stopped);
}

/// A copy that went on alone is asked where a cube was written last: never
/// earlier than it was. Of what it did not apply itself since it was started,
/// and of a position its log has not come to, it does not know, and says a
/// place after which it does.
#[test]
fn a_copy_that_went_on_alone_never_says_too_early_where_a_cube_was_written() {
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &["P"]);
    let refs: Vec<&Node> = all.iter().collect();
    let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(refs[0], k) == 0).unwrap();
    lead(&refs, refs[1], Some(0));
    let cells = vec![saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(8.0) }];
    let at =
        again(|| refs[1].get("P").unwrap().execute(vec![Op::WriteCells { cube: k.clone(), cells: cells.clone() }]));
    drop(refs);
    lose(all.pop().unwrap());
    let a = all.pop().unwrap();
    declare(&a, 2, SENTENCE).unwrap_or_else(|e| panic!("{}", e.message));
    let asks = |node: &Node, upto: u64| Remote::cube_written(&**cluster(node), "P", 0, &k, upto);
    assert_eq!(again(|| asks(&a, at)), at);
    assert_eq!(again(|| asks(&a, at + 1_000_000)), u64::MAX);
    stopped(a);
    let a = begin(&nodes, "a", &["a", "b"], &["P"]);
    wait_served(&[&a], &["P"]);
    assert!(again(|| asks(&a, at)) >= at, "not known any more, and said to be before");
    stopped(a);
}
