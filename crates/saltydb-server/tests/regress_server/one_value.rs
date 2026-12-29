//! A cell has one value, whoever asks: what a user of few rights is shown
//! is what the administrator is, or nothing. Here by the roads of a server:
//! rules that read what is hidden from the user, asked by one before the
//! other, a sandbox nothing was written in, views, and processes.

use std::collections::BTreeMap;

use crate::meetings::by;
use crate::*;

/// C of P (`T(X(a b) Y(c d))`, and in Alt `N(S(a c) R(b d))`) and M: v of a
/// to d is 1, 2, 4, 8, w one more, the rest by rules that read H, a cube u1
/// may not read, the element c, which is hidden from u1, and the cell of a
/// and v, which cell security hides.
fn model() -> Server {
    let s = serve_secured();
    let p = json!({ "Name": "P", "Hierarchies": [
        hierarchy("P", "T:C X:C Y:C a b c d", "T>X T>Y X>a X>b Y>c Y>d"),
        hierarchy("Alt", "N:C S:C R:C a b c d", "N>S N>R S>a S>c R>b R>d"),
    ]});
    let measures = "v w ratio other attribute kids size first above peak cell plus nick:S";
    for (path, body) in [
        ("Dimensions", p),
        ("Dimensions", dimension("M", measures, "")),
        ("Cubes", cube("C", &["P", "M"])),
        ("Cubes", cube("H", &["P", "M"])),
        ("Cubes", cube("Out", &["P", "M"])),
        ("Groups", json!({ "Name": "G1" })),
        ("Dimensions('P')/Hierarchies('P')/ElementAttributes", json!({ "Name": "Num", "Type": "Numeric" })),
        ("Dimensions('P')/Hierarchies('P')/ElementAttributes", json!({ "Name": "Nick", "Type": "String" })),
    ] {
        admin(&s, "POST", path, body);
    }
    add_user(&s, "u1", &["G1"]);
    let rules = "['ratio'] = ['v'] \\ ['w'];
        ['other'] = DB('H', !P, 'v');
        ['attribute'] = N: ATTRN('P', 'c', 'Num') + ['v'];
        ['kids'] = N: ELCOMPN('P', 'Y');
        ['size'] = DIMSIZ('P');
        ['first'] = N: DB('C', ELCOMP('P', 'Y', 1), 'v');
        ['above'] = N: ELISANC('P', 'Y', !P) + ELISANC('P', 'Y', 'c') * 10;
        ['peak'] = C: ConsolidatedMax(0, 'C', !P, 'v');
        ['cell'] = DB('C', 'a', 'v');
        ['plus'] = N: IF(['cell'] = 0, 100, ['v']);
        ['nick'] = S: ATTRS('P', 'c', 'Nick') | SUBST(ELCOMP('P', 'Y', 1), 1, 1) | !P;";
    let r = admin(&s, "PATCH", "Cubes('C')", json!({ "Rules": rules }));
    assert!(r.status < 300, "{}", r.text);
    for (e, n) in [("a", 1), ("b", 2), ("c", 4), ("d", 8)] {
        write(&s, "C", &[e, "v"], json!(n));
        write(&s, "C", &[e, "w"], json!(n + 1));
        write(&s, "H", &[e, "v"], json!(n * 100));
    }
    write(&s, "}ElementAttributes_P", &["c", "Num"], json!(2.5));
    write(&s, "}ElementAttributes_P", &["c", "Nick"], json!("Coy"));
    admin(&s, "POST", "Cubes", cube("}ElementSecurity_P", &["P", "}Groups"]));
    for e in ["T", "X", "Y", "a", "b", "d", "Alt:N", "Alt:S", "Alt:R"] {
        write(&s, "}ElementSecurity_P", &[e, "G1"], json!("READ"));
    }
    write(&s, "}ElementSecurity_P", &["c", "G1"], json!("NONE"));
    admin(&s, "POST", "Cubes", cube("}CellSecurity_C", &["P", "M", "}Groups"]));
    write(&s, "}CellSecurity_C", &["a", "v", "G1"], json!("NONE"));
    admin(&s, "POST", "Cubes", cube("}CubeSecurity", &["}Cubes", "}Groups"]));
    for c in ["C", "Out", "}ElementAttributes_P"] {
        write(&s, "}CubeSecurity", &[c, "G1"], json!("WRITE"));
    }
    write(&s, "}CubeSecurity", &["H", "G1"], json!("NONE"));
    s
}

#[track_caller]
fn write(s: &Server, cube: &str, tuple: &[&str], v: Value) {
    let path = format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D"));
    let r = admin(s, "POST", &path, json!({ "Cells": [{ "Tuple": tuple }], "Value": v }));
    assert!(r.status < 300, "{}", r.text);
}

const SHOWN: &str = "$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)";

/// A cellset's cells by the names of their members.
fn cells(r: &Answer) -> BTreeMap<String, Value> {
    let names = |axis: usize| -> Vec<String> {
        let of = |t: &Value| {
            let members = t["Members"].as_array().unwrap().iter();
            members.map(|m| m["Name"].as_str().unwrap()).collect::<Vec<_>>().join("&")
        };
        r.body["Axes"][axis]["Tuples"].as_array().unwrap().iter().map(of).collect()
    };
    let (columns, rows) = (names(0), names(1));
    let values = r.body["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone());
    let at = rows.iter().flat_map(|row| columns.iter().map(move |c| format!("{row} {c}")));
    at.zip(values).collect()
}

/// Asks as the user, as the administrator, and as the user again (whatever
/// either of them left in a cache), and gives the administrator's cells and
/// those the user is not shown.
fn one_value(s: &Server, path: &str, body: &Value) -> (BTreeMap<String, Value>, Vec<String>) {
    let asked = |who: &str| {
        let r = by(s, who, "POST", path, body.clone());
        assert_eq!(r.status, 201, "{who} {path} {body}: {}", r.text);
        cells(&r)
    };
    let (before, all, after) = (asked("u1"), asked("Admin"), asked("u1"));
    assert_eq!(before, after, "{path} {body}");
    assert!(!before.is_empty());
    let mut hidden = Vec::new();
    for (at, value) in &before {
        // (No text is an empty one.)
        if value.is_null() || value == "" {
            if all[at] != *value {
                hidden.push(at.clone());
            }
        } else {
            assert_eq!(*value, all[at], "{at}: {path} {body}");
        }
    }
    (all, hidden)
}

const MEASURES: &str = "{[M].[M].[v],[M].[M].[w],[M].[M].[ratio],[M].[M].[other],[M].[M].[attribute],[M].[M].[kids],\
                        [M].[M].[size],[M].[M].[first],[M].[M].[above],[M].[M].[peak],[M].[M].[cell],[M].[M].[plus],\
                        [M].[M].[nick]}";
const ROWS: &str = "{[P].[P].[T],[P].[P].[X],[P].[P].[Y],[P].[P].[a],[P].[P].[b],[P].[P].[c],[P].[P].[d]}";

#[test]
fn rules_read_what_is_hidden_from_the_user_as_for_everybody() {
    let s = model();
    let q = json!({ "MDX": format!("SELECT {MEASURES} ON 0, {ROWS} ON 1 FROM [C]") });
    let sandbox = by(&s, "u1", "POST", "Sandboxes", json!({ "Name": "S" }));
    assert_eq!(sandbox.status, 201, "{}", sandbox.text);
    let (all, hidden) = one_value(&s, &format!("ExecuteMDX?{SHOWN}"), &q);
    for (at, want) in [
        ("T v", json!(15)),
        ("Y v", json!(12)),
        ("T other", json!(1500)),
        // 2.5 of c at each leaf, and v.
        ("b attribute", json!(4.5)),
        ("T attribute", json!(25)),
        ("b kids", json!(2)),
        ("d first", json!(4)),
        ("T first", json!(16)),
        ("d above", json!(11)),
        ("b above", json!(10)),
        ("X peak", json!(2)),
        ("Y peak", json!(8)),
        // The hidden cell read by a rule is what it is.
        ("b cell", json!(1)),
        ("T plus", json!(15)),
        ("b nick", json!("Coycb")),
    ] {
        assert_eq!(all[at], want, "{at}");
    }
    assert_eq!(hidden, ["a v"]);
    // Through a sandbox nothing was written in, which is u1's alone.
    let r = by(&s, "u1", "POST", &format!("ExecuteMDX?{SHOWN}&!sandbox=S"), q);
    assert_eq!(r.status, 201, "{}", r.text);
    for (at, value) in cells(&r) {
        assert!(value == all[&at] || at == "a v" && value.is_null(), "{at} {value}");
    }
}

/// Where members meet, over the leaves under both; rows suppressed; a view;
/// members named, reached and looked up in the formulas of a query.
#[test]
fn queries_and_views_show_the_user_everybodys_value_or_none() {
    let s = model();
    let path = format!("ExecuteMDX?{SHOWN}");
    let ask = |q: String| one_value(&s, &path, &json!({ "MDX": q }));
    let met = "{[P].[P].[T],[P].[P].[X],[P].[P].[Y]} * {[P].[Alt].[N],[P].[Alt].[S],[P].[Alt].[R]}";
    let (all, hidden) = ask(format!("SELECT {MEASURES} ON 0, NON EMPTY {met} ON 1 FROM [C]"));
    // T and S are a and c, Y and S are c, which is hidden, X and S a.
    assert_eq!((&all["T&S v"], &all["Y&S v"], &all["Y&N v"]), (&json!(5), &json!(4), &json!(12)));
    assert_eq!(hidden, ["X&S v"], "(the row of Y and S is not there)");
    let num = "[}ElementAttributes_P].[}ElementAttributes_P].[Num]";
    let (all, hidden) = ask(format!("SELECT {{{num}}} ON 0, {met} ON 1 FROM [}}ElementAttributes_P]"));
    // (Of c, and d, which has none. T is the default member: T and N is N.)
    assert_eq!((&all["Y&N Num"], &all["T&N Num"]), (&json!(2.5), &Value::Null));
    assert_eq!(hidden, ["Y&N Num", "Y&S Num"]);
    // c hidden: named, the next of b, and the first child of Y; T is there.
    let formulas = [
        "([P].[P].[c],[M].[M].[v])",
        "([P].[P].[d].PrevMember,[M].[M].[v])",
        "([P].[P].[Y].FirstChild,[M].[M].[v])",
        "([P].[P].[Y].Children.Item(5).Item(0),[M].[M].[v])",
        "[C].([P].[P].[c],[M].[M].[v])",
        "[C].([P].[P].DefaultMember,[M].[M].[v])",
        "[M].[M].[v] / ([P].[P].[T],[M].[M].[v])",
        "([P].[P].[c],[M].[M].[v]) + 100",
        "IIF(([P].[P].[a],[M].[M].[v]) > 0, 1, 2)",
        "([P].[P].[a],[M].[M].[cell]) + 100",
        "IIF([P].[P].CurrentMember.PrevMember IS [P].[P].[c], 1, 2)",
        "IIF(IsAncestor([P].[P].[Y], [P].[P].[c]), 1, 2)",
        "Sum({[P].[P].[Y]}, [M].[M].[v] - ([P].[P].[c],[M].[M].[v]))",
        "Sum({[P].[P].[X]}, [M].[M].[v])",
        "[C].({[P].[P].[c]},[M].[M].[v])",
    ];
    let members: Vec<String> =
        formulas.iter().enumerate().map(|(i, f)| format!("MEMBER [M].[M].[x{i}] AS {f}")).collect();
    let names: Vec<String> = (0..formulas.len()).map(|i| format!("[M].[M].[x{i}]")).collect();
    let (all, hidden) =
        ask(format!("WITH {} SELECT {{{}}} ON 0, {{[P].[P].[d]}} ON 1 FROM [C]", members.join(" "), names.join(",")));
    for (at, want) in [
        ("d x0", 4),
        ("d x1", 4),
        ("d x2", 4),
        ("d x3", 8),
        ("d x4", 4),
        ("d x5", 15),
        ("d x7", 104),
        ("d x8", 1),
        ("d x9", 101),
        ("d x10", 1),
        ("d x11", 1),
        ("d x12", 8),
        ("d x13", 3),
        ("d x14", 4),
    ] {
        assert_eq!(all[at], json!(want), "{at}");
    }
    // (In the order of their names.)
    assert_eq!(hidden, ["d x0", "d x1", "d x10", "d x11", "d x12", "d x14", "d x2", "d x3", "d x4", "d x7", "d x8"]);
    let view = json!({ "@odata.type": format!("#{}.MDXView", saltydb_server::type_namespace!()), "Name": "V",
        "MDX": format!("SELECT {MEASURES} ON 0, {ROWS} ON 1 FROM [C]") });
    admin(&s, "POST", "Cubes('C')/Views", view);
    let (_, hidden) = one_value(&s, &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute?{SHOWN}"), &json!({}));
    assert_eq!(hidden, ["a v"]);
}

/// A function over a set in a formula: the administrator's figure, or none
/// where a cell it reads is hidden from u1 by cell security, that of a and v.
/// A set of the query that such a cell made goes on on an axis, by what u1
/// is shown, and gives nothing to a formula.
#[test]
fn a_function_over_a_set_is_everybodys_or_nothing() {
    let s = model();
    let path = format!("ExecuteMDX?{SHOWN}");
    let over = |set: &str, v: &str| -> Vec<String> {
        [
            "Sum({s}, {v})",
            "Aggregate({s}, {v})",
            "Avg({s}, {v})",
            "Min({s}, {v})",
            "Max({s}, {v})",
            "Median({s}, {v})",
            "Varp({s}, {v}) + 1",
            "Rank([P].[P].[b], {s}, {v}) + 1",
            "Count(Filter({s}, {v} > 1)) + 1",
            "Count(TopCount({s}, 1, {v})) + 1",
            "Count(CrossJoin({s}, {[M].[M].[v]}), EXCLUDEEMPTY) + 1",
            "Len(Generate(Order({s}, {v}, BDESC), [P].[P].CurrentMember.Name))",
            "([P].[P].[T],[M].[M].[v]) - Sum({s}, {v})",
        ]
        .map(|x| x.replace("{s}", set).replace("{v}", v))
        .into()
    };
    let v = "[M].[M].[v]";
    // Of each, whether it reads the cell of a and v.
    let asked = [
        (over("{[P].[P].[a],[P].[P].[b]}", v), true),
        (over("{[P].[P].[X],[P].[P].[b],[P].[P].[d]}", v), false),
        (over("[Big]", v), true),
        (over("[Rest]", v), false),
        (
            vec![
                "Aggregate({[P].[P].[a],[P].[P].[b]}, [M].[M].[ratio])".into(),
                "Sum([P].[P].[X].Children, [M].[M].[w])".into(),
            ],
            false,
        ),
        (
            vec![
                "Sum({[M].[M].[v],[M].[M].[w]}, ([P].[P].[a]))".into(),
                "([P].[P].[T],[M].[M].[v]) - Sum({[M].[M].[v],[M].[M].[w]}, ([P].[P].[a]))".into(),
                "Count([Big]) + 1".into(),
            ],
            true,
        ),
        (vec!["Count({[P].[P].[a],[P].[P].[b]})".into(), "Count([Rest]) + 1".into()], false),
    ];
    let sets = "SET [Big] AS Filter({[P].[P].[X],[P].[P].[a],[P].[P].[b]}, [M].[M].[v] > 1) \
                SET [Rest] AS Filter({[P].[P].[X],[P].[P].[b]}, [M].[M].[v] > 1)";
    for (formulas, reads) in asked {
        let members: Vec<String> =
            formulas.iter().enumerate().map(|(i, f)| format!("MEMBER [M].[M].[x{i}] AS {f}")).collect();
        let names: Vec<String> = (0..formulas.len()).map(|i| format!("[M].[M].[x{i}]")).collect();
        // One row, and enough of them that the cells are read ahead.
        for rows in ["{[P].[P].[d]}", "{[P].[P].[T],[P].[P].[X],[P].[P].[Y],[P].[P].[b],[P].[P].[d]}"] {
            let q =
                format!("WITH {sets} {} SELECT {{{}}} ON 0, {rows} ON 1 FROM [C]", members.join(" "), names.join(","));
            let (all, hidden) = one_value(&s, &path, &json!({ "MDX": q }));
            assert!(all.values().all(|v| !v.is_null()), "{q} {all:?}");
            assert_eq!(hidden, if reads { all.into_keys().collect() } else { vec![] }, "{q}");
        }
    }
    let q = format!("WITH {sets} SELECT {{[M].[M].[v]}} ON 0, {{[Big]}} ON 1 FROM [C]");
    let (_, hidden) = one_value(&s, &path, &json!({ "MDX": q }));
    assert!(hidden.is_empty(), "X and b, as for everybody: a holds 1");
}

/// A process reads and writes the same cells whoever runs it: the sum of
/// what its view holds, a cell, a set's size and a rule's figure.
#[test]
fn a_process_works_out_the_same_for_every_user() {
    let s = model();
    let code = "nLeaves = 0; i = 1;
        WHILE(i <= DIMSIZ('P'));
          e = DIMNM('P', i);
          IF(ELLEV('P', e) = 0); nLeaves = nLeaves + CellGetN('C', e, 'v') + CellGetN('H', e, 'v'); ENDIF;
          i = i + 1;
        END;
        SubsetCreateByMDX('zMine', '{Filter({[P].[P].Members}, [C].([M].[M].[v]) > 3)}', 1);
        CellPutN(nLeaves, 'Out', 'b', 'v');
        CellPutN(SubsetGetSize('P', 'zMine'), 'Out', 'b', 'w');
        CellPutN(CellGetN('C', 'T', 'attribute') + ATTRN('P', 'c', 'Num'), 'Out', 'd', 'v');";
    admin(&s, "POST", "Processes", json!({ "Name": "Sum", "PrologProcedure": code }));
    admin(&s, "POST", "Cubes", cube("}ProcessSecurity", &["}Processes", "}Groups"]));
    write(&s, "}ProcessSecurity", &["Sum", "G1"], json!("READ"));
    let q = json!({ "MDX": "SELECT {[M].[M].[v],[M].[M].[w]} ON 0, {[P].[P].[b],[P].[P].[d]} ON 1 FROM [Out]" });
    let mut out = Vec::new();
    for who in ["u1", "Admin"] {
        for at in [["b", "v"], ["b", "w"], ["d", "v"]] {
            write(&s, "Out", &at, json!(0));
        }
        let r = by(&s, who, "POST", &format!("Processes('Sum')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}));
        assert!(r.text.contains("CompletedSuccessfully"), "{who}: {}", r.text);
        out.push(one_value(&s, &format!("ExecuteMDX?{SHOWN}"), &q).0);
    }
    assert_eq!(out[0], out[1]);
    // 15 and 1500; T, Y, c and d hold more than 3 (X 3); 25 and 2.5.
    assert_eq!((&out[0]["b v"], &out[0]["b w"], &out[0]["d v"]), (&json!(1515), &json!(4), &json!(27.5)));
}
