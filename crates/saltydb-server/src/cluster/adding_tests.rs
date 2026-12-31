//! Nodes added and removed while the cluster runs: which number each gets, and what comes of a change that another one, or a stop, came between.

use super::founding_tests::*;
use super::members::{raised, with_node, without_node, Says};
use super::number_tests::{started, stopped};
use super::*;

type Node = Arc<Registry>;

/// The nodes `names`, each three copies of each shard, those of `list`
/// founded and led, with cubes K0 to K2 (7 in each).
fn founded(names: &[&'static str], list: &[&str]) -> (Nodes, Vec<Node>) {
    let nodes = Nodes::new(names, 3);
    let running: Vec<Node> = list.iter().map(|me| nodes.start(me, list)).collect();
    wait_led(&running.iter().collect::<Vec<_>>());
    model(&running[0], "P", 3);
    (nodes, running)
}

fn address(nodes: &Nodes, me: &str) -> String {
    format!("127.0.0.1:{}", nodes.ports[me])
}

/// Adds node `me`, asked again while the cluster is busy.
fn add(nodes: &Nodes, through: &Node, me: &str) {
    again(|| cluster(through).add_node(me, &address(nodes, me)));
}

fn remove(through: &Node, me: &str) {
    again(|| match cluster(through).remove_node(me) {
        // (Made before, though it was not answered so.)
        Err(Error::NotFound { .. }) => Ok(()),
        other => other,
    });
}

/// Stops a node and starts it with its folder emptied.
fn emptied(nodes: &Nodes, node: Node, me: &str, list: &[&str]) -> Node {
    stopped(node);
    std::fs::remove_dir_all(nodes.folder(me, "P")).unwrap();
    nodes.start(me, list)
}

fn number(node: &Node) -> NodeId {
    cluster(node).held().number
}

/// The counter of the membership a node's catalog has.
fn next(node: &Node) -> u64 {
    cluster(node).membership().next
}

/// Waits until each node's own copy of the cube has the value.
fn wait_cell(nodes: &[&Node], cube: &str, value: f64) {
    let has = || nodes.iter().all(|n| own_cell(n, "P", cube) == Some(CellValue::Number(value)));
    wait_long(&format!("{value} in {cube} on every node"), has, || said(nodes));
}

/// Makes `leader` lead the catalog, the others standing still meanwhile. (Not
/// while one of them has more of the log: that one votes for nobody with less,
/// and sends nothing while it stands still. A leader elected the moment before
/// has an entry of its own that the others lack, and with a node of the four
/// stopped its vote is needed: nobody was elected for as long as it was held.)
fn lead_catalog(leader: &Node, others: &[&Node]) {
    let hold = |held| others.iter().for_each(|n| cluster(n).hold("P", None, held).unwrap());
    let all: Vec<&Node> = others.iter().copied().chain([leader]).collect();
    let logged = |n: &Node| cluster(n).catalog_logged("P").unwrap();
    let behind = || others.iter().any(|n| logged(n) > logged(leader));
    let leads = || {
        hold(!behind());
        cluster(leader).raft("P", None).is_some_and(|r| cluster(leader).leads_now(&r, "P", None))
    };
    wait_long("the chosen node to lead the catalog", leads, || said(&all));
    hold(false);
}

/// A node whose list no longer has one that was removed gets a number no
/// node had. (It was its place in that list: the third, which was another
/// node's, and two nodes voted as one.)
#[test]
fn a_node_with_a_shorter_list_gets_a_number_of_its_own() {
    let (nodes, mut running) = founded(&["a", "b", "c", "d"], &["a", "b", "c"]);
    remove(&running[0], "b");
    stopped(running.remove(1));
    let d = nodes.start("d", &["a", "c", "d"]);
    add(&nodes, &running[1], "d");
    assert_eq!(number(&d), 5, "4 was the counter's as node b was removed");
    let all = [&running[0], &running[1], &d];
    let named = [(1, "a".to_string()), (3, "c".to_string()), (5, "d".to_string())];
    wait_long("the members on every node", || all.iter().all(|n| numbering(n) == named), || said(&all));
    wait_cell(&all, "K0", 7.0);
    running.into_iter().chain([d]).for_each(stopped);
}

/// A node that was removed and runs on is answered by no other, though each
/// one's list names it: neither a cell nor a change. (It was, for as long as
/// a list did.) It serves nobody itself from the moment it knows, also after
/// a start, nor one that was cut off meanwhile and hears of it later. Emptied
/// and added again, it is a node as any other.
#[test]
fn a_removed_node_is_a_stranger_whatever_the_lists_say() {
    let list = ["a", "b", "c", "d"];
    let (nodes, mut running) = founded(&list, &list);
    let d = running.pop().unwrap();
    let others = [&running[0], &running[1], &running[2]];
    remove(&running[0], "d");
    wait_long("node d to close", || closed(&d, "P").is_some(), || said(&[&d]));
    let why = closed(&d, "P").unwrap();
    assert!(why.contains("was removed from the cluster") && d.served("P").is_err(), "{why}");
    let stranger = || others.iter().all(|n| !cluster(n).counted("d"));
    wait_long("node d a stranger to every node", stranger, || said(&others));
    // Asked by what it knows of them, over a connection of now.
    let refused = |d: &Node| {
        let db = d.get("P").unwrap();
        for n in ["a", "b", "c"] {
            let to = cluster(&running[0]).membership().id_of(n).unwrap();
            for msg in [
                Msg::Nodes,
                Msg::CubeCells { db: "P".into(), cube: "K0".into(), scan: 0, start: 0, limit: 10 },
                Msg::Execute {
                    db: "P".into(),
                    group: None,
                    ops: vec![Op::CreateDimension { name: "After".into() }],
                    holder: Default::default(),
                    catalog: 0,
                    user: None,
                },
            ] {
                let e = cluster(d).call(to, &msg, true, Wait::For(CATALOG_ASK)).err().map(|e| e.to_string());
                assert!(e.as_ref().is_some_and(|e| e.contains("node d has left the cluster")), "{n}: {e:?}");
            }
        }
        assert!(db.execute(vec![Op::CreateDimension { name: "After".into() }]).is_err());
    };
    refused(&d);
    assert!(others.iter().all(|n| n.get("P").unwrap().model().dimension("After").is_err()));
    stopped(d);
    let d = nodes.start("d", &list);
    assert!(closed(&d, "P").is_some_and(|why| why.contains("was removed")), "open after a start");
    let d = emptied(&nodes, d, "d", &list);
    add(&nodes, &running[1], "d");
    wait_cell(&[&d], "K0", 7.0);
    assert_eq!(closed(&d, "P"), None);
    write(&d, "P", "K1", 8.0);
    wait_cell(&[&d, &running[0]], "K1", 8.0);
    // Down while it is removed: what it hears then is that no group has it.
    stopped(d);
    remove(&running[0], "d");
    let d = nodes.start("d", &list);
    wait_long("node d to learn of it", || cluster(&d).is_removed(), || said(&[&d, &running[0]]));
    assert!(closed(&d, "P").is_some_and(|why| why.contains("was removed")));
    running.into_iter().chain([d]).for_each(stopped);
}

/// A member that was away while a node was added, and another removed,
/// emptied and given its new number, counts that one under its number of
/// before. The node, whose log is empty, gives it no vote for it: the member
/// leads nothing, and nothing the others had committed is lost. (With that
/// vote it had a majority of the three nodes it knew, and led without what
/// the others had committed since.)
#[test]
fn an_emptied_node_gives_no_vote_for_the_number_it_had() {
    let nodes = Nodes::new(&["a", "b", "c", "d"], 4);
    let (three, four) = (["a", "b", "c"], ["a", "b", "c", "d"]);
    let (a, b, c) = (nodes.start("a", &three), nodes.start("b", &three), nodes.start("c", &four));
    wait_led(&[&a, &b, &c]);
    model(&a, "P", 3);
    wait_cell(&[&a, &b, &c], "K2", 7.0);
    stopped(b);
    let d = nodes.start("d", &four);
    // (By node c, whose list has four: a copy of each shard on every node.)
    add(&nodes, &c, "d");
    remove(&a, "c");
    let c = emptied(&nodes, c, "c", &four);
    for k in ["K0", "K1", "K2"] {
        write(&a, "P", k, 9.0);
    }
    wait_cell(&[&a, &d], "K2", 9.0);
    // Its number is told and not recorded.
    let adding = cluster(&d).clone();
    adding.hold_adding(Some(AddStep::Record));
    let at = address(&nodes, "c");
    let asked = std::thread::spawn(move || drop(adding.add_node("c", &at)));
    wait_long("the number told", || number(&c) != 0, || said(&[&a, &c, &d]));
    assert_eq!(number(&c), 7);
    a.shutdown();
    d.shutdown();
    asked.join().unwrap();
    [a, d].into_iter().for_each(stopped);
    let b = nodes.start("b", &three);
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(4) {
        for group in [None, Some(0), Some(1), Some(2)] {
            let raft = cluster(&b).raft("P", group);
            assert!(raft.is_some_and(|r| !cluster(&b).is_leader(&r)), "{}", said(&[&b, &c]));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(cluster(&c).raft("P", None).is_none(), "a group under a number that was not recorded");
    let (a, d) = (nodes.start("a", &three), nodes.start("d", &four));
    add(&nodes, &d, "c");
    let all = [&a, &b, &c, &d];
    wait_led(&all);
    wait_cell(&all, "K0", 9.0);
    write(&b, "P", "K1", 10.0);
    wait_cell(&all, "K1", 10.0);
    [a, b, c, d].into_iter().for_each(stopped);
}

/// A member that was away while a node was removed and added again under
/// another number takes the catalog of that node, which leads it by now and
/// is a stranger to it under that number, and learns of it so.
#[test]
fn a_node_added_again_brings_one_that_was_away_up_to_date() {
    let nodes = Nodes::new(&["a", "b", "c", "d"], 4);
    let (three, four) = (["a", "b", "c"], ["a", "b", "c", "d"]);
    let (a, b, c) = (nodes.start("a", &three), nodes.start("b", &three), nodes.start("c", &four));
    wait_led(&[&a, &b, &c]);
    model(&a, "P", 3);
    stopped(b);
    let d = nodes.start("d", &four);
    add(&nodes, &c, "d");
    remove(&a, "c");
    let c = emptied(&nodes, c, "c", &four);
    add(&nodes, &d, "c");
    wait_led(&[&a, &c, &d]);
    lead_catalog(&c, &[&a, &d]);
    let hold = |held| [&a, &d].iter().for_each(|n| cluster(n).hold("P", None, held).unwrap());
    // (No other node leads the catalog before b has it.)
    hold(true);
    let b = nodes.start("b", &three);
    let all = [&a, &b, &c, &d];
    wait_long("the members on node b", || numbering(&b) == numbering(&c), || said(&all));
    assert!(numbering(&b).contains(&(number(&c), "c".to_string())));
    hold(false);
    write(&a, "P", "K0", 9.0);
    wait_cell(&all, "K0", 9.0);
    [a, b, c, d].into_iter().for_each(stopped);
}

/// A number is told only once the catalog has it reserved. A node cut off
/// from the majority can reserve none and tells none. One held up between
/// the two, while the node it was to add is added, removed and emptied
/// through another one, tells it a number that nobody ever counted, starts no
/// group with it, and gives it another: the catalog refuses the first.
#[test]
fn a_number_is_told_once_it_is_reserved() {
    let (nodes, mut running) = founded(&["a", "b", "c", "d"], &["a", "b", "c"]);
    let list = ["a", "b", "c", "d"];
    let d = nodes.start("d", &list);
    let through = cluster(&running[2]).clone();
    through.hold_adding(Some(AddStep::Push));
    let (late, at) = (through.clone(), address(&nodes, "d"));
    let asked = std::thread::spawn(move || late.add_node("d", &at));
    wait_long("the number reserved", || next(&running[2]) == 5, || said(&running.iter().collect::<Vec<_>>()));
    assert_eq!(number(&d), 0);
    add(&nodes, &running[0], "d");
    assert_eq!(number(&d), 5);
    remove(&running[0], "d");
    let d = emptied(&nodes, d, "d", &list);
    through.hold_adding(Some(AddStep::Record));
    wait_long("the late number", || number(&d) == 4, || said(&[&d]));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(cluster(&d).raft("P", None).is_none() && !groups_in(&nodes.folder("d", "P")));
    through.hold_adding(None);
    let added = asked.join().unwrap();
    // (On a busy machine a group may answer that it was not made in time.)
    if let Err(e) = added {
        assert!(is_transport(&e), "{e}");
        add(&nodes, &running[2], "d");
    }
    assert!(number(&d) > 5, "number {} for a second folder", number(&d));
    wait_cell(&[&d, &running[0]], "K0", 7.0);

    remove(&running[0], "d");
    let d = emptied(&nodes, d, "d", &list);
    running.drain(..2).for_each(stopped);
    let e = through.add_node("d", &address(&nodes, "d")).expect_err("a number of no majority");
    assert!(is_transport(&e), "{e}");
    assert_eq!((number(&d), nodes.folder("d", "P").join("raft").join("node").exists()), (0, false), "{e}");
    drop(through);
    running.into_iter().chain([d]).for_each(stopped);
}

/// Two nodes added at once through two nodes get two numbers, and both are
/// members in the end. A node that was told a number and is not recorded
/// changes nothing: neither with the membership it was told, which nobody
/// committed, nor after it was removed.
#[test]
fn two_nodes_added_at_once_get_two_numbers() {
    let (nodes, running) = founded(&["a", "b", "c", "d", "e"], &["a", "b", "c"]);
    let list = ["a", "b", "c", "d", "e"];
    let (d, e) = (nodes.start("d", &list), nodes.start("e", &list));
    // Told, and not recorded.
    let mut told = cluster(&running[0]).membership();
    told.nodes.push(MemberNode { id: told.next, name: "d".into(), address: address(&nodes, "d") });
    told.next += 1;
    again(|| cluster(&running[0]).give_number(told.nodes.last().unwrap(), &told));
    for change in [cluster(&d).add_node("e", &address(&nodes, "e")), cluster(&d).remove_node("c")] {
        let refused = change.expect_err("changed by a node that is none of the cluster's");
        assert!(is_transport(&refused), "{refused}");
    }
    assert_eq!(number(&e), 0, "a number of a membership nobody recorded");

    std::thread::scope(|s| {
        s.spawn(|| add(&nodes, &running[0], "d"));
        s.spawn(|| add(&nodes, &running[1], "e"));
    });
    let all: Vec<&Node> = running.iter().chain([&d, &e]).collect();
    wait_long("five members", || all.iter().all(|n| numbering(n).len() == 5), || said(&all));
    let there = numbering(all[0]);
    for (node, name) in [(&d, "d"), (&e, "e")] {
        assert!(there.contains(&(number(node), name.to_string())), "{} is not in {there:?}", number(node));
    }
    assert_ne!(number(&d), number(&e));
    remove(&running[0], "e");
    wait_long("the removal on node e", || numbering(&e).len() == 4, || said(&all));
    let refused = cluster(&e).remove_node("a").expect_err("changed by a node that was removed");
    assert!(refused.to_string().contains("was removed from the cluster"), "{refused}");
    drop(all);
    running.into_iter().chain([d, e]).for_each(stopped);
}

/// A number is reserved in every database the cluster is founded in, so of
/// two nodes that share one of them only one reserves it, whichever others
/// each has. And it is one node's: the other, which proposes the very same
/// membership, is refused, on every node alike.
#[test]
fn a_number_is_reserved_in_every_database_by_one_node() {
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let list = ["a", "b", "c"];
    let start = |me: &str, databases: &[&str]| started(&nodes.listing(me, &list, "a", databases));
    // (Each has them in an order of its own.)
    let order = |me: &str| if me == "c" { ["Q", "P"] } else { ["P", "Q"] };
    let mut running: Vec<Node> = list.iter().map(|me| start(me, &order(me))).collect();
    let founded = |running: &[Node]| {
        let all: Vec<&Node> = running.iter().collect();
        for db in ["P", "Q"] {
            wait_long("a leader of every group", || led(&all, db), || said(&all));
        }
    };
    founded(&running);
    // (Node a no longer has P configured.)
    stopped(running.remove(0));
    running.insert(0, start("a", &["Q"]));
    founded(&running);
    let [a, b, c] = [0, 1, 2].map(|i| cluster(&running[i]).clone());
    for node in [&b, &c] {
        let names: Vec<String> = node.databases().unwrap().iter().map(|db| db.name().to_string()).collect();
        assert_eq!(names, ["P", "Q"], "two nodes that go through them at once in two orders stop each other");
    }
    let m = again(|| a.recorded());
    assert_eq!(b.recorded().unwrap(), m);
    let reserved = again(|| a.reserve(&m)).expect("nobody else reserved it");
    assert_eq!((m.next, reserved.next), (4, 5));
    assert_eq!(again(|| b.reserve(&m)), None, "one number reserved by two nodes that share database Q");
    let m = again(|| b.recorded());
    assert_eq!(m.next, 5);
    assert!(again(|| b.reserve(&m)).is_some());
    let at = |db: &str| running[1..].iter().map(|n| n.get(db).unwrap().visible_catalog()).collect::<Vec<_>>();
    assert_eq!(again(|| c.reserve(&m)), None, "one membership reserved by two nodes");
    wait_long("the same catalog on both", || at("P")[0] == at("P")[1], || format!("{:?}", at("P")));
    let has = |n: &Node| n.get("P").unwrap().model().cluster.clone().map(|m| m.next);
    assert_eq!(running[1..].iter().map(has).collect::<Vec<_>>(), [Some(6), Some(6)]);
    model(&running[2], "P", 1);
    drop((a, b, c));
    running.into_iter().for_each(stopped);
}

/// The numbers only rise: a number once given is given to no other folder,
/// though its node is gone and the entry that gave it is in no log any more,
/// and after a start of all nodes, on their folders or on a copy of them all.
#[test]
fn a_number_given_is_not_given_again() {
    let (nodes, mut running) = founded(&["a", "b", "c", "d"], &["a", "b", "c"]);
    let list = ["a", "b", "c", "d"];
    let mut given = vec![3];
    let round = |running: &[Node], given: &mut Vec<NodeId>| {
        let d = nodes.start("d", &list);
        add(&nodes, &running[given.len() % 3], "d");
        assert!(number(&d) > *given.last().unwrap(), "number {} after {given:?}", number(&d));
        given.push(number(&d));
        remove(&running[0], "d");
        stopped(d);
        std::fs::remove_dir_all(nodes.folder("d", "P")).unwrap();
    };
    round(&running, &mut given);
    round(&running, &mut given);
    // The log's entries of the changes go.
    let upto = running[0].get("P").unwrap().visible_catalog();
    for node in &running {
        let raft = cluster(node).raft("P", None).unwrap();
        wait_long("the last change", || node.get("P").unwrap().visible_catalog() >= upto, || said(&[node]));
        let r = raft.clone();
        cluster(node).run(async move { r.trigger().snapshot().await }).unwrap().unwrap();
        let snapped = || raft.metrics().borrow_watched().snapshot.is_some_and(|at| at.index >= upto);
        wait_long("a snapshot", snapped, || said(&[node]));
        let r = raft.clone();
        cluster(node).run(async move { r.trigger().purge_log(upto).await }).unwrap().unwrap();
        let purged = || raft.metrics().borrow_watched().purged.is_some_and(|at| at.index >= upto);
        wait_long("the log cut", purged, || said(&[node]));
    }
    round(&running, &mut given);
    let restart = |running: &mut Vec<Node>, between: &dyn Fn()| {
        running.drain(..).for_each(stopped);
        between();
        running.extend(list[..3].iter().map(|me| nodes.start(me, &list[..3])));
        wait_led(&running.iter().collect::<Vec<_>>());
    };
    let copies = tempfile::tempdir().unwrap();
    restart(&mut running, &|| {
        list[..3].iter().for_each(|me| copied(&nodes.folder(me, "P"), &copies.path().join(me)));
    });
    let at_the_copy = given.clone();
    round(&running, &mut given);
    restart(&mut running, &|| {
        for me in &list[..3] {
            std::fs::remove_dir_all(nodes.folder(me, "P")).unwrap();
            copied(&copies.path().join(me), &nodes.folder(me, "P"));
        }
    });
    given = at_the_copy;
    round(&running, &mut given);
    wait_cell(&running.iter().collect::<Vec<_>>(), "K0", 7.0);
    // (A transaction's id has 16 bits for the number.)
    let a = cluster(&running[0]).clone();
    let last = |next| ClusterMembership { next, ..again(|| a.recorded()) };
    assert!(again(|| a.propose_nodes(running[0].get("P").unwrap(), &last(65_536))));
    let e = a.add_node("d", &address(&nodes, "d")).unwrap_err();
    assert!(matches!(e, Error::Invalid { .. }) && e.to_string().contains("65535 in all"), "{e}");
    drop(a);
    running.into_iter().for_each(stopped);
}

/// A folder and all in it copied.
pub(super) fn copied(from: &std::path::Path, to: &std::path::Path) {
    copy(from, to).unwrap();
}

/// [`copied`] of the folder of a node that runs: begun again where a file it
/// was to copy has gone meanwhile (a log let go of, one written under another
/// name first).
pub(super) fn copied_running(from: &std::path::Path, to: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while let Err(e) = copy(from, to) {
        assert!(e.kind() == std::io::ErrorKind::NotFound && Instant::now() < deadline, "{e}");
        std::fs::remove_dir_all(to).unwrap();
    }
}

fn copy(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        match e.path().is_dir() {
            true => copy(&e.path(), &to.join(e.file_name()))?,
            false => drop(std::fs::copy(e.path(), to.join(e.file_name()))?),
        }
    }
    Ok(())
}

/// The numbers a group's member on a node counts.
fn counted(node: &Node, db: &str, group: Group) -> Vec<NodeId> {
    cluster(node).committed_members(db, group).map_or(Vec::new(), |(_, m)| m)
}

/// Whatever step an adding or a removal stopped after, the same request
/// again, through another node, finishes it: the node is a member under the
/// number it holds, in every database, or of no group any more.
#[test]
fn a_change_that_stopped_anywhere_is_finished_by_asking_again() {
    let nodes = Nodes::new(&["a", "b", "c", "d"], 3);
    let list = ["a", "b", "c", "d"];
    let start = |me: &str, list: &[&str]| started(&nodes.listing(me, list, "a", &["P", "Q"]));
    let running: Vec<Node> = list[..3].iter().map(|me| start(me, &list[..3])).collect();
    let all: Vec<&Node> = running.iter().collect();
    for db in ["P", "Q"] {
        wait_long("a leader of every group", || led(&all, db), || said(&all));
    }
    let a = cluster(&running[0]).clone();
    let dbs = ["P", "Q"].map(|db| running[0].get(db).unwrap().clone());
    let groups = |db| [(db, None), (db, Some(0)), (db, Some(1)), (db, Some(2))];
    let steps =
        ["reserved", "told", "in one catalog", "in both", "overtaken", "the catalog's group", "one shard's group"];
    for (i, stops_after) in steps.into_iter().enumerate() {
        let d = start("d", &list);
        let node = |id| MemberNode { id, name: "d".into(), address: address(&nodes, "d") };
        let m = again(|| a.recorded());
        if stops_after == "overtaken" {
            // (Another change got into the second catalog first: no group of
            // the first database may have the node by then.)
            a.hold_adding(Some(AddStep::Record));
            let (adding, at) = (a.clone(), address(&nodes, "d"));
            let asked = std::thread::spawn(move || adding.add_node("d", &at));
            wait_long("the number told", || number(&d) != 0, || said(&all));
            let other = raised(&raised(&raised(&raised(&m))));
            assert!(again(|| a.propose_nodes(&dbs[1], &other)));
            a.hold_adding(None);
            if let Err(e) = asked.join().unwrap() {
                assert!(is_transport(&e), "{e}");
            }
        }
        let m = again(|| a.recorded());
        let reserved = again(|| a.reserve(&m)).unwrap();
        let joined = with_node(&reserved, node(m.next), a.config());
        let by_hand = stops_after != "overtaken";
        if i > 0 && by_hand {
            again(|| a.give_number(&node(m.next), &joined));
        }
        if i > 1 && by_hand {
            assert!(again(|| a.propose_nodes(&dbs[0], &joined)));
        }
        match stops_after {
            _ if i > 2 && by_hand => assert!(again(|| a.propose_nodes(&dbs[1], &joined))),
            _ => {}
        }
        if i > 4 {
            again(|| a.change_group("P", None, joined.nodes.clone(), true));
        }
        if i > 5 {
            let on = joined.shards[0].iter().filter_map(|n| joined.node(*n).cloned()).collect::<Vec<_>>();
            again(|| a.change_group("P", Some(0), on.clone(), false));
        }
        std::thread::scope(|s| {
            let adding = s.spawn(|| add(&nodes, &running[1], "d"));
            // (No group has the node before every catalog has it.)
            while !adding.is_finished() {
                let id = number(&d);
                let has = [None, Some(0), Some(1), Some(2)].iter().any(|g| counted(&running[1], "P", *g).contains(&id));
                let recorded = running[1].get("Q").unwrap().model().cluster.clone();
                let named = recorded.is_some_and(|m| m.node(id).is_some());
                assert!(!has || named, "number {id} in a group of P and not in the catalog of Q");
            }
            adding.join().unwrap();
        });
        let id = number(&d);
        let m = again(|| cluster(&running[1]).recorded());
        assert_eq!(m.id_of("d"), Some(id), "stopped after {stops_after}");
        let there: Vec<&Node> = running.iter().chain([&d]).collect();
        for (db, group) in groups("P").into_iter().chain(groups("Q")) {
            let mut wanted = m.nodes.iter().map(|n| n.id).collect::<Vec<_>>();
            if let Some(s) = group {
                wanted.clone_from(&m.shards[s as usize]);
                wanted.sort_unstable();
            }
            let has = |n: &&&Node| wanted.contains(&number(n));
            let made = || there.iter().filter(has).all(|n| counted(n, db, group) == wanted);
            wait_long(&format!("{wanted:?} in {db} {group:?}, stopped after {stops_after}"), made, || said(&there));
        }

        // Removed again, that stopped between two groups half of the times.
        let left = without_node(&m, id);
        dbs.iter().for_each(|db| assert!(again(|| a.propose_nodes(db, &left))));
        if i % 2 == 0 {
            let on = left.shards[0].iter().filter_map(|n| left.node(*n).cloned()).collect::<Vec<_>>();
            again(|| a.change_group("P", Some(0), on.clone(), false));
        }
        remove(&running[2], "d");
        for (db, group) in groups("P").into_iter().chain(groups("Q")) {
            let gone = || running.iter().all(|n| !counted(n, db, group).contains(&id));
            wait_long(&format!("{id} gone from {db} {group:?}"), gone, || said(&all));
        }
        stopped(d);
        ["P", "Q"].iter().for_each(|db| std::fs::remove_dir_all(nodes.folder("d", db)).unwrap());
    }
    drop((all, a, dbs));
    running.into_iter().for_each(stopped);
}

/// A node that was removed and is started on its old folder leads nothing and
/// gets no vote, whether it had heard that it was removed or not, and is
/// added again only once its folder was emptied: its number is that folder's
/// for good.
#[test]
fn a_removed_node_is_not_added_with_its_old_folder() {
    for knows in [true, false] {
        let (nodes, running) = founded(&["a", "b", "c", "d"], &["a", "b", "c"]);
        let list = ["a", "b", "c", "d"];
        let d = nodes.start("d", &list);
        add(&nodes, &running[0], "d");
        let first = number(&d);
        if knows {
            remove(&running[1], "d");
            wait_long("its removal", || numbering(&d).len() == 3, || said(&[&d]));
            stopped(d);
        } else {
            stopped(d);
            remove(&running[1], "d");
        }
        let d = nodes.start("d", &list);
        // (The others' terms stay: nobody gives it a vote, or gives way to
        // it. Looked at a few times: a busy machine elects by itself.)
        let terms = || {
            let term = |n: &Node, g: Group| cluster(n).raft("P", g).map(|r| r.metrics().borrow_watched().current_term);
            running.iter().flat_map(|n| [None, Some(0), Some(1), Some(2)].map(|g| term(n, g))).collect::<Vec<_>>()
        };
        let still = |_| {
            let before = terms();
            std::thread::sleep(Duration::from_millis(1500));
            terms() == before
        };
        assert!((0..6).any(still), "the terms move: {:?}", terms());
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(3) {
            for group in [None, Some(0), Some(1), Some(2)] {
                assert!(!cluster(&d).raft("P", group).is_some_and(|r| cluster(&d).is_leader(&r)), "{}", said(&[&d]));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let before = next(&running[0]);
        let e = again(|| match cluster(&running[2]).add_node("d", &address(&nodes, "d")) {
            Err(e) if !is_transport(&e) => Ok(e.to_string()),
            other => other.map(|()| panic!("added with the folder of number {first}")),
        });
        assert!(e.contains(&format!("is number {first} of a cluster already")) && e.contains("empty all"), "{e}");
        assert_eq!(next(&running[0]), before, "a number spent on a folder that has one");
        // The address of a node that is a member, given for a new one or for
        // another member: which one runs there is said, and nothing about its
        // folders. (It was said to be a node of a cluster already, all of
        // whose data folders are to be emptied.)
        for new in ["d", "c"] {
            let through = cluster(&running[2]);
            let e = again(|| match through.add_node(new, &address(&nodes, "b")) {
                Err(e) if !is_transport(&e) => Ok(e.to_string()),
                other => other.map(|()| panic!("{new} added at the address of b")),
            });
            assert!(e.contains("is node 'b', a member of the cluster") && !e.contains("empty"), "{e}");
            assert_eq!(next(&running[0]), before);
        }
        let d = emptied(&nodes, d, "d", &list);
        add(&nodes, &running[2], "d");
        assert!(number(&d) > first);
        wait_cell(&[&d], "K1", 7.0);
        write(&d, "P", "K1", 9.0);
        // (A node of the cluster asked for again: nothing is to be done.)
        add(&nodes, &running[1], "d");
        let there = number(&d);
        let d = emptied(&nodes, d, "d", &list);
        let e = again(|| match cluster(&running[2]).add_node("d", &address(&nodes, "d")) {
            Err(e) if !is_transport(&e) => Ok(e.to_string()),
            other => other.map(|()| panic!("a member's number given to an empty folder")),
        });
        let says = e.contains(&format!("node 'd' is number {there} of the cluster, and what runs at"));
        assert!(says && e.contains("RemoveNode"), "{e}");
        assert_eq!(number(&d), 0);
        // (Nor is any other number it holds the one it is known by.)
        let through = cluster(&running[2]);
        let m = again(|| through.recorded());
        let node = MemberNode { id: m.next, name: "d".into(), address: address(&nodes, "d") };
        let other = with_node(&raised(&without_node(&m, there)), node.clone(), through.config());
        again(|| through.give_number(&node, &other));
        assert_eq!(number(&d), m.next);
        let e = again(|| match through.add_node("d", &node.address) {
            Err(e) if !is_transport(&e) => Ok(e.to_string()),
            other => other.map(|()| panic!("a member's number held by nobody")),
        });
        assert!(e.contains(&format!("node 'd' is number {there} of the cluster, and what runs at")), "{e}");
        running.into_iter().chain([d]).for_each(stopped);
    }
}

/// The address the cluster's record has for a node.
fn recorded_at(node: &Node, me: &str) -> String {
    let m = cluster(node).membership();
    m.id_of(me).and_then(|id| m.node(id)).unwrap().address.clone()
}

/// Nodes whose addresses were exchanged in every list find each other, though
/// at each address the cluster has recorded another one answers, also where
/// a database configured since is to be founded with them. Asked to add
/// a node it has, at the address the node has now, the cluster records that
/// one, and the node keeps its number.
#[test]
fn nodes_that_exchanged_their_addresses_find_each_other() {
    let (mut nodes, running) = founded(&["a", "b", "c"], &["a", "b", "c"]);
    let list = ["a", "b", "c"];
    let numbered: Vec<NodeId> = running.iter().map(number).collect();
    let before = address(&nodes, "b");
    running.into_iter().for_each(stopped);
    let (b, c) = (nodes.ports["b"], nodes.ports["c"]);
    nodes.ports.extend([("b", c), ("c", b)]);
    let start = |me: &&str| started(&nodes.listing(me, &list, "a", &["P", "Budget"]));
    let running: Vec<Node> = list.iter().map(start).collect();
    let all: Vec<&Node> = running.iter().collect();
    wait_long("the database founded", || led(&all, "Budget"), || said(&all));
    // (None is passed over: each has what every other wrote.)
    for (i, node) in all.iter().enumerate() {
        let (cube, value) = (format!("K{i}"), 10.0 + i as f64);
        write(node, "P", &cube, value);
        wait_cell(&all, &cube, value);
    }
    assert_eq!(recorded_at(all[0], "b"), before);
    // (As a node just started: another one answers at the first address. The
    // next connection goes to the right one at once.)
    let asking = cluster(all[0]);
    for id in [2, 3] {
        let node = asking.membership().node(id).cloned().unwrap();
        asking.peers.write().insert(id, asking.peer_at(&node));
        let told = again(|| asking.call(id, &Msg::Clock, true, Wait::For(Duration::from_secs(5))));
        assert!(matches!(told, Msg::ClockAt(_)), "{told:?}");
        assert!(asking.peer(id).unwrap().moved.load(Ordering::Acquire), "looked for at the wrong address each time");
    }
    for me in ["b", "c"] {
        add(&nodes, all[0], me);
        let there = || all.iter().all(|n| recorded_at(n, me) == address(&nodes, me));
        wait_long("the new address on every node", there, || said(&all));
    }
    assert_eq!(all.iter().map(|n| number(n)).collect::<Vec<_>>(), numbered);
    let at = next(all[0]);
    add(&nodes, all[1], "b");
    assert_eq!(next(all[0]), at, "a change where there is none");
    write(all[0], "P", "K0", 20.0);
    wait_cell(&all, "K0", 20.0);
    drop(all);
    running.into_iter().for_each(stopped);
}

/// A node that is configured at an address the cluster does not have for it
/// asks there before it listens: where a node of its own number answers, its
/// folder is a copy of the one that runs, and it does not start. Where nobody
/// does, the node has moved: it starts, reaches the others, and they reach it
/// once it was added at its new address, under the number it had. A machine
/// that has another name in the lists by now does not find itself there.
#[test]
fn a_copy_of_a_node_that_runs_does_not_start() {
    let (mut nodes, mut running) = founded(&["a", "b", "c"], &["a", "b", "c"]);
    let list = ["a", "b", "c"];
    wait_cell(&running.iter().collect::<Vec<_>>(), "K2", 7.0);
    let before = address(&nodes, "c");
    stopped(running.pop().unwrap());
    let copy = tempfile::tempdir().unwrap();
    copied(&nodes.folder("c", "P"), copy.path());
    let c = nodes.start("c", &list);
    let there = number(&c);
    nodes.ports.insert("c", crate::testkit::free_port());
    let mut config = nodes.listing("c", &list, "a", &["P"]);
    config.databases[0].storage.data_directory = copy.path().to_path_buf();
    let second = Arc::new(Registry::open(&config).unwrap());
    let e = second.start_cluster().expect_err("two nodes of one number").to_string();
    assert!(e.contains(&format!("node c runs already, as number {there} of the cluster, at {before}")), "{e}");
    assert!(TcpListener::bind(address(&nodes, "c")).is_ok(), "it listens");
    stopped(second);
    stopped(c);

    let c = started(&config);
    wait_led(&[&running[0], &running[1]]);
    add(&nodes, &running[0], "c");
    assert_eq!(number(&c), there);
    write(&running[1], "P", "K0", 9.0);
    wait_cell(&[&c], "K0", 9.0);
    running.into_iter().chain([c]).for_each(stopped);

    // The same address, spelled in another way.
    config.cluster.as_mut().unwrap().nodes[2].address = format!("127.0.0.1:0{}", nodes.ports["c"]);
    let c = started(&config);
    assert_eq!(number(&c), there);
    assert_ne!(recorded_at(&c, "c"), config.cluster.unwrap().nodes[2].address);
    stopped(c);
}

/// The node that founds a database configured later has missed that a node was
/// added: it is told so by the others and founds nothing before it has caught
/// up, and the database has every node then.
#[test]
fn a_later_database_is_founded_with_a_node_its_founder_missed() {
    let (nodes, mut running) = founded(&["a", "b", "c", "d"], &["a", "b", "c"]);
    let lists = |me: &str| if me == "d" { vec!["a", "b", "c", "d"] } else { vec!["a", "b", "c"] };
    let start = |me| started(&nodes.listing(me, &lists(me), "a", &["P", "Budget"]));
    wait_cell(&running.iter().collect::<Vec<_>>(), "K2", 7.0);
    stopped(running.remove(0));
    let d = nodes.start("d", &lists("d"));
    // (With node a down the shards it was to give up change once it is back.)
    let through = cluster(&running[0]).clone();
    let _ = through.add_node("d", &address(&nodes, "d"));
    wait_long("the node recorded", || through.membership().id_of("d").is_some(), || said(&[&running[0], &d]));
    assert_ne!(number(&d), 0);
    drop(through);
    running.into_iter().chain([d]).for_each(stopped);

    let others = ["b", "c", "d"].map(start);
    // Node a, with its catalog as it was: it plans as it knows the cluster.
    let a = Arc::new(Registry::open(&nodes.listing("a", &lists("a"), "a", &["P", "Budget"])).unwrap());
    let ca = cluster(&a);
    let _ = ca.registry.set(Arc::downgrade(&a));
    let m = again(|| ca.planned());
    assert!(m.id_of("d").is_none(), "nothing was missed: {m:?}");
    let e = ca.found_database(a.get("Budget").unwrap(), &m).expect_err("founded without a node").to_string();
    assert!(e.contains("the cluster's nodes were changed since"), "{e}");
    assert!(!ca.has_place("Budget"));
    stopped(a);
    // (The node it does not know leads the catalog: it learns of it.)
    lead_catalog(&others[2], &[&others[0], &others[1]]);
    let hold = |held| others[..2].iter().for_each(|n| cluster(n).hold("P", None, held).unwrap());
    hold(true);
    let a = start("a");
    let all: Vec<&Node> = others.iter().chain([&a]).collect();
    wait_long("the members on node a", || numbering(&a).len() == 4, || said(&all));
    hold(false);
    wait_long("the database founded", || led(&all, "Budget"), || said(&all));
    for node in &all {
        let place = cluster(node).places.lock().get("Budget").unwrap().clone();
        assert_eq!((place.membership.nodes.len(), place.number), (4, number(node)));
    }
    model(&others[2], "Budget", 3);
    drop(all);
    others.into_iter().chain([a]).for_each(stopped);
}

/// A node that lost the folder of one database, and still has another's,
/// neither changes the cluster's nodes, which would leave those of the lost
/// one as they were with nobody told so, nor founds that one again once it is
/// the only node left: it is number 1 in the groups of that one already, and
/// what they had committed is on the other node. (`RemoveNode` of the other was
/// answered 204, and the database was served empty a moment later.) Nor are
/// the nodes changed through one that never had a database the others have.
#[test]
fn a_node_that_lost_a_database_changes_no_nodes_and_founds_it_no_more() {
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let start = |me: &str, databases: &[&str]| started(&nodes.listing(me, &["a", "b", "c"], "a", databases));
    let first: Vec<Node> = ["a", "b", "c"].iter().map(|me| start(me, &["P", "Q"])).collect();
    let all: Vec<&Node> = first.iter().collect();
    for db in ["P", "Q"] {
        wait_long("a leader of every group", || led(&all, db), || said(&all));
    }
    model(all[1], "Q", 1);
    let refused = |node: &Node, why: &str| {
        let at = address(&nodes, "b");
        for change in [cluster(node).remove_node("b"), cluster(node).add_node("b", &at)] {
            let e = change.expect_err("the nodes changed in one database of two");
            assert!(is_transport(&e) && e.to_string().contains(why), "{e}");
        }
    };
    drop(all);
    let [a, b, c] = <[Node; 3]>::try_from(first).ok().unwrap();
    stopped(a);
    std::fs::remove_dir_all(nodes.folder("a", "Q")).unwrap();
    let a = start("a", &["P", "Q"]);
    wait_long("the others to lead", || led(&[&a, &b, &c], "P") && led(&[&a, &b, &c], "Q"), || said(&[&a, &b, &c]));
    refused(&a, "node a has lost the data folder of database 'Q'");
    let m = cluster(&a).membership();
    let e = cluster(&a).take_number("a", &["Q".into()], 1, &m, true).unwrap_err().to_string();
    assert!(e.contains("has lost the data folder"), "{e}");
    stopped(c);
    let c = start("c", &["P"]);
    wait_long("a leader of P", || led(&[&a, &b, &c], "P"), || said(&[&a, &b, &c]));
    refused(&c, "node b has database 'Q' of the cluster");

    // Node a is the only one of P.
    let alone = without_node(&without_node(&cluster(&b).membership(), 2), 3);
    assert!(again(|| cluster(&b).propose_nodes(b.get("P").unwrap(), &alone)));
    wait_long("the only member", || numbering(&a).len() == 1, || said(&[&a, &b, &c]));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!cluster(&a).has_place("Q") && !groups_in(&nodes.folder("a", "Q")), "founded a second time");
    assert!(closed(&a, "Q").unwrap().contains("has lost the data folder"));
    [a, b, c].into_iter().for_each(stopped);
}

/// Where one node lost the folder of a database, or all of its folders, or
/// runs without the database, no other node is removed, through whichever node
/// it is asked for: the database would go on with two members of which one
/// answers no more. Nothing is recorded, the answer names the node and the
/// database, and the database goes on. That node itself is removed and added
/// again, one that is only down too. (The change was recorded, and then at the
/// head of the log of the database's first shard, on both nodes that had it:
/// that shard took no write any more, for good, nor any other change.)
#[test]
fn no_node_is_removed_while_another_one_lacks_a_database() {
    let mut nodes = Nodes::new(&["a", "b", "c"], 3);
    nodes.ports.insert("x", nodes.ports["a"]);
    let list = ["a", "b", "c"];
    let start = |me: &str, databases: &[&str]| started(&nodes.listing(me, &list, "a", databases));
    let mut a = start("a", &["P", "Q"]);
    let (b, c) = (start("b", &["P", "Q"]), start("c", &["P", "Q"]));
    let wait = |all: &[&Node]| {
        for db in ["P", "Q"] {
            wait_long("a leader of every group", || led(all, db), || said(all));
        }
    };
    wait(&[&a, &b, &c]);
    for db in ["P", "Q"] {
        model(&b, db, 3);
    }
    let counters = || {
        let of = |n: &Node| ["P", "Q"].map(|db| n.get(db).unwrap().model().cluster.as_ref().map(|m| m.next));
        [&b, &c].map(of)
    };
    let mut value = 20.0;
    for (lost, says) in [
        (vec!["Q"], "node a has lost the data folder of database 'Q'"),
        (vec!["P", "Q"], "node a runs without the data folders it is number"),
        (vec![], "node a runs without database 'Q'"),
    ] {
        stopped(a);
        for db in &lost {
            std::fs::remove_dir_all(nodes.folder("a", db)).unwrap();
        }
        a = start("a", if lost.is_empty() { &["P"] } else { &["P", "Q"] });
        wait(&[&a, &b, &c]);
        let before = counters();
        for (through, other) in [(&b, "c"), (&c, "b"), (&b, "b")] {
            let e = cluster(through).remove_node(other).expect_err("a database left with one node of two");
            assert!(is_transport(&e), "{e:?}");
            let e = e.to_string();
            assert!(e.contains(says) && e.contains("RemoveNode") && e.contains("/catalog could not go on"), "{e}");
        }
        assert_eq!(counters(), before, "something was recorded");
        for db in ["P", "Q"] {
            value += 1.0;
            (0..3).for_each(|k| write(&b, db, &format!("K{k}"), value));
        }
        if lost.is_empty() {
            // (Put back, it has the folder still.)
            stopped(a);
            a = start("a", &["P", "Q"]);
        } else {
            remove(&c, "a");
            let left = cluster(&b).membership();
            assert!(left.id_of("a").is_none() && left.nodes.len() == 2);
            for db in ["P", "Q"] {
                write(&c, db, "K0", value);
            }
            stopped(a);
            for db in ["P", "Q"] {
                let _ = std::fs::remove_dir_all(nodes.folder("a", db));
            }
            a = start("a", &["P", "Q"]);
            add(&nodes, &b, "a");
        }
        let has = || {
            let cells = (0..3).map(|k| own_cell(&a, "Q", &format!("K{k}")));
            cells.into_iter().all(|v| v == Some(CellValue::Number(value)))
        };
        wait_long("the cells on node a", has, || said(&[&a, &b, &c]));
    }
    // Node a is down, and nothing more: a new node that runs at its address
    // is not taken for it.
    stopped(a);
    let x = started(&nodes.listing("x", &["b", "c", "x"], "b", &["P", "Q"]));
    let says = cluster(&b).ask_members(&cluster(&b).membership());
    let of = |me: &str| says.iter().find(|(n, _)| n.name == me).map(|(_, says)| says);
    assert!(matches!((of("a"), of("c")), (Some(Says::Nothing), Some(Says::Has(_)))));
    stopped(x);
    wait_long("the others to lead", || led(&[&b, &c], "P") && led(&[&b, &c], "Q"), || said(&[&b, &c]));
    remove(&b, "a");
    write(&c, "Q", "K0", 1.0);
    [b, c].into_iter().for_each(stopped);
}

/// A node is added while another one lacks a database, as three of four have
/// it; and not where a copy of each shard is on two nodes, as a shard would
/// have one of two that has it.
#[test]
fn a_node_is_added_beside_one_that_lacks_a_database_where_a_majority_has_it() {
    for (replicas, added) in [(3, true), (2, false)] {
        let nodes = Nodes::new(&["a", "b", "c", "d"], replicas);
        let start = |me: &str, list: &[&str]| started(&nodes.listing(me, list, "a", &["P", "Q"]));
        let list = ["a", "b", "c"];
        let a = start("a", &list);
        let (b, c) = (start("b", &list), start("c", &list));
        for db in ["P", "Q"] {
            wait_long("a leader of every group", || led(&[&a, &b, &c], db), || said(&[&a, &b, &c]));
        }
        model(&b, "Q", 3);
        stopped(a);
        std::fs::remove_dir_all(nodes.folder("a", "Q")).unwrap();
        let a = start("a", &list);
        let d = start("d", &["a", "b", "c", "d"]);
        wait_long("a leader of P", || led(&[&a, &b, &c], "P"), || said(&[&a, &b, &c]));
        if added {
            add(&nodes, &b, "d");
            wait_long("the model on node d", || closed(&d, "Q").is_none(), || said(&[&b, &c, &d]));
            // (Four nodes: node a goes, and nothing is short of a majority.)
            remove(&d, "a");
            (0..3).for_each(|k| write(&d, "Q", &format!("K{k}"), 8.0));
        } else {
            let (before, at) = (next(&b), address(&nodes, "d"));
            let e = cluster(&b).add_node("d", &at).expect_err("a shard with one copy of two").to_string();
            assert!(e.contains("node a has lost the data folder of database 'Q'") && e.contains("Q/shard"), "{e}");
            assert_eq!((next(&b), number(&d)), (before, 0));
        }
        [a, b, c, d].into_iter().for_each(stopped);
    }
}

/// A database that is taken out of the configuration, and put back with an
/// empty folder once the node ran without it, is a new one, and is founded.
#[test]
fn a_database_taken_away_and_put_back_is_founded_again() {
    let nodes = Nodes::new(&["a"], 1);
    let start = |databases: &[&str]| started(&nodes.listing("a", &["a"], "a", databases));
    let a = start(&["P", "Q"]);
    wait_long("a leader of every group", || led(&[&a], "Q"), || said(&[&a]));
    stopped(a);
    std::fs::remove_dir_all(nodes.folder("a", "Q")).unwrap();
    let a = start(&["P", "Q"]);
    assert!(closed(&a, "Q").unwrap().contains("put back once each node was started without it"));
    stopped(a);
    stopped(start(&["P"]));
    let a = start(&["P", "Q"]);
    wait_long("the database founded", || led(&[&a], "Q"), || said(&[&a]));
    wait_long("it to be served", || closed(&a, "Q").is_none(), || said(&[&a]));
    stopped(a);
}

/// A removal that stopped once the catalog had it is finished by asking again
/// though every other node was started again since. The node that leaves was
/// added after the others were given their numbers and holds the only copy of
/// a shard: they still know it, reach it and answer it, and the shard's cells
/// are read. (They knew it from memory only: nobody led the shard, `RemoveNode`
/// answered 503 through every node, and `AddNode` said to empty the folder with
/// the only copy.)
#[test]
fn a_removal_that_stopped_is_finished_though_the_others_were_started_again() {
    let nodes = Nodes::new(&["a", "b", "c", "d"], 1);
    let list = ["a", "b", "c"];
    let running: Vec<Node> = list.iter().map(|me| nodes.start(me, &list)).collect();
    wait_led(&running.iter().collect::<Vec<_>>());
    model(&running[0], "P", 6);
    let d = nodes.start("d", &["a", "b", "c", "d"]);
    // (No shard goes to a fourth node where three have one each.)
    let through = cluster(&running[0]).clone();
    add(&nodes, &running[0], "d");
    let id = number(&d);
    let mut m = raised(&again(|| through.recorded()));
    m.shards[2] = vec![id];
    let p = running[0].get("P").unwrap().clone();
    assert!(again(|| through.propose_nodes(&p, &m)));
    let on = vec![m.node(id).unwrap().clone()];
    again(|| through.change_group("P", Some(2), on.clone(), false));
    let left = without_node(&m, id);
    assert!(again(|| through.propose_nodes(&p, &left)));
    let has = |n: &Node| cluster(n).leaving().iter().any(|n| n.id == id);
    wait_long("the removal on every node", || running.iter().all(has), || said(&running.iter().collect::<Vec<_>>()));
    drop((p, through));
    running.into_iter().for_each(stopped);

    let running: Vec<Node> = list.iter().map(|me| nodes.start(me, &list)).collect();
    let all: Vec<&Node> = running.iter().chain([&d]).collect();
    assert!(running.iter().all(has), "{}", said(&all));
    let e = again(|| match cluster(&running[1]).add_node("d", &address(&nodes, "d")) {
        Err(e) if !is_transport(&e) => Ok(e.to_string()),
        other => other.map(|()| panic!("added with the folder of number {id}")),
    });
    assert!(e.contains("finish its removal first (RemoveNode)"), "{e}");
    again(|| cluster(&running[1]).remove_node("d"));
    let all: Vec<&Node> = running.iter().collect();
    wait_led(&all);
    // Every cube's cells are where its shard is now.
    let m = cluster(all[0]).membership();
    assert_ne!(m.shards[2], [id]);
    for i in 0..6 {
        let cube = format!("K{i}");
        let shard = running[0].get("P").unwrap().model().cube(&cube).unwrap().shard();
        let holder = all.iter().find(|n| m.shards[shard as usize].contains(&number(n))).unwrap();
        wait_cell(&[holder], &cube, 7.0);
    }
    // Once it has left it is forgotten.
    let gone = || running.iter().all(|n| !has(n) && !cluster(n).counted("d"));
    wait_long("the node gone", gone, || said(&all));
    drop(all);
    running.into_iter().chain([d]).for_each(stopped);
}

/// A node that was down as it was removed, and comes back after every other
/// node was started again without it in the lists, learns from them that it
/// is out, and shuts its members of the groups down once its catalog says so.
/// They tell it the members of its groups and do nothing else it asks for,
/// though it is one of those the cluster was founded with. (They kept who was
/// on the way out only: a node that had left was refused before it could ask.)
#[test]
fn a_node_that_left_is_told_so_by_those_started_again_and_nothing_else() {
    let (nodes, mut running) = founded(&["a", "b", "c"], &["a", "b", "c"]);
    stopped(running.pop().unwrap());
    remove(&running[0], "c");
    let seen_off = |n: &Node| cluster(n).leaving().is_empty() && cluster(n).membership().nodes.len() == 2;
    wait_long("the node gone", || running.iter().all(seen_off), || said(&running.iter().collect::<Vec<_>>()));
    running.into_iter().for_each(stopped);
    let c = nodes.start("c", &["a", "b", "c"]);
    // (Twice: what a folder keeps is not lost by the start after.)
    stopped(nodes.start("b", &["a", "b"]));
    let b = nodes.start("b", &["a", "b"]);
    assert_eq!((numbering(&b).len(), number(&b)), (2, 2));
    assert!(!cluster(&b).counted("c") && cluster(&b).leaving().is_empty(), "{:?}", cluster(&b).leaving());
    let (cc, all) = (cluster(&c), [&b, &c]);
    let groups = [None, Some(0), Some(1), Some(2)];
    let told = || groups.iter().all(|g| cc.left_out_by_the_others("P", *g));
    wait_long("node c told that it is out of every group", told, || said(&all));
    let vote = VoteRequest::new(openraft::Vote::new(1000, 3), None);
    for msg in [
        Msg::Clock,
        Msg::Nodes,
        Msg::Vote { db: "P".into(), group: None, req: vote },
        Msg::CubeCount { db: "P".into(), cube: "K0".into() },
        Msg::Execute {
            db: "P".into(),
            group: None,
            ops: vec![Op::CreateDimension { name: "Late".into() }],
            holder: saltydb_core::Holder::default(),
            user: None,
            catalog: 0,
        },
    ] {
        let e = cc.call(2, &msg, true, Wait::For(CATALOG_ASK)).expect_err("done for a node that left").to_string();
        assert!(e.contains("node c has left the cluster"), "{}: {e}", msg.kind());
    }
    assert!(cluster(&b).raft("P", None).unwrap().metrics().borrow_watched().current_term < 1000);
    wait_long("its members of the groups to be shut down", || cc.groups.read().is_empty(), || said(&all));
    [b, c].into_iter().for_each(stopped);
}

/// A node that is to be added and whose own list lacks the node the request
/// was sent to refuses that one: the answer says so, and which node to ask.
/// (It was 500, "peer authentication failed", of no node.)
#[test]
fn a_node_that_does_not_name_the_one_asked_is_said_to() {
    let (nodes, running) = founded(&["a", "b", "c", "d"], &["a", "b", "c"]);
    let d = nodes.start("d", &["a", "b", "d"]);
    let e = cluster(&running[2]).add_node("d", &address(&nodes, "d")).expect_err("added by a stranger");
    let says = format!("node d ({}) refused node c", address(&nodes, "d"));
    assert!(matches!(e, Error::Invalid(_)), "{e:?}");
    let e = e.to_string();
    assert!(e.contains(&says) && e.contains("Cluster.Nodes") && e.contains("a node that is in its list"), "{e}");
    add(&nodes, &running[1], "d");
    wait_cell(&[&d], "K0", 7.0);
    running.into_iter().chain([d]).for_each(stopped);
}

/// Where one node does not answer, no other of three is removed: the groups
/// would go on with two members of which one is silent, and one whose server
/// does not start any more, as a group's folder is gone from it, answers never
/// again. Nothing is recorded, every group takes writes still, and the silent
/// node itself is removed. (Counted as one that comes back, it had the change
/// recorded and put into the shards' logs, where nobody could commit it.)
#[test]
fn no_node_is_removed_while_another_one_does_not_answer() {
    let (nodes, mut running) = founded(&["a", "b", "c"], &["a", "b", "c"]);
    stopped(running.remove(0));
    std::fs::remove_dir_all(nodes.folder("a", "P").join("raft").join("shard-0")).unwrap();
    let broken = Arc::new(Registry::open(&nodes.listing("a", &["a", "b", "c"], "a", &["P"])).unwrap());
    let e = broken.start_cluster().expect_err("started without a group's folder").to_string();
    assert!(e.contains("the state of P/shard 0 is gone"), "{e}");
    stopped(broken);
    let all: Vec<&Node> = running.iter().collect();
    wait_led(&all);
    let before = next(all[0]);
    for (through, other) in [(0, "c"), (1, "b"), (0, "b")] {
        let e = cluster(all[through]).remove_node(other).expect_err("one node of two that answers");
        assert!(is_transport(&e), "{e:?}");
        let e = e.to_string();
        assert!(e.contains("node a does not answer, and P/catalog could not go on"), "{e}");
    }
    assert_eq!((next(all[0]), next(all[1])), (before, before), "something was recorded");
    (0..3).for_each(|k| write(all[1], "P", &format!("K{k}"), 8.0));
    remove(all[0], "a");
    assert_eq!(cluster(all[0]).membership().nodes.len(), 2);
    (0..3).for_each(|k| write(all[1], "P", &format!("K{k}"), 9.0));
    running.into_iter().for_each(stopped);
}

/// A removal the catalog has, asked for again once another node is down: the
/// shards keep the members they have, and take writes, until that node is
/// back, and the removal is finished then.
#[test]
fn a_shard_is_not_changed_to_members_most_of_which_are_silent() {
    let (nodes, mut running) = founded(&["a", "b", "c"], &["a", "b", "c"]);
    let through = cluster(&running[1]).clone();
    let left = without_node(&again(|| through.recorded()), number(&running[2]));
    let p = running[1].get("P").unwrap().clone();
    assert!(again(|| through.propose_nodes(&p, &left)));
    drop(p);
    let has = |n: &Node| cluster(n).membership().nodes.len() == 2;
    wait_long("the removal on every node", || running.iter().all(has), || said(&running.iter().collect::<Vec<_>>()));
    // (Node b is to lead every shard: it has to hear from node c, which the
    // catalog has no more and its group counts still, how far that is.)
    let hold = |c: &Node, held| (0..3).for_each(|s| cluster(c).hold("P", Some(s), held).unwrap());
    hold(&running[2], true);
    stopped(running.remove(0));
    wait_led(&running.iter().collect::<Vec<_>>());
    hold(&running[1], false);
    assert!((0..3).all(|s| through.leading("P", Some(s)).is_ok()), "{}", said(&[&running[0], &running[1]]));
    // (Of three voters, whatever the catalog has: nobody is to be declared lost.)
    assert_eq!(through.where_one_of_two_is_lost("P", Some(0)), "");
    let e = through.remove_node("c").expect_err("two members, one of them down").to_string();
    assert!(e.contains("it would have no majority, as node a does not answer for it"), "{e}");
    (0..3).for_each(|k| write(&running[0], "P", &format!("K{k}"), 8.0));
    let a = nodes.start("a", &["a", "b", "c"]);
    again(|| match through.remove_node("c") {
        Err(Error::NotFound { .. }) => Ok(()),
        other => other,
    });
    for s in 0..3 {
        assert_eq!(through.members_told(1, "P", Some(s)).unwrap().map(|(_, v)| v), Some(vec![1, 2]));
    }
    wait_cell(&[&a, &running[0]], "K2", 8.0);
    drop(through);
    running.into_iter().chain([a]).for_each(stopped);
}

/// With two copies of a shard, the shards of a node that lost its folders have
/// no majority any more, and no change of the nodes brings them one. It is
/// made in every other group, of each database: the shard that has both its
/// copies goes to the node added again, which serves both databases, and the
/// catalog counts the lost number no more. The answer names the groups that
/// stand still. (The first of them kept the change from all after it, so the
/// node added had no place in the second database, nor had any other.)
#[test]
fn a_shard_that_lost_its_majority_keeps_no_other_group_from_being_changed() {
    let nodes = Nodes::new(&["a", "b", "c"], 2);
    let list = ["a", "b", "c"];
    let start = |me: &str| started(&nodes.listing(me, &list, "a", &["P", "Q"]));
    let (a, b, c) = (start("a"), start("b"), start("c"));
    let wait = |all: &[&Node]| {
        for db in ["P", "Q"] {
            wait_long("a leader of every group", || led(all, db), || said(all));
        }
    };
    wait(&[&a, &b, &c]);
    assert_eq!(cluster(&b).membership().shards, [vec![1, 2], vec![2, 3], vec![3, 1]]);
    for db in ["P", "Q"] {
        model(&b, db, 6);
    }
    stopped(a);
    for db in ["P", "Q"] {
        std::fs::remove_dir_all(nodes.folder("a", db)).unwrap();
    }
    let a = start("a");
    let at = address(&nodes, "a");
    let asked = Instant::now();
    let e = cluster(&b).remove_node("a").expect_err("a shard with one of two copies").to_string();
    assert!(asked.elapsed() < Duration::from_secs(100), "{:?}", asked.elapsed());
    for group in ["P/shard 0", "P/shard 2", "Q/shard 0", "Q/shard 2"] {
        assert!(e.contains(&format!("{group} (")), "{group}: {e}");
    }
    assert!(!e.contains("shard 1 (") && !e.contains("catalog ("), "{e}");
    // (Node a may be only down as far as the others know, and holds a copy of
    // the shards that stand still.)
    let voters = |db: &str| {
        let m = cluster(&b).raft(db, None).unwrap().metrics();
        let m = m.borrow_watched();
        m.membership_config.membership().voter_ids().collect::<Vec<_>>()
    };
    assert_eq!((voters("P"), voters("Q")), (vec![1, 2, 3], vec![1, 2, 3]));

    let added = |e: &Error| e.to_string().contains("the change of the cluster's nodes is recorded");
    let e = again(|| match cluster(&b).add_node("a", &at) {
        Err(e) if added(&e) => Ok(e.to_string()),
        other => other.map(|()| panic!("every shard was changed")),
    });
    assert!(!e.contains("shard 1 (") && !e.contains("catalog ("), "{e}");
    assert_eq!(number(&a), 5);
    // (Committed by the others, it may have yet to reach node b.)
    let changed = || ["P", "Q"].iter().all(|db| voters(db) == [2, 3, 5]);
    wait_long("the catalogs without the lost number", changed, || said(&[&a, &b, &c]));
    let m = cluster(&b).membership();
    assert!(m.shards[1].contains(&5), "{m:?}");
    let shard_1 = |db: &str| {
        let model = b.get(db).unwrap().model();
        (0..6).map(|k| format!("K{k}")).find(|k| model.cube(k).unwrap().shard() == 1).unwrap()
    };
    for db in ["P", "Q"] {
        wait_long("the database served", || closed(&a, db).is_none(), || said(&[&a, &b, &c]));
        let cube = shard_1(db);
        write(&a, db, &cube, 8.0);
        let has = || own_cell(&a, db, &cube) == Some(CellValue::Number(8.0));
        wait_long("the cells of shard 1 on the node added", has, || said(&[&a, &b, &c]));
    }
    [a, b, c].into_iter().for_each(stopped);
}

/// A request that looks for a group's leader ends as its node stops: it holds
/// the node's databases no longer than that. (It looked on for 10 s.)
#[test]
fn a_node_that_stops_looks_for_no_leader() {
    let (_nodes, mut running) = founded(&["a", "b", "c"], &["a", "b", "c"]);
    let a = running.remove(0);
    running.into_iter().for_each(stopped);
    let through = cluster(&a).clone();
    wait_long("no leader", || !led(&[&a], "P"), || said(&[&a]));
    let left = without_node(&through.membership(), 3);
    let asked = std::thread::spawn(move || through.change_group("P", None, left.nodes, false).unwrap_err());
    std::thread::sleep(Duration::from_millis(300));
    let began = Instant::now();
    stopped(a);
    asked.join().unwrap();
    assert!(began.elapsed() < ROUTE_TIMEOUT / 2, "{:?}", began.elapsed());
}

/// Three nodes, shard 0 on nodes a and b with cube K0 in it and led by node
/// a, and a membership recorded that places it on `on`: node c, where it is
/// to have the shard, has caught up with it.
fn shard_0_to_go(on: &[NodeId]) -> (Nodes, [Node; 3], Raft, ClusterMembership) {
    let nodes = Nodes::new(&["a", "b", "c"], 2);
    let list = ["a", "b", "c"];
    let all = list.map(|me| nodes.start(me, &list));
    wait_led(&all.iter().collect::<Vec<_>>());
    model(&all[0], "P", 3);
    let k0 = all[0].get("P").unwrap().model().cube("K0").unwrap().shard();
    assert_eq!((k0, &cluster(&all[0]).membership().shards[0]), (0, &vec![1, 2]));
    let raft = cluster(&all[0]).raft("P", Some(0)).unwrap();
    wait_long("node a to lead shard 0", || cluster(&all[0]).is_leader(&raft), || said(&all.iter().collect::<Vec<_>>()));
    // (Node b would shut its member down once it was left out.)
    cluster(&all[1]).hold_retirement(true);
    let mut m = raised(&cluster(&all[0]).membership());
    m.shards[0] = on.to_vec();
    let db = all[0].get("P").unwrap();
    assert!(again(|| cluster(&all[0]).propose_nodes(db, &m)));
    if on.contains(&3) {
        let placed = || cluster(&all[2]).membership() == m;
        wait_long("the shard placed on node c", placed, || said(&all.iter().collect::<Vec<_>>()));
        let r = raft.clone();
        cluster(&all[0]).run(async move { r.add_learner(3, BasicNode::default(), true).await }).unwrap().unwrap();
    }
    (nodes, all, raft, m)
}

/// The voters of a node's member of shard 0, committed or not.
fn voters_of_0(node: &Node) -> Vec<BTreeSet<NodeId>> {
    let raft = cluster(node).raft("P", Some(0)).unwrap();
    let m = raft.metrics();
    let m = m.borrow_watched();
    m.membership_config.membership().get_joint_config().clone()
}

/// A group of two that changes its members, to one of the two, to one of them
/// and a third, or to all three, goes by nothing that the node it leaves, or
/// puts beside a third, has not in its log: neither the change nor a write is
/// committed while that one takes nothing. Its log then says that the group
/// may go on without it. (The consensus library made each of these changes in
/// one entry, committed without that node, whose log said for good that the
/// group was the two of them: alone, it would have gone on from before the
/// writes made since.)
#[test]
fn a_group_of_two_that_changes_a_member_tells_the_one_it_leaves() {
    for (on, half) in [(&[1][..], false), (&[1, 3], false), (&[1, 2, 3], false), (&[1, 2, 3], true)] {
        let (_nodes, all, raft, m) = shard_0_to_go(on);
        let [a, b, _c] = &all;
        if half {
            // (A change to node b alone was left halfway before.)
            let voters = vec![BTreeSet::from([1, 2]), BTreeSet::from([2])];
            let (r, both) = (raft.clone(), openraft::Membership::new_with_defaults(voters, [1, 2, 3]));
            let step = async move { r.append_membership(both, openraft::EntryPayload::Blank, []).await };
            cluster(a).run(step).unwrap().unwrap();
        }
        let at = || {
            let m = raft.metrics();
            let m = m.borrow_watched();
            (m.last_applied, m.last_applied.map(|l| l.index) == m.last_log_index)
        };
        let placed: Vec<MemberNode> = on.iter().map(|id| m.node(*id).unwrap().clone()).collect();
        // (Node c is caught up first, for which the group needs node b.)
        cluster(a).hold_adding(Some(AddStep::Voters));
        std::thread::scope(|s| {
            let change = s.spawn(|| cluster(a).change_group_local("P", Some(0), &placed, false, 0));
            std::thread::sleep(Duration::from_millis(1000));
            wait_long("what was logged to be applied", || at().1, || said(&all.iter().collect::<Vec<_>>()));
            let before = at().0;
            cluster(b).hold_messages(Some(0), true);
            cluster(a).hold_adding(None);
            let write = s.spawn(|| a.get("P").unwrap().write_cell("K0", &["x".into(), "x".into()], 8.0));
            std::thread::sleep(Duration::from_millis(1500));
            let made = (change.is_finished(), write.is_finished());
            let applied = at().0;
            cluster(b).hold_messages(Some(0), false);
            let (changed, written) = (change.join().unwrap(), write.join().unwrap());
            assert_eq!((made, applied), ((false, false), before), "{on:?} {half}: committed without node b");
            assert!(matches!(changed, Ok(Msg::Members { changed: true })), "{on:?}: {changed:?}");
            written.unwrap();
        });
        let (old, new) = (BTreeSet::from([1, 2]), on.iter().copied().collect::<BTreeSet<_>>());
        assert_eq!(voters_of_0(a), std::slice::from_ref(&new), "{on:?}");
        let knows = || match on.contains(&2) {
            true => voters_of_0(b) == std::slice::from_ref(&new),
            false => voters_of_0(b) == [old.clone(), new.clone()],
        };
        wait_long("the change in node b's log", knows, || said(&all.iter().collect::<Vec<_>>()));
        cluster(b).hold_retirement(false);
        all.into_iter().for_each(stopped);
    }
}

/// A change of members that stopped between its two entries, as its leader
/// did, is ended by the request sent again.
#[test]
fn a_change_of_members_that_stopped_between_its_entries_is_ended() {
    let (nodes, [a, b, c], raft, _) = shard_0_to_go(&[1, 3]);
    let both = vec![BTreeSet::from([1, 2]), BTreeSet::from([1, 3])];
    let voters = both.clone();
    let half = openraft::Membership::new_with_defaults(voters, [1, 2, 3]);
    let r = raft.clone();
    let step = async move { r.append_membership(half, openraft::EntryPayload::Blank, []).await };
    cluster(&a).run(step).unwrap().unwrap();
    assert_eq!(voters_of_0(&a), both);
    drop(raft);
    stopped(a);
    let a = nodes.start("a", &["a", "b", "c"]);
    wait_led(&[&a, &b, &c]);
    let at = address(&nodes, "c");
    again(|| cluster(&b).add_node("c", &at));
    assert_eq!(voters_of_0(&a), [BTreeSet::from([1, 3])]);
    write(&b, "P", "K0", 8.0);
    wait_cell(&[&a, &c], "K0", 8.0);
    cluster(&b).hold_retirement(false);
    [a, b, c].into_iter().for_each(stopped);
}
