//! What a group keeps in files of their own: its vote and its snapshot.

use super::*;

thread_local! {
    /// Run once as the current snapshot is read, between its metadata
    /// and its image.
    pub(super) static AS_SNAPSHOT_IS_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// A snapshot replaced by a later one while it is read is the later one,
/// not none: the consensus of a leader that is told there is none stops.
#[test]
fn a_snapshot_replaced_as_it_is_read_is_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let save = |dir: &Path, index: u64| {
        let last_log_id = Some(LogId::new(leader(2, 1), index));
        let (image, parts) = (dir.join("building"), dir.join(format!("{PARTS_PREFIX}{index}")));
        std::fs::write(&image, index.to_string()).unwrap();
        std::fs::create_dir_all(&parts).unwrap();
        let meta = SnapshotMeta { last_log_id, last_membership: StoredMembership::default() };
        save_snapshot(dir, &meta, &image, &parts).unwrap();
    };
    save(dir.path(), 24);
    let folder = dir.path().to_path_buf();
    AS_SNAPSHOT_IS_READ.with(|h| *h.borrow_mut() = Some(Box::new(move || save(&folder, 29))));
    let (meta, path, _) = current_snapshot(dir.path()).unwrap().expect("the snapshot of entry 29");
    assert_eq!(meta.last_log_id.map(|l| l.index), Some(29));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "29");
}

/// A snapshot built on this node is not made current over a later one
/// (one installed from the leader while it was being built): the later
/// one stands with its image, and the built one is gone. One built at
/// the same entry or a later one replaces it.
#[test]
fn a_snapshot_built_behind_the_current_one_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let at = |index: u64| SnapshotMeta {
        last_log_id: Some(LogId::new(leader(2, 1), index)),
        last_membership: StoredMembership::default(),
    };
    let image = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let parts = |name: &str| {
        let path = dir.path().join(format!("{PARTS_PREFIX}{name}"));
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    // Installed from the leader, at entry 18.
    save_snapshot(dir.path(), &at(18), &image("received", "installed"), &parts("a")).unwrap();
    // A build of entry 5 finishes afterwards.
    let (built, built_parts) = (image("building", "built behind"), parts("b"));
    let (meta, path, _) = save_built_snapshot(dir.path(), at(5), &built, &built_parts).unwrap();
    assert_eq!(meta.last_log_id.map(|l| l.index), Some(18));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "installed");
    let (current, current_path, _) = current_snapshot(dir.path()).unwrap().unwrap();
    assert_eq!((current.last_log_id.map(|l| l.index), current_path), (Some(18), path));
    assert!(!built.exists() && !built_parts.exists(), "the build left behind is still there");
    // A build of a later entry replaces it.
    let (meta, path, _) =
        save_built_snapshot(dir.path(), at(20), &image("building", "built ahead"), &parts("c")).unwrap();
    assert_eq!(meta.last_log_id.map(|l| l.index), Some(20));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "built ahead");
    assert_eq!(current_snapshot(dir.path()).unwrap().unwrap().0.last_log_id.map(|l| l.index), Some(20));
    // And so does one of the same entry (the first there is, too).
    let (meta, _, _) = save_built_snapshot(dir.path(), at(20), &image("building", "again"), &parts("d")).unwrap();
    assert_eq!(meta.last_log_id.map(|l| l.index), Some(20));
}

/// A vote on its way to a slow disk does not hold the log: what looks at
/// the log meanwhile (its size, once a second) is not held up on a thread
/// of the consensus runtime.
#[test]
fn a_vote_being_saved_does_not_hold_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
    log.save_votes_after(std::time::Duration::from_millis(1500));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
    let mut saving = log.clone();
    let saved = runtime.spawn(async move { saving.save_vote(&Vote::new(3, 1)).await });
    std::thread::sleep(std::time::Duration::from_millis(300));
    let began = std::time::Instant::now();
    log.since_snapshot();
    let took = began.elapsed();
    assert!(!saved.is_finished(), "the vote was saved already");
    assert!(took < std::time::Duration::from_millis(700), "held up for {took:?}");
    runtime.block_on(saved).unwrap().unwrap();
    assert!(log.vote_saved_in() >= std::time::Duration::from_millis(1500), "{:?}", log.vote_saved_in());
    assert_eq!(runtime.block_on(log.clone().read_vote()).unwrap(), Some(Vote::new(3, 1)));
}
