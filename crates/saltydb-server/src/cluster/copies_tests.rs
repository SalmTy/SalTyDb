//! Which copy a group can go on with, and what two nodes that meet are to each
//! other: every case by itself, without a cluster.

use super::copies::*;
use super::lineage::all_lost;
use super::lost::*;
use super::lost_tests::ask;
use super::*;

/// S has the copy, L is lost, N another node, M a fourth.
const S: NodeId = 1;
const L: NodeId = 2;
const N: NodeId = 3;
const M: NodeId = 4;

fn sets(voters: &[&[NodeId]]) -> Vec<BTreeSet<NodeId>> {
    voters.iter().map(|set| set.iter().copied().collect()).collect()
}

fn copy(voters: &[&[NodeId]], term: u64, index: u64) -> Copy {
    Copy {
        db: "P".into(),
        group: Some(0),
        voters: sets(voters),
        last: Some(LogId { leader_id: crate::raft::leader(term, 1), index }),
        committed: index,
        leads: false,
        stuck: None,
        doubt: None,
        changed_us: None,
    }
}

/// What becomes of shard 0 with these copies, which the catalog places on
/// `placed`.
fn becomes(copies: &[(NodeId, Copy)], placed: &[NodeId]) -> Option<Then> {
    let mut plans = plan(L, copies, (&["P".into()], &[placed.to_vec()]));
    assert!(plans.len() < 2, "{plans:?}");
    plans.pop().map(|p| p.then)
}

/// A copy can go on alone where nothing was ever committed without it: every
/// set of voters its log knows of last has it and one other at most.
#[test]
fn a_copy_goes_on_alone_where_nothing_was_committed_without_it() {
    for (voters, outcome) in [
        (&[&[S, L][..]][..], Ok(())),
        (&[&[S, L], &[S]], Ok(())),
        (&[&[S, L], &[S, N]], Ok(())),
        (&[&[S]], Ok(())),
        (&[&[S, L], &[L, N]], Err(Why::Changed)),
        (&[&[S, L], &[L]], Err(Why::Changed)),
        (&[&[S, L], &[S, L, N]], Err(Why::Changed)),
        (&[&[S, L], &[S, N], &[L, N]], Err(Why::Changed)),
        (&[&[L, N]], Err(Why::NotWhole)),
        (&[&[L, N], &[L, M]], Err(Why::Changed)),
        (&[&[S, L, N]], Err(Why::MostGone(3))),
        (&[], Err(Why::NotWhole)),
    ] {
        assert_eq!(may_go_on(S, &sets(voters)), outcome, "{voters:?}");
    }
}

/// What becomes of a group by all the copies that are told: the one that can
/// go on does where it is the only such one and no other is further; a group
/// most of whose members are left, or that has a leader a majority knows,
/// needs nothing; one with neither cannot go on.
#[test]
fn a_group_goes_on_with_the_one_copy_that_can() {
    let two: &[&[NodeId]] = &[&[S, L]];
    let alone = |on| Some(Then::Alone(on, None));
    let not = |why, on| Some(Then::Not(why, Some(on)));
    assert_eq!(becomes(&[(S, copy(two, 3, 9))], &[S, L]), alone(S));
    // (The catalog places it elsewhere by now, or no more on the lost one.)
    assert_eq!(becomes(&[(S, copy(two, 3, 9))], &[N, M]), alone(S));
    assert_eq!(becomes(&[(S, copy(two, 3, 9)), (N, copy(&[], 0, 0))], &[S, N]), alone(S));
    // A copy that was left behind, beside the one that went on without it.
    let left = copy(&[&[S, L], &[L, N]], 3, 9);
    assert_eq!(becomes(&[(S, left.clone()), (N, copy(&[&[L, N]], 4, 20))], &[L, N]), alone(N));
    assert_eq!(becomes(&[(S, left)], &[L, N]), not(Why::Changed, S));
    // Two that both would be the one, or another that is further: what is
    // known of the group is not true.
    assert_eq!(becomes(&[(S, copy(two, 3, 9)), (N, copy(&[&[L, N]], 4, 9))], &[S, L]), not(Why::Changed, N));
    let further = copy(&[&[S, L], &[S, L, N]], 4, 12);
    assert_eq!(becomes(&[(S, copy(two, 3, 9)), (N, further)], &[S, L]), not(Why::Changed, N));
    // Most of the members left, one of them not.
    let three: &[&[NodeId]] = &[&[S, L, N]];
    let both = [(S, copy(three, 3, 9)), (N, copy(three, 3, 8))];
    assert_eq!(becomes(&both, &[S, L, N]), Some(Then::WithTheOthers));
    assert_eq!(becomes(&both[..1], &[S, L, N]), not(Why::MostGone(3), S));
    // (Of a leader and a copy with later entries that nobody ever committed.)
    let leads = Copy { leads: true, ..copy(three, 3, 9) };
    let stray = copy(&[&[M, L]], 9, 99);
    let these = [(S, leads), (N, copy(three, 3, 9)), (M, stray)];
    assert_eq!(becomes(&these, &[S, L, N]), Some(Then::WithTheOthers));
    // (The lost one's own copy, told while it still runs, counts for none.)
    let its = Copy { leads: true, ..copy(two, 3, 9) };
    assert_eq!(becomes(&[(S, copy(two, 3, 9)), (L, its)], &[S, L]), alone(S));
    // The lost one had the only copy, or the other was still being made.
    assert_eq!(becomes(&[], &[L]), Some(Then::Not(Why::OnlyCopy, None)));
    assert_eq!(becomes(&[(S, copy(&[&[L]], 3, 9))], &[S, L]), not(Why::NotWhole, S));
    // Nothing to do with it.
    assert_eq!(becomes(&[(S, copy(&[&[S, N]], 3, 9)), (N, copy(&[&[S, N]], 3, 9))], &[S, N]), None);
    assert_eq!(becomes(&[(S, copy(&[&[S]], 3, 9))], &[S, N]), None, "alone already");

    let but = |stuck, doubt| [(S, Copy { stuck, doubt, ..copy(two, 3, 9) })];
    for (stuck, why) in [
        (Stuck::NotWhole, Why::NotWhole),
        (Stuck::Leaves, Why::Leaves),
        (Stuck::Stopped("e".into()), Why::Stopped("e".into())),
        (Stuck::Damaged("f".into()), Why::Damaged("f".into())),
    ] {
        assert_eq!(becomes(&but(Some(stuck), None), &[S, L]), not(why, S));
    }
    assert_eq!(becomes(&but(None, Some(Doubt::Cut)), &[S, L]), Some(Then::Alone(S, Some(Doubt::Cut))));
}

/// What two nodes that meet are to each other, seen from both: one whose list
/// of the lost is behind learns the rest, one that is in it is out, and where
/// neither list carries on the other the cluster came apart, and nobody is
/// out.
#[test]
fn two_nodes_that_meet_know_who_is_out() {
    use super::lineage::{Meets::*, Side};
    let side = |number: NodeId, lost: &[(NodeId, u64)]| Side { cluster: 7, number, lost: lost.to_vec(), last: vec![] };
    let of_2: &[_] = &[(2, 20)];
    let of_2_and_3: &[_] = &[(2, 20), (3, 30)];
    for (one, other, here, there) in [
        (side(1, &[]), side(2, &[]), GoesOn, GoesOn),
        (side(1, of_2), side(3, of_2), GoesOn, GoesOn),
        (side(1, of_2_and_3), side(4, of_2), GoesOn, GoesOn),
        (side(1, of_2), side(2, &[]), TheyAreLost, IAmLost),
        (side(1, of_2_and_3), side(3, of_2), TheyAreLost, IAmLost),
        // (It knows, and has yet to stop.)
        (side(1, of_2), side(2, of_2), TheyAreLost, IAmLost),
        // Each went on without the other; one of the two, or a node added to
        // either since, under whatever number.
        (side(1, of_2), side(2, &[(1, 10)]), Apart, Apart),
        (side(3, of_2), side(2, &[(1, 10)]), Apart, Apart),
        (side(3, of_2), side(3, &[(1, 10)]), Apart, Apart),
        (side(1, &[(2, 20), (4, 40)]), side(2, &[(1, 10)]), Apart, Apart),
        // One number, declared lost on both sides.
        (side(1, of_2), side(3, &[(2, 21)]), Apart, Apart),
        // Nothing to compare: no number yet, or another cluster.
        (side(1, of_2), side(0, &[]), GoesOn, GoesOn),
        (side(1, of_2), Side { cluster: 8, ..side(2, &[]) }, GoesOn, GoesOn),
    ] {
        assert_eq!((one.meets(&other), other.meets(&one)), (here, there), "{one:?} {other:?}");
    }
}

/// A lost number is let in by nobody, whatever its node makes of what it is
/// told: a new connection is closed once it was told, on one from before
/// nothing more is done, and nobody opens one to it.
#[test]
fn a_lost_number_is_not_let_in() {
    use super::lineage::Side;
    use super::number_tests::listening;
    use super::tests::{handshake_config, NODE_A, WIRE_SECRET};
    let dir = tempfile::tempdir().unwrap();
    let (registry, a) = super::tests::registry(dir.path(), 1, &["a", "b"], WIRE_SECRET);
    let at = listening(&a);
    let of_b = Side { cluster: 1, number: 2, lost: Vec::new(), last: Vec::new() };
    let connected = || {
        let mut s = Wire::Plain(TcpStream::connect(at).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let told = introduce_with(&mut s, &handshake_config("b", WIRE_SECRET), NODE_A, &of_b);
        (told.ok().expect("told of the node reached"), s)
    };
    let asks = |s: &mut Wire| write_msg(s, &Msg::Clock).and_then(|()| read_msg(s)).is_ok();
    let (told, mut before) = connected();
    assert!(told.lost.is_empty() && asks(&mut before));
    a.bar(&lost(2, 20)).unwrap();
    assert!(!asks(&mut before), "done on a connection of before");
    let (told, mut after) = connected();
    assert_eq!((told.lost, told.last.len()), (vec![(2, 20)], 1));
    assert!(!asks(&mut after), "let in");
    let e = a.call(2, &Msg::Clock, true, Wait::For(CATALOG_ASK)).unwrap_err().to_string();
    assert!(e.contains("number 2 was declared lost for good"), "{e}");
    registry.shutdown();
}

/// Of a database whose name another node writes in other letters the copies
/// are told together.
#[test]
fn the_copies_of_a_database_are_found_however_its_name_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, a) = super::tests::registry(dir.path(), 1, &["a", "b"], super::tests::WIRE_SECRET);
    let of = |db: &str| Copies {
        databases: vec![db.into()],
        copies: vec![Copy { db: db.into(), ..copy(&[&[S, L]], 1, 5) }],
        ..Copies::default()
    };
    assert_eq!(a.named_as_here(of("p")), of("P"));
    assert_eq!(a.named_as_here(of("Q")), of("Q"));
    registry.shutdown();
}

fn lost(id: NodeId, mark: u64) -> LostNode {
    LostNode { id, name: format!("n{id}"), address: String::new(), declared_ms: 1, by: "admin".into(), mark }
}

/// A node knows the lost of the longest list of its catalogs, then those only
/// its folder has: a declaration that no catalog has recorded yet.
#[test]
fn what_the_folder_has_of_the_lost_comes_after_what_the_catalogs_have() {
    let lists = || vec![vec![lost(2, 1)], vec![lost(2, 1), lost(3, 1)], vec![]];
    assert_eq!(all_lost(lists(), &[]), [lost(2, 1), lost(3, 1)]);
    assert_eq!(all_lost(lists(), &[lost(3, 1), lost(5, 9), lost(5, 9)]), [lost(2, 1), lost(3, 1), lost(5, 9)]);
    assert_eq!(all_lost([], &[lost(5, 9)]), [lost(5, 9)]);
}

/// Another node that does not answer keeps the request from being made, and
/// the answer names a way that can be gone: it is removed first where the
/// catalogs have a majority without the two, else one of the two is started.
/// So does one that lacks a database.
#[test]
fn another_node_that_is_silent_is_seen_to_first() {
    let c = Cluster::new(super::tests::handshake_config("a", "a-secret-nobody-guesses-however-long"));
    let of = |nodes: u64| ClusterMembership {
        cluster: 1,
        next: nodes + 1,
        nodes: (1..=nodes).map(|id| MemberNode { id, name: format!("n{id}"), address: String::new() }).collect(),
        shards: Vec::new(),
        lost: Vec::new(),
    };
    let told = |nodes: u64, up: &[NodeId]| -> Told {
        let all: Vec<NodeId> = (1..=nodes).collect();
        let catalog = Copy { group: None, ..copy(&[&all], 1, 5) };
        let one = Copies { databases: vec!["P".into()], copies: vec![catalog], ..Copies::default() };
        up.iter().map(|n| (*n, one.clone())).collect()
    };
    let l = Lost { id: 2, name: "n2".into() };
    assert_eq!(c.everyone_answers(&l, &of(3), &told(3, &[1, 3])), Ok(()));
    let why = |nodes, up: &[NodeId]| c.everyone_answers(&l, &of(nodes), &told(nodes, up)).unwrap_err();
    let e = why(5, &[1, 4, 5]);
    assert!(e.status == 409 && e.message.contains("Node n3 does not answer"), "{e:?}");
    assert!(e.message.contains("remove it first (RemoveNode)"), "{e:?}");
    for (nodes, up) in [(3, &[1][..]), (4, &[1, 4])] {
        let e = why(nodes, up).message;
        assert!(e.contains("Start node n2 or node n3. If neither can be started"), "{e}");
        assert!(!e.contains("RemoveNode"), "a way that cannot be gone: {e}");
    }
    let mut lacks = told(3, &[1, 3]);
    lacks.get_mut(&3).unwrap().databases.clear();
    let e = c.everyone_answers(&l, &of(3), &lacks).unwrap_err().message;
    assert!(e.contains("Node n3 runs without database 'P'"), "{e}");
}

/// The node a request names is told by its number: the one a group counts
/// still, whoever has the name by now, or the member; several are named with
/// their groups.
#[test]
fn a_node_is_named_by_the_number_a_group_counts() {
    let c = Cluster::new(super::tests::handshake_config("a", "a-secret-nobody-guesses-however-long"));
    let named = |id: NodeId, name: &str| MemberNode { id, name: name.into(), address: String::new() };
    let m = ClusterMembership {
        cluster: 1,
        next: 9,
        nodes: vec![named(1, "a"), named(4, "b")],
        shards: Vec::new(),
        lost: Vec::new(),
    };
    let names: BTreeMap<NodeId, String> = [(1, "a"), (2, "b"), (3, "b"), (4, "b")].map(|(n, b)| (n, b.into())).into();
    let told =
        |copies: Vec<Copy>| -> Told { [(1, Copies { copies, names: names.clone(), ..Copies::default() })].into() };
    let shard = |s, voters: &[NodeId]| Copy { group: Some(s), ..copy(&[voters], 1, 5) };
    let which = |number, copies| c.which(&ask("b", number, None), &m, &told(copies)).map(|l| l.id);
    assert_eq!(which(None, vec![shard(0, &[1, 4])]), Ok(4), "the member");
    assert_eq!(which(None, vec![shard(0, &[1, 2])]), Ok(2), "the one a group counts, whoever has the name");
    assert_eq!(which(Some(4), vec![shard(0, &[1, 2])]), Ok(4));
    let e = which(Some(7), vec![shard(0, &[1, 2])]).unwrap_err();
    assert!(e.status == 409 && e.message.ends_with("Number 7 is not node b."), "{e:?}");
    let e = which(None, vec![shard(0, &[1, 2]), shard(1, &[1, 3])]).unwrap_err();
    assert!(e.message.contains("number 2 (P/shard 0) and number 3 (P/shard 1)"), "{e:?}");
    let e = c.which(&ask("x", Some(2), None), &m, &told(vec![])).err().unwrap();
    assert_eq!((e.status, e.message.as_str()), (404, "Node 'x' not found."));
    let unknown = c.which(&ask("number 6", None, None), &m, &told(vec![shard(0, &[1, 6])])).ok().unwrap();
    assert_eq!((unknown.id, unknown.name.as_str()), (6, "number 6"));
}

/// Only the sentence the preview asks for is taken: the longer one where a
/// copy may lack the last changes, and nowhere else.
#[test]
fn the_sentence_says_what_is_risked() {
    let c = Cluster::new(super::tests::handshake_config("a", "a-secret-nobody-guesses-however-long"));
    let l = Lost { id: 2, name: "b".into() };
    let (short, long) = sentences("b");
    let of = |doubt| {
        vec![Plan { db: "P".into(), group: Some(0), then: Then::Alone(1, doubt), copy: Some(copy(&[&[1, 2]], 1, 5)) }]
    };
    let status = |doubt: Option<Doubt>, said: &str| {
        c.confirmed(&l, &of(doubt), said, (doubt.is_some(), false)).map_err(|e| (e.status, e.message))
    };
    assert_eq!(status(None, &short), Ok(()));
    assert_eq!(status(Some(Doubt::Cut), &long), Ok(()));
    // (Sent again once the node is barred, whichever it was.)
    assert_eq!([&short, &long].map(|said| c.confirmed(&l, &of(None), said, (false, true))), [Ok(()), Ok(())]);
    for said in [long.as_str(), "", "yes", "B is lost for good"] {
        let (s, e) = status(None, said).unwrap_err();
        assert!(s == 400 && e.contains(&format!("\"Confirm\": \"{short}\"")), "{said}: {e}");
    }
    let (s, e) = status(Some(Doubt::Unsynced), &short).unwrap_err();
    assert!(s == 409 && e.contains("written under Storage.SyncMode Never") && e.contains(&long), "{e}");
    let (_, e) = status(Some(Doubt::Cut), &short).unwrap_err();
    assert!(e.contains("the end of its log was damaged and cut away"), "{e}");
}
