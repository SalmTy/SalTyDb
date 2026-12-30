//! Picklists from element attributes and the }PickList_<cube> control cube.

use saltydb_core::config::SyncMode;
use saltydb_core::mdx::{self, AllowAll, MdxOptions};
use saltydb_core::{AttrValue, AttributeKind, CellWrite, Database, DatabaseConfig, ElementType, Op};

fn add(dim: &str, name: &str, t: ElementType) -> Op {
    Op::AddElement { dimension: dim.into(), hierarchy: String::new(), name: name.into(), element_type: t }
}

#[test]
fn picklists_from_attributes_and_control_cube() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Pick", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = vec![Op::CreateDimension { name: "R".into() }, Op::CreateDimension { name: "M".into() }];
    for r in ["A", "B"] {
        ops.push(add("R", r, ElementType::Numeric));
    }
    for m in ["Status", "Owner", "Region", "Plain"] {
        ops.push(add("M", m, ElementType::String));
    }
    ops.push(Op::CreateSubset {
        dimension: "R".into(),
        hierarchy: String::new(),
        name: "OnlyB".into(),
        expression: Some("{[R].[R].[B]}".into()),
        elements: vec![],
    });
    ops.push(Op::AddAttribute { dimension: "M".into(), name: "Picklist".into(), kind: AttributeKind::String });
    ops.push(Op::CreateCube { name: "C".into(), dimensions: vec!["R".into(), "M".into()] });
    for (m, def) in [("Status", "static:Open:Closed:On Hold"), ("Owner", "dimension:R"), ("Region", "subset:R:OnlyB")] {
        ops.push(Op::SetAttribute {
            dimension: "M".into(),
            hierarchy: String::new(),
            element: m.into(),
            attribute: "Picklist".into(),
            value: Some(AttrValue::Text(def.into())),
        });
    }
    db.execute(ops).unwrap();
    let run = |db: &Database| {
        let model = db.model();
        let q = mdx::parse_query("SELECT {[M].[M].Members} ON 0, {[R].[R].[A]} ON 1 FROM [C]").unwrap();
        mdx::execute(&model, &q, MdxOptions::default(), &AllowAll)
            .unwrap()
            .cells
            .into_iter()
            .map(|c| c.picklist.map(|p| (*p).clone()))
            .collect::<Vec<_>>()
    };
    let s = |v: &[&str]| Some(v.iter().map(|x| x.to_string()).collect::<Vec<_>>());
    assert_eq!(run(&db), vec![s(&["Open", "Closed", "On Hold"]), s(&["A", "B"]), s(&["B"]), None]);

    // The control cube takes precedence for the cells it defines.
    db.execute(vec![
        Op::CreateDimension { name: "}PickList".into() },
        add("}PickList", "Value", ElementType::String),
        Op::CreateCube { name: "}PickList_C".into(), dimensions: vec!["R".into(), "M".into(), "}PickList".into()] },
    ])
    .unwrap();
    let model = db.model();
    let pc = model.cube("}PickList_C").unwrap();
    let coords = model.resolve(pc, &["A".into(), "Plain".into(), "Value".into()]).unwrap();
    db.execute(vec![Op::WriteCells {
        cube: "}PickList_C".into(),
        cells: vec![CellWrite { coords, value: "static|x|y".into() }],
    }])
    .unwrap();
    assert_eq!(run(&db)[3], s(&["x", "y"]));
    assert_eq!(run(&db)[0], s(&["Open", "Closed", "On Hold"]));

    // One list for a definition, whichever source gives it and whichever
    // cell: the control cube's for (A, Status) is the attribute's for B.
    let coords = model.resolve(pc, &["A".into(), "Status".into(), "Value".into()]).unwrap();
    db.execute(vec![Op::WriteCells {
        cube: "}PickList_C".into(),
        cells: vec![CellWrite { coords, value: "static:Open:Closed:On Hold".into() }],
    }])
    .unwrap();
    let model = db.model();
    let cube = model.cube("C").unwrap();
    let sources = saltydb_core::picklist::Sources::new(&model, cube, &AllowAll).unwrap();
    let at = |r: &str, m: &str| {
        sources.at(&model.resolve(cube, &[r.into(), m.into()]).unwrap()).unwrap().expect("a picklist")
    };
    for m in ["Status", "Owner", "Region"] {
        assert!(std::sync::Arc::ptr_eq(&at("A", m), &at("B", m)), "{m}");
    }
    assert!(!std::sync::Arc::ptr_eq(&at("A", "Status"), &at("A", "Owner")));
    assert_eq!(*at("A", "Plain"), ["x", "y"]);
}

/// A cell put together from a result's columns is 80 bytes (a response
/// that reads cells one by one makes as many of them): the value, the
/// coordinates, the format, a pointer for the picklist few cells have, the
/// flags.
#[test]
fn a_result_cell_stays_small() {
    assert!(
        std::mem::size_of::<saltydb_core::mdx::CellResult>() <= 80,
        "{} bytes",
        std::mem::size_of::<saltydb_core::mdx::CellResult>()
    );
    assert!(std::mem::size_of::<saltydb_core::CellValue>() <= 24);
}

/// Hides the element `B` of the dimension `R`.
struct HideB(saltydb_core::ElementId);

impl mdx::MemberFilter for HideB {
    fn visible(&self, dimension: &str, _hierarchy: &str, element: saltydb_core::ElementId) -> bool {
        !(dimension == "R" && element == self.0)
    }
}

/// A picklist naming a dimension or a subset (static or dynamic) offers the
/// elements the asking user may read, not every element (architecture A11).
#[test]
fn a_picklist_of_elements_offers_those_the_user_may_read() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Pick", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = vec![Op::CreateDimension { name: "R".into() }, Op::CreateDimension { name: "M".into() }];
    for r in ["A", "B", "C"] {
        ops.push(add("R", r, ElementType::Numeric));
    }
    for m in ["Owner", "Listed", "Queried"] {
        ops.push(add("M", m, ElementType::String));
    }
    ops.push(Op::CreateSubset {
        dimension: "R".into(),
        hierarchy: String::new(),
        name: "AB".into(),
        expression: None,
        elements: vec!["A".into(), "B".into()],
    });
    ops.push(Op::CreateSubset {
        dimension: "R".into(),
        hierarchy: String::new(),
        name: "BC".into(),
        expression: Some("{[R].[R].[B], [R].[R].[C]}".into()),
        elements: vec![],
    });
    ops.push(Op::AddAttribute { dimension: "M".into(), name: "Picklist".into(), kind: AttributeKind::String });
    ops.push(Op::CreateCube { name: "C".into(), dimensions: vec!["R".into(), "M".into()] });
    for (m, def) in [("Owner", "dimension:R"), ("Listed", "subset:R:AB"), ("Queried", "subset:R:BC")] {
        ops.push(Op::SetAttribute {
            dimension: "M".into(),
            hierarchy: String::new(),
            element: m.into(),
            attribute: "Picklist".into(),
            value: Some(AttrValue::Text(def.into())),
        });
    }
    db.execute(ops).unwrap();
    let model = db.model();
    let b = model.dimension("R").unwrap().lookup("R", "B").unwrap();
    let q = mdx::parse_query("SELECT {[M].[M].Members} ON 0, {[R].[R].[A]} ON 1 FROM [C]").unwrap();
    let lists = |filter: &dyn mdx::MemberFilter| {
        mdx::execute(&model, &q, MdxOptions::default(), filter)
            .unwrap()
            .cells
            .into_iter()
            .map(|c| c.picklist.map(|p| p.join(",")).unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(lists(&AllowAll), ["A,B,C", "A,B", "B,C"]);
    assert_eq!(lists(&HideB(b)), ["A,C", "A", "C"]);
}

/// Hides the element `Y` of the dimension `P`, and may only be asked on the
/// thread it was made on (as a request's element security).
struct OnItsThread(std::thread::ThreadId, saltydb_core::ElementId);

impl mdx::MemberFilter for OnItsThread {
    fn visible(&self, dimension: &str, _hierarchy: &str, element: saltydb_core::ElementId) -> bool {
        assert_eq!(std::thread::current().id(), self.0, "the filter was asked on another thread");
        !(dimension == "P" && element == self.1)
    }
}

/// A grid large enough to have its cells made on several threads works its
/// picklists out with the user's element security on the request's own
/// thread (that security keeps what it learns per request, unshared).
#[test]
fn a_large_grid_asks_element_security_on_its_own_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Pick", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = vec![
        Op::CreateDimension { name: "R".into() },
        Op::CreateDimension { name: "M".into() },
        Op::CreateDimension { name: "P".into() },
    ];
    for r in 0..70_000 {
        ops.push(add("R", &format!("r{r}"), ElementType::Numeric));
    }
    for p in ["X", "Y", "Z"] {
        ops.push(add("P", p, ElementType::Numeric));
    }
    ops.push(add("M", "Owner", ElementType::String));
    ops.push(Op::AddAttribute { dimension: "M".into(), name: "Picklist".into(), kind: AttributeKind::String });
    ops.push(Op::CreateCube { name: "C".into(), dimensions: vec!["R".into(), "M".into()] });
    ops.push(Op::SetAttribute {
        dimension: "M".into(),
        hierarchy: String::new(),
        element: "Owner".into(),
        attribute: "Picklist".into(),
        value: Some(AttrValue::Text("dimension:P".into())),
    });
    db.execute(ops).unwrap();
    let model = db.model();
    let y = model.dimension("P").unwrap().lookup("P", "Y").unwrap();
    let q = mdx::parse_query("SELECT {[M].[M].[Owner]} ON 0, {[R].[R].Members} ON 1 FROM [C]").unwrap();
    let filter = OnItsThread(std::thread::current().id(), y);
    let cells = mdx::execute(&model, &q, MdxOptions::default(), &filter).unwrap().cells;
    assert_eq!(cells.len(), 70_000);
    assert!(cells.into_iter().all(|c| c.picklist.is_some_and(|p| p.join(",") == "X,Z")));
}

/// A value is refused with an error where the list of its cell fails (the rule
/// of the control cube, or of the attribute, names a cube that is not there); an
/// empty one is taken, and the cell is shown without a list. (Any was taken.)
#[test]
fn a_value_whose_list_fails_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Pick", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let rules = |cube: &str, text: &str| Op::SetRules { cube: cube.into(), rules: Some(text.into()) };
    db.execute(vec![
        Op::CreateDimension { name: "R".into() },
        Op::CreateDimension { name: "M".into() },
        Op::CreateDimension { name: "}PickList".into() },
        add("}PickList", "Value", ElementType::String),
        add("R", "A", ElementType::Numeric),
        add("R", "B", ElementType::Numeric),
        add("M", "v", ElementType::Numeric),
        add("M", "w", ElementType::Numeric),
        Op::AddAttribute { dimension: "M".into(), name: "Picklist".into(), kind: AttributeKind::String },
        Op::CreateCube { name: "C".into(), dimensions: vec!["R".into(), "M".into()] },
        Op::CreateCube { name: "}PickList_C".into(), dimensions: vec!["R".into(), "M".into(), "}PickList".into()] },
        rules("}PickList_C", "['A'] = S: DB('No' | 'where', !R, !M); ['B', 'v'] = S: 'static:5:7';"),
        rules("}ElementAttributes_M", "['w', 'Picklist'] = S: DB('No' | 'where', !M);"),
    ])
    .unwrap();
    let model = db.model();
    let cube = model.cube("C").unwrap();
    let held = saltydb_core::picklist::Sources::held_to(&model, cube, &AllowAll).unwrap();
    let shown = saltydb_core::picklist::Sources::new(&model, cube, &AllowAll).unwrap();
    // (By the control cube's rule, by the attribute's.)
    for at in [["A", "v"], ["B", "w"]] {
        let k = model.resolve(cube, &at.map(Into::into)).unwrap();
        for value in [5.0, 6.0] {
            let e = held.refuses(&k, &value.into()).expect_err(&format!("{at:?} {value}"));
            assert!(e.to_string().contains("cannot be checked"), "{at:?}: {e}");
        }
        assert!(!held.refuses(&k, &0.0.into()).unwrap(), "{at:?}");
        assert_eq!(shown.at(&k).unwrap(), None, "{at:?}");
    }
    let k = model.resolve(cube, &["B".into(), "v".into()]).unwrap();
    assert_eq!([5.0, 6.0].map(|v: f64| held.refuses(&k, &v.into()).unwrap()), [false, true]);
}
