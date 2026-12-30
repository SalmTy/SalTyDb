//! A node declared lost for good: the groups go on with the copy left, nothing
//! that was acknowledged is gone, and the node takes part in nothing any more
//! if it does turn up.

use super::founding_tests::*;
use super::number_tests::{started, stopped};
use super::*;
use serde_json::Value;
use std::sync::atomic::AtomicU64;

pub(super) type Node = Arc<Registry>;

pub(super) const SENTENCE: &str = "b is lost for good";

/// Nodes of this list, each with these databases, that look for a lost one for
/// a moment only.
pub(super) fn begin(nodes: &Nodes, me: &str, list: &[&str], databases: &[&str]) -> Node {
    let node = started(&nodes.listing(me, list, "a", databases));
    cluster(&node).look_for_only(Some(Duration::from_millis(300)));
    node
}

/// A node is lost: stopped, and not heard any more.
pub(super) fn lose(node: Node) {
    stopped(node);
    std::thread::sleep(Duration::from_millis(1100));
}

pub(super) fn wait_served(all: &[&Node], databases: &[&str]) {
    for db in databases {
        wait_long("a leader of every group", || led(all, db), || said(all));
    }
}

/// A cluster of these nodes, with `replicas` copies of each shard and cubes
/// K0 to K2 in each database (7 in each).
pub(super) fn cluster_of(list: &[&'static str], replicas: u32, databases: &[&str]) -> (Nodes, Vec<Node>) {
    let nodes = Nodes::new(list, replicas);
    let all: Vec<Node> = list.iter().map(|me| begin(&nodes, me, list, databases)).collect();
    wait_served(&all.iter().collect::<Vec<_>>(), databases);
    for db in databases {
        model(&all[0], db, 3);
    }
    let whole = |n: &Node| databases.iter().all(|db| closed(n, db).is_none());
    wait_long("every node to have the model", || all.iter().all(whole), || said(&all.iter().collect::<Vec<_>>()));
    (nodes, all)
}

pub(super) fn ask(id: &str, number: Option<u64>, confirm: Option<&str>) -> Declare {
    Declare { id: id.into(), number, confirm: confirm.map(String::from), user: "admin".into() }
}

pub(super) fn declare(through: &Node, number: u64, confirm: &str) -> std::result::Result<Value, NotDone> {
    cluster(through).declare_lost(&ask("b", Some(number), Some(confirm)))
}

pub(super) fn preview(through: &Node, id: &str) -> std::result::Result<Value, NotDone> {
    cluster(through).declare_lost(&ask(id, None, None))
}

/// Why a request was refused, with this status, and nothing changed: neither
/// the cluster's record nor any group's term or log on these nodes.
#[track_caller]
pub(super) fn refused(nodes: &[&Node], status: u16, ask: impl Fn() -> std::result::Result<Value, NotDone>) -> String {
    let at = || nodes.iter().map(|n| (cluster(n).membership(), groups_at(n))).collect::<Vec<_>>();
    let before = at();
    let e = ask().expect_err("a request that is to be refused");
    assert_eq!(e.status, status, "{}", e.message);
    assert_eq!(at(), before, "something was changed: {}", e.message);
    if status != 404 {
        assert!(e.message.starts_with("Nothing was changed. "), "{}", e.message);
    }
    e.message
}

/// The term, the last entry and the voters of each group's member here.
pub(super) fn groups_at(node: &Node) -> BTreeMap<(String, Group), (u64, Option<LogId>, Vec<BTreeSet<NodeId>>)> {
    let copies = cluster(node).copies_here().copies.into_iter();
    copies
        .map(|c| {
            let term = cluster(node).raft(&c.db, c.group).map_or(0, |r| r.metrics().borrow_watched().current_term);
            ((c.db, c.group), (term, c.last, c.voters))
        })
        .collect()
}

pub(super) fn groups_of(answer: &Value) -> Vec<(String, String, String, Option<String>)> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let of =
        |g: &Value| (text(&g["Database"]), text(&g["Group"]), text(&g["Then"]), g["Copy"].as_str().map(String::from));
    answer["Groups"].as_array().unwrap().iter().map(of).collect()
}

pub(super) fn cell(node: &Node, db: &str, cube: &str) -> Option<CellValue> {
    own_cell(node, db, cube)
}

pub(super) fn wait_cells(nodes: &[&Node], db: &str, value: f64) {
    let has = |n: &&Node, k: &String| {
        let model = n.get(db).unwrap().model();
        let shard = model.cube(k).unwrap().shard();
        let placed = cluster(n).membership().shards[shard as usize].contains(&cluster(n).me());
        !placed || cell(n, db, k) == Some(CellValue::Number(value))
    };
    let all = || nodes.iter().all(|n| (0..3).all(|k| has(n, &format!("K{k}"))));
    wait_long(&format!("{value} in every cube of {db}"), all, || said(nodes));
}

/// Adds a node, asked again while the cluster is busy.
pub(super) fn add(nodes: &Nodes, through: &Node, me: &str) {
    let at = format!("127.0.0.1:{}", nodes.ports[me]);
    again(|| cluster(through).add_node(me, &at));
}

/// Two nodes, two databases, one of the nodes gone for good. What would be
/// done is told without changing anything; then the catalogs and the shards go
/// on with the copy left, with every change from before, and take new ones. A
/// new node of the same name and address gets a number of its own and both
/// copies agree. Then the first node is lost in its turn, and the second goes
/// on. The same request once more is answered as done and does nothing to the
/// node that has the name by then.
#[test]
fn a_cluster_of_two_goes_on_with_the_node_that_is_left() {
    let dbs = ["P", "Q"];
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &dbs);
    for db in dbs {
        write(&all[1], db, "K1", 8.0);
        let made = vec![Op::CreateDimension { name: "Late".into() }];
        again(|| all[1].get(db).unwrap().execute(made.clone()));
    }
    lose(all.pop().unwrap());
    let a = all.pop().unwrap();
    let e = a.get("P").unwrap().write_cell("K0", &["x".into(), "x".into()], 9.0).unwrap_err().to_string();
    assert!(e.contains("DeclareNodeLost"), "{e}");

    let before = groups_at(&a);
    let told = preview(&a, "b").unwrap();
    assert_eq!(groups_at(&a), before, "a preview changed something");
    assert_eq!((&told["Done"], &told["Node"]["Number"]), (&Value::Bool(false), &2.into()), "{told}");
    let all_alone: Vec<_> = dbs
        .iter()
        .flat_map(|db| {
            let shards = (0..cluster(&a).membership().shards.len()).map(|s| format!("shard {s}"));
            std::iter::once("catalog".to_string())
                .chain(shards)
                .map(move |g| (db.to_string(), g, "GoesOnAlone".to_string(), Some("a".to_string())))
        })
        .collect();
    assert_eq!(groups_of(&told), all_alone, "{told}");
    assert_eq!(told["Send"], serde_json::json!({ "Id": "b", "Number": 2, "Confirm": SENTENCE }));
    assert!(told["Warnings"].to_string().contains("Never send this to both nodes"), "{told}");
    assert!(told["Node"]["LastHeardSeconds"].as_u64().is_some_and(|s| s < 60), "{told}");
    assert!(told["NewestChange"].is_string(), "{told}");

    let done = declare(&a, 2, SENTENCE).unwrap();
    assert_eq!(done["Done"], Value::Bool(true), "{done}");
    wait_served(&[&a], &dbs);
    for db in dbs {
        // (The write answered 503 may have been made.)
        let k0 = cell(&a, db, "K0").and_then(num).unwrap();
        assert!(k0 == 7.0 || (db == "P" && k0 == 9.0), "{db}: {k0}");
        assert_eq!(cell(&a, db, "K1"), Some(CellValue::Number(8.0)), "a write that was acknowledged is gone");
        assert!(a.get(db).unwrap().model().dimension("Late").is_ok(), "a change of the model is gone");
        (0..3).for_each(|k| write(&a, db, &format!("K{k}"), 10.0));
    }
    let m = cluster(&a).membership();
    assert_eq!((m.nodes.len(), m.lost.len(), m.lost[0].id, m.lost[0].by.as_str()), (1, 1, 2, "admin"));

    // (A new disk, the same name and address.)
    std::fs::remove_dir_all(nodes.dir.path().join("b")).unwrap();
    let b = begin(&nodes, "b", &["a", "b"], &dbs);
    add(&nodes, &a, "b");
    let number = cluster(&b).me();
    assert!(number > 2, "{number}");
    for db in dbs {
        wait_long("the database on node b", || closed(&b, db).is_none(), || said(&[&a, &b]));
        wait_cells(&[&a, &b], db, 10.0);
    }
    for db in dbs {
        (0..3).for_each(|k| write(&b, db, &format!("K{k}"), 11.0));
        wait_cells(&[&a, &b], db, 11.0);
    }
    // The request of before, found in somebody's history.
    let again_ = declare(&a, 2, SENTENCE).unwrap();
    assert_eq!((&again_["Done"], groups_of(&again_).len()), (&Value::Bool(true), 0), "{again_}");
    assert!(cluster(&a).membership().node(number).is_some(), "the new node was taken for the lost one");

    // Now the first one. (Node b was never started again: no doubt.) It asked
    // for something a moment before it stopped, and is declared lost at once:
    // the look for it, of ten seconds outside the tests, outlasts the second
    // the last look goes back by. (With the tests' shorter one, the node was
    // taken to run still, where it had asked within that second.)
    cluster(&b).look_for_only(Some(Duration::from_millis(1500)));
    stopped(a);
    cluster(&b).heard_from(1, true);
    let e = refused(&[&b], 400, || cluster(&b).declare_lost(&ask("b", None, None)));
    assert!(e.contains("This is node b itself"), "{e}");
    let done = cluster(&b).declare_lost(&ask("a", Some(1), Some("a is lost for good"))).unwrap();
    assert!(done["Warnings"].to_string().contains("Cluster.CatalogNode names node a"), "{done}");
    wait_served(&[&b], &dbs);
    for db in dbs {
        (0..3).for_each(|k| assert_eq!(cell(&b, db, &format!("K{k}")), Some(CellValue::Number(11.0))));
        write(&b, db, "K0", 12.0);
    }
    stopped(b);
}

fn num(v: CellValue) -> Option<f64> {
    match v {
        CellValue::Number(n) => Some(n),
        CellValue::String(_) => None,
    }
}

/// Three nodes with two copies of each shard, one node lost, asked through the
/// one that has no copy of a shard that needs it: the copy on the other node
/// goes on, every shard has two copies again, and every write that was
/// acknowledged is there.
#[test]
fn a_cluster_of_three_has_two_copies_of_every_shard_again() {
    let dbs = ["P", "Q"];
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &dbs);
    assert_eq!(cluster(&all[0]).membership().shards, [vec![1, 2], vec![2, 3], vec![3, 1]]);
    lose(all.remove(1));
    let [a, c] = &all[..] else { unreachable!() };
    let told = preview(c, "b").unwrap();
    let of = |g: &str, then: &str, copy: Option<&str>| {
        dbs.map(|db| (db.to_string(), g.to_string(), then.to_string(), copy.map(String::from)))
    };
    let mut expected = [
        of("catalog", "GoesOnWithTheOthers", None),
        of("shard 0", "GoesOnAlone", Some("a")),
        of("shard 1", "GoesOnAlone", Some("c")),
    ]
    .concat();
    expected.sort();
    assert_eq!(groups_of(&told), expected, "{told}");
    assert!(!told["Warnings"].to_string().contains("both nodes"), "{told}");
    let done = declare(c, 2, SENTENCE).unwrap();
    assert!(!done["Warnings"].to_string().contains("second copy"), "{done}");
    two_copies_each(&[a, c], &dbs, &[1, 3]);
    for db in dbs {
        wait_cells(&[a, c], db, 7.0);
        (0..3).for_each(|k| write(a, db, &format!("K{k}"), 8.0));
        wait_cells(&[a, c], db, 8.0);
    }
    all.into_iter().for_each(stopped);
}

/// Every shard of these databases has these voters, and a leader.
#[track_caller]
pub(super) fn two_copies_each(nodes: &[&Node], dbs: &[&str], voters: &[NodeId]) {
    wait_served(nodes, dbs);
    let voters: BTreeSet<NodeId> = voters.iter().copied().collect();
    let whole = || {
        nodes.iter().all(|n| {
            let groups = groups_at(n);
            let shards = groups.iter().filter(|((_, g), _)| g.is_some());
            shards.clone().count() > 0 && shards.into_iter().all(|(_, (_, _, v))| *v == [voters.clone()])
        })
    };
    wait_long("two copies of every shard", whole, || said(nodes));
}

/// A node that was lost, removed (which makes the shards of two copies stand
/// still) and added again, empty, under its name: the shards count its number
/// of before, which nobody is any more. That number is declared lost, by name
/// alone, though every node was started again since, and a shard was placed
/// away from the copy that is left. The node of the name now is not touched.
#[test]
fn a_number_a_shard_counts_still_is_declared_lost() {
    let (nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let list = ["a", "b", "c"];
    lose(all.remove(1));
    let e = cluster(&all[0]).remove_node("b").unwrap_err().to_string();
    assert!(e.contains("P/shard 0 (") && e.contains("DeclareNodeLost"), "{e}");
    std::fs::remove_dir_all(nodes.dir.path().join("b")).unwrap();
    let b = begin(&nodes, "b", &list, &["P"]);
    let at = format!("127.0.0.1:{}", nodes.ports["b"]);
    // (Answered 503: two shards stand still.)
    let _ = cluster(&all[0]).add_node("b", &at);
    let number = cluster(&b).me();
    assert!(number > 3, "{number}");
    // Shard 0, whose copy is on node a, placed on the two others.
    let mut m = members::raised(&cluster(&all[0]).membership());
    m.shards[0] = vec![3, number];
    assert!(again(|| cluster(&all[0]).propose_nodes(all[0].get("P").unwrap(), &m)));
    wait_long("the placement everywhere", || all.iter().all(|n| cluster(n).membership() == m), || said(&[&all[0]]));
    stopped(b);
    all.into_iter().for_each(stopped);

    let all: Vec<Node> = list.iter().map(|me| begin(&nodes, me, &list, &["P"])).collect();
    let refs: Vec<&Node> = all.iter().collect();
    let catalog = || refs.iter().any(|n| cluster(n).leading("P", None).is_ok());
    wait_long("a leader of the catalog", catalog, || said(&refs));
    let told = again(|| preview(&all[1], "b").map_err(|e| io_err(e.message)));
    assert_eq!(told["Node"]["Number"], 2, "{told}");
    let alone = groups_of(&told);
    assert_eq!(alone[0], ("P".into(), "shard 0".into(), "GoesOnAlone".into(), Some("a".into())), "{told}");
    // (Started again under `SyncMode: Never`, and read from its files.)
    assert!(told["Warnings"].to_string().contains("P/shard 0: the copy on node a may lack"), "{told}");
    let sentence = told["Send"]["Confirm"].as_str().unwrap();
    declare(&all[1], 2, sentence).unwrap();
    let m = cluster(&all[1]).membership();
    assert!(m.node(number).is_some() && m.nodes.len() == 3, "{m:?}");
    wait_served(&refs, &["P"]);
    for k in 0..3 {
        let read = || all[2].get("P").unwrap().read_cell(&format!("K{k}"), &["x".into(), "x".into()]);
        assert_eq!(again(read), CellValue::Number(7.0));
    }
    let shard = cluster(&all[0]).membership().shards[0].clone();
    assert!(shard.contains(&1) && shard.len() == 2, "{shard:?}");
    all.into_iter().for_each(stopped);
}

/// The folders of a cluster's nodes, to begin from again.
struct Begun {
    nodes: Nodes,
    list: Vec<&'static str>,
    dbs: Vec<&'static str>,
}

impl Begun {
    /// A cluster whose node b is stopped, then the others.
    fn new(list: &[&'static str], dbs: &[&'static str]) -> Begun {
        let (nodes, mut all) = cluster_of(list, 2, dbs);
        lose(all.remove(1));
        all.into_iter().for_each(stopped);
        for me in list {
            adding_tests::copied(&nodes.dir.path().join(me), &nodes.dir.path().join("kept").join(me));
        }
        Begun { nodes, list: list.to_vec(), dbs: dbs.to_vec() }
    }

    fn begin(&self, me: &str) -> Node {
        begin(&self.nodes, me, &self.list, &self.dbs)
    }

    fn again(&self) {
        for me in &self.list {
            let _ = std::fs::remove_dir_all(self.nodes.dir.path().join(me));
            adding_tests::copied(&self.nodes.dir.path().join("kept").join(me), &self.nodes.dir.path().join(me));
        }
    }
}

const LONGER: &str = "b is lost for good and the last changes may be missing";

/// In a cluster of two the node left dies anywhere in the request, and the
/// lost one turns up before it is back. Before the number is barred nothing
/// has happened, and the two go on together; from then on the lost one is out,
/// and the same request again finishes, with everything there.
#[test]
fn a_declaration_that_stopped_anywhere_is_finished_by_two() {
    let begun = Begun::new(&["a", "b"], &["P", "Q"]);
    for step in [
        LossStep::LastLook,
        LossStep::Bar,
        LossStep::Write,
        LossStep::Lead,
        LossStep::Record,
        LossStep::Shards,
        LossStep::Groups,
    ] {
        begun.again();
        let a = begun.begin("a");
        cluster(&a).stop_before(Some(step));
        let made = declare(&a, 2, LONGER);
        if step == LossStep::Groups {
            // (Of two nodes nothing was left to do.)
            assert_eq!(made.unwrap()["Done"], Value::Bool(true));
            stopped(a);
            continue;
        }
        let e = made.unwrap_err();
        let barred = !matches!(step, LossStep::LastLook | LossStep::Bar);
        assert_eq!((e.status, cluster(&a).is_lost(2)), (503, barred), "{step:?}: {}", e.message);
        assert_eq!(e.message.starts_with("Nothing was changed."), !barred, "{step:?}: {}", e.message);
        assert_eq!(e.message.contains("Send the same request again to finish."), barred, "{step:?}: {}", e.message);
        stopped(a);
        let b = begun.begin("b");
        let a = begun.begin("a");
        if !barred {
            wait_served(&[&a, &b], &begun.dbs);
            assert!(!cluster(&b).is_out(), "{step:?}");
            write(&b, "P", "K0", 8.0);
            wait_cells(&[&a, &b], "Q", 7.0);
        } else {
            wait_long("node b out", || cluster(&b).is_out(), || said(&[&a, &b]));
            let done = declare(&a, 2, LONGER).unwrap_or_else(|e| panic!("{step:?}: {}", e.message));
            assert_eq!(done["Done"], Value::Bool(true), "{step:?}");
            wait_served(&[&a], &begun.dbs);
            assert_eq!(cluster(&a).membership().nodes.len(), 1);
            for db in &begun.dbs {
                (0..3)
                    .for_each(|k| assert_eq!(cell(&a, db, &format!("K{k}")), Some(CellValue::Number(7.0)), "{step:?}"));
                write(&a, db, "K0", 8.0);
            }
        }
        [b, a].into_iter().for_each(stopped);
    }
}

/// Of three nodes the one that was asked dies anywhere in the request, or the
/// one a shard goes on with, and the lost one turns up. Once the catalog has
/// recorded the loss it is out, and the same request through the other node
/// finishes.
#[test]
fn a_declaration_that_stopped_anywhere_is_finished_by_three() {
    let begun = Begun::new(&["a", "b", "c"], &["P"]);
    for step in [LossStep::Record, LossStep::Shards, LossStep::Write, LossStep::Lead, LossStep::Groups] {
        begun.again();
        let (a, c) = (begun.begin("a"), begun.begin("c"));
        let catalog = || [&a, &c].iter().any(|n| cluster(n).leading("P", None).is_ok());
        wait_long("a leader of the catalog", catalog, || said(&[&a, &c]));
        // (Shard 0's copy is on node a; node c is asked.)
        let on = if matches!(step, LossStep::Write | LossStep::Lead) { &a } else { &c };
        cluster(on).stop_before(Some(step));
        let made = declare(&c, 2, LONGER);
        let barred = step != LossStep::Record;
        assert_eq!(cluster(&c).is_lost(2), barred, "{step:?}: {made:?}");
        if step == LossStep::Lead {
            // (The member leads by itself, as the only one.)
            assert!(made.is_ok(), "{made:?}");
        } else {
            let e = made.unwrap_err();
            assert_eq!(e.status, 503, "{step:?}: {}", e.message);
            let open = if step == LossStep::Groups { "P/catalog (it counts node b still)" } else { "P/shard 0 (" };
            assert_eq!(e.message.contains(open), barred, "{step:?}: {}", e.message);
        }
        if matches!(step, LossStep::Shards | LossStep::Write) {
            let at = format!("127.0.0.1:{}", begun.nodes.ports["b"]);
            let e = cluster(&c).add_node("d", &at).unwrap_err().to_string();
            assert!(e.contains("finish declaring node b (number 2) lost first"), "{step:?}: {e}");
        }
        [a, c].into_iter().for_each(stopped);
        let (a, c) = (begun.begin("a"), begun.begin("c"));
        let b = begun.begin("b");
        if !barred {
            wait_served(&[&a, &b, &c], &["P"]);
            assert!(!cluster(&b).is_out(), "{step:?}");
        } else {
            wait_long("node b out", || cluster(&b).is_out(), || said(&[&a, &b, &c]));
            let done = || declare(&a, 2, LONGER).map_err(|e| io_err(format!("{step:?}: {}", e.message)));
            assert_eq!(again(done)["Done"], Value::Bool(true), "{step:?}");
            two_copies_each(&[&a, &c], &["P"], &[1, 3]);
            wait_cells(&[&a, &c], "P", 7.0);
        }
        [b, a, c].into_iter().for_each(stopped);
    }
}

/// A second copy that is not made in time is no failure: the answer is that it
/// is done, with a warning; the shard takes writes meanwhile, and the same
/// request again makes the copy.
#[test]
fn a_second_copy_that_takes_long_is_told_of() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    lose(all.remove(1));
    let [a, c] = &all[..] else { unreachable!() };
    cluster(c).hold_messages(Some(0), true);
    let done = declare(a, 2, SENTENCE).unwrap_or_else(|e| panic!("{}", e.message));
    let warned = done["Warnings"].to_string();
    assert!(warned.contains("The second copy of P/shard 0 is still being made: it serves"), "{done}");
    write(c, "P", "K0", 8.0);
    cluster(c).hold_messages(Some(0), false);
    let done = declare(a, 2, SENTENCE).unwrap();
    assert!(!done["Warnings"].to_string().contains("second copy"), "{done}");
    two_copies_each(&[a, c], &["P"], &[1, 3]);
    let has = || cell(c, "P", "K0") == Some(CellValue::Number(8.0));
    wait_long("the cell on the second copy", has, || said(&[a, c]));
    all.into_iter().for_each(stopped);
}

/// Writers go on through the node that is left while the other is lost and
/// declared so: every write that was acknowledged is there after, none is
/// undone, and a change of cubes on two shards is there whole or not at all.
#[test]
fn every_write_acknowledged_is_there_after_a_loss() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    let b = all.remove(1);
    let [a, c] = &all[..] else { unreachable!() };
    let over = AtomicBool::new(false);
    let shard = |k: &str| a.get("P").unwrap().model().cube(k).unwrap().shard();
    assert!(shard("K0") != shard("K1"));
    let done = [const { AtomicU64::new(0) }; 2];
    std::thread::scope(|s| {
        // (What was tried last and what was acknowledged last.)
        let writes = |node, cubes: &'static [&'static str], i: usize| {
            let node: &Node = node;
            let (db, over, done) = (node.get("P").unwrap(), &over, &done[i]);
            s.spawn(move || {
                let (mut tried, mut made, mut count) = (100.0, 0.0, 0);
                while !over.load(Ordering::Acquire) {
                    tried += 1.0;
                    let cell = |v| saltydb_core::CellWrite { coords: vec![0, 0], value: CellValue::Number(v) };
                    let of = |k: &&str| Op::WriteCells { cube: k.to_string(), cells: vec![cell(tried)] };
                    if db.execute(cubes.iter().map(of).collect()).is_ok() {
                        (made, count) = (tried, count + 1);
                        done.fetch_add(1, Ordering::AcqRel);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                (tried, made, count)
            })
        };
        let two = writes(a, &["K0", "K1"], 0);
        let one = writes(c, &["K2"], 1);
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
        declare(c, 2, SENTENCE).unwrap_or_else(|e| panic!("{}", e.message));
        more("writes after it");
        over.store(true, Ordering::Release);
        let (two, one) = (two.join().unwrap(), one.join().unwrap());
        two_copies_each(&[a, c], &["P"], &[1, 3]);
        let read = |k: &str| {
            let db = a.get("P").unwrap();
            num(again(|| db.read_cell(k, &["x".into(), "x".into()]))).unwrap()
        };
        let value = read("K0");
        assert_eq!(value, read("K1"), "half a change of two shards");
        assert!((two.1..=two.0).contains(&value) && two.2 > 5, "{value} of {two:?}");
        let value = read("K2");
        assert!((one.1..=one.0).contains(&value) && one.2 > 5, "{value} of {one:?}");
    });
    all.into_iter().for_each(stopped);
}
