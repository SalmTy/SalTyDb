//! What a declaration that a node is lost is refused for: each time nothing is
//! changed, and the answer says what can be done instead.

use super::copies::Found;
use super::founding_tests::*;
use super::lost_tests::*;
use super::number_tests::stopped;
use super::*;

const LONGER: &str = "b is lost for good and the last changes may be missing";

/// A node that is there in any way is not lost: it answers, at the recorded
/// address or at that of a list; it accepts connections and says nothing; or
/// it is cut off outwards only, or inwards only. Nor can the node asked be
/// lost, nor one there is not.
#[test]
fn a_node_of_which_anything_is_found_is_not_lost() {
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &["P"]);
    {
        let [a, b] = &all[..] else { unreachable!() };
        let both = [a, b];
        for confirm in [None, Some(SENTENCE)] {
            let number = confirm.map(|_| 2);
            let e = refused(&both, 409, || cluster(a).declare_lost(&ask("b", number, confirm)));
            assert!(e.contains(&format!("Node b answers at 127.0.0.1:{}", nodes.ports["b"])), "{e}");
            assert!(e.contains("stop it and send the request again"), "{e}");
        }
        let e = refused(&both, 400, || cluster(a).declare_lost(&ask("a", None, None)));
        assert!(e.contains("This is node a itself"), "{e}");
        let e = refused(&both, 404, || cluster(a).declare_lost(&ask("z", None, None)));
        assert_eq!(e, "Node 'z' not found.");
        let e = refused(&both, 409, || cluster(a).declare_lost(&ask("b", Some(1), Some(SENTENCE))));
        assert!(e.contains("Number 1 is not node b."), "{e}");
        // (One change of the nodes at a time.)
        let _one = cluster(a).reshaping.lock();
        let e = refused(&both, 409, || declare(a, 2, SENTENCE));
        assert!(e.contains("Another change of the nodes is running"), "{e}");
    }
    lose(all.pop().unwrap());
    let a = all.pop().unwrap();
    let at = ("127.0.0.1", nodes.ports["b"]);
    // Something that takes connections and says nothing, or closes them.
    for closes in [false, true] {
        let frozen = TcpListener::bind(at).unwrap();
        frozen.set_nonblocking(true).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let over = done.clone();
        let holds = std::thread::spawn(move || {
            let mut held = Vec::new();
            while !over.load(Ordering::Acquire) {
                match frozen.accept() {
                    Ok(s) if !closes => held.push(s),
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        let e = refused(&[&a], 409, || declare(&a, 2, SENTENCE));
        assert!(e.contains("Something answers at") && e.contains("It may be node b: stop it"), "closes {closes}: {e}");
        done.store(true, Ordering::Release);
        holds.join().unwrap();
    }
    // It asks and is not reached: heard while it is looked for.
    let over = AtomicBool::new(false);
    std::thread::scope(|s| {
        cluster(&a).look_for_only(Some(Duration::from_secs(2)));
        let hears = s.spawn(|| {
            while !over.load(Ordering::Acquire) {
                cluster(&a).heard_from(2, true);
                std::thread::sleep(Duration::from_millis(400));
            }
        });
        let e = declare(&a, 2, SENTENCE);
        over.store(true, Ordering::Release);
        let e = e.unwrap_err().message;
        assert!(e.contains("Node b sent a request to node a") && e.contains("cut off from some nodes"), "{e}");
        hears.join().unwrap();
    });
    // Another node, or one without a number, is not it.
    let b = Cluster::open(nodes.listing("b", &["a", "b"], "a", &["P"]).cluster.unwrap(), HashMap::new());
    let listener = TcpListener::bind(at).unwrap();
    std::thread::spawn(move || {
        while let Ok((s, _)) = listener.accept() {
            let mut s = Wire::Plain(s);
            if admit(&mut s, &b, Instant::now() + HANDSHAKE_DEADLINE).is_none() {
                continue;
            }
            if let Ok(Msg::Number) = read_msg(&mut s) {
                let _ = write_msg(&mut s, &b.number_is());
            }
        }
    });
    let found = cluster(&a).look_for(2, "b", &[format!("127.0.0.1:{}", at.1)], Duration::ZERO);
    assert!(!matches!(found, Some(Found::Answers(_) | Found::Something(..))), "{found:?}");
    stopped(a);
}

/// The lost node is back in the moment between the look and the change: the
/// member that was to go on alone looks once more before it bars the number.
/// A term is used and nothing else: both go on.
#[test]
fn a_node_that_is_back_at_the_last_moment_is_not_lost() {
    let (_nodes, all) = cluster_of(&["a", "b"], 2, &["P"]);
    let [a, b] = &all[..] else { unreachable!() };
    let record = LostNode {
        id: 2,
        name: "b".into(),
        address: cluster(a).membership().node(2).unwrap().address.clone(),
        declared_ms: 1,
        by: "admin".into(),
        mark: 1,
    };
    let e = cluster(a).go_on_alone("P", None, &record, (true, &[]), "admin").unwrap_err().to_string();
    assert!(e.contains("node b is there"), "{e}");
    assert!(!cluster(a).is_lost(2) && !cluster(b).is_out());
    // (A shard goes on alone by the catalog's word only.)
    let e = cluster(a).go_on_alone("P", Some(0), &record, (true, &[]), "admin").unwrap_err().to_string();
    assert!(e.contains("does not say yet that node b is lost"), "{e}");
    wait_served(&[a, b], &["P"]);
    (0..3).for_each(|k| write(b, "P", &format!("K{k}"), 8.0));
    wait_cells(&[a, b], "P", 8.0);
    assert_eq!(groups_at(a).values().map(|g| g.2.clone()).collect::<Vec<_>>(), vec![vec![BTreeSet::from([1, 2])]; 3]);
    all.into_iter().for_each(stopped);
}

/// Where every group has a majority without the node it is removed as any
/// other; and a group most of whose copies are gone, or whose only copy was
/// there, does not go on.
#[test]
fn a_group_that_needs_nothing_or_has_too_little_is_told_so() {
    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 3, &["P"]);
    lose(all.remove(1));
    wait_served(&[&all[0], &all[1]], &["P"]);
    let e = refused(&[&all[0], &all[1]], 409, || declare(&all[0], 2, SENTENCE));
    assert!(e.contains("Every group still has a majority without node b: remove it with RemoveNode."), "{e}");
    // Two of three.
    lose(all.pop().unwrap());
    let a = all.pop().unwrap();
    let e = refused(&[&a], 409, || declare(&a, 2, SENTENCE));
    assert!(e.contains("Node c does not answer") && e.contains("Start node b or node c."), "{e}");
    assert!(!e.contains("RemoveNode"), "{e}");
    stopped(a);

    let (_nodes, mut all) = cluster_of(&["a", "b", "c"], 1, &["P"]);
    lose(all.remove(1));
    let e = refused(&[&all[0], &all[1]], 409, || declare(&all[0], 2, SENTENCE));
    assert!(e.contains("P/shard 1 cannot go on: node b had its only copy."), "{e}");
    assert!(e.contains("restore the whole cluster from copies of its data folders"), "{e}");
    all.into_iter().for_each(stopped);
}

/// A copy that may lack the last changes it acknowledged goes on with the
/// longer sentence only: after a restart where it was written under `SyncMode:
/// Never`, whatever the mode is by then, and where the end of its log was
/// damaged and cut away. Once a leader has found it level since, there is no
/// doubt any more.
#[test]
fn a_copy_that_may_lack_something_needs_the_longer_sentence() {
    let (nodes, mut all) = cluster_of(&["a", "b"], 2, &["P"]);
    let list = ["a", "b"];
    let synced = |me: &str| {
        let mut cfg = nodes.listing(me, &list, "a", &["P"]);
        cfg.databases[0].storage.sync_mode = saltydb_core::config::SyncMode::Always;
        let node = super::number_tests::started(&cfg);
        cluster(&node).look_for_only(Some(Duration::from_millis(300)));
        node
    };
    stopped(all.pop().unwrap());
    stopped(all.pop().unwrap());
    let a = begin(&nodes, "a", &list, &["P"]);
    let told = preview(&a, "b").unwrap();
    assert_eq!(told["Send"]["Confirm"], LONGER);
    assert!(
        told["Warnings"].to_string().contains("under Storage.SyncMode Never, and node a was started again"),
        "{told}"
    );
    let e = refused(&[&a], 409, || declare(&a, 2, SENTENCE));
    assert!(e.contains("cannot go on: the copy on node a may lack the last changes"), "{e}");
    // (Level with node b, and written unsynced on: the next start is in doubt
    // again.)
    let sure = |n: &Node| cluster(n).copies_here().copies.iter().all(|c| c.doubt.is_none());
    let b = begin(&nodes, "b", &list, &["P"]);
    wait_long("no doubt", || sure(&a) && sure(&b), || said(&[&a, &b]));
    stopped(b);
    stopped(a);
    let a = begin(&nodes, "a", &list, &["P"]);
    assert_eq!(preview(&a, "b").unwrap()["Send"]["Confirm"], LONGER);
    stopped(a);
    // (What was written unsynced is so in the mode of now too, start after
    // start. It was gone without a word where the mode was changed first.)
    for _ in 0..2 {
        let a = synced("a");
        assert_eq!(preview(&a, "b").unwrap()["Send"]["Confirm"], LONGER);
        stopped(a);
    }
    // Synced since, and level with node b: nothing is missing after a restart.
    let (a, b) = (synced("a"), synced("b"));
    wait_served(&[&a, &b], &["P"]);
    wait_long("no doubt", || sure(&a) && sure(&b), || said(&[&a, &b]));
    stopped(b);
    stopped(a);
    let a = synced("a");
    assert_eq!(preview(&a, "b").unwrap()["Send"]["Confirm"], SENTENCE);
    stopped(a);
    // The end of a log damaged.
    let log = nodes.folder("a", "P").join("raft").join("shard-0").join("raft.log");
    let whole = std::fs::read(&log).unwrap();
    std::fs::write(&log, [&whole[..], &[77, 0, 0, 0, 1, 2, 3, 4, 5]].concat()).unwrap();
    let a = synced("a");
    assert_eq!(std::fs::read(&log).unwrap(), whole, "the damaged end is not cut");
    let e = refused(&[&a], 409, || declare(&a, 2, SENTENCE));
    assert!(e.contains("P/shard 0 cannot go on") && e.contains("the end of its log was damaged and cut away"), "{e}");
    stopped(a);
    // (It is not forgotten by another start.)
    let a = synced("a");
    assert_eq!(preview(&a, "b").unwrap()["Send"]["Confirm"], LONGER);
    // Level with node b again.
    let b = synced("b");
    wait_served(&[&a, &b], &["P"]);
    write(&b, "P", "K0", 8.0);
    wait_long("no doubt", || cluster(&a).copies_here().copies.iter().all(|c| c.doubt.is_none()), || said(&[&a, &b]));
    assert!(!log.with_file_name("cut").exists());
    stopped(b);
    let e = refused(&[&a], 400, || declare(&a, 2, LONGER));
    assert!(e.contains(&format!("\"Confirm\": \"{SENTENCE}\"")), "{e}");
    declare(&a, 2, SENTENCE).unwrap();
    wait_served(&[&a], &["P"]);
    assert_eq!(cell(&a, "P", "K0"), Some(CellValue::Number(8.0)));
    stopped(a);
}

/// By the REST API: full administrators only, not those of the data, of
/// security or of operations, nor an administrator acting as somebody else;
/// the request whole and confirmed. The status shows the node lost, and a
/// group's real voters.
#[test]
fn only_a_full_administrator_declares_a_node_lost_and_says_so() {
    use crate::testkit::{http, http::Answered, serve};
    use base64::Engine;
    let nodes = Nodes::new(&["a", "b"], 2);
    let serve = |me: &str| {
        let mut cfg = nodes.listing(me, &["a", "b"], "a", &["P"]);
        let security = &mut cfg.databases[0].security;
        security.mode = crate::config::SecurityMode::Basic;
        security.admin_password = "first-password".into();
        let served = serve(&cfg);
        crate::testkit::once_free(|| served.registry.start_cluster()).unwrap();
        cluster(&served.registry).look_for_only(Some(Duration::from_millis(300)));
        served
    };
    let (a, b) = (serve("a"), serve("b"));
    wait_served(&[&a.registry, &b.registry], &["P"]);
    let send = |user: &str, acting: Option<&str>, path: &str, body: &str| {
        let password = if user == "admin" { "first-password" } else { "long enough 1" };
        let signed = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
        let signed = format!("Basic {signed}");
        let mut headers = vec![("Content-Type", "application/json"), ("Authorization", signed.as_str())];
        headers.extend(acting.map(|u| (crate::compat::IMPERSONATE_HEADER, u)));
        let answer = http::send("POST", &format!("{}/{path}", a.api()), &headers, Some(body.as_bytes())).unwrap();
        let status = answer.code();
        let text = answer.into_string().unwrap();
        (status, serde_json::from_str::<serde_json::Value>(&text).unwrap_or_else(|_| text.into()))
    };
    let groups = [("data", "DataAdmin"), ("keeper", "SecurityAdmin"), ("ops", "OperationsAdmin"), ("kim", "")];
    for (name, group) in groups {
        let bind = if group.is_empty() { String::new() } else { format!("\"Groups('{group}')\"") };
        let body = format!(r#"{{"Name":"{name}","Password":"long enough 1","Groups@odata.bind":[{bind}]}}"#);
        wait_long("the user made", || matches!(send("admin", None, "Users", &body).0, 201 | 400 | 409), String::new);
    }
    b.registry.shutdown();
    std::thread::sleep(Duration::from_millis(1100));
    let path = "saltydb.DeclareNodeLost";
    let whole = format!(r#"{{"Id":"b","Number":2,"Confirm":"{SENTENCE}"}}"#);
    let before = groups_at(&a.registry);
    for (name, _) in groups {
        let (status, v) = send(name, None, path, &whole);
        assert!(status == 400 && v["error"]["message"] == "ObjectSecurityNoAdminRights", "{name}: {status} {v}");
        let (status, v) = send(name, None, path, r#"{"Id":"b","Preview":true}"#);
        assert!(status == 400 && v["error"]["message"] == "ObjectSecurityNoAdminRights", "{name}: {status} {v}");
    }
    let (status, v) = send("admin", Some("kim"), path, &whole);
    assert!(status == 400 && v["error"]["message"] == "ObjectSecurityNoAdminRights", "acting as another: {status} {v}");
    for (body, says) in [
        ("{}", "'Id' is required."),
        (r#"{"Id":"b"}"#, "cannot be undone"),
        (r#"{"Id":"b","Confirm":"b is lost for good"}"#, r#"Send {"Id":"b","Preview":true}"#),
        (r#"{"Id":"b","Number":2}"#, "cannot be undone"),
        (r#"{"Id":"b","Number":2,"Confirm":"yes"}"#, "\"Confirm\": \"b is lost for good\""),
        (r#"{"Id":"b","Number":2,"Confirm":"b is lost for good","Preview":true}"#, "Send either Preview or Confirm."),
        (r#"{"Id":"b","Number":2,"Confirm":"b is lost for good","Force":true}"#, "'Force' is no property"),
        (r#"{"Id":"b","Number":"2","Confirm":"b is lost for good"}"#, "'Number' is the number of a node."),
        (r#"{"Id":"a","Preview":true}"#, "This is node a itself"),
    ] {
        let (status, v) = send("admin", None, path, body);
        let text = v["error"]["message"].as_str().unwrap_or_default().to_string();
        assert_eq!(status, 400, "{body}: {v}");
        assert!(text.starts_with("Nothing was changed. ") && text.contains(says), "{body}: {text}");
    }
    assert_eq!(groups_at(&a.registry), before, "a refused request changed something");
    let (status, v) = send("admin", None, path, r#"{"Id":"b","Preview":true}"#);
    assert_eq!((status, &v["Done"]), (200, &false.into()), "{v}");
    let (_, v) = send("ops", None, "saltydb.ClusterStatus", "{}");
    assert_eq!(v["Groups"][1]["Voters"], serde_json::json!(["a", "b"]), "{v}");
    let (status, v) = send("admin", None, path, &whole);
    assert_eq!((status, &v["Done"]), (200, &true.into()), "{v}");
    let (_, v) = send("ops", None, "saltydb.ClusterStatus", "{}");
    assert_eq!(v["Groups"][1]["Voters"], serde_json::json!(["a"]), "{v}");
    let lost = &v["Lost"][0];
    assert_eq!((&lost["Id"], &lost["Number"], &lost["By"]), (&"b".into(), &2.into(), &"Admin".into()), "{v}");
    assert_eq!(v["Apart"], serde_json::json!([]), "{v}");
    a.registry.shutdown();
}
