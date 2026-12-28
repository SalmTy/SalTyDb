//! A declaration that a node is lost, sent twice at once, answered late or not
//! at all, or made with other nodes missing: what is said of it is so.

use super::founding_tests::*;
use super::lost_tests::*;
use super::number_tests::stopped;
use super::*;
use serde_json::Value;

const LONGER: &str = "b is lost for good and the last changes may be missing";

/// The same request through two nodes at once, as after a client that gave
/// up: one declaration comes of it, and every shard has two copies. Told once
/// more to go on alone, by a request that took long, a shard that has its new
/// second copy keeps it: neither its members nor its leader change.
#[test]
fn a_request_that_comes_late_undoes_no_repair() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    lose(all.remove(1));
    let [a, c] = &all[..] else { unreachable!() };
    std::thread::scope(|s| {
        for n in [a, c] {
            s.spawn(move || again(|| declare(n, 2, SENTENCE).map_err(|e| io_err(e.message))));
        }
    });
    two_copies_each(&[a, c], &["P"], &[1, 3]);
    let lost = cluster(a).membership().lost;
    assert_eq!(lost.len(), 1, "{lost:?}");
    wait_long("the copies level", || groups_at(a) == groups_at(c), || said(&[a, c]));
    let before = groups_at(a);
    cluster(a).go_on_alone("P", Some(0), &lost[0], (false, &[]), "admin").unwrap();
    assert_eq!(groups_at(a), before, "the shard was made to go on alone once more");
    wait_cells(&[a, c], "P", 7.0);
    all.into_iter().for_each(stopped);
}

/// The catalog's leader does not confirm in time that it recorded the loss:
/// that is said, and not that nothing was changed. It is recorded in the end,
/// and the same request again finishes.
#[test]
fn a_record_that_is_not_confirmed_is_said_to_be_open() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    lose(all.remove(1));
    let leads = |n: &Node| cluster(n).leading("P", None).is_ok();
    wait_long("a leader of the catalog", || all.iter().any(leads), || said(&all.iter().collect::<Vec<_>>()));
    let (leader, other) = if leads(&all[0]) { (&all[0], &all[1]) } else { (&all[1], &all[0]) };
    // (The other takes nothing from then on, and calls no election.)
    let silent = cluster(other).clone();
    cluster(leader).first_before(LossStep::Record, move || {
        silent.hold("P", None, true).unwrap();
        silent.hold_messages(None, true);
    });
    let e = declare(leader, 2, SENTENCE).unwrap_err();
    assert_eq!(e.status, 503, "{}", e.message);
    assert!(e.message.starts_with("Whether node b (number 2) was declared lost"), "{}", e.message);
    assert!(e.message.contains("do not start node b. Send the same request again"), "{}", e.message);
    cluster(other).hold_messages(None, false);
    cluster(other).hold("P", None, false).unwrap();
    wait_long("the number barred", || all.iter().all(|n| cluster(n).is_lost(2)), || said(&[leader, other]));
    again(|| declare(other, 2, SENTENCE).map_err(|e| io_err(e.message)));
    two_copies_each(&[leader, other], &["P"], &[1, 3]);
    all.into_iter().for_each(stopped);
}

/// The loss is recorded, and the node that was asked has yet to hear so: it
/// asks the others before it answers, and says that the number is barred.
#[test]
fn a_record_only_the_others_know_of_counts() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    lose(all.remove(1));
    let leads = |n: &Node| cluster(n).leading("P", None).is_ok();
    wait_long("a leader of the catalog", || all.iter().any(leads), || said(&all.iter().collect::<Vec<_>>()));
    let (leader, other) = if leads(&all[0]) { (&all[0], &all[1]) } else { (&all[1], &all[0]) };
    cluster(other).hold_catalog_commits(true);
    if let Err(e) = declare(other, 2, SENTENCE) {
        assert!(cluster(leader).is_lost(2) && !cluster(other).is_lost(2), "{}", e.message);
        assert!(e.message.starts_with("Node b (number 2) is declared lost and barred for good"), "{}", e.message);
    } else {
        panic!("done, with a node that knows nothing of it");
    }
    cluster(other).hold_catalog_commits(false);
    again(|| declare(other, 2, SENTENCE).map_err(|e| io_err(e.message)));
    two_copies_each(&[leader, other], &["P"], &[1, 3]);
    all.into_iter().for_each(stopped);
}

/// In a cluster of two the bar is written into one database's folder and not
/// into the next: the number is barred, which is said, and it stays so. Where
/// not even the first could be written nothing was changed.
#[test]
fn a_bar_that_only_one_folder_took_is_one() {
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &["P", "Q"]);
    lose(all.pop().unwrap());
    let a = all.pop().unwrap();
    // (The file is written under this name first.)
    let blocks = |db: &str| nodes.folder("a", db).join("raft").join("node.tmp");
    std::fs::create_dir(blocks("P")).unwrap();
    let e = declare(&a, 2, SENTENCE).unwrap_err();
    assert!(e.status == 503 && e.message.starts_with("Nothing was changed. P/catalog: "), "{}", e.message);
    assert!(!cluster(&a).is_lost(2));
    std::fs::remove_dir(blocks("P")).unwrap();
    std::fs::create_dir(blocks("Q")).unwrap();
    let e = declare(&a, 2, SENTENCE).unwrap_err();
    assert!(e.message.starts_with("Node b (number 2) is declared lost and barred for good, but"), "{}", e.message);
    assert!(e.message.contains("Q/catalog"), "{}", e.message);
    assert!(cluster(&a).is_lost(2), "barred in a folder, and not in force");
    std::fs::remove_dir(blocks("Q")).unwrap();
    let done = declare(&a, 2, SENTENCE).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(done["Done"], Value::Bool(true), "{done}");
    wait_served(&[&a], &["P", "Q"]);
    stopped(a);
}

/// A copy that comes into doubt once the number is barred goes on all the
/// same, as there is no other: the answer says what may be missing.
#[test]
fn what_may_be_missing_is_said_though_the_number_is_barred() {
    let (nodes, mut all) = cluster_of(&["a", "b", "c"], 2, &["P"]);
    lose(all.remove(1));
    let (c, a) = (all.pop().unwrap(), all.pop().unwrap());
    cluster(&c).stop_before(Some(LossStep::Shards));
    let e = declare(&c, 2, SENTENCE).unwrap_err();
    assert!(e.message.contains("barred for good") && !e.message.contains("may lack"), "{}", e.message);
    cluster(&c).stop_before(None);
    stopped(a);
    let a = begin(&nodes, "a", &["a", "b", "c"], &["P"]);
    wait_long("the bar on node a", || cluster(&a).is_lost(2), || said(&[&a, &c]));
    let record = cluster(&a).lost_nodes()[0].clone();
    let e = cluster(&a).go_on_alone("P", Some(0), &record, (false, &[]), "admin").unwrap_err().to_string();
    assert!(e.contains("it may lack the last changes that were acknowledged"), "{e}");
    let told = again(|| preview(&c, "b").map_err(|e| io_err(e.message)));
    assert_eq!(told["Send"]["Confirm"], LONGER, "{told}");
    let done = again(|| declare(&c, 2, SENTENCE).map_err(|e| io_err(e.message)));
    let warned = done["Warnings"].to_string();
    assert!(warned.contains("P/shard 0: the copy on node a may lack the last changes"), "{done}");
    assert!(warned.contains("It went on with that copy"), "{done}");
    [a, c].into_iter().for_each(stopped);
}

/// The number is barred, and then the node with the only copy left of a shard
/// is stopped, or that copy stops with an error: the same request again says
/// which node is to be started, and finishes once it is. (It said each time that
/// no copy was found, or that the shard counted the lost node still, and to send
/// it again to finish.)
#[test]
fn what_keeps_a_group_from_going_on_is_said_though_the_number_is_barred() {
    let (nodes, mut all) = cluster_of(&["a", "b", "c", "d"], 2, &["P"]);
    lose(all.remove(1));
    let (d, c, a) = (all.pop().unwrap(), all.pop().unwrap(), all.pop().unwrap());
    cluster(&a).stop_before(Some(LossStep::Shards));
    let e = declare(&a, 2, SENTENCE).unwrap_err();
    assert!(e.message.contains("barred for good"), "{}", e.message);
    cluster(&a).stop_before(None);
    // (Of the shard on nodes b and c.)
    let shard = cluster(&c)
        .copies_here()
        .copies
        .into_iter()
        .find(|k| k.voters.iter().any(|v| v.contains(&2)) && k.group.is_some())
        .and_then(|k| k.group)
        .unwrap();
    let raft = cluster(&c).raft("P", Some(shard)).unwrap();
    cluster(&c).run(async move { raft.shutdown().await }).unwrap().unwrap();
    let asked = || declare(&a, 2, SENTENCE).expect_err("a shard that cannot go on").message;
    let e = asked();
    let name = format!("P/shard {shard}");
    assert!(e.contains(&format!("{name} (the copy on node c has stopped")) && e.contains("start node c again"), "{e}");
    assert!(e.contains("Once that is mended, send the same request again"), "{e}");
    let told = preview(&a, "b").unwrap()["Warnings"].to_string();
    assert!(told.contains(&format!("{name} cannot go on: the copy on node c has stopped")), "{told}");
    stopped(c);
    let e = asked();
    assert!(e.contains(&name) && e.contains("Start node c (number 3) first. Once that is mended"), "{e}");
    let c = begin(&nodes, "c", &["a", "b", "c", "d"], &["P"]);
    again(|| declare(&a, 2, SENTENCE).map_err(|e| io_err(e.message)));
    wait_cells(&[&a, &c, &d], "P", 7.0);
    [a, c, d].into_iter().for_each(stopped);
}

/// A node left with one of two copies of many groups it led: none is shown as
/// led, by it or by the node that is gone, and it tells of all its copies in
/// the time one of them takes. One that answers and is late with that is not
/// taken for gone.
#[test]
fn groups_that_stand_still_are_shown_so_and_told_of_at_once() {
    let dbs = ["P", "Q", "R", "S"];
    let (_nodes, mut all) = cluster_of(&["a", "b"], 2, &dbs);
    let groups = |n: &Node, db: &str| cluster(n).status(db)["Groups"].as_array().unwrap().clone();
    let led = |n: &Node| dbs.iter().flat_map(|db| groups(n, db)).filter(|g| g["LedHere"] == true).count();
    wait_long(
        "every group shown as led",
        || dbs.iter().all(|db| all.iter().all(|n| groups(n, db).iter().all(|g| g["Leader"].is_string()))),
        || said(&all.iter().collect::<Vec<_>>()),
    );
    let (one, other) = if led(&all[0]) >= led(&all[1]) { (0, 1) } else { (1, 0) };
    let many = led(&all[one]);
    assert!(many >= 6, "{many} of 12");
    {
        // (Told by all but the other, which is there.)
        let (n, other) = (cluster(&all[one]), cluster(&all[other]));
        let m = n.membership();
        let told = [(n.me(), n.copies_here())].into();
        let l = lost::Lost { id: 99, name: "x".into() };
        let e = n.everyone_answers(&l, &m, &told).unwrap_err().message;
        let name = &other.config().node_id;
        assert!(e.contains(&format!("Node {name} answers, and has not told in time")), "{e}");
        assert!(!e.contains("RemoveNode"), "{e}");
    }
    let gone = all.remove(other);
    let left = all.pop().unwrap();
    lose(gone);
    for db in dbs {
        for g in groups(&left, db) {
            assert!(g["Leader"].is_null() && g["LedHere"] == false, "{g}");
            assert_eq!(g["Voters"].as_array().unwrap().len(), 2, "{g}");
        }
    }
    let began = Instant::now();
    let copies = cluster(&left).copies_here().copies;
    let took = began.elapsed();
    assert!(copies.len() == 12 && copies.iter().all(|c| !c.leads), "{copies:?}");
    // (600 ms for each of them.)
    assert!(took < Duration::from_millis(600) * many as u32 / 2, "{took:?} for {many} groups");
    let (name, number) = if other == 0 { ("a", 1) } else { ("b", 2) };
    let sentence = format!("{name} is lost for good");
    cluster(&left).declare_lost(&ask(name, Some(number), Some(&sentence))).unwrap_or_else(|e| panic!("{}", e.message));
    for db in dbs {
        for g in groups(&left, db) {
            assert_eq!(g["Leader"], cluster(&left).config().node_id.as_str(), "{g}");
            assert_eq!(g["LedHere"], true, "{g}");
        }
    }
    stopped(left);
}

/// Two of five nodes are gone, neither of which shares a shard with the other:
/// one is removed, the other declared lost. That request is done with, though
/// the shards of the first stand still, and says what they wait for. Declared
/// lost too, those go on.
#[test]
fn shards_that_wait_for_another_node_do_not_keep_a_request_open() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c", "d", "e"], 2, &["P"]);
    assert_eq!(cluster(&all[0]).membership().shards.len(), 5);
    let (d, b) = (all.remove(3), all.remove(1));
    stopped(d);
    lose(b);
    let refs: Vec<&Node> = all.iter().collect();
    let catalog = || refs.iter().any(|n| cluster(n).leading("P", None).is_ok());
    wait_long("a leader of the catalog", catalog, || said(&refs));
    let e = declare(refs[0], 2, SENTENCE).unwrap_err().message;
    assert!(e.contains("Node d does not answer") && e.contains("remove it first (RemoveNode)"), "{e}");
    let e = again(|| match cluster(refs[0]).remove_node("d") {
        Err(e) if e.to_string().contains("P/shard ") => Ok(e.to_string()),
        Err(e) => Err(e),
        Ok(()) => panic!("two shards cannot be changed"),
    });
    assert!(e.contains("DeclareNodeLost"), "{e}");
    let done = declare(refs[0], 2, SENTENCE).unwrap_or_else(|e| panic!("{}", e.message));
    let warned = done["Warnings"].to_string();
    assert!(warned.contains("P/shard 2, P/shard 3 stand still for another reason: node d (number 4)"), "{done}");
    let d = ask("d", Some(4), Some("d is lost for good"));
    let done = cluster(refs[1]).declare_lost(&d).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(!done["Warnings"].to_string().contains("another reason"), "{done}");
    wait_served(&refs, &["P"]);
    let read = |k: &str| refs[0].get("P").unwrap().read_cell(k, &["x".into(), "x".into()]);
    (0..3).for_each(|k| assert_eq!(again(|| read(&format!("K{k}"))), CellValue::Number(7.0)));
    all.into_iter().for_each(stopped);
}
