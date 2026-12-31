//! What a transaction owns on a shard whose leader changes.

use super::founding_tests::*;
use super::lost_moves_tests::{lead, shard_of};
use super::lost_tests::*;
use super::number_tests::stopped;
use super::tests::{one_node_with_a_cube, wait_for};
use super::*;
use crate::raft::Change;

/// Has a transaction on node c own a cube, the leader of the cube's shard let
/// go of it (it lost touch with c), and the shard's other node lead: c tells
/// that one of the hold, and it is taken up. A write made between, which was
/// acknowledged, stays, and the transaction is refused; with none between, or
/// one of another cube, the transaction is committed.
#[test]
fn a_transaction_told_of_to_a_new_leader_writes_over_nothing() {
    let (_nodes, all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let refs: Vec<&Node> = all.iter().collect();
    let (a, b, c) = (refs[0], refs[1], refs[2]);
    // (Shard 0 is on nodes a and b.)
    let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(a, k) == 0).unwrap();
    for other in ["O1", "O2"] {
        let dimensions = vec!["D".to_string(), "M".to_string()];
        again(|| {
            match a.get("P").unwrap().execute(vec![
                Op::CreateCube { name: other.into(), dimensions: dimensions.clone() },
                Op::AssignShard { cube: other.into(), shard: 0 },
            ]) {
                Err(Error::AlreadyExists { .. }) => Ok(0),
                done => done,
            }
        });
    }
    let of_c = c.get("P").unwrap().clone();
    let read = |n: &Node| {
        let db = n.get("P").unwrap();
        again(|| db.read_one(&db.model(), db.model().cube(&k)?, &[0, 0]))
    };
    for written in [None, Some("O1"), Some(&k[..])] {
        lead(&refs, b, Some(0));
        write(b, "P", &k, 10.0);
        let mut t = of_c.begin();
        t.lock_cube(&k).unwrap();
        let CellValue::Number(was) = read(c) else { panic!() };
        t.write_one(&k, vec![0, 0], CellValue::Number(was + 1.0), false).unwrap();
        let let_go = b.get("P").unwrap().release_owners_of_node(0, cluster(c).me());
        assert_eq!(let_go, std::slice::from_ref(&k));
        if let Some(cube) = written {
            write(b, "P", cube, 20.0);
        }
        lead(&refs, a, Some(0));
        let model = a.get("P").unwrap();
        let settled = || cluster(a).settle_shard("P", 0, Duration::from_secs(1)).is_ok();
        wait_long("the hold taken up", settled, || said(&refs));
        assert!(model.owners_of_shard(0).owned.iter().any(|(cube, tx, _)| (cube, *tx) == (&k, t.id())), "not taken up");
        let done = t.commit();
        let expected = if written == Some(&k[..]) { 20.0 } else { 11.0 };
        assert_eq!(read(a), CellValue::Number(expected), "{written:?}: {done:?}");
        assert_eq!(done.is_ok(), expected == 11.0, "{written:?}: {done:?}");
        if let Err(e) = done {
            assert!(e.to_string().contains("may have been written by others"), "{e}");
        }
    }
    drop(of_c);
    all.into_iter().for_each(stopped);
}

/// A node that comes to lead a shard grants no cube before it has applied what
/// was committed there before it led: whoever owns a cube reads it as the
/// place of the log says that it is told, and what another wrote before that
/// is not seen as a change. (It granted it at once, and named the place it had
/// come to: a write acknowledged by the leader before it was not read, and
/// written over.)
#[test]
fn a_cube_is_granted_once_what_was_committed_before_is_applied() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let raft = cluster.raft("P", Some(0)).unwrap();
    let ask = |wait: Duration| cluster.lock_local(&db, "K", 7, wait, Duration::from_secs(15));
    let lsn = |m: Result<Msg>| match m {
        Ok(Msg::Locked { lsn }) => lsn,
        other => panic!("{:?}", other.map(|m| m.kind())),
    };
    let before = lsn(ask(Duration::from_secs(1)));
    db.release_cube(db.model().cube("K").unwrap(), 7);
    // A write that is committed, and applied once the catalog has moved on.
    let created = db.model().cube("K").unwrap().created_ms();
    let cells = vec![saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(20.0) }];
    let made_on =
        saltydb_core::ShardWrite { catalog_lsn: db.last_lsn() + 1, incarnations: vec![("K".into(), created)] };
    let ops = vec![Op::WriteCells { cube: "K".into(), cells }];
    let change = Change { timestamp_us: 1, ops, shard: Some(made_on), user: None };
    let (r, term) = (raft.clone(), raft.metrics().borrow_watched().current_term);
    cluster.handle.spawn(async move { drop(r.client_write(crate::raft::Cmd::Write(change)).await) });
    wait_for(|| raft.metrics().borrow_watched().last_log_index > Some(before));
    // It is elected anew, once it has heard of another leader.
    let vote = openraft::Vote::new_committed(term + 1, 99);
    let heard = AppendEntriesRequest { vote, prev_log_id: None, entries: Vec::new(), leader_commit: None };
    let r = raft.clone();
    let heard = cluster.run(async move { r.append_entries(heard).await }).unwrap().unwrap();
    assert!(!matches!(heard, Err(AppendError::HigherVote(_))), "{heard:?}");
    let r = raft.clone();
    cluster.run(async move { r.trigger().elect(false).await }).unwrap().unwrap();
    wait_for(|| raft.metrics().borrow_watched().current_term > term && cluster.is_leader(&raft));
    let refused = ask(Duration::from_secs(1));
    assert!(
        matches!(&refused, Err(Error::Cluster { sent: false, .. })),
        "granted at {:?}, a write before it not applied",
        refused.map(lsn_of)
    );
    db.execute(vec![Op::CreateDimension { name: "Late".into() }]).unwrap();
    let granted = lsn(ask(Duration::from_secs(10)));
    assert!(granted > before);
    assert_eq!(db.read_cell("K", &["x".into(), "x".into()]).unwrap(), CellValue::Number(20.0));
    drop(registry);
}

fn lsn_of(m: Msg) -> u64 {
    match m {
        Msg::Locked { lsn } => lsn,
        _ => 0,
    }
}

/// A transaction over two shards is committed, and the leader of one of them is
/// gone before that shard had the commit: its next leader has the cells
/// prepared still. A client writes the same cell through a node that runs, and
/// is answered. Its value is the newer one, and stays on every node, also on
/// the one that was gone once it is back. (It was taken at once, and the
/// transaction's cell went over it as the shard was told of the commit.)
#[test]
fn a_write_after_a_commit_its_shard_was_never_told_of_stays() {
    let list = ["a", "b", "c"];
    let (nodes, mut all) = cluster_of(&list, 3, &["P"]);
    let cubes: Vec<String> = (0..3).map(|k| format!("K{k}")).collect();
    let (k, other) = (&cubes[0], cubes.iter().find(|o| shard_of(&all[0], o) != shard_of(&all[0], &cubes[0])).unwrap());
    let (at, beside) = (Some(shard_of(&all[0], k)), Some(shard_of(&all[0], other)));
    let db = |n: &Node| n.get("P").unwrap().clone();
    // (The shard's next leader finishes what it finds prepared once that is five
    // seconds old. Where the machine takes longer than that to get here, there
    // is nothing left to write over, and it is done again.)
    let round = |all: &mut Vec<Node>, value: f64| -> bool {
        let refs: Vec<&Node> = all.iter().collect();
        let (a, b, c) = (refs[0], refs[1], refs[2]);
        lead(&refs, c, None);
        lead(&refs, c, beside);
        lead(&refs, a, at);
        write(a, "P", k, value);
        write(a, "P", other, value);
        wait_long(
            "the values before",
            || refs.iter().all(|n| holds(n, k, value) && holds(n, other, value)),
            || said(&refs),
        );
        // The shards prepare, and nothing is decided: the catalog's leader is
        // alone.
        let catalog_held = |held: bool| {
            [a, b].iter().for_each(|n| {
                cluster(n).hold_catalog(held);
                cluster(n).hold("P", None, held).unwrap();
            });
        };
        catalog_held(true);
        let run = std::thread::spawn({
            let (db, k, other) = (db(a), k.clone(), other.clone());
            move || {
                let to = |cube: &str, add: f64| Op::WriteCells {
                    cube: cube.into(),
                    cells: vec![saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(value + add) }],
                };
                db.execute(vec![to(&k, 1.0), to(&other, 2.0)])
            }
        });
        let prepared = || refs.iter().all(|n| db(n).prepared_transactions() == 2);
        wait_long("both shards to prepare", prepared, || said(&refs));
        // It is decided. The leader of the first shard has the commit in its log
        // at most: no other node takes it.
        [b, c].iter().for_each(|n| cluster(n).hold_messages(at, true));
        catalog_held(false);
        wait_long("the other shard's cell", || [b, c].iter().all(|n| holds(n, other, value + 2.0)), || said(&refs));
        drop(refs);
        let a = all.remove(0);
        a.shutdown();
        let _ = run.join().unwrap();
        stopped(a);
        let left: Vec<&Node> = all.iter().collect();
        left.iter().for_each(|n| cluster(n).hold_messages(at, false));
        wait_long(
            "the shard's next leader",
            || left.iter().any(|n| cluster(n).leading("P", at).is_ok()),
            || said(&left),
        );
        let still_prepared = || left.iter().all(|n| holds(n, k, value) && db(n).prepared_transactions() == 1);
        let forced = still_prepared();
        write(left[0], "P", k, value + 20.0);
        // The node comes back, and nothing is left prepared anywhere.
        all.insert(0, begin(&nodes, "a", &list, &["P"]));
        let refs: Vec<&Node> = all.iter().collect();
        wait_served(&refs, &["P"]);
        let ended = || refs.iter().all(|n| db(n).prepared_transactions() == 0 && holds(n, other, value + 2.0));
        wait_long("the transaction on every node", ended, || said(&refs));
        // (One more of the shard, seen everywhere: what came before it is too.)
        let marks: Vec<u64> = refs.iter().map(|n| db(n).applied_lsn(at)).collect();
        let last = *marks.iter().max().unwrap();
        wait_long(
            "the shard's log on every node",
            || refs.iter().all(|n| db(n).applied_lsn(at) >= last),
            || said(&refs),
        );
        for n in &refs {
            let name = &cluster(n).config().node_id;
            assert_eq!(
                cell(n, "P", k),
                Some(CellValue::Number(value + 20.0)),
                "on {name}, prepared as it was written: {forced}"
            );
        }
        forced
    };
    let forced = (1..=5).any(|n| round(&mut all, f64::from(n) * 100.0));
    assert!(forced, "the write never came before the commit");
    all.into_iter().for_each(stopped);
}

/// The leader of the catalog stops with a commit that no other node has: the
/// commit is gone with it, and what the next leader records first is the abort.
/// The client is told that nothing is committed, which is so on every node, the
/// one that had the commit in its log too once it is back, and the cubes take
/// writes.
#[test]
fn a_commit_that_goes_with_the_catalogs_leader_is_told_as_not_made() {
    let list = ["a", "b", "c"];
    let (nodes, mut all) = cluster_of(&list, 3, &["P"]);
    let cubes: Vec<String> = (0..3).map(|k| format!("K{k}")).collect();
    let (k, other) = (&cubes[0], cubes.iter().find(|o| shard_of(&all[0], o) != shard_of(&all[0], &cubes[0])).unwrap());
    let db = |n: &Node| n.get("P").unwrap().clone();
    {
        let refs: Vec<&Node> = all.iter().collect();
        lead(&refs, refs[2], None);
        [k, other].iter().for_each(|cube| {
            lead(&refs, refs[0], Some(shard_of(refs[0], cube)));
            write(refs[0], "P", cube, 1.0);
        });
        let there = || refs.iter().all(|n| holds(n, k, 1.0) && holds(n, other, 1.0));
        wait_long("the values before", there, || said(&refs));
    }
    let c = all.pop().unwrap();
    let left: Vec<&Node> = all.iter().collect();
    let catalog_held = |held: bool| {
        left.iter().for_each(|n| {
            cluster(n).hold_catalog(held);
            cluster(n).hold("P", None, held).unwrap();
        });
    };
    let logged = || cluster(&c).catalog_logged("P").unwrap().map(|at| at.index);
    catalog_held(true);
    let before = logged();
    let run = std::thread::spawn({
        let (db, k, other) = (db(left[0]), k.clone(), other.clone());
        move || {
            let to = |cube: &str| Op::WriteCells {
                cube: cube.into(),
                cells: vec![saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(2.0) }],
            };
            db.execute(vec![to(&k), to(&other)])
        }
    });
    wait_long("the commit in its leader's log", || logged() > before, || said(&left));
    stopped(c);
    catalog_held(false);
    let told = run.join().unwrap();
    assert!(matches!(told, Err(Error::Cluster { sent: false, .. })), "{told:?}");
    write(left[1], "P", k, 3.0);
    all.push(begin(&nodes, "c", &list, &["P"]));
    let refs: Vec<&Node> = all.iter().collect();
    wait_served(&refs, &["P"]);
    let ended = || refs.iter().all(|n| db(n).prepared_transactions() == 0 && holds(n, k, 3.0) && holds(n, other, 1.0));
    wait_long("nothing of the transaction on any node", ended, || said(&refs));
    all.into_iter().for_each(stopped);
}

/// A node that no majority of the catalog's nodes answers does not know what is
/// decided, and says so: a write of a cube with cells prepared is not taken for
/// newer than them then.
#[test]
fn a_node_alone_does_not_know_what_the_catalog_decided() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 3, &["P"]);
    let knows = |n: &Node| cluster(n).confirm_catalog("P");
    all.iter().for_each(|n| again(|| knows(n)));
    let left = all.remove(0);
    lead(&[&left, &all[0], &all[1]], &left, None);
    all.into_iter().for_each(stopped);
    let told = || match knows(&left) {
        Ok(()) => None,
        Err(Error::Cluster { sent: false, message }) => Some(message),
        Err(e) => panic!("{e}"),
    };
    wait_long("the node to know that it is alone", || told().is_some(), || said(&[&left]));
    assert!(told().unwrap().contains("no leader tells how far"), "{:?}", told());
    stopped(left);
}

/// A network that comes apart as a transaction over two shards is under way: the
/// leader of one shard keeps the majority of it on the side that is not the
/// catalog's majority. The other side decides the transaction and answers its
/// client. A write of the same cell on the first side is not taken for the newer
/// one there, whichever node that side has beside the shard's leader: one that
/// knows as little, or the catalog's leader of before, which goes on naming
/// itself. (Any node that answered counted as knowing how far the catalog is: the
/// write was acknowledged, and the transaction's older cell went over it as the
/// sides came together.)
#[test]
fn a_side_without_the_catalogs_majority_takes_no_write_over_undecided_cells() {
    let (_nodes, all) = cluster_of(&["a", "b", "c", "d", "e"], 3, &["P"]);
    let refs: Vec<&Node> = all.iter().collect();
    let db = |n: &Node| n.get("P").unwrap().clone();
    let members = |shard: u32| -> Vec<&Node> {
        let of = cluster(refs[0]).members(Some(shard));
        refs.iter().filter(|n| of.contains(&cluster(n).me())).copied().collect()
    };
    let is = |a: &Node, b: &Node| Arc::ptr_eq(a, b);
    // Two cubes, and two nodes with copies of the first one's shard that are not
    // both among those of the other's.
    let cubes: Vec<String> = (0..3).map(|k| format!("K{k}")).collect();
    let pairs = cubes.iter().flat_map(|k| cubes.iter().map(move |other| (k, other)));
    let (k, other, side) = pairs
        .filter(|(k, other)| shard_of(refs[0], k) != shard_of(refs[0], other))
        .find_map(|(k, other)| {
            let (of_k, beside) = (members(shard_of(refs[0], k)), members(shard_of(refs[0], other)));
            let away = of_k.iter().position(|n| !beside.iter().any(|b| is(n, b)))?;
            Some((k, other, [of_k[(away + 1) % of_k.len()], of_k[away]]))
        })
        .expect("two shards that are not on the same nodes");
    let (at, beside) = (shard_of(refs[0], k), shard_of(refs[0], other));
    let (a, e) = (side[0], side[1]);
    let rest: Vec<&Node> = refs.iter().filter(|n| !is(n, a) && !is(n, e)).copied().collect();
    let through = *rest.iter().find(|n| members(beside).iter().any(|m| is(m, n))).unwrap();
    let numbers = |of: &[&Node]| of.iter().map(|n| cluster(n).me()).collect::<Vec<_>>();
    let to = |cube: &str, value: f64| Op::WriteCells {
        cube: cube.into(),
        cells: vec![saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(value) }],
    };
    // (Whether the transaction was committed: on a busy machine an election may
    // take longer than it waits.)
    let round = |catalog: &Node, value: f64| -> bool {
        lead(&refs, catalog, None);
        lead(&refs, a, Some(at));
        lead(&refs, through, Some(beside));
        write(a, "P", k, value);
        write(a, "P", other, value);
        let written =
            || members(at).iter().all(|n| holds(n, k, value)) && members(beside).iter().all(|n| holds(n, other, value));
        wait_long("the values before", written, || said(&refs));
        // The first shard prepares; the other one does once the sides are apart.
        let hold = |held: bool| {
            for n in members(beside).into_iter().filter(|n| !is(n, through)) {
                cluster(n).hold_messages(Some(beside), held);
                cluster(n).hold("P", Some(beside), held).unwrap();
            }
        };
        hold(true);
        let run = std::thread::spawn({
            let (db, ops) = (db(through), vec![to(k, value + 1.0), to(other, value + 2.0)]);
            move || db.execute(ops)
        });
        wait_long(
            "the shard to prepare",
            || members(at).iter().all(|n| db(n).prepared_transactions() == 1),
            || said(&refs),
        );
        side.iter().for_each(|n| cluster(n).cut_from(&numbers(&rest)));
        rest.iter().for_each(|n| cluster(n).cut_from(&numbers(&side)));
        let leads = |n: &Node, group: Group| {
            cluster(n).raft("P", group).is_some_and(|raft| cluster(n).leads_now(&raft, "P", group))
        };
        wait_long("a leader of the catalog", || rest.iter().any(|n| leads(n, None)), || said(&refs));
        hold(false);
        let committed = run.join().unwrap().is_ok();
        assert!(leads(a, Some(at)), "the shard's leader kept its majority\n{}", said(&refs));
        let forced = committed && [a, e].iter().all(|n| holds(n, k, value) && db(n).prepared_transactions() >= 1);
        // The client's write, on the side that does not know of the commit.
        std::thread::scope(|s| {
            let client = s.spawn(|| write(a, "P", k, value + 20.0));
            let told = || client.is_finished() || cluster(a).confirm_catalog("P").is_err();
            wait_long("the write, or that it cannot be made", told, || said(&refs));
            std::thread::sleep(Duration::from_millis(300));
            let taken = client.is_finished();
            refs.iter().for_each(|n| cluster(n).cut_from(&[]));
            client.join().unwrap();
            let ended = || refs.iter().all(|n| db(n).prepared_transactions() == 0);
            wait_long("the transaction to end on every node", ended, || said(&refs));
            let last = members(at).iter().map(|n| db(n).applied_lsn(Some(at))).max().unwrap();
            let there = || members(at).iter().all(|n| db(n).applied_lsn(Some(at)) >= last);
            wait_long("the shard's log on every node", there, || said(&refs));
            for n in members(at) {
                let name = &cluster(n).config().node_id;
                assert_eq!(
                    cell(n, "P", k),
                    Some(CellValue::Number(value + 20.0)),
                    "on {name}, taken while the sides were apart: {taken}, committed before: {forced}"
                );
            }
            assert!(!(taken && forced), "taken by a side that does not know what is decided");
        });
        forced
    };
    for (i, catalog) in [rest[0], e].into_iter().enumerate() {
        let forced = (1..=5).any(|n| round(catalog, (i * 1000 + n * 100) as f64));
        assert!(forced, "the transaction was never committed while the sides were apart");
    }
    all.into_iter().for_each(stopped);
}

fn holds(node: &Node, cube: &str, value: f64) -> bool {
    cell(node, "P", cube) == Some(CellValue::Number(value))
}

/// A write that waits at a shard's leader for the cube's owner is made in the
/// lead it was checked in, or not at all. Here that node loses the lead while
/// the write waits, the cube is moved to another shard, which this node's
/// catalog does not have yet, and it wins the lead again: nothing is settled in
/// this term. The write is sent on, and lands where the cube is. (It went into
/// the log of the shard by what had been settled in the term before. That the
/// cube was closed there by the move is all that kept it from being taken: it
/// was answered with an error, and after 15 s as one that may have been made
/// where the catalog did not come.)
#[test]
fn a_write_checked_in_one_lead_is_not_made_in_the_next() {
    let (_nodes, all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let refs: Vec<&Node> = all.iter().collect();
    let (a, b, c) = (refs[0], refs[1], refs[2]);
    // (Shard 0 is on nodes a and b.)
    let k = (0..3).map(|k| format!("K{k}")).find(|k| shard_of(a, k) == 0).unwrap();
    write(a, "P", &k, 10.0);
    lead(&refs, c, None);
    lead(&refs, a, Some(0));
    let (ca, on_a) = (cluster(a).clone(), a.get("P").unwrap().clone());
    let term = || ca.raft("P", Some(0)).unwrap().metrics().borrow_watched().current_term;
    wait_long("settled", || ca.settle_shard("P", 0, Duration::from_secs(1)).is_ok(), || said(&refs));
    let first = term();
    // A transaction of node c owns the cube there.
    let owner = (cluster(c).me() << 48) + 77;
    on_a.own_cube(on_a.model().cube(&k).unwrap(), owner, Duration::ZERO, None).unwrap();
    let late = std::thread::scope(|s| {
        let cells = vec![saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(20.0) }];
        let ops = vec![Op::WriteCells { cube: k.clone(), cells }];
        let late = s.spawn(|| ca.write_local(&on_a, Some(0), ops, &saltydb_core::Holder::default()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!late.is_finished(), "it does not wait for the owner");
        ca.hold_catalog(true);
        lead(&refs, b, Some(0));
        b.get("P").unwrap().release_owners_of_node(0, cluster(c).me());
        again(|| b.get("P").unwrap().move_cube(&k, 1));
        lead(&refs, a, Some(0));
        assert!(!late.is_finished() && term() > first && shard_of(a, &k) == 0, "not the order this is about");
        on_a.release_cube(on_a.model().cube(&k).unwrap(), owner);
        std::thread::sleep(Duration::from_millis(500));
        ca.hold_catalog(false);
        late.join().unwrap()
    });
    match late {
        Ok(Msg::NotLeader { .. }) | Err(Error::Cluster { sent: false, .. }) => {}
        other => panic!("taken into the log: {:?}", other.map(|m| m.kind())),
    }
    // It is sent again, as whoever routes it does, and lands where the cube is.
    wait_long("the move known", || shard_of(a, &k) == 1, || said(&refs));
    let read = |n: &Node| {
        let db = n.get("P").unwrap();
        again(|| db.read_one(&db.model(), db.model().cube(&k)?, &[0, 0]))
    };
    assert_eq!(read(b), CellValue::Number(10.0));
    write(a, "P", &k, 20.0);
    // (At once through the node it was written at; another's copy answers with
    // what it has heard of.)
    assert_eq!(read(a), CellValue::Number(20.0));
    wait_long("it at every node", || refs.iter().all(|n| read(n) == CellValue::Number(20.0)), || said(&refs));
    drop((on_a, ca));
    all.into_iter().for_each(stopped);
}

/// The writes that wait for a shard's group are put into one entry only where
/// they were checked in the same lead: one of another lead is made in none,
/// whichever comes first.
#[test]
fn writes_checked_in_two_leads_make_no_entry_together() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let raft = cluster.raft("P", Some(0)).unwrap();
    let lead = cluster.settle_shard("P", 0, Duration::from_secs(5)).unwrap().expect("it leads");
    let gone = crate::raft::leader(lead.term - 1, lead.node_id);
    let created = db.model().cube("K").unwrap().created_ms();
    let change = |value: f64| {
        let cells = vec![saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(value) }];
        let made_on =
            saltydb_core::ShardWrite { catalog_lsn: db.last_lsn(), incarnations: vec![("K".into(), created)] };
        let ops = vec![Op::WriteCells { cube: "K".into(), cells }];
        Change { timestamp_us: 1, ops, shard: Some(made_on), user: None }
    };
    let mut last = 0.0;
    for leads in [[lead, gone, lead], [gone, lead, gone], [gone, gone, lead]] {
        // (All there before the proposer looks.)
        let (to, waiting) = tokio::sync::mpsc::unbounded_channel();
        let mut answers = Vec::new();
        for of in leads {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            last += 1.0;
            assert!(to.send(((raft.clone(), Some(of)), change(last), tx)).is_ok());
            answers.push((of, last, rx));
        }
        drop(to);
        cluster.run(proposer(waiting)).unwrap();
        let mut made = None;
        for (of, value, rx) in answers {
            match rx.recv().unwrap() {
                Proposed::Reply(r) if of == lead => made = r.error.is_none().then_some(value),
                Proposed::NotLeader(_) if of == gone => {}
                _ => panic!("{of:?} of {leads:?}"),
            }
        }
        assert_eq!(db.read_cell("K", &["x".into(), "x".into()]).unwrap(), CellValue::Number(made.unwrap()));
    }
    drop(registry);
}
