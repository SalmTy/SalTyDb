//! The old copy of a node that was declared lost turns up again.

use super::founding_tests::*;
use super::lost_tests::*;
use super::number_tests::{started, stopped};
use super::*;

const LONGER: &str = "b is lost for good and the last changes may be missing";

/// Node b's folder as it was when it was stopped, put aside.
fn put_aside(nodes: &Nodes) -> std::path::PathBuf {
    let kept = nodes.dir.path().join("b-of-before");
    std::fs::rename(nodes.dir.path().join("b"), &kept).unwrap();
    kept
}

/// Nothing of a node takes part in anything: it was told that it is out, runs
/// no group, serves nothing and changes no node.
#[track_caller]
fn out(node: &Node, told_by: &str) {
    wait_long("the node out", || cluster(node).is_out() && cluster(node).groups.read().is_empty(), || said(&[node]));
    let why = closed(node, "P").expect("served by a node that is out");
    assert!(why.contains("was declared lost for good by admin at 20"), "{why}");
    assert!(why.contains(&format!("as node {told_by} says")) && why.contains("it gets a new number"), "{why}");
    let e = cluster(node).remove_node("a").unwrap_err().to_string();
    assert!(e.contains("was declared lost for good"), "{e}");
    let e = node.served("P").map(drop).unwrap_err().to_string();
    assert!(!e.contains("admin"), "said to anyone who asks: {e}");
}

/// The old copy of a lost node: alone, it leads nothing, gives no cell and
/// takes no write, as any node that is cut off. As soon as it meets one that
/// knows, it is out: its groups stop and it serves nothing, which it keeps
/// through a restart by itself. Beside a new node of its name it is told apart
/// by its number. It is not added as it is. No vote was given to it, and no
/// cell is another for it.
#[test]
fn an_old_copy_that_turns_up_takes_part_in_nothing() {
    let (nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    // (Node c is no node of it: its port is where the old copy runs later.)
    let c = all.pop().unwrap();
    again(|| cluster(&all[0]).remove_node("c"));
    stopped(c);
    let list = ["a", "b"];
    lose(all.pop().unwrap());
    let a = all.pop().unwrap();
    declare(&a, 2, SENTENCE).unwrap();
    (0..3).for_each(|k| write(&a, "P", &format!("K{k}"), 9.0));
    stopped(a);

    // Alone.
    let b = begin(&nodes, "b", &list, &["P"]);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!cluster(&b).is_out() && b.served("P").is_ok(), "it knows nothing of it");
    for group in [None, Some(0), Some(1), Some(2)] {
        let leads = cluster(&b).raft("P", group).is_some_and(|r| cluster(&b).is_leader(&r));
        assert!(!leads, "{group:?} is led by the old copy alone");
    }
    let db = b.get("P").unwrap();
    let e = db.write_cell("K0", &["x".into(), "x".into()], 1.0).unwrap_err().to_string();
    assert!(e.contains("DeclareNodeLost"), "{e}");
    assert!(!db.serves_reads(db.model().cube("K0").unwrap()), "read from the old copy");

    // Node a starts and meets it.
    let a = begin(&nodes, "a", &list, &["P"]);
    out(&b, "a");
    wait_served(&[&a], &["P"]);
    let terms = groups_at(&a);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(groups_at(&a), terms, "an election was called for it");
    wait_cells(&[&a], "P", 9.0);
    let at = format!("127.0.0.1:{}", nodes.ports["b"]);
    let e = cluster(&a).add_node("b", &at).unwrap_err();
    assert!(matches!(e, Error::Invalid(_)) && e.to_string().contains("empty all its data folders"), "{e:?}");
    stopped(b);
    stopped(a);
    let b = begin(&nodes, "b", &list, &["P"]);
    out(&b, "a");
    stopped(b);

    // A new node b at the address, and the old folder at another.
    let kept = put_aside(&nodes);
    let (a, b) = (begin(&nodes, "a", &list, &["P"]), begin(&nodes, "b", &list, &["P"]));
    wait_served(&[&a], &["P"]);
    add(&nodes, &a, "b");
    wait_cells(&[&a, &b], "P", 9.0);
    // (One that never learned that it is out: as the folder was at first.)
    let place = kept.join("P").join("raft").join("node");
    let mut was: number::Place = crate::raft::read_kept(&place).unwrap().unwrap();
    assert!(was.out.take().is_some());
    crate::raft::write_kept(place.parent().unwrap(), "node", &was).unwrap();
    let mut cfg = nodes.listing("b", &["a", "b"], "a", &["P"]);
    cfg.databases[0].storage.data_directory = kept.join("P");
    let me = cfg.cluster.as_mut().unwrap();
    me.nodes[1].address = format!("127.0.0.1:{}", nodes.ports["c"]);
    let old = started(&cfg);
    // (It asks at the address the cluster had for it, where the new one is.)
    out(&old, "b");
    assert_eq!((cluster(&old).me(), cluster(&b).is_out()), (2, false));
    (0..3).for_each(|k| write(&b, "P", &format!("K{k}"), 10.0));
    wait_cells(&[&a, &b], "P", 10.0);
    [old, a, b].into_iter().for_each(stopped);
}

/// A node declared lost that was only cut off, and is connected when the
/// others know: the connections it has are closed, it learns that it is out as
/// it connects again, and nothing it asks for is done.
#[test]
fn a_lost_node_on_an_open_connection_is_told_so() {
    let (_nodes, all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let [a, b, c] = &all[..] else { unreachable!() };
    let mut m = members::without_node(&cluster(a).membership(), 2);
    m.lost.push(LostNode {
        id: 2,
        name: "b".into(),
        address: "127.0.0.1:1".into(),
        declared_ms: saltydb_core::time::now_ms(),
        by: "admin".into(),
        mark: 5,
    });
    assert!(again(|| cluster(a).propose_nodes(a.get("P").unwrap(), &m)));
    wait_long("node b out", || cluster(b).is_out(), || said(&[a, b, c]));
    for n in [a, c] {
        wait_long("the bar in force", || cluster(n).is_lost(2), || said(&[a, b, c]));
        let caller = Caller { node: "b".into(), to: cluster(n).held(), number: 2 };
        assert!(cluster(n).peer(2).is_none(), "a lost number is dialled");
        assert!(cluster(n).call(2, &Msg::Clock, true, Wait::For(CATALOG_ASK)).is_err());
        assert_eq!(caller.number, 2);
        assert!(cluster(n).leaving().is_empty(), "waited for: {:?}", cluster(n).leaving());
    }
    all.into_iter().for_each(stopped);
}

/// Each of two nodes is told to go on without the other: node b's old folder
/// is started while node a is down, and somebody declares node a lost on it.
/// Nobody goes out as the two meet and nothing passes between them, the one
/// that was right goes on as before, and both say so: in the event log, and in
/// the status with whom the other side went on without.
#[test]
fn two_sides_that_went_on_without_each_other_never_mix() {
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &["P"]);
    let list = ["a", "b"];
    lose(all.pop().unwrap());
    let a = all.pop().unwrap();
    declare(&a, 2, SENTENCE).unwrap();
    (0..3).for_each(|k| write(&a, "P", &format!("K{k}"), 20.0));
    stopped(a);
    let b = begin(&nodes, "b", &list, &["P"]);
    let told = preview(&b, "a").unwrap();
    // (Started again under `SyncMode: Never`: it may lack something.)
    let sentence = told["Send"]["Confirm"].as_str().unwrap().to_string();
    assert_eq!(sentence, LONGER.replace("b is", "a is"));
    let confirmed = ask("a", Some(1), Some(&sentence));
    cluster(&b).declare_lost(&confirmed).unwrap();
    (0..3).for_each(|k| write(&b, "P", &format!("K{k}"), 30.0));

    let a = begin(&nodes, "a", &list, &["P"]);
    wait_served(&[&a], &["P"]);
    // (Neither counts the other: they meet as each looks for the lost.)
    for from in [&a, &b] {
        [&a, &b].iter().for_each(|n| cluster(n).apart.lock().clear());
        // (Looked for again and again, as on a busy machine no connection may
        // come about in time.)
        let met = || {
            cluster(from).meet_the_lost();
            [&a, &b].iter().all(|n| cluster(n).apart.lock().len() == 1)
        };
        wait_long("the two to meet", met, || said(&[&a, &b]));
    }
    for (node, other, value) in [(&a, "b", 20.0), (&b, "a", 30.0)] {
        assert!(!cluster(node).is_out(), "a side of the two went out");
        let status = cluster(node).status("P");
        let apart = status["Apart"].as_array().unwrap();
        assert_eq!(apart.len(), 1, "{status}");
        assert_eq!(apart[0]["Id"], other, "{status}");
        assert_eq!(apart[0]["WentOnWithout"][0]["Id"], cluster(node).config().node_id.as_str(), "{status}");
        assert_eq!(status["Lost"][0]["Id"], other, "{status}");
        wait_cells(&[node], "P", value);
        write(node, "P", "K0", value + 1.0);
        assert_eq!(cell(node, "P", "K0"), Some(CellValue::Number(value + 1.0)));
        let at = format!("127.0.0.1:{}", nodes.ports[other]);
        let e = cluster(node).add_node(other, &at).unwrap_err().to_string();
        assert!(e.contains("nothing passes between the two"), "{e}");
    }
    // One is kept, the other emptied and added again.
    stopped(b);
    std::fs::remove_dir_all(nodes.dir.path().join("b")).unwrap();
    let b = begin(&nodes, "b", &list, &["P"]);
    add(&nodes, &a, "b");
    write(&a, "P", "K0", 20.0);
    wait_cells(&[&a, &b], "P", 20.0);
    [a, b].into_iter().for_each(stopped);
}
