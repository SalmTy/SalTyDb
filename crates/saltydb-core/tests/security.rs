use saltydb_core::config::SyncMode;
use saltydb_core::security::{Level, Principal, ADMIN};
use saltydb_core::{Database, DatabaseConfig, Op};

fn cfg(dir: &std::path::Path) -> DatabaseConfig {
    let mut c = DatabaseConfig::in_dir("Test", dir);
    c.storage.sync_mode = SyncMode::Never;
    c
}

fn user(name: &str) -> Op {
    Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true }
}

#[test]
fn group_membership_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(cfg(dir.path())).unwrap();
        db.execute(vec![user("admin")]).unwrap();
        db.execute(vec![Op::SetUserGroups { user: "admin".into(), groups: vec![ADMIN.into()] }]).unwrap();
        db.execute(vec![Op::CreateGroup { name: "G1".into() }, user("u1")]).unwrap();
        db.execute(vec![Op::SetUserGroups { user: "u1".into(), groups: vec!["G1".into()] }]).unwrap();
        let m = db.model();
        let p = Principal::for_user(&m, "admin").unwrap();
        assert!(p.admin, "groups: {:?}", p.groups);
        assert_eq!(Principal::for_user(&m, "u1").unwrap().groups, vec!["G1".to_string()]);
    }
    let db = Database::open(cfg(dir.path())).unwrap();
    let m = db.model();
    assert!(Principal::for_user(&m, "ADMIN").unwrap().admin);
    let u1 = Principal::for_user(&m, "u1").unwrap();
    assert_eq!(u1.cube_level(&m, "anything"), Level::Write);
}

#[test]
fn private_objects_survive_restart_and_checkpoint() {
    use saltydb_core::view::{View, ViewKind};
    let dir = tempfile::tempdir().unwrap();
    let add = |n: &str| Op::AddElement {
        dimension: "R".into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: saltydb_core::ElementType::Numeric,
    };
    {
        let db = Database::open(cfg(dir.path())).unwrap();
        db.execute(vec![
            Op::CreateDimension { name: "R".into() },
            add("a"),
            add("b"),
            Op::CreateDimension { name: "M".into() },
            Op::AddElement {
                dimension: "M".into(),
                hierarchy: String::new(),
                name: "x".into(),
                element_type: saltydb_core::ElementType::Numeric,
            },
            Op::CreateCube { name: "K".into(), dimensions: vec!["R".into(), "M".into()] },
        ])
        .unwrap();
        let view = View { name: "v".into(), kind: ViewKind::Mdx { mdx: "SELECT {[R].[R].[a]} ON 0 FROM [K]".into() } };
        db.execute(vec![
            Op::CreatePrivateView { user: "u1".into(), cube: "K".into(), view },
            Op::CreatePrivateSubset {
                user: "u1".into(),
                dimension: "R".into(),
                hierarchy: "R".into(),
                name: "s".into(),
                expression: None,
                elements: vec!["b".into()],
            },
        ])
        .unwrap();
        let dup = Op::CreatePrivateSubset {
            user: "u1".into(),
            dimension: "R".into(),
            hierarchy: "R".into(),
            name: "S".into(),
            expression: None,
            elements: vec![],
        };
        assert!(db.execute(vec![dup]).is_err());
    }
    for round in 0..2 {
        let db = Database::open(cfg(dir.path())).unwrap();
        let m = db.model();
        let k = m.cube("K").unwrap().clone();
        assert_eq!(m.private_views("U1", &k).len(), 1, "round {round}");
        assert!(m.private_views("u2", &k).is_empty());
        assert_eq!(m.private_subset("u1", "R", "R", "s").unwrap().elements, vec!["b".to_string()]);
        if round == 0 {
            db.checkpoint().unwrap();
        }
    }
}

#[test]
fn locks_block_writes_and_survive_restart_and_checkpoint() {
    use saltydb_core::ops::{CellWrite, LockTarget};
    use saltydb_core::CellValue;
    let dir = tempfile::tempdir().unwrap();
    let add = |d: &str, n: &str| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: saltydb_core::ElementType::Numeric,
    };
    let write = |db: &Database, row: &str| {
        let m = db.model();
        let r = m.dimension("R").unwrap();
        let x = m.dimension("M").unwrap();
        let coords = vec![
            r.default_hierarchy().and_then(|h| r.lookup_in(h, row).ok()).unwrap(),
            x.default_hierarchy().and_then(|h| x.lookup_in(h, "x").ok()).unwrap(),
        ];
        db.execute(vec![Op::WriteCells {
            cube: "K".into(),
            cells: vec![CellWrite { coords, value: CellValue::Number(1.0) }],
        }])
    };
    let lock = |t: LockTarget, owner: Option<&str>| Op::SetLock { target: t, owner: owner.map(String::from) };
    {
        let db = Database::open(cfg(dir.path())).unwrap();
        db.execute(vec![
            Op::CreateDimension { name: "R".into() },
            add("R", "a"),
            add("R", "b"),
            Op::CreateDimension { name: "M".into() },
            add("M", "x"),
            Op::CreateCube { name: "K".into(), dimensions: vec!["R".into(), "M".into()] },
        ])
        .unwrap();
        db.execute(vec![lock(LockTarget::Cube("k".into()), Some("u1"))]).unwrap();
        assert!(write(&db, "a").is_err());
        db.execute(vec![lock(LockTarget::Cube("K".into()), None)]).unwrap();
        write(&db, "a").unwrap();
        db.execute(vec![
            lock(LockTarget::Element { dimension: "R".into(), element: "A".into() }, Some("u1")),
            lock(LockTarget::Dimension("R".into()), Some("u2")),
        ])
        .unwrap();
        assert!(write(&db, "a").is_err());
        write(&db, "b").unwrap();
        assert!(db.execute(vec![add("R", "c")]).is_err());
    }
    for round in 0..2 {
        let db = Database::open(cfg(dir.path())).unwrap();
        let m = db.model();
        assert_eq!(
            m.lock_owner(&LockTarget::Element { dimension: "r".into(), element: "a".into() }),
            Some("u1"),
            "round {round}"
        );
        assert_eq!(m.lock_owner(&LockTarget::Dimension("R".into())), Some("u2"));
        assert_eq!(m.lock_owner(&LockTarget::Cube("K".into())), None);
        assert!(write(&db, "a").is_err());
        if round == 0 {
            db.checkpoint().unwrap();
        }
    }
}

#[test]
fn reservations_survive_restart_and_checkpoint() {
    use saltydb_core::reservation::Mode;
    let dir = tempfile::tempdir().unwrap();
    let add = |d: &str, n: &str| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: saltydb_core::ElementType::Numeric,
    };
    let reserve = |u: &str, a: &[&str], force: bool| Op::ReserveData {
        cube: "K".into(),
        user: u.into(),
        address: a.iter().map(|s| s.to_string()).collect(),
        force,
        time: 1_700_000_000,
    };
    {
        let db = Database::open(cfg(dir.path())).unwrap();
        db.execute(vec![
            user("u1"),
            user("u2"),
            Op::CreateDimension { name: "R".into() },
            add("R", "a"),
            add("R", "b"),
            Op::CreateDimension { name: "M".into() },
            add("M", "x"),
            Op::CreateCube { name: "K".into(), dimensions: vec!["R".into(), "M".into()] },
        ])
        .unwrap();
        db.execute(vec![reserve("u1", &["A", ""], false)]).unwrap();
        assert!(db.execute(vec![reserve("u2", &["", "x"], false)]).is_err(), "overlaps u1's reservation");
        db.execute(vec![reserve("u2", &["b", "x"], false)]).unwrap();
        assert!(db.execute(vec![reserve("u2", &["a", "x", "y"], false)]).is_err(), "wrong element count");
        let m = db.model();
        assert_eq!(m.reservation_mode("K"), Mode::Off);
        let all: Vec<String> = m.reservations("k").map(|r| r.describe("|")).collect();
        assert_eq!(all, ["20231114221320|u2|b|x", "20231114221320|u1|a|"]);
    }
    for round in 0..2 {
        let db = Database::open(cfg(dir.path())).unwrap();
        let m = db.model();
        assert_eq!(m.reservations("K").count(), 2, "round {round}");
        assert!(m
            .reservations("K")
            .any(|r| r.user == "u1" && r.covers(&m.cube_dimensions(m.cube("K").unwrap()).unwrap(), &["a", "x"])));
        if round == 0 {
            db.checkpoint().unwrap();
        }
    }
    let db = Database::open(cfg(dir.path())).unwrap();
    db.execute(vec![Op::ReleaseData {
        cube: "K".into(),
        user: String::new(),
        address: vec![String::new(), "x".into()],
        all: true,
    }])
    .unwrap();
    assert_eq!(db.model().reservations("K").count(), 1, "only u2's lies within column x");
    db.execute(vec![Op::DeleteUser { name: "u1".into() }]).unwrap();
    assert_eq!(db.model().reservations("K").count(), 0, "a deleted user's reservations go away");
}

/// A deleted user's locks go away with them, as their reservations do, the
/// `LOCK` property of a cube or dimension cleared: a user made later under
/// the name unlocked them. Through the logged deletion, so a database
/// opened again (from its log, and from a checkpoint taken while the locks
/// were held) agrees.
#[test]
fn a_deleted_users_locks_are_released_and_stay_released_when_opened_again() {
    use saltydb_core::ops::LockTarget;
    let dir = tempfile::tempdir().unwrap();
    let add = |d: &str, n: &str| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: saltydb_core::ElementType::Numeric,
    };
    let lock = |t: LockTarget, owner: &str| Op::SetLock { target: t, owner: Some(owner.into()) };
    let element = || LockTarget::Element { dimension: "R".into(), element: "a".into() };
    let property = |db: &Database, cube: &str, name: &str| match db.read_cell(cube, &[name.into(), "LOCK".into()]) {
        Ok(saltydb_core::CellValue::String(s)) => s,
        other => panic!("{other:?}"),
    };
    {
        let db = Database::open(cfg(dir.path())).unwrap();
        db.execute(vec![
            user("u1"),
            user("u2"),
            Op::CreateDimension { name: "R".into() },
            add("R", "a"),
            Op::CreateDimension { name: "M".into() },
            add("M", "x"),
            Op::CreateCube { name: "K".into(), dimensions: vec!["R".into(), "M".into()] },
        ])
        .unwrap();
        db.execute(vec![
            lock(LockTarget::Cube("K".into()), "u1"),
            lock(LockTarget::Dimension("R".into()), "U1"),
            lock(element(), "u1"),
            lock(LockTarget::Dimension("M".into()), "u2"),
        ])
        .unwrap();
        assert_eq!(property(&db, "}CubeProperties", "K"), "u1");
        db.checkpoint().unwrap();
        db.execute(vec![Op::DeleteUser { name: "u1".into() }]).unwrap();
    }
    for round in 0..2 {
        let db = Database::open(cfg(dir.path())).unwrap();
        let m = db.model();
        assert_eq!(m.lock_owner(&LockTarget::Cube("K".into())), None, "round {round}");
        assert_eq!(m.lock_owner(&LockTarget::Dimension("R".into())), None, "round {round}");
        assert_eq!(m.lock_owner(&element()), None, "round {round}");
        assert_eq!(m.lock_owner(&LockTarget::Dimension("M".into())), Some("u2"), "round {round}");
        assert_eq!(property(&db, "}CubeProperties", "K"), "", "round {round}");
        assert_eq!(property(&db, "}DimensionProperties", "R"), "", "round {round}");
        assert_eq!(property(&db, "}DimensionProperties", "M"), "u2", "round {round}");
        db.write_cell("K", &["a".into(), "x".into()], 1.0).unwrap();
        if round == 0 {
            db.checkpoint().unwrap();
        }
    }
}
