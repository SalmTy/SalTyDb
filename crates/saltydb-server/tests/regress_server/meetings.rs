//! Cells at which members of two hierarchies of one dimension meet, read
//! and written by users whose rights stop at some of their leaves. (Such a
//! cell was not asked about: a query showed a user the value of a leaf
//! hidden from them where the leaf was all that two totals share.) The
//! values are worked out by hand.

use saltydb_server::type_namespace;

use crate::*;

/// `Updateable` of a cell the query works out: no elements to write to.
const WORKED_OUT: u64 = 0x1000_0004;

/// P: `T(X(a b) Y(c d))` and, in hierarchy Alt, `N(S(a c) R(b d))`; cubes C
/// and D of P and M; v of a to d is 1, 2, 4, 8 in C and ten times that in
/// D; the text s of c. Y and S meet at c alone, X and R at b, X and S at a.
fn model() -> Server {
    let s = serve_secured();
    let p = json!({ "Name": "P", "Hierarchies": [
        hierarchy("P", "T:C X:C Y:C a b c d", "T>X T>Y X>a X>b Y>c Y>d"),
        hierarchy("Alt", "N:C S:C R:C a b c d", "N>S N>R S>a S>c R>b R>d"),
    ]});
    for (path, body) in [
        ("Dimensions", p),
        ("Dimensions", dimension("M", "v w s:S", "")),
        ("Cubes", cube("C", &["P", "M"])),
        ("Cubes", cube("D", &["P", "M"])),
        ("Groups", json!({ "Name": "G1" })),
        ("Groups", json!({ "Name": "G2" })),
    ] {
        admin(&s, "POST", path, body);
    }
    add_user(&s, "u1", &["G1"]);
    add_user(&s, "u2", &["G2"]);
    for (e, n) in [("a", 1), ("b", 2), ("c", 4), ("d", 8)] {
        write(&s, "Admin", "C", &[e, "v"], json!(n));
        write(&s, "Admin", "D", &[e, "v"], json!(n * 10));
    }
    write(&s, "Admin", "C", &["c", "s"], json!("secret"));
    s
}

/// A request as a user, in one session a user of a server. (A password
/// checked for each request took most of a test's time.)
pub fn by(s: &Server, who: &str, method: &str, path: &str, body: Value) -> Answer {
    thread_local! {
        static SESSIONS: std::cell::RefCell<std::collections::HashMap<(String, String), String>> = Default::default();
    }
    let key = (s.base.clone(), who.to_string());
    if let Some(cookie) = SESSIONS.with(|c| c.borrow().get(&key).cloned()) {
        return s.send(method, path, &[("Cookie", &cookie)], &body);
    }
    let r = s.by(who, method, path, body);
    if let Some(cookie) = r.header("Set-Cookie").and_then(|c| c.split(';').next()) {
        SESSIONS.with(|c| c.borrow_mut().insert(key, cookie.to_string()));
    }
    r
}

#[track_caller]
fn write(s: &Server, who: &str, cube: &str, tuple: &[&str], v: Value) {
    let path = format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D"));
    let r = by(s, who, "POST", &path, json!({ "Cells": [{ "Tuple": tuple }], "Value": v }));
    assert_eq!(r.status, 204, "{}", r.text);
}

/// The rights of G1 on cells of a cube.
fn cells_of(s: &Server, cube: &str, rights: &[(&str, &str, &str)]) {
    for (e, m, level) in rights {
        write(s, "Admin", &format!("}}CellSecurity_{cube}"), &[e, m, "G1"], json!(level));
    }
}

const PROPS: &str = "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name))),\
                     Cells($select=Value,FormattedValue,Updateable,HasDrillthrough,RuleDerived)";
const LEAF_ROWS: &str = "{([P].[P].[Y],[P].[Alt].[S]),([P].[P].[X],[P].[Alt].[R]),([P].[P].[X],[P].[Alt].[S])}";
const TOTAL_ROWS: &str = "{([P].[P].[X],[P].[Alt].[N]),([P].[P].[Y],[P].[Alt].[N])}";

fn ask(s: &Server, who: &str, q: &str) -> Answer {
    let r = by(s, who, "POST", PROPS, json!({ "MDX": q }));
    assert_eq!(r.status, 201, "{q}: {}", r.text);
    r
}

fn values_of(r: &Answer) -> Vec<Value> {
    r.body["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect()
}

/// The tuples of an axis, each as its members' names in a row.
fn tuples(r: &Answer, axis: usize) -> Vec<String> {
    let of = |t: &Value| t["Members"].as_array().unwrap().iter().map(|m| m["Name"].as_str().unwrap()).collect();
    r.body["Axes"][axis]["Tuples"].as_array().unwrap().iter().map(of).collect()
}

/// Every route by which `who` can ask for the leaf c of cube C where Y and
/// S meet, and what each says when they may (`4`) and may not read it.
fn asked_by_every_route(s: &Server, who: &str, may: bool) {
    let c = |shown: Value| if may { shown } else { Value::Null };
    // The grid: the value, its text, and what may be done with the cell.
    let grid = format!("SELECT {{[M].[M].[v],[M].[M].[s]}} ON 0, {LEAF_ROWS} ON 1 FROM [C]");
    let r = ask(s, who, &grid);
    assert_eq!(r.text.contains("secret"), may, "{who}: {}", r.text);
    let cells = r.body["Cells"].as_array().unwrap();
    let shown = |i: usize| (cells[i]["Value"].clone(), cells[i]["FormattedValue"].as_str().unwrap().to_string());
    if may {
        assert_eq!((shown(0), shown(1)), ((json!(4), "4.00".into()), (json!("secret"), "secret".into())), "{who}");
    } else {
        assert_eq!((shown(0), shown(1)), ((Value::Null, String::new()), (Value::Null, String::new())), "{who}");
    }
    assert_eq!((shown(2).0, shown(4).0), (json!(2), json!(1)), "{who}");
    for cell in cells {
        assert_eq!(cell["Updateable"], json!(WORKED_OUT), "{who}: {cell}");
        assert_eq!((&cell["HasDrillthrough"], &cell["RuleDerived"]), (&json!(false), &json!(true)), "{who}: {cell}");
    }
    // The cellset read again, and its cells picked by what they hold.
    let id = r.body["ID"].as_str().unwrap();
    let again = by(s, who, "GET", &format!("Cellsets('{id}')/Cells(0)?$select=Value,FormattedValue"), Value::Null);
    assert_eq!(again.body["Value"], c(json!(4)), "{who}: {}", again.text);
    let picked = by(s, who, "GET", &format!("Cellsets('{id}')/Cells?$filter=Value%20eq%204"), Value::Null);
    assert_eq!(picked.body["value"].as_array().unwrap().len(), usize::from(may), "{who}: {}", picked.text);
    // Nobody writes to it, by either way.
    let one = json!([{ "Ordinal": 0, "Value": 9 }]);
    let patched = by(s, who, "PATCH", &format!("Cellsets('{id}')/Cells"), one.clone());
    let updated = by(s, who, "POST", &format!("Cellsets('{id}')/{SCHEMA_ALIAS}.Update"), json!({ "Updates": one }));
    assert_eq!((patched.status, updated.status), (400, 400), "{who}: {} {}", patched.text, updated.text);
    // No script to drill with.
    let scripts = by(s, who, "GET", &format!("Cellsets('{id}')/Cells(0)/DrillthroughScripts"), Value::Null);
    assert_eq!(scripts.status, 204, "{who}: {}", scripts.text);

    // The slicer, two axes, a slicer of both.
    for q in [
        "SELECT {[P].[Alt].[S]} ON 0 FROM [C] WHERE ([P].[P].[Y],[M].[M].[v])",
        "SELECT {[P].[Alt].[S]} ON 0, {[P].[P].[Y]} ON 1 FROM [C] WHERE ([M].[M].[v])",
        "SELECT {[M].[M].[v]} ON 0 FROM [C] WHERE ([P].[P].[Y],[P].[Alt].[S])",
    ] {
        assert_eq!(values_of(&ask(s, who, q)), [c(json!(4))], "{who} {q}");
    }
    // Calculated members, in queries of the cube and of another.
    let at = "[P].[P].[Y],[P].[Alt].[S],[M].[M].[v]";
    for x in [
        format!("({at})"),
        format!("[C].({at})"),
        format!("({at}) + 0"),
        format!("Sum({{({at})}})"),
        "Sum({([P].[P].[Y],[P].[Alt].[S])}, [M].[M].[v])".to_string(),
        "Max({([P].[P].[Y],[P].[Alt].[S])}, [C].([M].[M].[v]))".to_string(),
    ] {
        let q = format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0 FROM ");
        assert_eq!(values_of(&ask(s, who, &format!("{q}[C]"))), [c(json!(4))], "{who} {x}");
        if x.contains("[C]") {
            assert_eq!(values_of(&ask(s, who, &format!("{q}[D]"))), [c(json!(4))], "{who} {x} from D");
        }
    }
    let q = "WITH MEMBER [M].[M].[x] AS Len([M].[M].[s]) SELECT {[M].[M].[x]} ON 0 FROM [C] WHERE ([P].[P].[Y],[P].[Alt].[S])";
    assert_eq!(values_of(&ask(s, who, q)), [c(json!(6))], "{who} {q}");

    // Sets: the rows a condition, an order, a rank or a count gives.
    let all = ["YS", "XR", "XS"];
    let sets: [(&str, &[&str], &[&str]); 7] = [
        ("Filter(@, # = 4)", &["YS"], &[]),
        ("Filter(@, # > 0)", &all, &["XR", "XS"]),
        ("Filter(@, [M].[M].[s] = \"secret\")", &["YS"], &[]),
        ("Order(@, #, BDESC)", &all, &["XR", "XS", "YS"]),
        ("TopCount(@, 1, #)", &["YS"], &["XR"]),
        ("TopSum(@, 5, #)", &["YS", "XR"], &["XR", "XS", "YS"]),
        ("Filter(@, Count(Filter(@, # > 3)) = 1)", &all, &[]),
    ];
    for (set, yes, no) in sets {
        let want = if may { yes } else { no };
        let own = set.replace('@', LEAF_ROWS).replace('#', "[M].[M].[v]");
        let r = ask(s, who, &format!("SELECT {{{own}}} ON 0 FROM [C]"));
        assert_eq!(tuples(&r, 0), want, "{who} {own}");
        // By itself, and in a query of another cube, by the cube's name.
        let named = set
            .replace('@', LEAF_ROWS)
            .replace('#', "[C].([M].[M].[v])")
            .replace("[M].[M].[s] =", "[C].([M].[M].[s]) =");
        let r = ask(s, who, &format!("SELECT {{{named}}} ON 0 FROM [D]"));
        assert_eq!(tuples(&r, 0), want, "{who} {named}");
        let r = by(
            s,
            who,
            "POST",
            "ExecuteMDXSetExpression?$expand=Tuples($expand=Members($select=Name))",
            json!({ "MDX": format!("{{{named}}}") }),
        );
        assert_eq!(r.status, 201, "{}", r.text);
        let got = json!({ "Axes": [{ "Tuples": r.body["Tuples"] }] });
        let r = Answer { body: got, ..r };
        assert_eq!(tuples(&r, 0), want, "{who} {named} alone");
    }
    // A subset of the user's own, over rows that meet a member it names.
    let h = "Dimensions('P')/Hierarchies('Alt')";
    let expression = "Filter({[P].[Alt].[S],[P].[Alt].[R]}, [C].([P].[P].[Y],[M].[M].[v]) = 4)";
    let made = by(s, who, "POST", &format!("{h}/PrivateSubsets"), json!({ "Name": "Four", "Expression": expression }));
    assert_eq!(made.status, 201, "{}", made.text);
    let read = by(s, who, "GET", &format!("{h}/PrivateSubsets('Four')/Elements?$select=Name"), Value::Null);
    assert_eq!(names(&read.body), if may { vec!["S"] } else { vec![] }, "{who}: {}", read.text);
    assert_eq!(by(s, who, "DELETE", &format!("{h}/PrivateSubsets('Four')"), Value::Null).status, 204);
    // The administrator's view.
    let r = by(
        s,
        who,
        "POST",
        &format!("Cubes('C')/Views('Met')/{SCHEMA_ALIAS}.Execute?$expand=Cells($select=Value)"),
        Value::Null,
    );
    assert_eq!(values_of(&r), [c(json!(4)), json!(2), json!(1)], "{who}: {}", r.text);
}

fn met_view(s: &Server) {
    let q = format!("SELECT {{[M].[M].[v]}} ON 0, {LEAF_ROWS} ON 1 FROM [C]");
    let view = json!({ "@odata.type": concat!("#", type_namespace!(), ".MDXView"), "Name": "Met", "MDX": q });
    admin(s, "POST", "Cubes('C')/Views", view);
}

#[test]
fn a_leaf_hidden_by_cell_security_is_shown_by_no_members_that_meet_there() {
    let s = model();
    met_view(&s);
    for c in ["C", "D"] {
        admin(&s, "POST", "Cubes", cube(&format!("}}CellSecurity_{c}"), &["P", "M", "}Groups"]));
    }
    cells_of(&s, "C", &[("c", "v", "NONE"), ("c", "s", "NONE"), ("a", "v", "READ")]);
    asked_by_every_route(&s, "u1", false);
    asked_by_every_route(&s, "u2", true);
    asked_by_every_route(&s, "Admin", true);

    // Hidden there, it is not in the cube of the same elements beside it;
    // hidden in that one, it is not through the query of this one.
    let far = "WITH MEMBER [M].[M].[x] AS [D].([M].[M].[v]) SELECT {[M].[M].[x]} ON 0, @ ON 1 FROM [C]";
    let far = |who: &str, rows: &str| values_of(&ask(&s, who, &far.replace('@', rows)));
    assert_eq!(far("u1", LEAF_ROWS), [json!(40), json!(20), json!(10)]);
    cells_of(&s, "D", &[("b", "v", "NONE")]);
    assert_eq!(far("u1", LEAF_ROWS), [json!(40), Value::Null, json!(10)]);
    assert_eq!(far("u2", LEAF_ROWS), [json!(40), json!(20), json!(10)]);

    // A total includes what is hidden under it, as every total does (12 of
    // c and d, as Y itself), by whichever cube the query is of.
    let totals = format!("SELECT {{[M].[M].[v]}} ON 0, {TOTAL_ROWS} ON 1 FROM [C]");
    let y = "SELECT {[P].[P].[Y]} ON 0 FROM [C]";
    for who in ["u1", "u2"] {
        assert_eq!(values_of(&ask(&s, who, &totals)), [json!(3), json!(12)], "{who}");
        assert_eq!(values_of(&ask(&s, who, y)), [json!(12)], "{who}");
        assert_eq!(far(who, TOTAL_ROWS), [json!(30), json!(120)], "{who}");
    }
    // Who hides the total too hides it here: from either of its members.
    for total in ["Y", "Alt:N"] {
        cells_of(&s, "C", &[(total, "v", "NONE")]);
        let x = if total == "Y" { json!(3) } else { Value::Null };
        assert_eq!(values_of(&ask(&s, "u1", &totals)), [x.clone(), Value::Null], "{total}");
        assert_eq!(values_of(&ask(&s, "u2", &totals)), [json!(3), json!(12)], "{total}");
        let own = "WITH MEMBER [M].[M].[x] AS [C].([M].[M].[v]) SELECT {[M].[M].[x]} ON 0, @ ON 1 FROM ";
        for from in ["[C]", "[D]"] {
            let q = format!("{own}{from}").replace('@', TOTAL_ROWS);
            assert_eq!(values_of(&ask(&s, "u1", &q)), [x.clone(), Value::Null], "{total} {from}");
        }
        // (The one leaf two of them share is its own.)
        assert_eq!(
            values_of(&ask(&s, "u1", &format!("SELECT {{[M].[M].[v]}} ON 0, {LEAF_ROWS} ON 1 FROM [C]")))[1],
            json!(2)
        );
        cells_of(&s, "C", &[(total, "v", "")]);
    }
    // The row of a hidden cell that holds a value stays, its cell empty.
    let kept = ask(&s, "u1", &format!("SELECT {{[M].[M].[v]}} ON 0, NON EMPTY {LEAF_ROWS} ON 1 FROM [C]"));
    assert_eq!(tuples(&kept, 1), ["YS", "XR", "XS"]);
    assert_eq!(values_of(&kept), [Value::Null, json!(2), json!(1)]);

    // In a sandbox: what the user wrote there shows, what is hidden does not.
    let made = by(&s, "u1", "POST", "Sandboxes", json!({ "Name": "S", "IncludeInSandboxDimension": false }));
    assert_eq!(made.status, 201, "{}", made.text);
    let inside = concat!("Cubes('C')/", schema_alias!(), ".Update?!sandbox=S");
    let put =
        |e: &str, v: i64| by(&s, "u1", "POST", inside, json!({ "Cells": [{ "Tuple": [e, "v"] }], "Value": v })).status;
    assert_eq!((put("b", 5), put("c", 6)), (204, 400));
    let q = format!("SELECT {{[M].[M].[v]}} ON 0, {LEAF_ROWS} ON 1 FROM [C]");
    let boxed = by(&s, "u1", "POST", "ExecuteMDX?$expand=Cells($select=Value)&!sandbox=S", json!({ "MDX": q }));
    assert_eq!(values_of(&boxed), [Value::Null, json!(5), json!(1)], "{}", boxed.text);
    // Nothing was written by any of it.
    let base = ask(&s, "Admin", "SELECT {[P].[P].[a],[P].[P].[b],[P].[P].[c],[P].[P].[d]} ON 0 FROM [C]");
    assert_eq!(values_of(&base), [json!(1), json!(2), json!(4), json!(8)]);
}

/// The same where a rule of the security cube hides the cell.
#[test]
fn a_leaf_hidden_by_a_rule_is_shown_by_no_members_that_meet_there() {
    let s = model();
    met_view(&s);
    admin(&s, "POST", "Cubes", cube("}CellSecurity_C", &["P", "M", "}Groups"]));
    let rules = "['P':'c', 'G1'] = S: 'NONE';";
    admin(&s, "PATCH", "Cubes('%7DCellSecurity_C')", json!({ "Rules": rules }));
    asked_by_every_route(&s, "u1", false);
    asked_by_every_route(&s, "u2", true);
}

/// An element hidden from the user: where it is all that two totals share
/// the cell is empty, as where they share nothing, to zero suppression
/// too; a total that holds it includes it, as `Y` itself does.
#[test]
fn an_element_hidden_from_the_user_is_shown_by_no_members_that_meet_there() {
    let s = model();
    admin(&s, "POST", "Cubes", cube("}ElementSecurity_P", &["P", "}Groups"]));
    for e in ["T", "X", "Y", "a", "b", "d"] {
        right(&s, "%7DElementSecurity_P", e, "G1", "WRITE");
    }
    for e in ["N", "S", "R"] {
        let at = json!([{ "Tuple": [format!("Alt:{e}"), "G1"] }]);
        let path = concat!("Cubes('%7DElementSecurity_P')/", schema_alias!(), ".Update");
        admin(&s, "POST", path, json!({ "Cells": at, "Value": "WRITE" }));
    }
    right(&s, "%7DElementSecurity_P", "c", "G1", "NONE");
    let grid = format!("SELECT {{[M].[M].[v],[M].[M].[s]}} ON 0, {LEAF_ROWS} ON 1 FROM [C]");
    let r = ask(&s, "u1", &grid);
    assert!(!r.text.contains("secret"), "{}", r.text);
    let shown = values_of(&r);
    assert_eq!((&shown[0], &shown[2], &shown[4]), (&Value::Null, &json!(2), &json!(1)));
    for (rows, want) in
        [(LEAF_ROWS, [Value::Null, json!(2), json!(1)].as_slice()), (TOTAL_ROWS, &[json!(3), json!(12)])]
    {
        for from in ["C", "D"] {
            let q = format!(
                "WITH MEMBER [M].[M].[x] AS [C].([M].[M].[v]) SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [{from}]"
            );
            assert_eq!(values_of(&ask(&s, "u1", &q)), want, "{q}");
        }
        let q = format!("SELECT {{[M].[M].[v]}} ON 0, {rows} ON 1 FROM [C]");
        assert_eq!(values_of(&ask(&s, "u1", &q)), want, "{q}");
    }
    let kept = ask(&s, "u1", &format!("SELECT {{[M].[M].[v]}} ON 0, NON EMPTY {LEAF_ROWS} ON 1 FROM [C]"));
    assert_eq!(tuples(&kept, 1), ["XR", "XS"]);
    let all = ask(&s, "Admin", &format!("SELECT {{[M].[M].[v]}} ON 0, NON EMPTY {LEAF_ROWS} ON 1 FROM [C]"));
    assert_eq!(values_of(&all), [json!(4), json!(2), json!(1)]);

    // An attribute summed where members meet at several leaves is the same
    // for everyone who is shown it: 30 of a and b, and of c and d 3.5, or
    // none to the one from whom c is hidden (not d's 1).
    admin(
        &s,
        "POST",
        "Dimensions('P')/Hierarchies('P')/ElementAttributes",
        json!({ "Name": "Num", "Type": "Numeric" }),
    );
    for (e, n) in [("a", 10.0), ("b", 20.0), ("c", 2.5), ("d", 1.0)] {
        write(&s, "Admin", "}ElementAttributes_P", &[e, "Num"], json!(n));
    }
    let num = "[}ElementAttributes_P].[}ElementAttributes_P].[Num]";
    for (who, want) in [("u1", [json!(30), Value::Null]), ("Admin", [json!(30), json!(3.5)])] {
        for from in ["C", "D"] {
            let q = format!(
                "WITH MEMBER [M].[M].[x] AS [}}ElementAttributes_P].({num}) SELECT {{[M].[M].[x]}} ON 0, {TOTAL_ROWS} ON 1 FROM [{from}]"
            );
            assert_eq!(values_of(&ask(&s, who, &q)), want, "{who} {q}");
        }
        let q = format!("SELECT {{{num}}} ON 0, {TOTAL_ROWS} ON 1 FROM [}}ElementAttributes_P]");
        assert_eq!(values_of(&ask(&s, who, &q)), want, "{who} {q}");
        // A set by itself, a private subset, and one the administrator made.
        let expression = format!(
            "Filter({{[P].[Alt].[N]}}, [}}ElementAttributes_P].([P].[P].[Y],{num}) >= 0 AND \
                                  Count(Filter({{[P].[P].[Y]}}, [}}ElementAttributes_P].({num}) > 0)) = 1)"
        );
        let h = "Dimensions('P')/Hierarchies('Alt')";
        for (maker, subsets) in [(who, "PrivateSubsets"), ("Admin", "Subsets")] {
            let made =
                by(&s, maker, "POST", &format!("{h}/{subsets}"), json!({ "Name": "Sum", "Expression": expression }));
            assert_eq!(made.status, 201, "{}", made.text);
            let read = by(&s, who, "GET", &format!("{h}/{subsets}('Sum')/Elements?$select=Name"), Value::Null);
            let want = if who == "Admin" { vec!["N"] } else { vec![] };
            assert_eq!(names(&read.body), want, "{who} {subsets}: {}", read.text);
            assert_eq!(by(&s, maker, "DELETE", &format!("{h}/{subsets}('Sum')"), Value::Null).status, 204);
        }
    }
}
