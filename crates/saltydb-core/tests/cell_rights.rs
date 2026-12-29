//! Cell security as a user's groups give it: the most permissive level at
//! a cell, however it is asked (cell by cell, group by group until one
//! gives enough, or from one pass over the stored rights), and again after
//! the rights change.

use std::collections::HashMap;

use saltydb_core::config::SyncMode;
use saltydb_core::mdx::{self, MdxOptions};
use saltydb_core::security::{ElementFilter, Level, Principal};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

const PIERS: usize = 300;

/// Harbor (Pier p0..p299, Gauge {Depth, Swell}), 1 at every Depth; groups
/// Wardens, Pilots, Idlers; `}CellSecurity_Harbor` over Pier and `}Groups`.
fn harbor(dir: &std::path::Path) -> std::sync::Arc<Database> {
    let mut c = DatabaseConfig::in_dir("H", dir);
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let element = |d: &str, n: &str| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: ElementType::Numeric,
    };
    let mut ops = vec![Op::CreateDimension { name: "Pier".into() }, Op::CreateDimension { name: "Gauge".into() }];
    for i in 0..PIERS {
        ops.push(element("Pier", &format!("p{i}")));
    }
    ops.push(element("Gauge", "Depth"));
    ops.push(element("Gauge", "Swell"));
    ops.push(Op::CreateCube { name: "Harbor".into(), dimensions: vec!["Pier".into(), "Gauge".into()] });
    for g in ["Wardens", "Pilots", "Idlers"] {
        ops.push(Op::CreateGroup { name: g.into() });
    }
    ops.push(Op::CreateCube { name: "}CellSecurity_Harbor".into(), dimensions: vec!["Pier".into(), "}Groups".into()] });
    db.execute(ops).unwrap();
    let model = db.model();
    let cube = model.cube("Harbor").unwrap();
    let cells = (0..PIERS)
        .map(|i| CellWrite {
            coords: model.resolve(cube, &[format!("p{i}").as_str().into(), "Depth".into()]).unwrap(),
            value: CellValue::Number(1.0),
        })
        .collect();
    db.execute(vec![Op::WriteCells { cube: "Harbor".into(), cells }]).unwrap();
    db
}

fn grant(db: &Database, rights: &[(usize, &str, &str)]) {
    let model = db.model();
    let sec = model.cube("}CellSecurity_Harbor").unwrap();
    let cells = rights
        .iter()
        .map(|(pier, group, level)| CellWrite {
            coords: model.resolve(sec, &[format!("p{pier}").as_str().into(), (*group).into()]).unwrap(),
            value: CellValue::String((*level).to_string()),
        })
        .collect();
    db.execute(vec![Op::WriteCells { cube: "}CellSecurity_Harbor".into(), cells }]).unwrap();
}

/// The rights of the test: by pier, what each group is given.
fn rights() -> Vec<(usize, &'static str, &'static str)> {
    let mut all = Vec::new();
    for i in 0..PIERS {
        match i % 6 {
            0 => all.push((i, "Wardens", "NONE")),
            1 => {
                all.push((i, "Wardens", "NONE"));
                all.push((i, "Pilots", "WRITE"));
            }
            2 => all.push((i, "Pilots", "READ")),
            3 => {
                all.push((i, "Wardens", "READ"));
                all.push((i, "Pilots", "ADMIN"));
                all.push((i, "Idlers", "NONE"));
            }
            4 => all.push((i, "Idlers", "NONE")),
            _ => {}
        }
    }
    all
}

/// What the groups of a user have at a pier, by the list of rights.
fn expected(rights: &[(usize, &str, &str)], groups: &[&str], pier: usize) -> Option<Level> {
    rights.iter().filter(|(p, g, _)| *p == pier && groups.contains(g)).map(|(_, _, l)| Level::parse(l)).max()
}

fn coords(db: &Database, pier: usize) -> Vec<u32> {
    let model = db.model();
    model.resolve(model.cube("Harbor").unwrap(), &[format!("p{pier}").as_str().into(), "Depth".into()]).unwrap()
}

#[test]
fn the_most_permissive_group_decides_however_it_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbor(dir.path());
    let rights = rights();
    grant(&db, &rights);
    let model = db.model();
    let cube = model.cube("Harbor").unwrap();
    let at: Vec<Vec<u32>> = (0..PIERS).map(|i| coords(&db, i)).collect();
    for groups in [vec!["Wardens"], vec!["Pilots", "Wardens"], vec!["Wardens", "Pilots", "Idlers"], vec!["Idlers"]] {
        let user = || Principal::new("u".into(), groups.iter().map(|g| (*g).to_string()).collect(), false);
        let want: Vec<Option<Level>> = (0..PIERS).map(|i| expected(&rights, &groups, i)).collect();

        // A few cells, one by one (read group by group).
        let p = user();
        let s = p.cell_security(&model, cube).unwrap();
        for i in [0, 1, 2, 3, 4, 5, 1, 3] {
            assert_eq!(s.level(&at[i]), want[i], "{groups:?} p{i}");
        }
        drop(s);

        // Asked whether a level is given first (the first group that gives
        // it ends the reading), then for the level itself: exact.
        let p = user();
        let s = p.cell_security(&model, cube).unwrap();
        for i in 0..12 {
            for need in [Level::Read, Level::Write] {
                assert_eq!(s.allows(&at[i], need), want[i].is_none_or(|l| l >= need), "{groups:?} p{i} {need:?}");
            }
            assert_eq!(s.level(&at[i]), want[i], "{groups:?} p{i}");
        }
        drop(s);

        // Every cell (the stored rights are read in one pass on the way),
        // and again by the next asker of the same request.
        let p = user();
        for _ in 0..2 {
            let s = p.cell_security(&model, cube).unwrap();
            for i in 0..PIERS {
                assert_eq!(s.level(&at[i]), want[i], "{groups:?} p{i}");
                assert_eq!(s.allows(&at[i], Level::Read), want[i].is_none_or(|l| l >= Level::Read));
            }
            assert_eq!(s.restricts(Level::Read), want.iter().flatten().any(|l| *l < Level::Read), "{groups:?}");
            assert_eq!(s.restricts(Level::Write), want.iter().flatten().any(|l| *l < Level::Write), "{groups:?}");
        }
    }
    // An administrator, and a cube without a security cube: no restriction.
    assert!(Principal::new("a".into(), vec!["ADMIN".into()], true).cell_security(&model, cube).is_none());
    let reader = Principal::new("u".into(), vec!["Wardens".into()], false);
    assert!(reader.cell_security(&model, model.cube("}CellSecurity_Harbor").unwrap()).is_none());
}

#[test]
fn rights_that_change_are_the_new_ones() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbor(dir.path());
    grant(&db, &[(7, "Pilots", "READ")]);
    let groups = vec!["Pilots".to_string()];
    let ask = |principal: &Principal| -> Vec<Option<Level>> {
        let model = db.model();
        let s = principal.cell_security(&model, model.cube("Harbor").unwrap()).unwrap();
        // (Whether anything is restricted first: the stored rights are few,
        // and read in one pass for it.)
        let _ = s.restricts(Level::Read);
        [7, 8, 9].iter().map(|i| s.level(&coords(&db, *i))).collect()
    };
    let p = Principal::new("u".into(), groups.clone(), false);
    assert_eq!(ask(&p), [Some(Level::Read), None, None]);
    grant(&db, &[(8, "Pilots", "NONE"), (7, "Pilots", "WRITE")]);
    // The same request's principal, and another request's.
    assert_eq!(ask(&p), [Some(Level::Write), Some(Level::None), None]);
    assert_eq!(ask(&Principal::new("v".into(), groups.clone(), false)), [Some(Level::Write), Some(Level::None), None]);
    // A right taken back.
    grant(&db, &[(7, "Pilots", "")]);
    assert_eq!(ask(&p), [None, Some(Level::None), None]);
    // Another user's groups are another's rights.
    assert_eq!(ask(&Principal::new("w".into(), vec!["Idlers".into()], false)), [None, None, None]);

    // Rights that a rule gives are read cell by cell.
    db.execute(vec![Op::SetRules {
        cube: "}CellSecurity_Harbor".into(),
        rules: Some("['Pilots'] = S: IF(DIMIX('Pier', !Pier) > 9, 'NONE', 'READ');\n".into()),
    }])
    .unwrap();
    let model = db.model();
    let p = Principal::new("u".into(), groups, false);
    let s = p.cell_security(&model, model.cube("Harbor").unwrap()).unwrap();
    assert!(s.restricts(Level::Read));
    for i in 0..PIERS {
        let want = if i + 1 > 9 { Level::None } else { Level::Read };
        assert_eq!(s.level(&coords(&db, i)), Some(want), "p{i}");
        assert_eq!(s.allows(&coords(&db, i), Level::Read), want >= Level::Read, "p{i}");
    }
}

/// A formula shows every pier's one value or none, whichever way the rights
/// are read: none for the hidden ones.
#[test]
fn queries_see_no_hidden_cell() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbor(dir.path());
    let rights = rights();
    grant(&db, &rights);
    let model = db.model();
    let groups = ["Wardens", "Pilots"];
    let p = Principal::new("u".into(), groups.iter().map(|g| (*g).to_string()).collect(), false);
    let filter = ElementFilter::new(&model, &p);
    let q = mdx::parse_query(
        "WITH MEMBER [Gauge].[Gauge].[Seen] AS [Gauge].[Gauge].[Depth] + 0 \
         SELECT {[Gauge].[Gauge].[Seen]} ON 0, {[Pier].[Pier].Members} ON 1 FROM [Harbor]",
    )
    .unwrap();
    let r = mdx::execute(&model, &q, MdxOptions::default(), &filter).unwrap();
    assert_eq!(r.cells.len(), PIERS);
    let by_pier: HashMap<usize, bool> =
        (0..PIERS).map(|i| (i, expected(&rights, &groups, i).is_none_or(|l| l >= Level::Read))).collect();
    for (i, c) in r.cells.iter().enumerate() {
        let shown = matches!(c.value, CellValue::Number(n) if n == 1.0) && !c.is_null;
        assert_eq!((shown, c.is_null), (by_pier[&i], !by_pier[&i]), "p{i}: {:?}", c.value);
    }
    // A user whose groups are given READ or more wherever they are given
    // anything: nothing is hidden.
    let p = Principal::new("u".into(), vec!["Pilots".into()], false);
    let filter = ElementFilter::new(&model, &p);
    let r = mdx::execute(&model, &q, MdxOptions::default(), &filter).unwrap();
    assert!(r.cells.iter().all(|c| matches!(c.value, CellValue::Number(n) if n == 1.0)));
}

/// A member filter keeps what it worked out for its request without a
/// lock, so it answers on its request's thread only: asked on another
/// about a cube it has yet to work out, it refuses (in every build)
/// instead of writing what the first is reading.
#[test]
fn a_filter_asked_on_another_thread_refuses() {
    use saltydb_core::mdx::MemberFilter;
    let dir = tempfile::tempdir().unwrap();
    let db = harbor(dir.path());
    let model = db.model();
    let p = Principal::new("u".into(), vec!["Pilots".into()], false);
    let filter = ElementFilter::new(&model, &p);
    let cube = model.cube("Harbor").unwrap();
    let elsewhere = std::thread::scope(|s| s.spawn(|| filter.hides_cells(cube)).join());
    assert!(elsewhere.is_err());
}

/// Totals and cells of rules are kept once for everybody: asked by an
/// administrator, by users from whom other cells are hidden (each in a
/// group of their own) and by the administrator again, nothing is worked
/// out after the first, and no user is shown a cell hidden from them.
#[test]
fn users_with_hidden_cells_share_the_totals_kept() {
    const USERS: usize = 40;
    let dir = tempfile::tempdir().unwrap();
    let db = harbor(dir.path());
    let element = |d: &str, n: &str, element_type| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type,
    };
    let mut ops = vec![element("Pier", "All", ElementType::Consolidated)];
    ops.extend((0..PIERS).map(|i| Op::AddEdge {
        dimension: "Pier".into(),
        hierarchy: String::new(),
        parent: "All".into(),
        child: format!("p{i}"),
        weight: 1.0,
    }));
    ops.push(element("Gauge", "Twice", ElementType::Numeric));
    ops.push(element("Gauge", "Share", ElementType::Numeric));
    let rules = "['Twice'] = N: ['Depth'] * 2; ['Share'] = ['Twice'] \\ ['Depth'];";
    ops.push(Op::SetRules { cube: "Harbor".into(), rules: Some(rules.into()) });
    ops.extend((0..USERS).map(|u| Op::CreateGroup { name: format!("g{u}") }));
    db.execute(ops).unwrap();
    let own: Vec<String> = (0..USERS).map(|u| format!("g{u}")).collect();
    grant(&db, &own.iter().enumerate().map(|(u, g)| (u, g.as_str(), "NONE")).collect::<Vec<_>>());
    let model = db.model();
    let q = mdx::parse_query(
        "WITH MEMBER [Gauge].[Gauge].[Seen] AS [Gauge].[Gauge].[Depth] + [Gauge].[Gauge].[Twice] \
         SELECT {[Gauge].[Gauge].[Seen], [Gauge].[Gauge].[Share], [Gauge].[Gauge].[Twice]} ON 0, \
         {[Pier].[Pier].[All], [Pier].[Pier].Members} ON 1 FROM [Harbor]",
    )
    .unwrap();
    let ask = |p: &Principal| {
        let _ = saltydb_core::rules::stats::take();
        let filter = ElementFilter::new(&model, p);
        let r = mdx::execute(&model, &q, MdxOptions::default(), &filter).unwrap();
        let s = saltydb_core::rules::stats::take();
        let work = [
            s.reads,
            s.consolidations,
            s.nonzero_sets,
            s.dense_cells,
            s.consolidated_cells,
            s.stored_scans,
            s.kernel_rounds,
            s.slices_computed,
            s.rule_leaves_computed,
        ];
        let rows: Vec<String> =
            r.axes[1].tuples.iter().map(|t| t.iter().map(|m| m.name.to_string()).collect()).collect();
        let cells: Vec<Option<f64>> = r
            .cells
            .iter()
            .map(|c| match c.value {
                _ if c.is_null => None,
                CellValue::Number(n) => Some(n),
                CellValue::String(ref s) => panic!("{s}"),
            })
            .collect();
        (rows, cells, work)
    };
    let admin = Principal::new("a".into(), vec!["ADMIN".into()], true);
    let (rows, all, first) = ask(&admin);
    assert_eq!(all[..3], [Some(900.0), Some(2.0), Some(600.0)]);
    let (_, again, kept) = ask(&admin);
    assert_eq!(again, all);
    assert!(kept.iter().sum::<u64>() < first.iter().sum::<u64>(), "{kept:?} after {first:?}");
    for (u, group) in own.iter().enumerate() {
        let (_, cells, work) = ask(&Principal::new(format!("u{u}"), vec![group.clone()], false));
        assert_eq!(work, kept, "{group}");
        for (i, (cell, all)) in cells.iter().zip(&all).enumerate() {
            // (The formula over the hidden cell; the total is everybody's.
            // The cube's own hidden cells are the server's to blank.)
            let hidden = i % 3 == 0 && rows[i / 3] == format!("p{u}");
            assert_eq!(*cell, all.filter(|_| !hidden), "{group} {}", rows[i / 3]);
        }
    }
    let (_, last, work) = ask(&admin);
    assert_eq!((last, work), (all, kept));
}

/// Rights that rest on a cell worked out from a circular one, where the
/// number in between is kept: in an evaluation over many cells (a query),
/// and between two reads of one snapshot. Each right is `NONE`, not that
/// asked first alone.
#[test]
fn a_right_is_none_where_the_undefined_cell_it_rests_on_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let db = harbor(dir.path());
    let rules = |cube: &str, text: &str| {
        db.execute(vec![Op::SetRules { cube: cube.into(), rules: Some(text.into()) }]).unwrap();
        let model = db.model();
        assert!(!model.rules_broken(model.cube(cube).unwrap()), "{text}");
    };
    db.execute(vec![Op::AddElement {
        dimension: "Gauge".into(),
        hierarchy: String::new(),
        name: "Label".into(),
        element_type: ElementType::String,
    }])
    .unwrap();
    rules(
        "Harbor",
        "['p0', 'Swell'] = N: ['Swell'] + 1; ['p1', 'Swell'] = N: IF(['p0', 'Swell'] > 0, 9, 5); \
         ['Label'] = S: IF(['Swell'] > 5, 'high', 'low');",
    );
    let hidden = "S: IF(DB('Harbor', 'p1', 'Swell') > 5, 'NONE', 'READ');";
    rules("}CellSecurity_Harbor", &format!("['p2'] = {hidden} ['p3'] = {hidden} ['p4'] = S: 'READ';"));
    let model = db.model();
    let harbor = model.cube("Harbor").unwrap();
    let p1 = model.resolve(harbor, &["p1".into(), "Swell".into()]).unwrap();
    let at: Vec<Vec<u32>> = [2, 3, 4].iter().map(|i| coords(&db, *i)).collect();
    let levels = || -> Vec<Option<Level>> {
        let user = Principal::new("u".into(), vec!["Wardens".into()], false);
        let rights = user.cell_security(&model, harbor).unwrap();
        at.iter().map(|c| rights.level(c)).collect()
    };
    let want = [Some(Level::None), Some(Level::None), Some(Level::Read)];
    assert_eq!(levels(), want);
    {
        let _query = saltydb_core::rules::evaluation();
        assert_eq!(levels(), want, "in one evaluation");
    }
    {
        let _query = saltydb_core::rules::evaluation();
        assert_eq!(model.read_cell(harbor, &p1).unwrap(), CellValue::Number(5.0));
        assert_eq!(levels(), want, "read by the query before");
    }
    {
        // (The numbers that texts read are read before them, in a block.)
        let _query = saltydb_core::rules::evaluation();
        let labels: Vec<Vec<u32>> = (1..60)
            .map(|i| model.resolve(harbor, &[format!("p{i}").as_str().into(), "Label".into()]).unwrap())
            .collect();
        let labels: Vec<&[u32]> = labels.iter().map(Vec::as_slice).collect();
        assert_eq!(model.read_many(harbor, &labels).unwrap()[0], CellValue::String("low".into()));
        assert_eq!(levels(), want, "read by the query before in a block");
    }
    let cubes: Vec<_> = model.cubes().cloned().collect();
    let _snapshot = saltydb_core::cube::Snapshot::take(&cubes);
    for n in 0..3 {
        assert_eq!(levels(), want, "at a snapshot, asked {n} times before");
    }
}
