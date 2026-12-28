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
