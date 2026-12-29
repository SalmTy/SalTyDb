//! Process runs beside cubes that other nodes hold: what a run reads of them,
//! and that it ends, whole, where it cannot.

use super::founding_tests::*;
use super::number_tests::stopped;
use super::tests::{node_b_answering, one_node_with_a_cube};
use super::*;
use saltydb_core::view::{NativeView, SubsetRef, View, ViewAxis, ViewKind, ViewTitle};
use saltydb_ti::{Chore, ChoreTask, Env, Outcome, Process, Status};

type Node = Arc<Registry>;

/// Three nodes with one copy of each shard: a holds the first, b and c the
/// others, with cubes K0 to K2 of dimensions D (x, y, z) and M (x), 7 at
/// each (x, x) and 3 at (y, x). Gives the nodes and the cubes a, b and c hold.
fn three() -> (Nodes, Vec<Node>, [String; 3]) {
    let nodes = Nodes::new(&["a", "b", "c"], 1);
    let running: Vec<Node> = ["a", "b", "c"].iter().map(|me| nodes.start(me, &["a", "b", "c"])).collect();
    wait_led(&running.iter().collect::<Vec<_>>());
    model(&running[0], "P", 3);
    let db = running[0].get("P").unwrap().clone();
    for name in ["y", "z"] {
        again(|| match db.execute(vec![element(name)]) {
            Err(Error::AlreadyExists { .. }) => Ok(0),
            done => done,
        });
    }
    for k in ["K0", "K1", "K2"] {
        again(|| db.write_cell(k, &["y".into(), "x".into()], 3.0));
    }
    let shards = cluster(&running[0]).membership().shards;
    let held = |node: &Node| -> String {
        let me = cluster(node).me();
        let model = db.model();
        let at = |k: &str| shards[model.cube(k).unwrap().shard() as usize] == [me];
        ["K0", "K1", "K2"].into_iter().find(|k| at(k)).expect("a cube each").to_string()
    };
    let cubes = [held(&running[0]), held(&running[1]), held(&running[2])];
    (nodes, running, cubes)
}

fn element(name: &str) -> Op {
    Op::AddElement {
        dimension: "D".into(),
        hierarchy: String::new(),
        name: name.into(),
        element_type: saltydb_core::ElementType::Numeric,
    }
}

fn run(node: &Node, process: &Process) -> Result<Outcome> {
    let db = node.get("P").unwrap();
    saltydb_ti::execute_definition(db, process, &[], &Env::new(std::env::temp_dir(), "ann"))
}

fn prolog(code: String) -> Process {
    Process { prolog: code, ..Process::new("Run") }
}

/// The lines of a run's error log.
fn lines(o: &Outcome) -> String {
    o.log.iter().flat_map(|l| l.lines.clone()).collect::<Vec<_>>().join("\n")
}

fn cell(node: &Node, cube: &str, of: &str) -> f64 {
    let db = node.get("P").unwrap();
    let model = db.model();
    let c = model.cube(cube).unwrap();
    let at = model.resolve(c, &[of.into(), "x".into()]).unwrap();
    let source: &dyn saltydb_core::mdx::CellSource = &**db;
    again(|| source.read_cell(&model, c, &at)).as_number().unwrap()
}

/// A view of every element of a cube.
fn whole_view(cube: &str) -> Op {
    let title = |d: &str| ViewTitle {
        axis: ViewAxis {
            dimension: d.into(),
            hierarchy: d.into(),
            subset: SubsetRef::Expression(format!("{{[{d}].Members}}")),
        },
        selected: None,
    };
    let view = NativeView {
        columns: Vec::new(),
        rows: Vec::new(),
        titles: vec![title("D"), title("M")],
        suppress_empty_columns: false,
        suppress_empty_rows: false,
        format_string: String::new(),
        extract: Default::default(),
    };
    Op::CreateView { cube: cube.into(), view: View { name: "Whole".into(), kind: ViewKind::Native(view) } }
}

/// A run that reads or writes a cube whose shard's leader is not reached
/// ends there, aborted, with nothing of it committed and the reason in its
/// log, whatever function met it: the cells it had written, the elements it
/// had made. The settings that pass over minor errors do not pass over it.
///
/// (Each was a minor error, or none: the run went on without the cells, or
/// with 0 for the ones it had read, and committed the rest. Seen in
/// `every_node_killed_at_once_under_runs_that_change_the_model`: an element
/// and its attributes on every node, its cells on none.)
#[test]
fn a_run_that_does_not_reach_a_cube_is_rolled_back_whole() {
    let (nodes, mut running, [mine, lost, other]) = three();
    let a = running[0].clone();
    let db = a.get("P").unwrap().clone();
    again(|| {
        db.execute(vec![
            whole_view(&lost),
            Op::CreateView {
                cube: lost.clone(),
                view: View {
                    name: "Asked".into(),
                    kind: ViewKind::mdx(format!("SELECT {{[M].[x]}} ON 0, {{[D].Members}} ON 1 FROM [{lost}]")),
                },
            },
            Op::SetProcess {
                process: Process { prolog: format!("nN = CellGetN('{lost}', 'x', 'x');"), ..Process::new("Reads") },
            },
            Op::SetProcess { process: Process { prolog: "ProcessCommit;".into(), ..Process::new("Commits") } },
            Op::CreateCube { name: "Ruled".into(), dimensions: vec!["D".into(), "M".into()] },
        ])
    });
    // (On a shard that stays: its rules read the lost cube.)
    let onto = db.model().cube(&mine).unwrap().shard();
    again(|| db.move_cube("Ruled", onto));
    again(|| {
        let text = format!("['D':'x'] = N: DB('{lost}', !D, !M);\n['y'] = N: IF(DB('{lost}', 'x', !M) > 0, 1, STET);");
        db.execute(vec![Op::SetRules { cube: "Ruled".into(), rules: Some(text) }])
    });
    let ruled = prolog("IF(CellGetN('Ruled', 'x', 'x') <> 7); ProcessError; ENDIF;".into());
    let o = run(&a, &ruled).unwrap();
    assert_eq!(o.status, Status::CompletedSuccessfully, "{}", lines(&o));
    let gone = running.remove(1);
    stopped(gone);

    let view = |name: &str| {
        format!("DatasourceType = 'VIEW'; DatasourceNameForServer = '{lost}'; DatasourceCubeview = '{name}';")
    };
    let sourced = |name: &str| Process { data: "nN = 1;".into(), ..prolog(view(name)) };
    let subset = "DatasourceType = 'SUBSET'; DatasourceNameForServer = 'D'; DatasourceDimensionSubset = 'All'; \
                  MinorErrorLogMax = 0; OnMinorErrorDoItemSkip = 1;";
    let cases: Vec<(&str, Process)> = vec![
        ("CellPutN", prolog(format!("CellPutN(1, '{lost}', 'x', 'x');"))),
        ("CellGetN", prolog(format!("nN = CellGetN('{lost}', 'x', 'x');"))),
        ("a condition", prolog(format!("IF(CellGetN('{lost}', 'x', 'x') = 0); nN = 1; ELSE; nN = 2; ENDIF;"))),
        ("a loop", prolog(format!("WHILE(CellGetN('{lost}', 'x', 'x') = 0); nN = 1; END;"))),
        ("CellPutProportionalSpread", prolog(format!("CellPutProportionalSpread(5, '{lost}', 'x', 'x');"))),
        ("CubeClearData", prolog(format!("CubeClearData('{lost}');"))),
        ("ViewZeroOut", prolog(format!("ViewZeroOut('{lost}', 'Whole');"))),
        ("ViewZeroOut of a query", prolog(format!("ViewZeroOut('{lost}', 'Asked');"))),
        ("Synchronized", prolog(format!("Synchronized('{lost}');"))),
        ("CubeSliceCopy", prolog(format!("nN = CubeSliceCopy('{lost}', '{mine}', '', 'D', 'x', 'z');"))),
        ("a rule", prolog("nN = CellGetN('Ruled', 'x', 'x');".into())),
        ("a rule's condition", prolog("CellPutN(4, 'Ruled', 'y', 'x');".into())),
        ("a called process", prolog("nN = ExecuteProcess('Reads');".into())),
        // (What the caller had done went with the commit, and it went on.)
        (
            "a commit in a called process",
            prolog(format!("CellIncrementN(1, '{lost}', 'x', 'x'); nN = ExecuteProcess('Commits');")),
        ),
        ("a view as the data source", sourced("Whole")),
        ("a query as the data source", sourced("Asked")),
        (
            "the Data procedure",
            Process { data: format!("CellPutN(1, '{lost}', 'x', 'x'); nN = 1;"), ..prolog(subset.into()) },
        ),
        (
            "the Metadata procedure",
            Process { metadata: format!("nN = CellGetN('{lost}', 'x', 'x'); ItemSkip;"), ..prolog(subset.into()) },
        ),
        (
            "the Epilog",
            Process { epilog: format!("CellPutN(1, '{lost}', 'x', 'x'); ProcessQuit;"), ..prolog("nN = 0;".into()) },
        ),
    ];
    // (Side by side: each waits for the shard's leader as long as a request does.)
    let wrong: Vec<String> = std::thread::scope(|s| {
        let runs: Vec<_> = cases
            .iter()
            .enumerate()
            .map(|(i, (what, p))| {
                let (a, other) = (&a, &other);
                s.spawn(move || {
                    let mut p = p.clone();
                    p.name = format!("Run{i}");
                    // (Added to, which waits for nobody: the runs are side by side.)
                    p.prolog = format!(
                        "DimensionElementInsertDirect('D', '', 'New{i}', 'N'); CellIncrementN(1, '{other}', 'x', 'x'); nN = 0; {}",
                        p.prolog
                    );
                    p.epilog = format!("{} CellIncrementN(1, '{other}', 'New{i}', 'x');", p.epilog);
                    match run(a, &p) {
                        Ok(o) if o.status == Status::Aborted && lines(&o).contains("The run ends here") => None,
                        Ok(o) => Some(format!("{what}: {:?} {}", o.status, lines(&o))),
                        Err(e) => Some(format!("{what}: {e}")),
                    }
                })
            })
            .collect();
        runs.into_iter().filter_map(|r| r.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // An increment waits for nobody and is sent as the run commits: refused
    // there, it is the answer.
    let e = run(
        &a,
        &prolog(format!("DimensionElementInsertDirect('D', '', 'New', 'N'); CellIncrementN(1, '{lost}', 'x', 'x');")),
    )
    .expect_err("not committed");
    assert!(matches!(e, Error::Cluster { sent: false, .. }), "nothing of it was made: {e}");
    // One that had committed before is not one that nothing was done of.
    let e = run(
        &a,
        &prolog(format!(
            "CellIncrementN(2, '{mine}', 'y', 'x'); ProcessCommit; CellIncrementN(1, '{lost}', 'x', 'x');"
        )),
    )
    .expect_err("not committed");
    assert!(
        matches!(&e, Error::Cluster { sent: true, message } if message.contains("was not made") && message.contains("stays")),
        "{e}"
    );
    assert_eq!(cell(&a, &mine, "y"), 5.0);
    // A chore's task keeps what it did before an abort of its own, not this one.
    let chore = |code: String| {
        again(|| db.execute(vec![Op::SetProcess { process: Process { name: "Task".into(), ..prolog(code.clone()) } }]));
        let chore = Chore {
            tasks: vec![ChoreTask { process: "Task".into(), parameters: Vec::new() }],
            ..Chore::new("Nightly", 0)
        };
        let mut done = saltydb_ti::execute_chore(&db, &chore, &Env::new(std::env::temp_dir(), "ann")).unwrap();
        done.pop().unwrap().outcome.unwrap().status
    };
    let made = |name: &str, then: String| format!("DimensionElementInsertDirect('D', '', '{name}', 'N'); {then}");
    assert_eq!(chore(made("NewT", format!("nN = CellGetN('{lost}', 'x', 'x');"))), Status::Aborted);
    let e = format!("CellIncrementN(1, '{lost}', 'x', 'x');");
    assert_eq!(chore(made("NewU", e)), Status::Aborted, "a task whose commit fails is the task's failure");
    assert_eq!(chore(made("Kept", "ProcessError;".into())), Status::Aborted);
    // (CubeSliceCopy commits what the run did before it, as it says.)
    let committed = cases.iter().position(|(what, _)| *what == "CubeSliceCopy").unwrap();
    for (node, name) in running.iter().zip(["a", "c"]) {
        let db = node.get("P").unwrap();
        let there = |e: &str| db.model().dimension("D").unwrap().lookup("D", e).is_ok();
        wait_long("the chore's element", || there("Kept"), || name.to_string());
        let left: Vec<usize> = (0..cases.len()).filter(|i| there(&format!("New{i}"))).collect();
        assert!(
            left == [committed] && !there("New") && !there("NewT") && !there("NewU"),
            "on {name}: elements of runs {left:?}"
        );
        assert_eq!(cell(node, &other, "x"), 8.0, "on {name}");
    }
    // With the node back, the same are done.
    running.insert(1, nodes.start("b", &["a", "b", "c"]));
    wait_led(&running.iter().collect::<Vec<_>>());
    assert_eq!(cell(&a, &lost, "x"), 7.0);
    let o = run(&a, &prolog(format!("CellPutN(CellGetN('{lost}', 'x', 'x') + 1, '{lost}', 'x', 'x');"))).unwrap();
    assert_eq!((o.status, cell(&a, &lost, "x")), (Status::CompletedSuccessfully, 8.0), "{}", lines(&o));
    // (An error of the process's own passes as before.)
    let o =
        run(&a, &prolog(format!("CellPutN(1, '{mine}', 'nobody', 'x'); CellPutN(9, '{mine}', 'x', 'x');"))).unwrap();
    assert_eq!((o.status, cell(&a, &mine, "x")), (Status::HasMinorErrors, 9.0), "{}", lines(&o));
    drop((a, db));
    running.into_iter().for_each(stopped);
}

/// A run on a node that holds no copy of a cube reads the cube's cells with
/// its own changes among them: cells it has not written of a cube it has,
/// also once it has changed the model, and through rules that read the cube.
/// What takes both together, or every cell of the cube, is refused and the
/// run rolled back. (They were read from the copy that is not there: each was
/// 0, and the run went on with it.)
#[test]
fn a_run_reads_a_cube_of_another_node_with_its_own_changes() {
    let (_nodes, running, [mine, far, _]) = three();
    let a = &running[0];
    let db = a.get("P").unwrap().clone();
    again(|| {
        db.execute(vec![
            whole_view(&far),
            Op::SetRules { cube: mine.clone(), rules: Some(format!("['z'] = N: DB('{far}', 'x', !M) * 10;")) },
            Op::CreateView {
                cube: far.clone(),
                view: View {
                    name: "Asked".into(),
                    kind: ViewKind::mdx(format!("SELECT {{[M].[x]}} ON 0, {{[D].Members}} ON 1 FROM [{far}]")),
                },
            },
        ])
    });
    // What a run reads, written where the test sees it.
    let reads = |before: &str, read: &str| -> std::result::Result<f64, String> {
        let o = run(a, &prolog(format!("{before} nN = {read}; CellPutN(nN, '{mine}', 'y', 'x');")))
            .map_err(|e| e.to_string())?;
        match o.status {
            Status::CompletedSuccessfully => Ok(cell(a, &mine, "y")),
            _ => Err(lines(&o)),
        }
    };
    let get = |cube: &str, of: &str| format!("CellGetN('{cube}', '{of}', 'x')");
    let new = "DimensionElementInsertDirect('D', '', 'n', 'N');";
    let put = format!("CellPutN(3, '{far}', 'y', 'x');");
    for (before, read, want) in [
        ("", get(&far, "x"), 7.0),
        (&*put, get(&far, "x"), 7.0),
        (&*format!("CellPutN(4, '{far}', 'y', 'x');"), get(&far, "y"), 4.0),
        ("DimensionElementInsertDirect('D', '', 'n1', 'N');", get(&far, "x"), 7.0),
        ("DimensionElementInsertDirect('D', '', 'n2', 'N');", get(&far, "n2"), 0.0),
        (&*format!("CubeClearData('{far}'); CellPutN(7, '{far}', 'x', 'x');"), get(&far, "y"), 0.0),
        ("", get(&mine, "z"), 70.0),
        ("DimensionElementInsertDirect('D', '', 'n3', 'N');", get(&mine, "z"), 70.0),
    ] {
        assert_eq!(reads(before, &read), Ok(want), "{before} {read}");
    }
    // A set over the cube's cells, as a subset and as the data source.
    let sold = format!("SubsetCreateByMDX('Sold', '{{Filter([D].[D].Members, [{far}].([M].[M].[x]) > 5)}}');");
    assert_eq!(reads(&sold, "SubsetGetSize('D', 'Sold')"), Ok(1.0));
    let was = cell(a, &mine, "x");
    let o = run(
        a,
        &Process {
            data: format!("CellIncrementN(1, '{mine}', 'x', 'x');"),
            ..prolog(
                "DatasourceType = 'SUBSET'; DatasourceNameForServer = 'D'; DatasourceDimensionSubset = 'Sold';".into(),
            )
        },
    );
    assert_eq!((o.unwrap().status, cell(a, &mine, "x")), (Status::CompletedSuccessfully, was + 1.0));
    // The records of a query over the cube, one for each element, and its
    // cells emptied.
    let (was, elements) = (cell(a, &mine, "x"), db.model().dimension("D").unwrap().default_hierarchy().unwrap().len());
    let o = run(
        a,
        &Process {
            data: format!("CellIncrementN(1, '{mine}', 'x', 'x');"),
            ..prolog(format!(
                "DatasourceType = 'VIEW'; DatasourceNameForServer = '{far}'; DatasourceCubeview = 'Asked';"
            ))
        },
    );
    assert_eq!((o.unwrap().status, cell(a, &mine, "x")), (Status::CompletedSuccessfully, was + elements as f64));
    let o = run(a, &prolog(format!("ViewZeroOut('{far}', 'Asked');"))).unwrap();
    assert_eq!((o.status, cell(a, &far, "x"), cell(a, &far, "y")), (Status::CompletedSuccessfully, 0.0, 0.0));
    for code in [
        format!("CellIncrementN(1, '{far}', 'x', 'x'); nN = {};", get(&far, "x")),
        format!("{new} ViewZeroOut('{far}', 'Whole');"),
    ] {
        let o = run(a, &prolog(code)).unwrap();
        assert!(o.status == Status::Aborted && lines(&o).contains("run it through a node that holds shard"), "{o:?}");
    }
    assert!(db.model().dimension("D").unwrap().lookup("D", "n").is_err());
    // Any cell, where the run works in a sandbox; the text says so.
    again(|| db.execute(vec![Op::CreateSandbox { owner: "ann".into(), name: "Plan".into() }]));
    let e = reads("ServerActiveSandboxSet('Plan'); SetUseActiveSandboxProperty(1);", &get(&far, "x")).unwrap_err();
    assert!(e.contains("in a sandbox") && e.contains("run it through a node that holds shard"), "{e}");
    // A cell its rule gives from a rate the run has set, of a dimension the
    // cube does not have: not by the rate the cube's node knows.
    again(|| {
        db.execute(vec![
            Op::CreateDimension { name: "Currency".into() },
            Op::AddElement {
                dimension: "Currency".into(),
                hierarchy: String::new(),
                name: "EUR".into(),
                element_type: saltydb_core::ElementType::Numeric,
            },
            Op::AddAttribute {
                dimension: "Currency".into(),
                name: "Rate".into(),
                kind: saltydb_core::AttributeKind::Numeric,
            },
            Op::SetRules { cube: far.clone(), rules: Some("['z'] = N: ATTRN('Currency', 'EUR', 'Rate');".into()) },
        ])
    });
    let rate = |v: f64| format!("AttrPutN({v}, 'Currency', 'EUR', 'Rate');");
    assert_eq!(run(a, &prolog(rate(2.0))).unwrap().status, Status::CompletedSuccessfully);
    wait_long("the rate", || cell(a, &far, "z") == 2.0, || "z".into());
    assert_eq!(reads("", &get(&far, "z")), Ok(2.0));
    let e = reads(&rate(3.0), &get(&far, "z")).unwrap_err();
    assert!(e.contains("run it through a node that holds shard"), "{e}");
    drop(db);
    running.into_iter().for_each(stopped);
}

/// A right a run asks for, given by a rule that reads a cube of another node,
/// is that of the cube's cells there with the run's own changes among them,
/// and none where it rests on a cell without a value; a total made for a query
/// is worked out there with the cube's rules, and with a change of the run's
/// put together from its members, or refused where rules give them. (By this
/// node's copy, which has no cells, every right was open and every total 0;
/// by the other node alone the run did not see what it had written itself.)
#[test]
fn a_run_reads_rights_and_totals_of_another_node_with_its_own_changes() {
    use saltydb_core::mdx::CellSource;
    use saltydb_core::rules::{CellRouter, Total};
    let (_nodes, running, [mine, far, round]) = three();
    let a = &running[0];
    let db = a.get("P").unwrap().clone();
    let security = "}ElementSecurity_D";
    let rights = format!(
        "['x'] = S: IF(DB('{far}', 'x', 'x') > 5, 'NONE', 'READ');
         ['y'] = S: IF(DB('{far}', 'y', 'x') > 5, 'NONE', 'READ');
         ['z'] = S: IF(DB('{round}', 'x', 'x') > 5, 'READ', 'READ');"
    );
    again(|| {
        db.execute(vec![
            Op::CreateGroup { name: "Crew".into() },
            Op::CreateCube { name: security.into(), dimensions: vec!["D".into(), "}Groups".into()] },
            Op::SetRules { cube: security.into(), rules: Some(rights.clone()) },
            Op::SetRules { cube: round.clone(), rules: Some("['D':'x'] = N: ['D':'x'] + 1;".into()) },
        ])
    });
    // What a run is told of a right, and whether that is the text asked about.
    let told = |before: &str, of: &str, text: &str| {
        let code = format!(
            "{before} sRight = ElementSecurityGet('D', '{of}', 'Crew');
             CellPutN(IF(sRight @= '{text}', 1, 2), '{mine}', 'y', 'x');"
        );
        let o = run(a, &prolog(code)).unwrap();
        assert_eq!(o.status, Status::CompletedSuccessfully, "{}", lines(&o));
        assert_eq!(cell(a, &mine, "y"), 1.0, "{before} {of}: not {text}");
    };
    told("", "x", "NONE");
    told("", "y", "READ");
    told("", "z", "NONE");
    told(&format!("CellPutN(9, '{far}', 'y', 'x');"), "y", "NONE");
    told(&format!("CellPutN(2, '{far}', 'x', 'x');"), "x", "READ");
    // (The run's own change is on the other node now: x is 2, y 9.)
    let coords = |model: &saltydb_core::Model, of: &str| {
        model.resolve(model.cube(&far).unwrap(), &[of.into(), "x".into()]).unwrap()
    };
    let total = |tx: &saltydb_core::Transaction<'_>| {
        let model = tx.model();
        let cube = model.cube(&far).unwrap();
        let (x, y) = (coords(&model, "x"), coords(&model, "y"));
        let totals = [Some(Total::of(vec![x[0], y[0]])), None];
        let reads = tx.run_reads().expect("a run on a cluster");
        let plain = CellSource::read_total(&reads, &model, cube, &x, &totals).map(|v| v.as_number().unwrap());
        let telling = CellRouter::read_total_telling(&reads, &model, cube, &x, &totals);
        if let Ok(n) = &plain {
            assert_eq!(telling.unwrap(), (CellValue::Number(*n), false));
        }
        plain
    };
    let put = |tx: &mut saltydb_core::Transaction<'_>| {
        let cells = vec![saltydb_core::CellWrite { coords: coords(&tx.model(), "x"), value: 5.0.into() }];
        tx.execute(vec![Op::WriteCells { cube: far.clone(), cells }]).unwrap();
    };
    let mut tx = db.begin();
    assert_eq!(total(&tx).unwrap(), 11.0);
    put(&mut tx);
    assert_eq!(total(&tx).unwrap(), 14.0);
    drop(tx);
    let rule = "['M':'x'] = C: 3;".to_string();
    again(|| db.execute(vec![Op::SetRules { cube: far.clone(), rules: Some(rule.clone()) }]));
    let mut tx = db.begin();
    assert_eq!(total(&tx).unwrap(), 3.0);
    put(&mut tx);
    let e = total(&tx).unwrap_err().to_string();
    assert!(e.contains("run it through a node that holds shard"), "{e}");
    drop(tx);
    // Rests on the circle: told so.
    let (tx, model) = (db.begin(), db.model());
    let (reads, cube) = (tx.run_reads().unwrap(), model.cube(&round).unwrap());
    let at = model.resolve(cube, &["x".into(), "x".into()]).unwrap();
    let y = model.resolve(cube, &["y".into(), "x".into()]).unwrap();
    let totals = [Some(Total::of(vec![at[0], y[0]])), None];
    assert!(CellRouter::read_total_telling(&reads, &model, cube, &at, &totals).unwrap().1);
    drop((reads, tx, model));
    drop(db);
    running.into_iter().for_each(stopped);
}

/// A commit in the middle of a run that is refused for an ordinary reason (a
/// dimension made through another node meanwhile) ends the whole run, also where
/// a process it called asked for it, and a slice copy: nothing its caller had
/// written before is there, nor what it would have written after; what the run
/// had committed stays, on every node.
#[test]
fn a_commit_that_is_refused_in_a_called_process_ends_the_run() {
    let (_nodes, running, [mine, far, _]) = three();
    let (a, c) = (&running[0], &running[2]);
    let db = a.get("P").unwrap().clone();
    let process = |name: &str, code: String| Op::SetProcess { process: Process { name: name.into(), ..prolog(code) } };
    again(|| {
        db.execute(vec![
            process("Commits", "ProcessCommit;".into()),
            process("Copies", format!("nN = CubeSliceCopy('{mine}', '{mine}', '', 'D', 'x', 'z');")),
        ])
    });
    let dir = tempfile::tempdir().unwrap();
    for (i, call) in ["Commits", "Copies"].into_iter().enumerate() {
        let file = |name: &str| dir.path().join(format!("{name}{i}"));
        let text = |name: &str| file(name).to_string_lossy().replace('\\', "/");
        let before = 20.0 + i as f64;
        let code = format!(
            "CellPutN({before}, '{far}', 'x', 'x'); ProcessCommit; CellPutN(9, '{far}', 'x', 'x');
CellPutN(9, '{mine}', 'y', 'x'); DimensionCreate('Zone{i}'); TextOutput('{}', 'x');
WHILE(FileExists('{}') = 0); Sleep(5); END;
nCode = ExecuteProcess('{call}'); CellPutN(9, '{mine}', 'x', 'x');",
            text("ready"),
            text("go")
        );
        let o = std::thread::scope(|s| {
            let runs = s.spawn(|| run(a, &prolog(code)).unwrap());
            wait_long("the run to stand still", || file("ready").exists() || runs.is_finished(), String::new);
            let made = vec![Op::CreateDimension { name: format!("Zone{i}") }];
            again(|| match c.get("P").unwrap().execute(made.clone()) {
                Err(Error::AlreadyExists { .. }) => Ok(0),
                done => done,
            });
            std::fs::write(file("go"), "x").unwrap();
            runs.join().unwrap()
        });
        assert_eq!(o.status, Status::Aborted, "{call}: {}", lines(&o));
        let log = lines(&o);
        assert!(log.contains("already exists") && log.contains("committed before stays"), "{call}: {log}");
        for n in &running {
            wait_long("what was committed", || cell(n, &far, "x") == before, || cell(n, &far, "x").to_string());
            assert_eq!((cell(n, &mine, "x"), cell(n, &mine, "y"), cell(n, &mine, "z")), (7.0, 3.0, 0.0), "{call}");
        }
    }
    drop(db);
    running.into_iter().for_each(stopped);
}

/// A cube of more than one page of cells, moved through a node that does not
/// lead its shard, while another node comes to lead that shard: the copy begins
/// again there, and every node has every cell.
#[test]
fn a_cube_of_many_cells_moved_while_its_shard_gets_another_leader_is_whole() {
    const SIDE: u32 = 330;
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let running: Vec<Node> = ["a", "b", "c"].iter().map(|me| nodes.start(me, &["a", "b", "c"])).collect();
    let all: Vec<&Node> = running.iter().collect();
    wait_led(&all);
    model(all[0], "P", 1);
    let leads = |n: &Node, shard: u32| cluster(n).raft("P", Some(shard)).is_some_and(|r| cluster(n).is_leader(&r));
    let db = all[0].get("P").unwrap().clone();
    let more = |d: &str| -> Vec<Op> {
        (1..SIDE)
            .map(|i| Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name: format!("e{i}"),
                element_type: saltydb_core::ElementType::Numeric,
            })
            .collect()
    };
    db.execute(more("D").into_iter().chain(more("M")).collect()).unwrap();
    let cells = (0..SIDE).flat_map(|d| (0..SIDE).map(move |m| vec![d, m]));
    let cells = cells.map(|coords| saltydb_core::CellWrite { coords, value: CellValue::Number(1.0) }).collect();
    db.execute(vec![Op::WriteCells { cube: "K0".into(), cells }]).unwrap();
    let from = db.model().cube("K0").unwrap().shard();
    let old = all.iter().find(|n| leads(n, from)).expect("a leader");
    let others: Vec<&&Node> = all.iter().filter(|n| !Arc::ptr_eq(n, old)).collect();
    let (mover, next) = (others[0].get("P").unwrap().clone(), cluster(others[1]).me());
    std::thread::scope(|s| {
        let moved = s.spawn(|| mover.move_cube("K0", (from + 1) % mover.shard_count()));
        // (The first page is copied, and the next one asked of another node.)
        let staged = |db: &Database| {
            let model = db.model();
            let staged = saltydb_core::staging_of(&model, "K0").pop();
            staged.is_some_and(|c| model.cube(&c).unwrap().stored_cells().0 > 0)
        };
        wait_long("the first page", || staged(&mover) || moved.is_finished(), String::new);
        assert!(!moved.is_finished(), "the move ended before its shard got another leader");
        let raft = cluster(old).raft("P", Some(from)).unwrap();
        cluster(old).run(async move { raft.trigger().transfer_leader(next).await }).unwrap().unwrap();
        moved.join().unwrap().unwrap();
    });
    assert_ne!(mover.model().cube("K0").unwrap().shard(), from);
    for n in &all {
        let held = || n.get("P").unwrap().model().cube("K0").unwrap().stored_cells().0;
        wait_long("every cell", || held() == (SIDE * SIDE) as usize, || held().to_string());
    }
    drop((db, mover));
    drop(all);
    running.into_iter().for_each(stopped);
}

/// A write sent to a member that does not lead the shard is answered as
/// what it is, also where that member's catalog is behind the sender's (as
/// just after an election), and one whose answer takes a moment is waited for
/// though the sender knows of another leader: the write then goes to that one.
/// (The member waited for its catalog before it looked whether it led, and
/// the sender gave the answer up after 0.2 s: "sent and not confirmed", of a
/// write nobody had taken.)
#[test]
fn a_write_refused_by_a_member_that_does_not_lead_is_not_one_that_may_be_made() {
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let running: Vec<Node> = ["a", "b", "c"].iter().map(|me| nodes.start(me, &["a", "b", "c"])).collect();
    let all: Vec<&Node> = running.iter().collect();
    wait_led(&all);
    model(all[0], "P", 1);
    let shard = all[0].get("P").unwrap().model().cube("K0").unwrap().shard();
    let leads = |n: &Node, g: Group| cluster(n).raft("P", g).is_some_and(|r| cluster(n).is_leader(&r));
    let member = all.iter().find(|n| !leads(n, Some(shard)) && !leads(n, None)).expect("one that leads neither");
    let sender = all.iter().find(|n| !Arc::ptr_eq(n, member)).unwrap();
    cluster(member).hold_catalog(true);
    let db = sender.get("P").unwrap().clone();
    again(|| {
        db.execute(vec![Op::CreateDimension { name: "Later".into() }]).map(|_| ()).or_else(|e| match e {
            Error::AlreadyExists { .. } => Ok(()),
            e => Err(e),
        })
    });
    // (The sender has it a moment later where the answer was lost.)
    wait_long("the change where it was sent from", || db.model().dimension("Later").is_ok(), || said(&all));
    assert!(member.get("P").unwrap().last_lsn() < db.last_lsn(), "the member is not behind");
    let model = db.model();
    let at = model.resolve(model.cube("K0").unwrap(), &["x".into(), "x".into()]).unwrap();
    let ops = vec![Op::IncrementCells {
        cube: "K0".into(),
        cells: vec![saltydb_core::CellWrite { coords: at, value: CellValue::Number(1.0) }],
    }];
    let write = Msg::Execute {
        db: "P".into(),
        group: Some(shard),
        ops,
        holder: saltydb_core::Holder::default(),
        catalog: db.last_lsn(),
        user: None,
    };
    let to = cluster(member).me();
    let answer = cluster(sender).call(to, &write, false, Wait::Leading("P", Some(shard), to));
    cluster(member).hold_catalog(false);
    let told = answer.as_ref().map_or_else(|e| e.to_string(), Msg::kind);
    assert!(matches!(answer, Ok(Msg::NotLeader { .. })), "{told}");
    drop((db, model));
    running.into_iter().for_each(stopped);

    // One that takes its time (this node leads the group it is asked for).
    let dir = tempfile::tempdir().unwrap();
    let slow = Duration::from_millis(700);
    let (_registry, leader, _db) = one_node_with_a_cube(dir.path());
    let a = node_b_answering(move |_| {
        std::thread::sleep(slow);
        Msg::NotLeader { leader: Some(1) }
    });
    a.groups.write().insert(("P".into(), Some(0)), leader.group("P", Some(0)).unwrap());
    let answer = a.call(2, &write, false, Wait::Leading("P", Some(0), 2));
    let told = answer.as_ref().map_or_else(|e| e.to_string(), Msg::kind);
    assert!(matches!(answer, Ok(Msg::NotLeader { leader: Some(1) })), "{told}");
    // (A question, which can be asked again elsewhere, is not held up for it.)
    let began = Instant::now();
    assert!(a.call(2, &Msg::Clock, true, Wait::Leading("P", Some(0), 2)).is_err());
    assert!(began.elapsed() < 2 * slow, "{:?}", began.elapsed());
}

/// A renewal that the node asked does not answer is asked for again well within
/// the lease. (Asked of a node that had frozen by one without a member of the
/// shard, which is not told who leads it by now, it was waited for as long as
/// any reply may take, ten minutes, and the lease ran out.)
#[test]
fn a_renewal_that_is_not_answered_is_asked_for_again() {
    use saltydb_core::Remote;
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    let a = node_b_answering(move |_| {
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_secs(20));
        }
        Msg::Applied(true)
    });
    // (Shard 0 is on node b alone.)
    a.membership.write().shards = vec![vec![2]];
    let began = Instant::now();
    assert!(a.renew_cube("P", 0, "K", 7, Duration::from_secs(1)).unwrap());
    assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    assert_eq!(asked.load(Ordering::SeqCst), 2);
}
