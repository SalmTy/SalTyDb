use super::*;

/// Every property selected (`$select=*`): `*` in the context, before
/// any other named, as on the reference server.
#[test]
fn a_star_selected_is_in_the_context() {
    let opts = |select: &[&str]| QueryOptions {
        select: Some(select.iter().map(|s| s.to_string()).collect()),
        ..QueryOptions::default()
    };
    assert_eq!(select_expand_context("Element", &opts(&["*"]), 0), "(*)");
    assert_eq!(select_expand_context("Element", &opts(&["Name", "*"]), 0), "(*,Name)");
    assert_eq!(select_expand_context("Element", &opts(&["Name"]), 0), "(Name)");
}

/// A thread outside any request is nobody: no name, no groups and not
/// an administrator (code that forgot to carry the caller across a
/// thread ran as one: architecture A11).
#[test]
fn outside_a_request_the_caller_is_nobody() {
    let p = std::thread::spawn(|| {
        let p = principal();
        (p.user.clone(), p.groups.clone(), p.admin)
    })
    .join()
    .unwrap();
    assert_eq!(p, (String::new(), Vec::new(), false));
}

/// Regression: a process or chore run that failed for a name not found
/// or taken was answered again on a node whose catalog had moved (its
/// `404`, and the `400` every "already exists" was marked with), so it ran
/// twice, though it may have committed or written files before failing.
/// A refusal for a name is answered again; a run is not.
#[test]
fn a_failed_run_is_never_answered_again() {
    let req = |path| Request {
        method: "POST",
        path,
        query: None,
        body: b"",
        upload: None,
        conditions: Conditions::default(),
    };
    let exists = || Error::exists("Dimension", "D");
    let missing = || Error::not_found("Dimension", "D");
    assert!(not_found(&Reply::from(exists()), &req("Dimensions")));
    assert!(not_found(&Reply::from(missing()), &req("Dimensions")));
    let run = req(concat!("Processes('p')/", crate::schema_alias!(), ".ExecuteWithReturn"));
    assert!(!not_found(&crate::process::ran(exists()), &run));
    assert!(!not_found(&crate::process::ran(missing()), &run));
    assert!(!not_found(&crate::process::ran(Error::invalid("x")), &req("ExecuteMDX")));
}

#[test]
fn iso_dates() {
    assert_eq!(iso_ms(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(iso_ms(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    assert_eq!(iso_ms(951_782_400_000), "2000-02-29T00:00:00.000Z");
}

#[test]
fn selected_properties() {
    let entity = || {
        json!({ "@odata.etag": "W/\"1\"", "Name": "p", "HasSecurityAccess": false, "Code": "x" })
            .as_object()
            .cloned()
            .unwrap()
    };
    let sel = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let keys = |m: Map<String, Value>| m.keys().cloned().collect::<Vec<_>>();
    // Without one, or with `*`: everything, and no `@odata.id`.
    assert_eq!(select_props(entity(), None, Some("P('p')".into())), entity());
    assert_eq!(select_props(entity(), Some(&sel(&["*", "Code"])), Some("P('p')".into())), entity());
    // Annotations stay; names match whatever their case.
    assert_eq!(keys(select_props(entity(), Some(&sel(&["code"])), None)), ["@odata.etag", "Code"]);
    // The entity is named where its key is not among them.
    let m = select_props(entity(), Some(&sel(&["Code"])), Some("P('p')".into()));
    assert_eq!(m["@odata.id"], json!("P('p')"));
    assert_eq!(keys(m), ["@odata.id", "@odata.etag", "Code"]);
    assert!(!select_props(entity(), Some(&sel(&["name", "Code"])), Some("P('p')".into())).contains_key("@odata.id"));
    assert_eq!(keys(select_props(entity(), Some(&sel(&["Nothing"])), None)), ["@odata.etag"]);
}

#[test]
fn the_context_comes_first() {
    let mut v = json!({ "Name": "p", "Code": "x" });
    prepend_context(&mut v, "$metadata#P/$entity".into());
    assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), ["@odata.context", "Name", "Code"]);
    let mut list = json!([1]);
    prepend_context(&mut list, "c".into());
    assert_eq!(list, json!([1]));
}

/// A list read from a body as it comes: each element handed over in
/// order; a body that is not JSON is refused as such even after an
/// element was refused; the first refusal stops the hand-over; a key
/// given twice counts the last time; strict as `parse_body` is.
#[test]
fn lists_are_read_from_bodies_as_they_come() {
    let read = |body: &str, key: Option<&str>, whole: bool, refuse: Option<i64>| {
        let mut seen: Vec<Option<Value>> = Vec::new();
        let r = read_list(body.as_bytes(), key, whole, |e| {
            let refused = refuse.is_some() && e.as_ref().and_then(|v| v.get("n")).and_then(Value::as_i64) == refuse;
            seen.push(e);
            match refused {
                true => Err(bad_request("refused")),
                false => Ok(()),
            }
        });
        (r, seen)
    };
    let (r, seen) = read(r#"{"a": 1, "Updates": [{"n": 1}, {"n": 2}], "b": [3]}"#, Some("Updates"), false, None);
    assert!(matches!(r, Ok(Listed::Under)));
    assert_eq!(seen, vec![None, Some(json!({"n": 1})), Some(json!({"n": 2}))]);
    // The first refusal is the answer, and nothing is handed over after it.
    let (r, seen) = read(r#"{"Updates": [{"n": 1}, {"n": 2}, {"n": 3}]}"#, Some("Updates"), false, Some(2));
    assert_eq!(r.err().map(|e| e.status), Some(400));
    assert_eq!(seen.len(), 3);
    // A body that is not JSON further on: refused as such.
    for bad in [
        r#"{"Updates": [{"n": 2}, {"n": 3},]}"#,
        r#"{"Updates": [{"n": 2}], "x": 1e999}"#,
        "{\"Updates\": [{\"n\": 2}], \"s\": \"a\nb\"}",
        r#"{"Updates": [{"n": 2}]} x"#,
    ] {
        let (r, _) = read(bad, Some("Updates"), false, Some(2));
        let e = r.err().expect(bad);
        assert!(String::from_utf8_lossy(&e.body_bytes()).contains("Invalid JSON"), "{bad}");
    }
    // A key given twice: the last counts (a list, or not one).
    let (r, seen) = read(r#"{"Updates": [{"n": 2}], "Updates": [{"n": 5}]}"#, Some("Updates"), false, Some(2));
    assert!(matches!(r, Ok(Listed::Under)));
    assert_eq!(seen.last(), Some(&Some(json!({"n": 5}))));
    let (r, _) = read(r#"{"Updates": [{"n": 2}], "Updates": 7}"#, Some("Updates"), false, Some(2));
    assert!(matches!(r, Ok(Listed::Other(v)) if v == json!({"Updates": 7})));
    // No such key, or no object: as a tree; an array is the list when allowed.
    assert!(
        matches!(read(r#"{"a": [1]}"#, Some("Updates"), false, None).0, Ok(Listed::Other(v)) if v == json!({"a": [1]}))
    );
    assert!(matches!(read(" \n", Some("Updates"), false, None).0, Ok(Listed::Other(v)) if v == json!({})));
    assert!(matches!(read("[1, 2]", Some("Updates"), false, None).0, Ok(Listed::Other(v)) if v == json!([1, 2])));
    let (r, seen) = read(r#"[{"n": 1}, 2]"#, None, true, None);
    assert!(matches!(r, Ok(Listed::Whole)));
    assert_eq!(seen, vec![None, Some(json!({"n": 1})), Some(json!(2))]);
    assert!(matches!(read(r#"{"": [1]}"#, None, true, None).0, Ok(Listed::Other(v)) if v == json!({"": [1]})));
}

#[test]
fn request_bodies() {
    assert_eq!(parse_body(b"").ok(), Some(json!({})));
    assert_eq!(parse_body(b" \r\n\t").ok(), Some(json!({})));
    assert_eq!(parse_body(br#"{"a":1}"#).ok(), Some(json!({ "a": 1 })));
    assert!(parse_body(b"{").is_err());
    // Strict JSON: no raw line break inside a string.
    assert!(parse_body(b"{\"a\":\"x\ny\"}").is_err());
}

/// A collection and a single entity decide alike whether they are
/// written as they are sent, on each of the conditions (they asked it
/// in their own words, the same conditions in another order).
#[test]
fn written_as_sent_decides_for_collections_and_entities_alike() {
    let model = Model::default();
    let dim = |name: &str, n: usize| {
        let mut d = Dimension::new(name).unwrap();
        for i in 0..n {
            d.add_element(name, &format!("e{i}"), ElementType::Numeric).unwrap();
        }
        Arc::new(d)
    };
    let (wide, narrow) = (dim("Wide", DIRECT_ELEMENTS + 500), dim("Narrow", 10));
    let q = |s: &str| QueryOptions::parse_query(Some(s)).unwrap().0;
    let entity = |node: &Node, opts: &QueryOptions| {
        let one = written_as_sent(&model, std::slice::from_ref(node), 1, opts);
        let streamed = matches!(stream_entity(&Arc::new(model.clone()), node, opts, String::new()), Ok(Some(_)));
        assert_eq!(one, streamed, "a single entity decides as written_as_sent does");
        one
    };
    let hierarchy = |d: &Arc<Dimension>| Node::Hierarchy(d.clone(), d.name().to_string());

    // Nothing listed: nothing to write.
    assert!(!written_as_sent(&model, &[], 0, &q("")));
    // A hierarchy expanding its many elements, as an entity and as a
    // collection of one.
    let all = q("$expand=Elements");
    assert!(entity(&hierarchy(&wide), &all));
    assert!(written_as_sent(&model, &[hierarchy(&wide)], 1, &all));
    // Two levels down.
    let deep = q("$expand=Hierarchies($expand=Elements)");
    assert!(entity(&Node::Dimension(wide.clone()), &deep));
    assert!(written_as_sent(&model, &[Node::Dimension(wide.clone())], 1, &deep));
    // Few elements: made whole.
    assert!(!entity(&hierarchy(&narrow), &all));
    assert!(!written_as_sent(&model, &[hierarchy(&narrow)], 1, &all));
    // The same many elements filtered on the way: an expansion that
    // could fail half way is made whole, large or not.
    let filtered = q("$expand=Elements($filter=Name eq 'e1')");
    assert!(!entity(&hierarchy(&wide), &filtered));
    assert!(!written_as_sent(&model, &[hierarchy(&wide)], 1, &filtered));

    // Many elements listed by themselves.
    let elements = match hierarchy(&wide).nav(&model, "Elements") {
        Some(Nav::Many(list)) => list,
        _ => panic!("elements"),
    };
    let n = elements.len();
    assert!(written_as_sent(&model, &elements, n, &q("")));
    assert!(written_as_sent(&model, &elements, n, &q("$expand=Parents")));
    // Not after a `$top` leaves few of them.
    assert!(!written_as_sent(&model, &elements, 10, &q("")));
    // Not where an expansion is filtered, however many there are.
    assert!(!written_as_sent(&model, &elements, n, &q("$expand=Parents($filter=Name eq 'x')")));
    // Nor where an expansion names nothing there is.
    assert!(!written_as_sent(&model, &elements, n, &q("$expand=Nothing")));
}

#[test]
fn keys_are_escaped() {
    assert_eq!(key("}ElementAttributes_P"), "('%7DElementAttributes_P')");
    assert_eq!(key("it's"), "('it''s')");
}

/// `Backend` decorators (`Secured` and `Sandboxed`)
/// forward `sandbox()` and `session_subsets()` regardless of decorator order.
#[test]
fn backend_decorators_forward_sandbox_and_session_subsets() {
    struct Stub {
        model: Arc<Model>,
    }
    impl Backend for Stub {
        fn model(&self) -> Arc<Model> {
            self.model.clone()
        }
        fn execute(&mut self, _ops: Vec<Op>) -> saltydb_core::Result<()> {
            Ok(())
        }
    }

    let mut stub = Stub { model: Arc::new(Model::default()) };
    let subset = saltydb_core::dimension::Subset { name: "S".into(), elements: vec!["a".into()], expression: None };
    let subsets = Arc::new(vec![("D".to_string(), "D".to_string(), Arc::new(subset))]);
    let mut in_session = InSession { inner: &mut stub, subsets: subsets.clone(), seen: std::cell::RefCell::new(None) };
    let mut sandboxed = Sandboxed { inner: &mut in_session, owner: "u1".into(), name: "sb".into() };
    // Sandboxed wrapping InSession must still expose session_subsets.
    assert_eq!(sandboxed.session_subsets().len(), 1);
    assert_eq!(sandboxed.sandbox(), Some(("u1".into(), "sb".into())));

    // Secured wrapping Sandboxed + InSession must preserve both sandbox() and session_subsets().
    let secured = Secured {
        inner: &mut sandboxed,
        principal: saltydb_core::security::Principal::new("u1".into(), Vec::new(), false).into(),
        fresh: true,
        svc: None,
    };
    assert_eq!(secured.sandbox(), Some(("u1".into(), "sb".into())));
    assert_eq!(secured.session_subsets().len(), 1);
}

/// The gate on a user's changes finds no user for a sandbox copied to one
/// who is not there (not found), as the request's own check does, instead
/// of refusing a capability (63); one who is there is let through.
#[test]
fn a_sandbox_copied_to_no_user_is_not_found_at_the_gate() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = saltydb_core::DatabaseConfig::in_dir("gate", dir.path());
    c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
    let db = Database::open(c).unwrap();
    let user =
        |name: &str| Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true };
    Database::execute(
        &db,
        vec![user("u1"), user("u2"), Op::CreateSandbox { owner: "u1".into(), name: "Draft".into() }],
    )
    .unwrap();
    let model = db.model();
    let p = saltydb_core::security::Principal::for_user(&model, "u1").unwrap();
    let copy = |to: &str| {
        check_ops(
            &model,
            &p,
            &[Op::CopySandbox {
                owner: "u1".into(),
                name: "Draft".into(),
                to_owner: to.into(),
                to_name: "Copy".into(),
            }],
        )
    };
    match copy("Nobody") {
        Err(saltydb_core::Error::NotFound { kind: "User", name }) => assert_eq!(name, "Nobody"),
        other => panic!("{other:?}"),
    }
    copy("u2").unwrap();
}

/// Cells of a cellset as a test lays them out: numbers, a string, an
/// empty cell, a consolidation, cells a rule or a calculation gives, one
/// the caller may not write and one hidden from them, in formats plain,
/// grouped and percent.
pub(super) fn sample_cells() -> crate::cellset::Cells {
    use saltydb_core::mdx::CellResult;
    let cell = |value: CellValue, format: &str| CellResult {
        value,
        is_null: false,
        coords: None,
        consolidated: false,
        calculated: false,
        rule_derived: false,
        picklist: None,
        format_string: format.into(),
        hidden: false,
        restricted: false,
        annotated: false,
    };
    let n = |x: f64, format: &str| cell(CellValue::Number(x), format);
    let mut out = vec![
        n(0.0, ""),
        n(1234.5, "#,##0.00"),
        n(-0.125, "0.0"),
        n(0.375, "0%"),
        n(42.0, "0"),
        n(1e20, ""),
        n(f64::NAN, "#,##0"),
        n(7.25, "0.000"),
        cell(CellValue::String("Tide \"pool\" east".into()), ""),
        cell(CellValue::String(String::new()), ""),
    ];
    let mut empty = n(0.0, "#,##0.00");
    empty.is_null = true;
    out.push(empty);
    let mut total = n(99.5, "#,##0.0");
    total.consolidated = true;
    out.push(total);
    let mut ruled = n(3.0, "0.00");
    ruled.rule_derived = true;
    out.push(ruled);
    let mut calculated = n(8.0, "");
    calculated.calculated = true;
    out.push(calculated);
    let mut restricted = n(5.0, "");
    restricted.restricted = true;
    out.push(restricted);
    let mut hidden = n(11.0, "0.00");
    hidden.hidden = true;
    out.push(hidden);
    let mut noted = n(2.5, "");
    noted.annotated = true;
    noted.picklist = Some(std::sync::Arc::new(vec!["low".to_string(), "high".to_string()]));
    out.push(noted);
    out.into_iter().collect()
}

/// A filter or an order over a cellset's cells holds the cells for the
/// pass; a cell's property read under it, along any path, never takes the
/// cells' lock again: a second read of the lock on the same thread waits
/// behind a writer that waits for the first (the lock is fair and not
/// reentrant), and a path into a cell property (`Value/x`) read the
/// cell's properties through `Node::props`, which took it. A writer is
/// queued while the cells are held; every filter must still answer, and
/// as a cell rendered says (`HasDrillthrough` included).
#[test]
fn a_cell_read_under_the_held_cells_never_takes_their_lock_again() {
    let store = crate::cellset::CellsetStore::new(std::time::Duration::from_secs(60), 100, 0);
    let cs = store.insert(
        &crate::cellset::TEST_OWNER,
        None,
        "Nowhere".into(),
        Vec::new(),
        Vec::new(),
        sample_cells(),
        None,
        false,
        false,
        None,
    );
    let filters = [
        "Value/Amount eq 1",
        "Status/Name eq 'Data'",
        "Ordinal/Value eq 0",
        "HasDrillthrough eq false",
        "HasDrillthrough eq true",
        "Value eq 1234.5",
        "Status eq 'Null'",
        "Updateable eq 268435716",
        "Consolidated eq true",
    ];
    let (tx, rx) = std::sync::mpsc::channel();
    let held_cs = cs.clone();
    std::thread::spawn(move || {
        let model = Model::default();
        let held = held_cs.cells.read();
        let writer_cs = held_cs.clone();
        let writer = std::thread::spawn(move || drop(writer_cs.cells.write()));
        // (Long enough for the writer to be queued behind the read.)
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut answers = Vec::new();
        for f in filters {
            let expr = filter::parse(f).unwrap();
            let kept: Vec<usize> = (0..held.len())
                .filter(|i| {
                    let target =
                        FilterNode::with_cells(&model, Node::Cell(held_cs.clone(), *i), Some((&held_cs, &held)));
                    filter::evaluate(&expr, &target).unwrap_or(false)
                })
                .collect();
            let order = filter::parse("Value").unwrap();
            let keys: Vec<filter::Val> = (0..held.len())
                .map(|i| {
                    let target =
                        FilterNode::with_cells(&model, Node::Cell(held_cs.clone(), i), Some((&held_cs, &held)));
                    assert!(target.property(&["Value".to_string(), "x".to_string()]).is_none());
                    filter::evaluate_value(&order, &target).ok().unwrap()
                })
                .collect();
            answers.push((kept, keys.len()));
        }
        drop(held);
        writer.join().unwrap();
        let _ = tx.send(answers);
    });
    let answers = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("a cell's property read under the held cells waited for the queued writer");
    let model = Model::default();
    // The answers are those of each cell rendered whole.
    for (f, (kept, _)) in filters.iter().zip(&answers) {
        let expr = filter::parse(f).unwrap();
        let rendered: Vec<usize> = (0..cs.cells.read().len())
            .filter(|i| {
                let v = render_entity(
                    &model,
                    &Node::Cell(cs.clone(), *i),
                    &QueryOptions::parse_query(Some("$select=*")).unwrap().0,
                )
                .ok()
                .unwrap();
                rendered_matches(&expr, &v)
            })
            .collect();
        assert_eq!(kept, &rendered, "{f}");
    }
    assert_eq!(answers[4].0, Vec::<usize>::new(), "no cell of a cube not there has a drill");
    assert_eq!(answers[3].0.len(), cs.cells.read().len());
}

/// A filter or an order over the cells of a cellset whose query left out
/// whether a rule gives each cell and their picklists works those parts
/// out (a write of the cells) only before the pass holds the cells, never
/// under it: on one thread the write would wait for the read it holds.
/// Here every part stays pending (the cube is not there), so every reader
/// that works one out takes the write lock, and writers keep queueing on
/// the cells throughout.
#[test]
fn a_filter_works_out_what_the_query_left_out_before_it_holds_the_cells() {
    let store = crate::cellset::CellsetStore::new(std::time::Duration::from_secs(60), 100, 0);
    let cs = store.insert(
        &crate::cellset::TEST_OWNER,
        None,
        "Nowhere".into(),
        Vec::new(),
        Vec::new(),
        sample_cells(),
        None,
        true,
        false,
        None,
    );
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (cs, stop) = (cs.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                drop(cs.cells.write());
                std::thread::yield_now();
            }
        })
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let picked_cs = cs.clone();
    std::thread::spawn(move || {
        let model = Model::default();
        let cases = [
            (Some("RuleDerived eq true"), None),
            (Some("HasPicklist eq true"), None),
            (Some("Updateable eq 258 or PicklistValues eq null"), None),
            (Some("Value gt 0"), Some("HasPicklist")),
            (None, Some("RuleDerived")),
            (Some("Updateable gt 0"), Some("Updateable")),
            (None, Some("PicklistValues")),
        ];
        let mut found = Vec::new();
        for (f, o) in cases {
            for _ in 0..50 {
                let opts = QueryOptions {
                    filter: f.map(|f| filter::parse(f).unwrap()),
                    orderby: o.map(|o| vec![(filter::parse(o).unwrap(), true)]).unwrap_or_default(),
                    ..QueryOptions::default()
                };
                let items = (0..picked_cs.cells.read().len()).map(|i| Node::Cell(picked_cs.clone(), i));
                let (kept, matched) = render::pick_items(&model, items, &opts, None, true).ok().unwrap();
                found.push((kept.len(), matched));
            }
        }
        let _ = tx.send(found);
    });
    let found = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("a filter worked out what the query left out under the cells it held");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    writer.join().unwrap();
    assert_eq!(found.len(), 350);
    // (What each case keeps, as the cells show it.)
    let cells = sample_cells();
    let n = cells.len();
    let rule_derived = (0..n).filter(|&i| cells.view(i).is_some_and(|c| c.calculated || c.rule_derived)).count();
    let picklists = (0..n).filter(|&i| cells.view(i).is_some_and(|c| c.picklist.is_some())).count();
    assert!(rule_derived > 0 && picklists > 0);
    assert_eq!(found[0], (rule_derived, rule_derived));
    assert_eq!(found[50], (picklists, picklists));
    assert_eq!(found[200], (n, n));
}

/// Whether a cell rendered whole (as JSON) passes a filter.
fn rendered_matches(expr: &filter::Expr, v: &Value) -> bool {
    struct Rendered<'a>(&'a Value);
    impl Target for Rendered<'_> {
        fn property(&self, path: &[String]) -> Option<Value> {
            let mut v = self.0.get(&path[0])?.clone();
            for p in &path[1..] {
                v = match v {
                    Value::Object(m) => m.get(p).cloned().unwrap_or(Value::Null),
                    _ => return None,
                };
            }
            Some(v)
        }
        fn navigate(&self, _: &str) -> Option<Vec<Self>> {
            None
        }
    }
    filter::evaluate(expr, &Rendered(v)).unwrap_or(false)
}

/// A database for rendering members: Place (a, b, c and d under All,
/// attributes Caption, Code, Size, Label (an alias), Tag and Rank, the last
/// two given by rules of the attribute cube; some elements without a value
/// of some), Measure (m1 to m3, its caption spelt `caption`), cube Stock.
fn members_database(dir: &std::path::Path, places: usize) -> Arc<Database> {
    use saltydb_core::config::SyncMode;
    let mut c = saltydb_core::DatabaseConfig::in_dir("Members", dir);
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let add = |d: &str, name: &str, t: ElementType| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: name.into(),
        element_type: t,
    };
    let attribute =
        |name: &str, kind: AttributeKind| Op::AddAttribute { dimension: "Place".into(), name: name.into(), kind };
    let set = |e: &str, a: &str, v: AttrValue| Op::SetAttribute {
        dimension: "Place".into(),
        hierarchy: String::new(),
        element: e.into(),
        attribute: a.into(),
        value: Some(v),
    };
    let mut ops = vec![
        Op::CreateDimension { name: "Place".into() },
        Op::CreateDimension { name: "Measure".into() },
        add("Place", "All", ElementType::Consolidated),
    ];
    let names: Vec<String> = ["a", "b", "c", "d"]
        .iter()
        .map(|s| s.to_string())
        .chain((4..places).map(|i| format!("place number {i:06}")))
        .collect();
    for e in &names {
        ops.push(add("Place", e, ElementType::Numeric));
        ops.push(Op::AddEdge {
            dimension: "Place".into(),
            hierarchy: String::new(),
            parent: "All".into(),
            child: e.clone(),
            weight: 1.0,
        });
    }
    for m in ["m1", "m2", "m3"] {
        ops.push(add("Measure", m, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "Stock".into(), dimensions: vec!["Place".into(), "Measure".into()] });
    for (a, kind) in [
        ("Caption", AttributeKind::String),
        ("Code", AttributeKind::String),
        ("Size", AttributeKind::Numeric),
        ("Label", AttributeKind::Alias),
        ("Tag", AttributeKind::String),
        ("Rank", AttributeKind::Numeric),
    ] {
        ops.push(attribute(a, kind));
    }
    // (Measure's caption spelt in lower case.)
    ops.push(Op::AddAttribute { dimension: "Measure".into(), name: "caption".into(), kind: AttributeKind::String });
    ops.push(Op::SetAttribute {
        dimension: "Measure".into(),
        hierarchy: String::new(),
        element: "m1".into(),
        attribute: "caption".into(),
        value: Some(AttrValue::Text("first".into())),
    });
    ops.push(set("a", "Caption", AttrValue::Text("The \"a\" place".into())));
    ops.push(set("a", "Code", AttrValue::Text("A-1".into())));
    ops.push(set("a", "Size", AttrValue::Number(2.5)));
    ops.push(set("a", "Label", AttrValue::Text("Alpha".into())));
    ops.push(set("b", "Size", AttrValue::Number(-4.0)));
    ops.push(set("c", "Code", AttrValue::Text(String::new())));
    ops.push(set("All", "Label", AttrValue::Text("Everywhere".into())));
    for (i, e) in names.iter().enumerate().skip(4) {
        ops.push(set(e, "Code", AttrValue::Text(format!("code of {e}, a long one to fill the members' budget"))));
        ops.push(set(e, "Size", AttrValue::Number(i as f64)));
    }
    saltydb_core::Database::execute(&db, ops).unwrap();
    saltydb_core::Database::execute(
        &db,
        vec![Op::SetRules {
            cube: "}ElementAttributes_Place".into(),
            rules: Some("['Tag'] = S: 'leaf ' | !Place;\n['Rank'] = N: 3;".into()),
        }],
    )
    .unwrap();
    db
}

/// The axes of a query of the members database.
fn query_axes(db: &Database, mdx: &str) -> Vec<Arc<AxisResult>> {
    let q = saltydb_core::mdx::parse_query(mdx).unwrap();
    let r = saltydb_core::mdx::execute(&db.model(), &q, Default::default(), &saltydb_core::mdx::AllowAll).unwrap();
    r.axes.into_iter().map(Arc::new).collect()
}

/// Renders with the attribute rules of `db` in force, as a request does.
fn with_attribute_rules<T>(db: &Arc<Database>, f: impl FnOnce() -> T) -> T {
    let before = ATTRIBUTES.with(|l| l.replace(Some(Attributes { model: db.model(), db: None })));
    let out = f();
    ATTRIBUTES.with(|l| *l.borrow_mut() = before);
    out
}

/// An attribute of a member read alone (`element_attribute`, null where it gives nothing) is the
/// one the member's attributes read whole show (`element_attributes`, as a
/// member listed with `DIMENSION PROPERTIES` showed it before): the caption
/// (its name where it has none), an alias (the name where it has none), a
/// number or a string without a value (null), one a rule gives, a name
/// spelt otherwise or not an attribute (null); with the rules in force and
/// without.
#[test]
fn an_attribute_read_alone_is_the_one_read_with_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let db = members_database(dir.path(), 4);
    let model = db.model();
    let names = ["Caption", "caption", "CAPTION", "Code", "code", "Size", "Label", "Tag", "Rank", "Nothing", ""];
    let mut seen = std::collections::HashSet::new();
    for ruled in [false, true] {
        let mut check = || {
            for (dim, e) in [
                ("Place", "a"),
                ("Place", "b"),
                ("Place", "c"),
                ("Place", "d"),
                ("Place", "All"),
                ("Measure", "m1"),
                ("Measure", "m2"),
            ] {
                let d = model.dimension(dim).unwrap();
                let id = d.lookup_in(d.default_hierarchy().unwrap(), e).unwrap();
                let all = element_attributes(d, id);
                for a in names {
                    let alone = element_attribute(d, id, a).unwrap_or(Value::Null);
                    assert_eq!(alone, all.get(a).cloned().unwrap_or(Value::Null), "{e} {a} (rules in force: {ruled})");
                    seen.insert(alone.to_string());
                }
            }
        };
        if ruled {
            with_attribute_rules(&db, check);
        } else {
            check();
        }
    }
    // (The cases above are all there.)
    for v in [
        "\"The \\\"a\\\" place\"",
        "\"b\"",
        "\"Alpha\"",
        "\"Everywhere\"",
        "2.5",
        "-4",
        "null",
        "\"leaf a\"",
        "\"first\"",
    ] {
        assert!(seen.contains(v), "{v} not among {seen:?}");
    }
}

/// The members of tuples written from the members kept for the response
/// are those written each time, and those `tuple_members` builds (the
/// members written one by one before they were kept), with every budget:
/// none kept, a few kept and the rest written each time, all kept. A
/// crossjoin repeats its members; attributes read whole, listed by
/// `DIMENSION PROPERTIES`, and with the rules of attributes in force.
#[test]
fn members_written_from_the_cache_are_those_written_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let db = members_database(dir.path(), 4);
    let queries = [
        "SELECT {[Place].[Place].Members} * {[Measure].[Measure].Members} ON 0 FROM [Stock]",
        "SELECT {[Measure].[Measure].[m2], [Measure].[Measure].[m1]} * {[Place].[Place].[All].Children} ON 0 FROM [Stock]",
        "SELECT {[Place].[Place].Members} * {[Measure].[Measure].Members} DIMENSION PROPERTIES [Place].[Place].[Caption], [Place].[Place].[Size], [Place].[Place].[Label], [Place].[Place].[Tag] ON 0 FROM [Stock]",
    ];
    let selects = [
        "$expand=Members",
        "$expand=Members($select=Name,UniqueName,Attributes,DisplayInfo,DisplayInfoAbove)",
        "$expand=Members($select=Attributes)",
        "$expand=Members($select=DisplayInfo)",
        "$expand=Members($select=Ordinal,Weight,Type,IsPlaceholder,Name)",
    ];
    let mut kept_some = false;
    for ruled in [false, true] {
        let mut check = || {
            for mdx in queries {
                for axis in query_axes(&db, mdx) {
                    for select in selects {
                        // (A member without its name shows no id where no metadata is asked for.)
                        let plain = select.contains("$select") && !select.contains("Name");
                        let _plain = PlainMetadata::set(plain);
                        let opts = QueryOptions::parse_query(Some(select)).unwrap().0;
                        let wanted = member_props(&opts.expand[0].options).unwrap();
                        let written = |budget: usize| {
                            let mut cache = MemberCache::new(budget);
                            let mut out = Vec::new();
                            for at in 0..axis.tuples.len() {
                                let mut w = Vec::new();
                                write_tuple_members_cached(&mut w, &axis, at, &wanted, &mut cache).unwrap();
                                out.push(serde_json::from_slice::<Value>(&w).unwrap());
                            }
                            assert!(cache.bytes() <= budget);
                            (out, cache.len())
                        };
                        let built: Vec<Value> = (0..axis.tuples.len())
                            .map(|at| tuple_members(axis.tuples.at(at), &opts.expand[0].options).unwrap())
                            .collect();
                        let (none, kept) = written(0);
                        assert_eq!(kept, 0);
                        assert_eq!(none, built, "{mdx} {select}");
                        let (few, kept) = written(MEMBER_CACHE_ENTRY * 3 + 40);
                        kept_some |= kept > 0 && kept < axis.tuples.members().len();
                        assert_eq!(few, built, "{mdx} {select}");
                        let (all, kept) = written(MEMBER_CACHE_BYTES);
                        assert_eq!(kept, axis.tuples.members().len());
                        assert_eq!(all, built, "{mdx} {select}");
                    }
                }
            }
        };
        if ruled {
            with_attribute_rules(&db, &mut check);
        } else {
            check();
        }
    }
    assert!(kept_some, "a budget that keeps some members and not others was tried");
}

/// The members kept for a response stay within their budget, however
/// long the axis: past it a member is written each time it shows (every
/// member of an axis was kept for the whole response, and a long axis
/// was held whole while it was sent). What is written is the same.
#[test]
fn the_members_kept_for_a_response_stay_within_their_budget() {
    let dir = tempfile::tempdir().unwrap();
    let places = 6_000;
    let db = members_database(dir.path(), places);
    let axis =
        query_axes(&db, "SELECT {[Place].[Place].Members} * {[Measure].[Measure].Members} ON 0 FROM [Stock]").remove(0);
    let opts = QueryOptions::parse_query(Some("$expand=Members")).unwrap().0;
    let wanted = member_props(&opts.expand[0].options).unwrap();
    let mut cache = MemberCache::new(MEMBER_CACHE_BYTES);
    let (mut most, mut whole) = (0, 0);
    for at in 0..axis.tuples.len() {
        let mut w = Vec::new();
        write_tuple_members_cached(&mut w, &axis, at, &wanted, &mut cache).unwrap();
        most = most.max(cache.bytes());
        whole += w.len();
        assert!(cache.bytes() <= MEMBER_CACHE_BYTES, "{} bytes kept", cache.bytes());
        if at % 997 == 0 {
            let built = tuple_members(axis.tuples.at(at), &opts.expand[0].options).unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&w).unwrap(), built);
        }
    }
    let members = axis.tuples.members().len();
    assert!(members > places, "{members}");
    assert!(cache.len() < members / 2, "{} of {members} members kept", cache.len());
    assert!(most > MEMBER_CACHE_BYTES / 2, "the budget is used: {most}");
    assert!(whole > 4 * MEMBER_CACHE_BYTES, "the axis is longer than the budget: {whole}");
}

/// Cells written straight from their columns (`write_cells_picked`: the
/// default three properties walked column by column, the formats' decimals
/// worked out once per format, `Updateable` written as bytes) are the
/// cells rendered one by one (`render_entity`), for every kind of cell
/// (numbers in plain, grouped and percent formats, a number past what a
/// whole number holds, not a number, strings, an empty cell, a
/// consolidation, cells a rule or a calculation gives, one the caller may
/// not write, one hidden from them, one with a picklist), whole and from a
/// list of cells picked, in the full and the compact format.
#[test]
fn cells_written_from_their_columns_are_the_cells_rendered() {
    let model = Model::default();
    let store = crate::cellset::CellsetStore::new(std::time::Duration::from_secs(60), 100, 0);
    let cs = store.insert(
        &crate::cellset::TEST_OWNER,
        None,
        "Nowhere".into(),
        Vec::new(),
        Vec::new(),
        sample_cells(),
        None,
        false,
        false,
        None,
    );
    let n = cs.cells.read().len();
    let picked: Vec<usize> = (0..n).rev().step_by(2).collect();
    for select in [
        "",
        "$select=Ordinal,Value,FormattedValue",
        "$select=*",
        "$select=Value,FormattedValue",
        "$select=Ordinal,Status,Value,FormatString,FormattedValue,Updateable,RuleDerived,Annotated,Consolidated,NullIntersected,Language,HasPicklist,PicklistValues,HasDrillthrough",
        "$select=FormattedValue,Updateable",
    ] {
        let opts = QueryOptions::parse_query(Some(select)).unwrap().0;
        for compact in [false, true] {
            for pick in [None, Some(&picked)] {
                let mut w = Vec::new();
                with_compact(compact, || {
                    let at = pick.map_or(n, |p| p.len());
                    write_cells_picked(&mut w, &model, &cs, &opts, 0, at, pick.map(|p| Pick::List(p))).unwrap()
                });
                let written: Value = serde_json::from_slice(&[b"[", &w[..], b"]"].concat()).unwrap();
                let rendered: Vec<Value> = pick
                    .map_or_else(|| (0..n).collect(), |p| p.clone())
                    .into_iter()
                    .map(|i| {
                        let v = render_entity(&model, &Node::Cell(cs.clone(), i), &opts).ok().unwrap();
                        match (compact, v) {
                            (true, Value::Object(m)) => {
                                Value::Array(m.into_iter().filter(|(k, _)| !k.starts_with('@')).map(|(_, v)| v).collect())
                            }
                            (_, v) => v,
                        }
                    })
                    .collect();
                assert_eq!(written, Value::Array(rendered), "{select:?}, compact {compact}, picked {}", pick.is_some());
            }
        }
    }
}

/// Plain metadata (`odata.metadata=none`) on this thread while held.
struct PlainMetadata(bool);

impl PlainMetadata {
    fn set(plain: bool) -> PlainMetadata {
        PlainMetadata(PLAIN.with(|p| p.replace(plain)))
    }
}

impl Drop for PlainMetadata {
    fn drop(&mut self) {
        PLAIN.with(|p| p.set(self.0));
    }
}

/// Times written to the second and to the microsecond.
#[test]
fn times_to_the_second_and_the_microsecond() {
    assert_eq!(iso_seconds(1_700_000_000_826), "2023-11-14T22:13:20Z");
    assert_eq!(iso_us(1_700_000_000_826_123), "2023-11-14T22:13:20.826123Z");
    assert_eq!(iso_us(7), "1970-01-01T00:00:00.000007Z");
}

/// The group of the administrators is `ADMIN` at the gate however a
/// request spells it, as the model finds it: with other case, with
/// spaces, by an alias of its element. (The gate compared the name as
/// written, case ignored: a security administrator put itself, or anyone,
/// into `AD MIN`, which the model found as `ADMIN`.) The engine refuses
/// to delete a built-in group by any of these names too.
#[test]
fn the_administrators_group_is_known_at_the_gate_however_it_is_spelled() {
    use saltydb_core::dimension::{AttrValue, AttributeKind};
    use saltydb_core::security::{Principal, GROUPS};
    let dir = tempfile::tempdir().unwrap();
    let mut c = saltydb_core::DatabaseConfig::in_dir("gate", dir.path());
    c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
    let db = Database::open(c).unwrap();
    let user =
        |name: &str| Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true };
    let groups = |user: &str, groups: &[&str]| Op::SetUserGroups {
        user: user.into(),
        groups: groups.iter().map(|g| g.to_string()).collect(),
    };
    Database::execute(
        &db,
        vec![
            user("sec"),
            user("kim"),
            groups("sec", &["SecurityAdmin"]),
            Op::CreateGroup { name: "Stevedores".into() },
            Op::AddAttribute { dimension: GROUPS.into(), name: "Nick".into(), kind: AttributeKind::Alias },
            Op::SetAttribute {
                dimension: GROUPS.into(),
                hierarchy: String::new(),
                element: "ADMIN".into(),
                attribute: "Nick".into(),
                value: Some(AttrValue::Text("Bosses".into())),
            },
        ],
    )
    .unwrap();
    let model = db.model();
    let p = Principal::for_user(&model, "sec").unwrap();
    assert!(!p.admin && p.can_manage_security());
    for spelled in ["ADMIN", "admin", "AD MIN", "A d m i n", " ADMIN", "Bosses", "bos ses"] {
        for who in ["sec", "kim"] {
            let op = groups(who, &["SecurityAdmin", spelled]);
            assert!(check_ops(&model, &p, std::slice::from_ref(&op)).is_err(), "{who} into '{spelled}'");
        }
        let delete = Op::DeleteGroup { name: spelled.into() };
        assert!(check_ops(&model, &p, std::slice::from_ref(&delete)).is_err(), "'{spelled}' deleted");
        let e = Database::execute(&db, vec![delete]).unwrap_err().to_string();
        assert!(e.contains("built-in group"), "'{spelled}': {e}");
    }
    // What a security administrator may: groups that are not the administrators'.
    check_ops(&model, &p, &[groups("kim", &["Stevedores", "Security Admin"])]).unwrap();
    check_ops(&model, &p, &[Op::DeleteGroup { name: "Steve dores".into() }]).unwrap();
    // Made a member by any spelling (an administrator's doing), a user is one.
    Database::execute(&db, vec![groups("kim", &["a d m i n"])]).unwrap();
    assert!(Principal::for_user(&db.model(), "kim").unwrap().admin);
    assert!(!Principal::for_user(&db.model(), "sec").unwrap().admin);
}

/// What needs credentials given lately (`Security.ReauthMinutes`) is
/// known however an operation spells its cube or dimension, as the model
/// finds it. (A process's `CubeDestroy(' }ClientGroups')` passed the gate
/// in a session of old credentials, and deleted the memberships.) The
/// hierarchies and attributes of the users' and groups' dimensions and
/// their attribute cubes are guarded as well: an alias of a user is a
/// name it signs in by.
#[test]
fn what_needs_credentials_given_lately_is_known_however_it_is_spelled() {
    use saltydb_core::dimension::AttributeKind;
    let rules = |cube: &str| Op::SetRules { cube: cube.into(), rules: None };
    for cube in [
        "}ClientGroups",
        " }ClientGroups",
        "} Client Groups",
        "}cubesecurity",
        "} PickList_Region",
        " }PickList_Region",
    ] {
        assert!(needs_fresh_sign_in(&Op::DeleteCube { name: cube.into() }), "{cube}");
        assert!(needs_fresh_sign_in(&Op::ClearCube { cube: cube.into() }), "{cube}");
        assert!(needs_fresh_sign_in(&rules(cube)), "{cube}");
    }
    for cube in ["}ElementAttributes_}Clients", "} Element Attributes_} groups"] {
        assert!(needs_fresh_sign_in(&Op::ClearCube { cube: cube.into() }), "{cube}");
    }
    for cube in ["Sales", "}ElementAttributes_Region", "} Element Attributes_Region", " }elementattributes_Region"] {
        assert!(!needs_fresh_sign_in(&Op::ClearCube { cube: cube.into() }), "{cube}");
        assert!(!needs_fresh_sign_in(&rules(cube)), "{cube}");
    }
    let alias = |dimension: &str| Op::AddAttribute {
        dimension: dimension.into(),
        name: "Nick".into(),
        kind: AttributeKind::Alias,
    };
    for dimension in ["}Groups", "} Groups", " }cli ents"] {
        assert!(needs_fresh_sign_in(&Op::DeleteDimension { name: dimension.into() }), "{dimension}");
        assert!(needs_fresh_sign_in(&Op::ReleaseElements { dimension: dimension.into() }), "{dimension}");
        assert!(needs_fresh_sign_in(&alias(dimension)), "{dimension}");
    }
    assert!(!needs_fresh_sign_in(&Op::DeleteDimension { name: "Region".into() }));
    assert!(!needs_fresh_sign_in(&alias("Region")));
    // A token given up is not guarded, sent as it is or with what its ids meant.
    let given_up = Op::DeleteApiToken { user: "ana".into(), id: "t".into() };
    assert!(!needs_fresh_sign_in(&given_up));
    assert!(!needs_fresh_sign_in(&Op::Addressed { meant: Vec::new(), op: Box::new(given_up) }));
    let spaced = Op::Addressed { meant: Vec::new(), op: Box::new(Op::ClearCube { cube: " }ClientGroups".into() }) };
    assert!(needs_fresh_sign_in(&spaced));
}
