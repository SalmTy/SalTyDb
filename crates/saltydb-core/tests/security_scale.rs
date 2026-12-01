//! Users and groups at the scale of real models (thousands of groups).

use saltydb_core::config::SyncMode;
use saltydb_core::{Database, DatabaseConfig, Op};

#[test]
fn many_users_and_groups_stay_fast() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DatabaseConfig::in_dir("Scale", dir.path());
    cfg.storage.sync_mode = SyncMode::Never;
    let db = Database::open(cfg).unwrap();
    let groups: Vec<Op> = (0..8000).map(|i| Op::CreateGroup { name: format!("g{i}") }).collect();
    db.execute(groups).unwrap();
    let t = std::time::Instant::now();
    for u in 0..2000 {
        let name = format!("u{u}");
        db.execute(vec![Op::CreateUser {
            name: name.clone(),
            friendly_name: None,
            password_hash: None,
            enabled: true,
        }])
        .unwrap();
        let t2 = std::time::Instant::now();
        db.execute(vec![Op::SetUserGroups { user: name, groups: vec![format!("g{}", u % 8000), "g1".into()] }])
            .unwrap();
        if u % 1000 == 999 {
            eprintln!("last SetUserGroups {:?}", t2.elapsed());
        }
    }
    let per_user = t.elapsed() / 2000;
    eprintln!("per user {per_user:?}");
    assert!(per_user < std::time::Duration::from_millis(20), "per user {per_user:?}");
}

/// Element security checks for a listing: every element of a large
/// dimension, for a user in many groups, with the rights stored and with
/// them given by rules. Prints the times (perf baseline).
#[test]
#[ignore = "performance measurement"]
fn element_security_listing() {
    use saltydb_core::security::Principal;
    use saltydb_core::{CellValue, ElementType};
    let elements: usize =
        std::env::var("SALTYDB_SECURED_ELEMENTS").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DatabaseConfig::in_dir("Sec", dir.path());
    cfg.storage.sync_mode = SyncMode::Never;
    let db = Database::open(cfg).unwrap();
    let mut ops: Vec<Op> = (0..40).map(|i| Op::CreateGroup { name: format!("team{i}") }).collect();
    ops.push(Op::CreateDimension { name: "Item".into() });
    ops.extend((0..elements).map(|i| Op::AddElement {
        dimension: "Item".into(),
        hierarchy: String::new(),
        name: format!("i{i}"),
        element_type: ElementType::Numeric,
    }));
    db.execute(ops).unwrap();
    db.execute(vec![Op::CreateUser { name: "worker".into(), friendly_name: None, password_hash: None, enabled: true }])
        .unwrap();
    db.execute(vec![Op::SetUserGroups {
        user: "worker".into(),
        groups: (0..40).map(|i| format!("team{i}")).collect(),
    }])
    .unwrap();
    // }ElementSecurity_Item: every element WRITE for the first group, READ
    // for the last, and every fourth NONE elsewhere.
    db.execute(vec![Op::CreateCube {
        name: "}ElementSecurity_Item".into(),
        dimensions: vec!["Item".into(), "}Groups".into()],
    }])
    .unwrap();
    let model = db.model();
    let item = model.dimension("Item").unwrap().clone();
    let groups = model.dimension("}Groups").unwrap().clone();
    let (ih, gh) = (item.default_hierarchy().unwrap(), groups.default_hierarchy().unwrap());
    let g = |n: &str| groups.lookup_in(gh, n).unwrap();
    let (first, last) = (g("team0"), g("team39"));
    let mut cells = Vec::new();
    for i in 0..elements {
        let e = item.lookup_in(ih, &format!("i{i}")).unwrap();
        cells.push(saltydb_core::CellWrite {
            coords: vec![e, first],
            value: CellValue::String(if i % 4 == 0 { "NONE" } else { "WRITE" }.into()),
        });
        cells.push(saltydb_core::CellWrite { coords: vec![e, last], value: CellValue::String("READ".into()) });
    }
    db.execute(vec![Op::WriteCells { cube: "}ElementSecurity_Item".into(), cells }]).unwrap();
    let ids: Vec<_> = ih.members().collect();
    let time = |label: &str| {
        let model = db.model();
        let p = Principal::for_user(&model, "worker").unwrap();
        let t = std::time::Instant::now();
        let visible = ids.iter().filter(|e| p.element_level(&model, "Item", **e).can_read()).count();
        let readable = t.elapsed();
        let p = Principal::for_user(&model, "worker").unwrap();
        let t = std::time::Instant::now();
        let writable = ids.iter().filter(|e| p.element_level(&model, "Item", **e).can_write()).count();
        let written = t.elapsed();
        assert_eq!(visible, elements);
        assert_eq!(writable, elements - elements.div_ceil(4));
        eprintln!(
            "{label}: {elements} elements readable in {:.1}ms, writable in {:.1}ms",
            readable.as_secs_f64() * 1e3,
            written.as_secs_f64() * 1e3
        );
    };
    time("stored rights");
    // The same rights from rules (the first group's from the cells).
    db.execute(vec![Op::SetRules {
        cube: "}ElementSecurity_Item".into(),
        rules: Some("['team39'] = S: 'READ';".into()),
    }])
    .unwrap();
    time("rights by rules");
}

/// Element rights worked out in one pass (stored, or partly by rules) are
/// the ones read cell by cell: whichever path a check takes, the levels
/// agree.
#[test]
fn element_rights_agree_whichever_way_they_are_read() {
    use saltydb_core::security::{Level, Principal};
    use saltydb_core::{CellValue, ElementType};
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DatabaseConfig::in_dir("Agree", dir.path());
    cfg.storage.sync_mode = SyncMode::Never;
    let db = Database::open(cfg).unwrap();
    let n = 2000usize;
    let mut ops: Vec<Op> = ["crew", "audit", "ops"].iter().map(|g| Op::CreateGroup { name: (*g).into() }).collect();
    ops.push(Op::CreateDimension { name: "Part".into() });
    ops.extend((0..n).map(|i| Op::AddElement {
        dimension: "Part".into(),
        hierarchy: String::new(),
        name: format!("p{i}"),
        element_type: ElementType::Numeric,
    }));
    db.execute(ops).unwrap();
    db.execute(vec![Op::CreateUser { name: "lee".into(), friendly_name: None, password_hash: None, enabled: true }])
        .unwrap();
    db.execute(vec![Op::SetUserGroups { user: "lee".into(), groups: vec!["crew".into(), "audit".into()] }]).unwrap();
    db.execute(vec![Op::CreateCube {
        name: "}ElementSecurity_Part".into(),
        dimensions: vec!["Part".into(), "}Groups".into()],
    }])
    .unwrap();
    let model = db.model();
    let part = model.dimension("Part").unwrap().clone();
    let groups = model.dimension("}Groups").unwrap().clone();
    let (ph, gh) = (part.default_hierarchy().unwrap(), groups.default_hierarchy().unwrap());
    let g = |name: &str| groups.lookup_in(gh, name).unwrap();
    let levels = ["NONE", "READ", "WRITE", "LOCK", "ADMIN", ""];
    let mut cells = Vec::new();
    for i in 0..n {
        let e = part.lookup_in(ph, &format!("p{i}")).unwrap();
        cells.push(saltydb_core::CellWrite {
            coords: vec![e, g("crew")],
            value: CellValue::String(levels[i % 6].into()),
        });
        cells.push(saltydb_core::CellWrite {
            coords: vec![e, g("audit")],
            value: CellValue::String(levels[(i / 6) % 6].into()),
        });
        cells.push(saltydb_core::CellWrite { coords: vec![e, g("ops")], value: CellValue::String("ADMIN".into()) });
    }
    db.execute(vec![Op::WriteCells { cube: "}ElementSecurity_Part".into(), cells }]).unwrap();
    let ids: Vec<_> = ph.members().collect();
    let check = |label: &str| {
        let model = db.model();
        // Cell by cell: a fresh user for every element (never enough asked
        // to read in one pass).
        let one_by_one: Vec<Level> =
            ids.iter().map(|e| Principal::for_user(&model, "lee").unwrap().element_level(&model, "Part", *e)).collect();
        let p = Principal::for_user(&model, "lee").unwrap();
        let in_one_pass: Vec<Level> = ids.iter().map(|e| p.element_level(&model, "Part", *e)).collect();
        assert_eq!(one_by_one, in_one_pass, "{label}");
        let p = Principal::for_user(&model, "lee").unwrap();
        for (e, l) in ids.iter().zip(&one_by_one) {
            assert_eq!(p.element_allows(&model, "Part", *e, Level::Read), l.can_read(), "{label}");
            assert_eq!(p.element_allows(&model, "Part", *e, Level::Write), l.can_write(), "{label}");
        }
        one_by_one
    };
    let stored = check("stored");
    assert!(stored.contains(&Level::Admin) && stored.contains(&Level::None));
    // A rule for one group (the other read from the cells).
    db.execute(vec![Op::SetRules {
        cube: "}ElementSecurity_Part".into(),
        rules: Some("['audit'] = S: IF(DIMIX('Part', !Part) < 1000, 'LOCK', 'NONE');".into()),
    }])
    .unwrap();
    let ruled = check("rules");
    assert_ne!(stored, ruled);
}
