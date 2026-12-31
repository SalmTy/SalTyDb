//! The text of rules: whose it is to read, and by which roads it does not
//! come to anybody else (`Security.RulesTextForReaders`).

use super::kit::*;
use saltydb_server::compat::TYPE_NAMESPACE;
use serde_json::{json, Value};

const DRILL: &str = "}CubeDrill_C";
const PROCESS: &str = "}ProcessSecurity";

/// [`started`] with a rule on `C` (one line of it a remark), a drill rule,
/// rules on a security cube and on an attribute cube, and one user of each
/// kind: `da`, `sa`, `op`, `u1` (who reads `C`), `both` (a data and security
/// administrator). `open` is `Security.RulesTextForReaders`.
fn ruled(open: bool) -> Server {
    let s = started_with(|d| d.security.rules_text_for_readers = open);
    for (user, group) in [("da", "DataAdmin"), ("sa", "SecurityAdmin"), ("op", "OperationsAdmin")] {
        s.user(user, &[group]);
    }
    s.user("both", &["DataAdmin", "SecurityAdmin"]);
    s.cube("Bare", &["A", "M"]);
    s.rules("C", "# margin of Zebulon\n['w'] = N: ['v'] * 770077;\n['x'] = N: 2;");
    s.admin("PATCH", "Cubes('C')", json!({ "DrillthroughRules": "[] = S: 'Zebulon';" }));
    s.attribute("A", "Said", "String");
    s.rules("}ElementAttributes_A", "['Said'] = S: 'Zebulon';");
    s.elements("A", "G1", "Tot:READ a:WRITE b:WRITE c:WRITE");
    s.rules("}ElementSecurity_A", "['G1', 'c'] = S: IF('Quillon' @= 'x', 'READ', 'WRITE');");
    s
}

/// The texts a cube shows a user: its rules and its drill rules.
#[track_caller]
fn texts(s: &Server, who: &str, cube: &str) -> (Value, Value) {
    let r = s.get(who, &format!("{}?$select=Name,Rules,DrillthroughRules", at_cube(cube)));
    let b = &r.ok().body;
    assert!(b.get("Rules").is_some() && b.get("DrillthroughRules").is_some(), "{who}: {}", r.text);
    (b["Rules"].clone(), b["DrillthroughRules"].clone())
}

/// Who reads which cube's text, by the setting: `texts` of each cube.
#[test]
fn the_text_of_rules_is_for_those_who_write_them() {
    for open in [false, true] {
        let s = ruled(open);
        // (Without `}CubeSecurity` a user finds no security cube; `sa` and
        // `both` do whatever there is.)
        let table = [
            ("Admin", [true, true, true]),
            ("da", [true, true, true]),
            ("both", [true, true, true]),
            ("sa", [open, open, true]),
            ("u1", [open, open, false]),
            ("op", [open, open, false]),
        ];
        for masked in [false, true] {
            if masked {
                s.rights("}CubeSecurity", "G1", "C:READ }ElementAttributes_A:READ }CubeDrill_C:READ");
                s.put("}ClientGroups", &["op", "G1"], "x");
            }
            for (who, shown) in table {
                for (cube, shown) in ["C", "}ElementAttributes_A", "}ElementSecurity_A"].iter().zip(shown) {
                    let at = format!("{who} {cube}, open {open}, masked {masked}");
                    if *cube == "}ElementSecurity_A" && ["u1", "op"].contains(&who) {
                        s.get(who, &at_cube(cube)).refused(404, "278");
                        continue;
                    }
                    let (rules, drill) = texts(&s, who, cube);
                    assert_eq!(rules.is_string(), shown, "{at}: {rules}");
                    assert_eq!(drill.is_string(), shown && *cube == "C", "{at}: {drill}");
                }
                let (of_drill, _) = texts(&s, who, DRILL);
                assert_eq!(of_drill.is_string(), shown[0], "{who} {DRILL}, open {open}, masked {masked}");
            }
        }
        // A cube without rules says the same to everybody.
        assert_eq!(texts(&s, "da", "Bare"), (Value::Null, Value::Null));
    }
}

/// By the setting off, a reader is told of a rule's text by no road: lists
/// that select it go on, with null.
#[test]
fn a_reader_finds_no_rules_text_by_any_road() {
    let s = ruled(false);
    s.rights("}CubeSecurity", "G1", "C:WRITE Bare:READ }CubeDrill_C:READ }ElementAttributes_A:READ");
    s.admin(
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": format!("#{TYPE_NAMESPACE}.MDXView"), "Name": "V",
        "MDX": "SELECT {[M].[M].[v]} ON 0 FROM [C]" }),
    );
    for who in ["u1", "sa"] {
        let q = "SELECT {[M].[M].[v],[M].[M].[w]} ON 0, {[A].[A].[a]} ON 1 FROM [C]";
        let id = s.cellset(who, q);
        let roads = [
            "Cubes".to_string(),
            "Cubes?$select=Name,Rules".into(),
            "Cubes?$select=Name,Rules,DrillthroughRules&$expand=Dimensions($select=Name)".into(),
            "Cubes('C')".into(),
            "Cubes('C')?$select=*".into(),
            "Cubes('C')/Rules".into(),
            "Cubes('C')/Rules/$value".into(),
            "Cubes('C')/DrillthroughRules".into(),
            "ModelCubes()?$select=Name,Rules".into(),
            "ControlCubes()?$select=Name,Rules,DrillthroughRules".into(),
            format!("{}?$select=Rules", at_cube(DRILL)),
            format!("{}?$select=Rules", at_cube("}ElementAttributes_A")),
            "Cubes('C')/Views('V')/Cube?$select=Rules".into(),
            "Cubes('C')/Views?$expand=Cube".into(),
            format!("Cellsets('{id}')/Cube"),
            format!("Cellsets('{id}')?$expand=Cube($select=Rules,DrillthroughRules)"),
            format!("Cellsets('{id}')/Cells?$select=Ordinal,HasDrillthrough,RuleDerived"),
        ];
        for path in &roads {
            let r = s.get(who, path);
            r.silent_of("770077").silent_of("Zebulon");
            assert!(r.status < 400, "{who} {path}: {} {}", r.status, r.text);
        }
        let list = s.get(who, roads[1].as_str());
        let of = |name: &str| list.body["value"].as_array().unwrap().iter().find(|c| c["Name"] == name).cloned();
        assert_eq!(of("C").unwrap().get("Rules"), Some(&Value::Null), "{who}: {}", list.text);
        // In a change set, a batch and answered later.
        let cookie = s.session(who, "pw");
        for group in ["", "g"] {
            let r = s.batch(&cookie, &[(group, "GET", "Cubes('C')?$select=Name,Rules", Value::Null)]).remove(0);
            assert_eq!((r.0, &r.1["Name"], r.1.get("Rules")), (200, &json!("C"), Some(&Value::Null)), "{who}: {}", r.1);
        }
        let headers = [("Prefer", "respond-async"), ("Cookie", &*cookie)];
        let r = s.plain("db", &headers, "GET", "Cubes?$select=Name,Rules", b"");
        let r = match r.status {
            202 => {
                let at = r.header("Location").to_string();
                s.later(&cookie, at.rsplit_once("/v1/").map_or(&*at, |(_, p)| p))
            }
            _ => r,
        };
        r.ok().silent_of("770077").silent_of("Zebulon");
        assert!(r.text.contains("\"C\""), "{}", r.text);
    }
    assert!(s.get(ADMIN, "Cubes('C')").text.contains("770077"));
}

/// Nothing of a text is found out by asking for the cubes it is in: to who
/// is not shown it, every cube is as one without rules.
#[test]
fn a_reader_learns_no_rules_text_by_filters_orders_or_counts() {
    let s = ruled(false);
    s.rights("}CubeSecurity", "G1", "C:READ Bare:READ");
    let holds = [
        "contains(Rules,'770077')",
        "startswith(Rules,'%23 margin')",
        "indexof(Rules,'margin') eq 2",
        "length(Rules) gt 0",
        "Rules ne null",
        "Rules gt ''",
        "contains(tolower(Rules),'zebulon')",
        "contains(DrillthroughRules,'Zebulon')",
        "DrillthroughRules ne null",
        "Views/any(v: contains(v/Cube/Rules,'770077'))",
    ];
    s.admin(
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": format!("#{TYPE_NAMESPACE}.MDXView"), "Name": "V",
        "MDX": "SELECT {[M].[M].[v]} ON 0 FROM [C]" }),
    );
    let found = |who: &str, filter: &str| {
        let r = s.get(who, &format!("ModelCubes()?$select=Name&$filter={filter}"));
        (r.status, names(&r.body["value"]), s.get(who, &format!("ModelCubes()/$count?$filter={filter}")).text)
    };
    for filter in holds {
        for who in ["u1", "sa"] {
            let (status, cubes, count) = found(who, filter);
            assert!(
                status >= 400 || cubes.is_empty() && count.trim_start_matches('\u{feff}') == "0",
                "{who} {filter}: {status} {cubes:?} {count}"
            );
        }
    }
    // (They do find it for who may read it.)
    for filter in &holds[..4] {
        assert_eq!(found("da", filter).1, ["C"], "{filter}");
    }
    // An order by the text is one of equals, up and down.
    for by in ["Rules", "DrillthroughRules", "length(Rules)"] {
        for who in ["u1", "sa"] {
            let of = |way: &str| {
                let r = s.get(who, &format!("ModelCubes()?$select=Name&$orderby={by} {way}"));
                (r.status, names(&r.body["value"]))
            };
            assert_eq!(of("asc"), of("desc"), "{who} {by}");
        }
    }
    // Nor does a tag change with the text alone, or tell which it is.
    let tag = |who: &str| s.get(who, "Cubes('C')").body["@odata.etag"].clone();
    let (theirs, admins) = (tag("u1"), tag(ADMIN));
    s.rules("C", "['w'] = N: 5;");
    assert_eq!(tag("u1"), theirs);
    assert_ne!(tag(ADMIN), admins);
}

/// A trace says how a cell gets its value, and to who reads no rules not
/// by which words.
#[test]
fn a_trace_leaves_the_statements_out() {
    for open in [false, true] {
        let s = ruled(open);
        s.rights("}CubeSecurity", "G1", "C:READ");
        let trace = |who: &str, at: [&str; 2]| {
            s.by(who, "POST", &act("Cubes('C')", "TraceCellCalculation"), json!({ "Tuple": at }))
        };
        for (who, shown) in [(ADMIN, true), ("da", true), ("u1", open)] {
            let r = trace(who, ["a", "w"]);
            let b = &r.ok().body;
            assert_eq!(
                (&b["Type"], &b["Status"], b["Value"].as_f64()),
                (&json!("Rule"), &json!("Data"), Some(7700770.0))
            );
            let said = b["Statements"].as_array().unwrap();
            assert_eq!(said.len(), usize::from(shown), "{who}, open {open}: {}", r.text);
            assert_eq!(b["Components"], json!([]));
            for (at, kind) in [(["a", "v"], "Simple"), (["Tot", "v"], "Consolidation")] {
                assert_eq!(trace(who, at).ok().body["Type"], kind, "{who}");
            }
        }
        // (A cube read masked is not traced, whatever the setting.)
        trace("sa", ["a", "w"]).refused(400, "65");
    }
}

/// Of a cell hidden from the user a trace says that a rule gives it, no
/// value, and the statement only where readers are shown the rules.
#[test]
fn a_trace_of_a_hidden_cell_has_its_type_and_the_statement_by_the_setting() {
    for open in [false, true] {
        let s = ruled(open);
        s.cells("G1", &[("a", "w", "NONE")]);
        let r = s.by("u1", "POST", &act("Cubes('C')", "TraceCellCalculation"), json!({ "Tuple": ["a", "w"] }));
        let b = &r.ok().body;
        assert_eq!((&b["Type"], &b["Value"]), (&json!("Rule"), &json!("")), "{}", r.text);
        assert_eq!(b["Statements"].as_array().unwrap().len(), usize::from(open), "{}", r.text);
        assert_eq!(r.text.contains("770077"), open, "{}", r.text);
    }
}

/// Nor does it say how a condition over data came out: whether the rule leaves
/// the hidden cell its value, or which of two statements gives it. (A cellset
/// says as little: see its `RuleDerived`.) Of a cell the user sees it does.
#[test]
fn a_trace_of_a_hidden_cell_tells_nothing_of_its_conditions() {
    for open in [false, true] {
        let s = ruled(open);
        s.rules("C", "['w'] = N: IF(['v'] > 5, 1, STET);\n['x'] = N: IF(['v'] > 5, 1, CONTINUE);\n['x'] = N: 2;");
        s.cells("G1", &[("a", "w", "NONE"), ("a", "x", "NONE"), ("a", "v", "NONE")]);
        let told = |at: [&str; 2]| {
            let trace = act("Cubes('C')", "TraceCellCalculation");
            let b = s.by("u1", "POST", &trace, json!({ "Tuple": at })).ok().body.clone();
            let write = s.write("u1", "C", &at, 1);
            let q = format!("SELECT {{[M].[M].[{}]}} ON 0 FROM [C] WHERE ([A].[A].[{}])", at[1], at[0]);
            let cell = s.mdx("u1", "$expand=Cells($select=RuleDerived,Updateable)", &q).ok().body["Cells"][0].clone();
            let marks = (cell["RuleDerived"].clone(), cell["Updateable"].clone());
            (b["Type"].clone(), b["Statements"].clone(), marks, (write.status, write.text))
        };
        let mut before = None;
        for v in [1, 9] {
            s.put("C", &["a", "v"], v);
            let now = [told(["a", "w"]), told(["a", "x"])];
            assert!(now.iter().all(|t| t.0 == "Rule" && t.2 .0 == true), "{now:?}");
            assert_eq!(*before.get_or_insert(now.clone()), now, "open {open}: with {v}");
            s.put("C", &["b", "v"], v);
            assert_eq!(told(["b", "w"]).0, if v == 9 { "Rule" } else { "Simple" });
        }
    }
}

/// What is wrong with a cube's rules quotes them: a reader is told where,
/// not what.
#[test]
fn a_check_of_a_cubes_rules_quotes_them_to_who_reads_them() {
    for open in [false, true] {
        let s = ruled(open);
        s.rules("C", "['v'] = N: 1;\n['Zebulon'] = N: 2;");
        let check = |who: &str| s.by(who, "POST", &act("Cubes('C')", "CheckRules"), json!({}));
        for (who, shown) in [(ADMIN, true), ("da", true), ("u1", open), ("sa", open)] {
            let r = check(who);
            let errors = r.ok().body["value"].as_array().unwrap().clone();
            assert_eq!((errors.len(), &errors[0]["LineNumber"]), (1, &json!(2)), "{who}: {}", r.text);
            assert_eq!(r.text.contains("Zebulon"), shown, "{who}, open {open}: {}", r.text);
            assert!(errors[0]["Message"].as_str().is_some_and(|m| !m.is_empty()), "{who}: {}", r.text);
        }
        for action in ["saltydb.CalculatedAreas", "saltydb.RuleWarnings"] {
            for who in ["u1", "sa"] {
                s.by(who, "POST", &format!("Cubes('C')/{action}"), json!({})).refused(400, "63");
            }
            s.by("da", "POST", &format!("Cubes('C')/{action}"), json!({})).ok();
        }
        // A cell of a cube whose rules are wrong, and a query of it, quote none.
        for who in ["u1", "sa"] {
            s.mdx(who, "$expand=Cells", "SELECT {[M].[M].[v]} ON 0 FROM [C]").silent_of("Zebulon");
        }
    }
}

/// Of another database, by that one's setting; one's own does not open it.
#[test]
fn another_databases_rules_are_shown_by_its_own_setting() {
    let s = Server::start(&["db", "b"], |d| {
        d.security.rules_text_for_readers = d.name == "db";
        d.security.trust_users_of = vec!["db".into()];
    });
    for at in [ADMIN, "Admin@b"] {
        s.dim_at(at, "A", "a", "");
        s.dim_at(at, "M", "v w", "");
        s.cube_at(at, "C", &["A", "M"]);
        s.by(at, "PATCH", "Cubes('C')", json!({ "Rules": "['w'] = N: 770077;" })).ok();
        s.group_at(at, "G1");
    }
    s.user("u1", &["G1"]);
    s.user("u1@b", &["G1"]);
    let texts = |who: &str| s.get(who, "Cubes('C')?$select=Rules").ok().body["Rules"].is_string();
    assert_eq!((texts("u1"), texts("u1@b"), texts(ADMIN), texts("Admin@b")), (true, false, true, true));
    // By a query of the other database's cube, its cellset kept here.
    let id = s.cellset("u1", "SELECT {[M].[M].[w]} ON 0 FROM [b].[C]");
    for path in [format!("Cellsets('{id}')/Cube"), format!("Cellsets('{id}')?$expand=Cube")] {
        s.get("u1", &path).silent_of("770077");
    }
    let id = s.cellset("u1", "SELECT {[M].[M].[w]} ON 0 FROM [C]");
    assert!(s.get("u1", &format!("Cellsets('{id}')/Cube")).text.contains("770077"));
}

/// Who runs a process reads the rules by it, as its author wrote it; and
/// rights changed show at the next request.
#[test]
fn the_text_goes_with_the_group() {
    let s = ruled(false);
    let shown = || texts(&s, "u1", "C").0.is_string();
    assert!(!shown());
    s.put("}ClientGroups", &["u1", "DataAdmin"], "x");
    assert!(shown());
    s.put("}ClientGroups", &["u1", "DataAdmin"], "");
    assert!(!shown());
    // Acting as a user, as the user.
    let r = s.acting(ADMIN, "u1", "GET", "Cubes('C')?$select=Name,Rules", Value::Null);
    assert_eq!((r.status, r.body.get("Rules")), (200, Some(&Value::Null)), "{}", r.text);
    s.rights(PROCESS, "G1", "");
    s.unsaved("u1", "x = 1;").silent_of("770077");
}
