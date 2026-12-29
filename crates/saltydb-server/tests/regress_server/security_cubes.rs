//! The security cubes read by the rights `}CubeSecurity` gives on them
//! (`Security.SecurityCubesByRights`), and `DataAdmin` and `SecurityAdmin`
//! on every cube, as the reference server has them (expected values as it
//! answered the same requests).

use saltydb_core::compat::NAME_PREFIX;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::type_namespace;

use crate::*;

const PLAIN: u64 = 258;
const READ_ONLY: u64 = 0x1000_0101;

/// Users who are not administrators of security reading security cubes.
fn by_rights(s: &Server) {
    admin(s, "POST", "Cubes", cube("}CubeSecurity", &["}Cubes", "}Groups"]));
    admin(s, "POST", "Cubes", cube("}ElementSecurity_A", &["A", "}Groups"]));
    right(s, "}CubeSecurity", "C", "G1", "WRITE");
    for (e, level) in [("Tot", "WRITE"), ("a", "WRITE"), ("b", "READ"), ("c", "NONE")] {
        right(s, "}ElementSecurity_A", e, "G1", level);
    }
    right(s, "}CubeSecurity", "}CubeSecurity", "G1", "READ");
    right(s, "}CubeSecurity", "}ClientGroups", "G1", "WRITE");
    right(s, "}CubeSecurity", "}ElementSecurity_A", "G1", "NONE");
    right(s, "}CubeSecurity", "}CubeSecurity", "G2", "NONE");
    right(s, "}CubeSecurity", "}ElementSecurity_A", "G2", "WRITE");
    add_user(s, "d", &["DataAdmin"]);
    add_user(s, "d2", &["DataAdmin", "G2"]);
    add_user(s, "sa", &["SecurityAdmin"]);
}

/// The model of `by_rights` on a server whose `Security` section has
/// `SecurityCubesByRights` as given.
fn served(by: bool) -> Server {
    let s = serve_with(|c| {
        c.security.mode = saltydb_server::config::SecurityMode::Basic;
        c.security.security_cubes_by_rights = by;
    });
    small_by(&s, &[("Authorization", &basic("Admin", ADMIN_PASSWORD))]);
    for g in ["G1", "G2"] {
        admin(&s, "POST", "Groups", json!({ "Name": g }));
    }
    add_user(&s, "u1", &["G1"]);
    add_user(&s, "u2", &["G2"]);
    by_rights(&s);
    s
}

/// A cell written as `who`: the status, and the error code if any.
fn put(s: &Server, who: &str, cube: &str, tuple: &[&str], v: Value) -> (u16, String) {
    let r = s.by(
        who,
        "POST",
        &format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D")),
        json!({ "Cells": [{ "Tuple": tuple }], "Value": v }),
    );
    (r.status, r.body["error"]["code"].as_str().unwrap_or("").to_string())
}

/// A query as `who`: the status, then each cell as (its row's member,
/// value, `Updateable`), or the error code.
fn cells(s: &Server, who: &str, q: &str) -> Result<Vec<(String, Value, u64)>, (u16, String)> {
    let r = s.by(
        who,
        "POST",
        "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value,Updateable)",
        json!({ "MDX": q }),
    );
    if r.status != 201 {
        return Err((r.status, r.body["error"]["code"].as_str().unwrap_or("").to_string()));
    }
    let columns = r.body["Axes"][0]["Tuples"].as_array().map_or(1, |t| t.len());
    let rows: Vec<String> = r.body["Axes"][1]["Tuples"]
        .as_array()
        .map(|t| t.iter().map(|t| t["Members"][0]["Name"].as_str().unwrap().to_string()).collect())
        .unwrap_or_default();
    Ok(r.body["Cells"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let row = rows.get(i / columns).cloned().unwrap_or_default();
            (row, c["Value"].clone(), c["Updateable"].as_u64().unwrap())
        })
        .collect())
}

const CUBE_SECURITY: &str = "SELECT {[}Groups].[}Groups].[G1]} ON 0, {[}Cubes].[}Cubes].[C]} ON 1 FROM [}CubeSecurity]";
const ELEMENT_SECURITY: &str =
    "SELECT {[}Groups].[}Groups].[G1]} ON 0, {[A].[A].Members} ON 1 FROM [}ElementSecurity_A]";
const CLIENT_GROUPS: &str =
    "SELECT {[}Groups].[}Groups].[G1]} ON 0, {[}Clients].[}Clients].[u1]} ON 1 FROM [}ClientGroups]";

/// The security cubes among those a user lists, and what looking one up says.
fn security_listed(s: &Server, who: &str) -> Vec<String> {
    let all = names(&s.by(who, "GET", "Cubes?$select=Name", Value::Null).body);
    let listed: Vec<String> = ["}CubeSecurity", "}ClientGroups", "}ElementSecurity_A", "}ClientProperties"]
        .into_iter()
        .filter(|c| all.iter().any(|n| n == c))
        .map(String::from)
        .collect();
    for c in ["}CubeSecurity", "}ClientGroups", "}ElementSecurity_A", "}ClientProperties"] {
        let found = s.by(who, "GET", &format!("Cubes('{}')", c.replace('}', "%7D")), Value::Null).status;
        assert_eq!(found, if listed.iter().any(|n| n == c) { 200 } else { 404 }, "{who} {c}");
    }
    listed
}

/// With `SecurityCubesByRights` (the default) a user reads and writes the
/// security cubes as `}CubeSecurity` gives, as on the reference server:
/// `READ` lists and reads one (cells read-only, a write refused `285`),
/// `WRITE` writes it (a membership written counts at once), `NONE` or no
/// entry neither lists, finds (`404`), queries (`65`) nor writes (`404`)
/// it. Element security of the cube's own dimension applies to its rows: an
/// element at `NONE` is no row (written: `404`), one at `READ` a row read
/// only (`285`). `DataAdmin` reads every security cube, every row, cells
/// read-only, whatever its other groups have on them (`NONE`, `WRITE`);
/// `SecurityAdmin` writes them (but memberships of `ADMIN`: see
/// `writers_of_client_groups_give_and_take_admin_memberships`).
#[test]
fn security_cubes_are_read_by_the_rights_cube_security_gives() {
    let s = served(true);
    let pair = |w: &str, v: &str, u: u64| (w.to_string(), json!(v), u);
    assert_eq!(security_listed(&s, "u1"), ["}CubeSecurity", "}ClientGroups"]);
    assert_eq!(cells(&s, "u1", CUBE_SECURITY).unwrap(), [pair("C", "WRITE", READ_ONLY)]);
    assert_eq!(cells(&s, "u1", CLIENT_GROUPS).unwrap(), [pair("u1", "G1", PLAIN)]);
    assert_eq!(cells(&s, "u1", ELEMENT_SECURITY), Err((400, "65".into())));
    let props = "SELECT {[}ClientProperties].[}ClientProperties].[STATUS]} ON 0, {[}Clients].[}Clients].[u1]} ON 1 FROM [}ClientProperties]";
    assert_eq!(cells(&s, "u1", props), Err((400, "65".into())));
    assert_eq!(put(&s, "u1", "}CubeSecurity", &["C", "G2"], json!("READ")), (400, "285".into()));
    assert_eq!(put(&s, "u1", "}ElementSecurity_A", &["c", "G1"], json!("READ")).0, 404);
    // WRITE on }ClientGroups: a membership given counts at once.
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "G2"], json!("G2")).0, 204);
    let groups = names(&s.by("Admin", "GET", "Users('u1')/Groups?$select=Name", Value::Null).body);
    assert_eq!(groups, ["G1", "G2"]);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "G2"], json!("")).0, 204);

    // READ on the element security cube: the rows of the elements u1
    // reads, read-only; WRITE on }CubeSecurity: a right given counts at once.
    right(&s, "}CubeSecurity", "}ElementSecurity_A", "G1", "READ");
    right(&s, "}CubeSecurity", "}CubeSecurity", "G1", "WRITE");
    assert_eq!(security_listed(&s, "u1"), ["}CubeSecurity", "}ClientGroups", "}ElementSecurity_A"]);
    assert_eq!(
        cells(&s, "u1", ELEMENT_SECURITY).unwrap(),
        [pair("Tot", "WRITE", READ_ONLY), pair("a", "WRITE", READ_ONLY), pair("b", "READ", READ_ONLY)]
    );
    assert_eq!(cells(&s, "u1", CUBE_SECURITY).unwrap(), [pair("C", "WRITE", PLAIN)]);
    assert_eq!(put(&s, "u1", "}ElementSecurity_A", &["c", "G1"], json!("READ")).0, 404);
    assert_eq!(put(&s, "u1", "}ElementSecurity_A", &["a", "G1"], json!("READ")), (400, "285".into()));
    right(&s, "}ElementSecurity_A", "a", "G2", "READ");
    assert_eq!(cells(&s, "u2", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]"), Err((400, "65".into())));
    assert_eq!(put(&s, "u1", "}CubeSecurity", &["C", "G2"], json!("READ")).0, 204);
    let u2 = cells(&s, "u2", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]").unwrap();
    assert_eq!(u2, [("a".to_string(), Value::Null, READ_ONLY)]);
    // WRITE on it: rows of elements at WRITE written, at READ read only.
    right(&s, "}CubeSecurity", "}ElementSecurity_A", "G1", "WRITE");
    let rows = cells(&s, "u1", ELEMENT_SECURITY).unwrap();
    assert_eq!(rows, [pair("Tot", "WRITE", PLAIN), pair("a", "WRITE", PLAIN), pair("b", "READ", READ_ONLY)]);
    assert_eq!(put(&s, "u1", "}ElementSecurity_A", &["b", "G1"], json!("WRITE")), (400, "285".into()));
    assert_eq!(put(&s, "u1", "}ElementSecurity_A", &["a", "G2"], json!("READ")).0, 204);
    // NONE and no entry again.
    for level in ["NONE", ""] {
        right(&s, "}CubeSecurity", "}CubeSecurity", "G1", level);
        assert_eq!(security_listed(&s, "u1"), ["}ClientGroups", "}ElementSecurity_A"], "{level:?}");
        assert_eq!(cells(&s, "u1", CUBE_SECURITY), Err((400, "65".into())), "{level:?}");
        assert_eq!(put(&s, "u1", "}CubeSecurity", &["C", "G2"], json!("")).0, 404, "{level:?}");
    }

    // DataAdmin: every security cube read, every row, read-only (its
    // other group's NONE on }CubeSecurity and WRITE on the element security
    // cube changing nothing).
    let every_row = [
        pair("Tot", "WRITE", READ_ONLY),
        pair("a", "WRITE", READ_ONLY),
        pair("b", "READ", READ_ONLY),
        pair("c", "NONE", READ_ONLY),
    ];
    for who in ["d", "d2"] {
        assert_eq!(
            security_listed(&s, who),
            ["}CubeSecurity", "}ClientGroups", "}ElementSecurity_A", "}ClientProperties"]
        );
        assert_eq!(cells(&s, who, CUBE_SECURITY).unwrap(), [pair("C", "WRITE", READ_ONLY)], "{who}");
        assert_eq!(cells(&s, who, CLIENT_GROUPS).unwrap(), [pair("u1", "G1", READ_ONLY)], "{who}");
        assert_eq!(cells(&s, who, ELEMENT_SECURITY).unwrap(), every_row, "{who}");
        assert_eq!(put(&s, who, "}CubeSecurity", &["C", "G2"], json!("READ")), (400, "285".into()), "{who}");
        assert_eq!(put(&s, who, "}ElementSecurity_A", &["c", "G2"], json!("NONE")), (400, "285".into()), "{who}");
    }
    // SecurityAdmin writes them, every row.
    assert_eq!(cells(&s, "sa", CUBE_SECURITY).unwrap(), [pair("C", "WRITE", PLAIN)]);
    let rows = cells(&s, "sa", ELEMENT_SECURITY).unwrap();
    assert_eq!(
        rows.iter().map(|(r, _, u)| (r.as_str(), *u)).collect::<Vec<_>>(),
        [("Tot", PLAIN), ("a", PLAIN), ("b", PLAIN), ("c", PLAIN)]
    );
    assert_eq!(put(&s, "sa", "}CubeSecurity", &["C", "G2"], json!("READ")).0, 204);
    assert_eq!(put(&s, "sa", "}ElementSecurity_A", &["c", "G2"], json!("READ")).0, 204);
}

/// Without `SecurityCubesByRights` only `ADMIN` and `SecurityAdmin` see the
/// security cubes, whatever `}CubeSecurity` gives on them.
#[test]
fn security_cubes_are_the_security_administrators_without_the_setting() {
    let s = served(false);
    for who in ["u1", "d", "d2"] {
        assert_eq!(security_listed(&s, who), Vec::<String>::new(), "{who}");
        assert_eq!(cells(&s, who, CUBE_SECURITY), Err((400, "65".into())), "{who}");
    }
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "G2"], json!("G2")).0, 404);
    assert_eq!(
        security_listed(&s, "sa"),
        ["}CubeSecurity", "}ClientGroups", "}ElementSecurity_A", "}ClientProperties"]
    );
    assert_eq!(cells(&s, "sa", CUBE_SECURITY).unwrap(), [("C".to_string(), json!("WRITE"), PLAIN)]);
    assert_eq!(put(&s, "sa", "}CubeSecurity", &["C", "G2"], json!("READ")).0, 204);
}

/// `DataAdmin` reads and writes every data cube, with or without an entry
/// (one of its other groups at `READ` or `NONE` changing nothing), every
/// element and every cell, element and cell security notwithstanding, as
/// on the reference server; a right a process puts for it on an element is
/// not written. `SecurityAdmin` lists every data cube and reads it with
/// every element and no values (cells empty and read-only, a write refused
/// `67`), in a view and named inside a query of another cube too.
#[test]
fn data_admin_and_security_admin_on_data_cubes() {
    let s = served(true);
    admin(&s, "POST", "Cubes", cube("C2", &["A", "M"]));
    for (a, v) in [("a", 1), ("b", 2), ("c", 3)] {
        admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update(a, "v", v));
        admin(&s, "POST", &format!("Cubes('C2')/{SCHEMA_ALIAS}.Update"), update(a, "v", v * 10));
    }
    right(&s, "}CubeSecurity", "C", "G2", "NONE");
    right(&s, "}CubeSecurity", "C2", "G2", "READ");
    right(&s, "}ElementSecurity_A", "b", "G2", "READ");
    right(&s, "}ElementSecurity_A", "c", "G2", "NONE");
    admin(&s, "POST", "Cubes", cube("}CellSecurity_C", &["A", "M", "}Groups"]));
    right3(&s, "}CellSecurity_C", ["a", "v", "G2"], "NONE");
    let q = |c: &str| format!("SELECT {{[M].[M].[v]}} ON 0, {{[A].[A].Members}} ON 1 FROM [{c}]");
    let row = |r: &str, v: Value, u: u64| (r.to_string(), v, u);
    for who in ["d", "d2"] {
        let listed = names(&s.by(who, "GET", "Cubes?$select=Name", Value::Null).body);
        assert!(listed.iter().any(|n| n == "C") && listed.iter().any(|n| n == "C2"), "{who}: {listed:?}");
        let seen = cells(&s, who, &q("C")).unwrap();
        assert_eq!(
            seen[1..],
            [row("a", json!(1), PLAIN), row("b", json!(2), PLAIN), row("c", json!(3), PLAIN)],
            "{who}"
        );
        assert_eq!((seen[0].0.as_str(), seen[0].2), ("Tot", PLAIN), "{who}");
        assert_eq!(cells(&s, who, &q("C2")).unwrap().iter().map(|c| c.2).collect::<Vec<_>>(), [PLAIN; 4], "{who}");
    }
    for (cube, a, v) in [("C", "a", 101), ("C", "b", 102), ("C", "c", 103), ("C2", "a", 104)] {
        assert_eq!(put(&s, "d2", cube, &[a, "v"], json!(v)).0, 204, "{cube} {a}");
    }
    let admin_values: Vec<Value> = cells(&s, "Admin", &q("C")).unwrap().into_iter().map(|c| c.1).collect();
    assert_eq!(admin_values[1..], [json!(101), json!(102), json!(103)]);
    // (u2, of G2 alone: C not read; C2 read with its elements' security.)
    assert_eq!(cells(&s, "u2", &q("C")), Err((400, "65".into())));
    let u2: Vec<String> = cells(&s, "u2", &q("C2")).unwrap().into_iter().map(|c| c.0).collect();
    assert!(!u2.iter().any(|r| r == "c"), "{u2:?}");

    // SecurityAdmin: listed, every element, no value, read-only, 67.
    let listed = names(&s.by("sa", "GET", "Cubes?$select=Name", Value::Null).body);
    assert!(listed.iter().any(|n| n == "C") && listed.iter().any(|n| n == "C2"), "{listed:?}");
    for c in ["C", "C2"] {
        let seen = cells(&s, "sa", &q(c)).unwrap();
        assert_eq!(seen, ["Tot", "a", "b", "c"].map(|r| row(r, Value::Null, READ_ONLY)), "{c}");
    }
    assert_eq!(put(&s, "sa", "C", &["a", "v"], json!(5)), (400, "67".into()));
    admin(
        &s,
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": concat!("#", type_namespace!(), ".MDXView"), "Name": "V", "MDX": "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]" }),
    );
    let views = names(&s.by("sa", "GET", "Cubes('C')/Views?$select=Name", Value::Null).body);
    assert_eq!(views, ["V"]);
    let v = s.by(
        "sa",
        "POST",
        &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute?$expand=Cells($select=Value,Updateable)"),
        Value::Null,
    );
    assert_eq!(v.status, 201, "{}", v.text);
    assert_eq!(v.body["Cells"][0]["Value"], Value::Null);
    assert_eq!(v.body["Cells"][0]["Updateable"], READ_ONLY);
    let named = "WITH MEMBER [M].[M].[x] AS [C2].([M].[M].[v]) SELECT {[M].[M].[v],[M].[M].[x]} ON 0, {[A].[A].[a]} ON 1 FROM [C]";
    let seen: Vec<Value> = cells(&s, "sa", named).unwrap().into_iter().map(|c| c.1).collect();
    assert_eq!(seen, [Value::Null, Value::Null]);
    let seen: Vec<Value> = cells(&s, "d", named).unwrap().into_iter().map(|c| c.1).collect();
    assert_eq!(seen, [json!(101), json!(104)]);

    // A process putting element rights for the administrators' groups
    // writes none.
    let prolog = "ElementSecurityPut('NONE','A','a','DataAdmin');ElementSecurityPut('NONE','A','a','SecurityAdmin');";
    let r = admin(&s, "POST", "ExecuteProcessWithReturn", json!({ "Process": { "PrologProcedure": prolog } }));
    assert_eq!(r.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{}", r.text);
    let q = "SELECT {[}Groups].[}Groups].[DataAdmin],[}Groups].[}Groups].[SecurityAdmin]} ON 0, {[A].[A].[a]} ON 1 FROM [}ElementSecurity_A]";
    let stored: Vec<Value> = cells(&s, "Admin", q).unwrap().into_iter().map(|c| c.1).collect();
    assert_eq!(stored, [json!(""), json!("")]);
}

/// Gives a right in a security cube of three dimensions (as the administrator).
fn right3(s: &Server, cube: &str, tuple: [&str; 3], level: &str) {
    admin(
        s,
        "POST",
        &format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D")),
        json!({ "Cells": [{ "Tuple": tuple }], "Value": level }),
    );
}

/// The rights of the built-in groups (`ADMIN`, `DataAdmin`, `SecurityAdmin`,
/// `OperationsAdmin`) in the cubes of group rights take no value, from
/// anyone, as on the reference server: the update action and a cellset's
/// `PATCH` refuse it as a string cell (`285`, a blank too), a process's
/// `CellPutS` is a minor error ("Cell type is consolidated"), and
/// `ElementSecurityPut` for one of them writes nothing; a right of any
/// other group is written as before. So `SecurityAdmin` given `READ` on a
/// cube still reads it masked.
#[test]
fn the_built_in_groups_rights_take_no_value() {
    let s = served(true);
    admin(&s, "POST", "Processes", json!({ "Name": "P" }));
    admin(
        &s,
        "POST",
        "Cubes",
        json!({ "Name": "}ProcessSecurity", "Dimensions@odata.bind": ["Dimensions('}Processes')", "Dimensions('}Groups')"] }),
    );
    for g in ["ADMIN", "DataAdmin", "SecurityAdmin", "OperationsAdmin"] {
        for v in ["READ", ""] {
            assert_eq!(put(&s, "Admin", "}CubeSecurity", &["C", g], json!(v)), (400, "285".into()), "{g} {v:?}");
        }
        assert_eq!(put(&s, "Admin", "}ElementSecurity_A", &["a", g], json!("READ")), (400, "285".into()), "{g}");
        assert_eq!(put(&s, "Admin", "}ProcessSecurity", &["P", g], json!("READ")), (400, "285".into()), "{g}");
    }
    assert_eq!(put(&s, "sa", "}CubeSecurity", &["C", "SecurityAdmin"], json!("READ")), (400, "285".into()));
    assert_eq!(put(&s, "Admin", "}ProcessSecurity", &["P", "G1"], json!("READ")).0, 204);
    // A cellset's PATCH.
    let r = s.by(
        "Admin",
        "POST",
        "ExecuteMDX",
        json!({ "MDX": "SELECT {[}Groups].[}Groups].[SecurityAdmin]} ON 0, {[}Cubes].[}Cubes].[C]} ON 1 FROM [}CubeSecurity]" }),
    );
    let id = r.body["ID"].as_str().unwrap().to_string();
    let p = s.by("Admin", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": "READ" }]));
    assert_eq!((p.status, p.body["error"]["code"].as_str()), (400, Some("285")), "{}", p.text);
    // A process.
    let prolog = "CellPutS('READ','}CubeSecurity','C','SecurityAdmin');CellPutS('READ','}CubeSecurity','C','G2');\
                  ElementSecurityPut('READ','A','b','ADMIN');ElementSecurityPut('READ','A','b','OperationsAdmin');";
    let r = admin(&s, "POST", "ExecuteProcessWithReturn", json!({ "Process": { "PrologProcedure": prolog } }));
    assert_eq!(r.body["ProcessExecuteStatusCode"], "HasMinorErrors", "{}", r.text);
    let builtin = "{[}Groups].[}Groups].[ADMIN],[}Groups].[}Groups].[DataAdmin],[}Groups].[}Groups].[SecurityAdmin],[}Groups].[}Groups].[OperationsAdmin]}";
    let stored = |q: String| -> Vec<Value> { cells(&s, "Admin", &q).unwrap().into_iter().map(|c| c.1).collect() };
    assert_eq!(
        stored(format!("SELECT {builtin} ON 0, {{[}}Cubes].[}}Cubes].[C]}} ON 1 FROM [}}CubeSecurity]")),
        vec![json!(""); 4]
    );
    assert_eq!(
        stored(format!("SELECT {builtin} ON 0, {{[A].[A].[a],[A].[A].[b]}} ON 1 FROM [}}ElementSecurity_A]")),
        vec![json!(""); 8]
    );
    let g2 = "SELECT {[}Groups].[}Groups].[G2]} ON 0, {[}Cubes].[}Cubes].[C]} ON 1 FROM [}CubeSecurity]";
    assert_eq!(stored(g2.into()), [json!("READ")]);
    // SecurityAdmin: C still masked.
    let seen = cells(&s, "sa", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]").unwrap();
    assert_eq!(seen, [("a".to_string(), Value::Null, READ_ONLY)]);
}

/// A write by `SecurityAdmin` to a cube it reads masked is refused `67`
/// before the value is looked at (a value its picklist refuses, a string
/// to a numeric leaf), in a sandbox too, and by a cellset's `PATCH`; a
/// `PATCH` of a cell of a cube read but not written is refused `188` (the
/// update action: `144`, or `285` on a security cube), as on the
/// reference server.
#[test]
fn writes_to_a_cube_read_masked_or_read_only_are_refused_first() {
    let s = served(true);
    admin(
        &s,
        "POST",
        "Dimensions('M')/Hierarchies('M')/ElementAttributes",
        json!({ "Name": "Picklist", "Type": "String" }),
    );
    let attr = format!("Cubes('%7DElementAttributes_M')/{SCHEMA_ALIAS}.Update");
    admin(&s, "POST", &attr, json!({ "Cells": [{ "Tuple": ["v", "Picklist"] }], "Value": "static:x:y" }));
    assert_eq!(put(&s, "Admin", "C", &["a", "v"], json!(5)), (400, "243".into()));
    for v in [json!(5), json!("x")] {
        assert_eq!(put(&s, "sa", "C", &["a", "v"], v.clone()), (400, "67".into()), "{v}");
    }
    let sb = s.by("sa", "POST", "Sandboxes", json!({ "Name": "sb" }));
    assert_eq!(sb.status, 201, "{}", sb.text);
    let r = s.by(
        "sa",
        "POST",
        &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=sb"),
        json!({ "Cells": [{ "Tuple": ["a", "v"] }], "Value": 5 }),
    );
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (400, Some("67")), "{}", r.text);
    let patch = |who: &str, q: &str, v: Value| {
        let r = s.by(who, "POST", "ExecuteMDX", json!({ "MDX": q }));
        assert_eq!(r.status, 201, "{}", r.text);
        let id = r.body["ID"].as_str().unwrap().to_string();
        let p = s.by(who, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": v }]));
        (p.status, p.body["error"]["code"].as_str().unwrap_or("").to_string())
    };
    let c = "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]";
    assert_eq!(patch("sa", c, json!(5)), (400, "67".into()));
    // READ: 188 by a PATCH, on a data cube and a security cube alike.
    right(&s, "}CubeSecurity", "C", "G2", "READ");
    right(&s, "}ElementSecurity_A", "a", "G2", "WRITE");
    admin(&s, "POST", &attr, json!({ "Cells": [{ "Tuple": ["v", "Picklist"] }], "Value": "" }));
    assert_eq!(patch("u2", c, json!(5)), (400, "188".into()));
    assert_eq!(put(&s, "u2", "C", &["a", "v"], json!(5)), (400, "144".into()));
    let groups = "SELECT {[}Groups].[}Groups].[G2]} ON 0, {[}Clients].[}Clients].[u1]} ON 1 FROM [}ClientGroups]";
    right(&s, "}CubeSecurity", "}ClientGroups", "G1", "READ");
    assert_eq!(patch("u1", groups, json!("G2")), (400, "188".into()));
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "G2"], json!("G2")), (400, "285".into()));
    // WRITE: written.
    right(&s, "}CubeSecurity", "}ClientGroups", "G1", "WRITE");
    assert_eq!(patch("u1", groups, json!("G2")), (204, String::new()));
}

/// `SecurityAdmin` reads every cube but the security cubes masked and
/// writes none of them (`67`), whatever its other groups have on them
/// (`READ`, `WRITE`), a data cube and an attribute cube alike, as on the
/// reference server (where such a user is made by writing the membership
/// as a cell).
#[test]
fn security_admin_is_masked_whatever_its_other_groups_have() {
    let s = served(true);
    admin(&s, "POST", "Dimensions('M')/Hierarchies('M')/ElementAttributes", json!({ "Name": "Cap", "Type": "String" }));
    let attr = format!("Cubes('%7DElementAttributes_M')/{SCHEMA_ALIAS}.Update");
    admin(&s, "POST", &attr, json!({ "Cells": [{ "Tuple": ["v", "Cap"] }], "Value": "capv" }));
    right(&s, "}CubeSecurity", "}ElementAttributes_M", "G1", "WRITE");
    admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update("a", "v", 7));
    right(&s, "}ClientGroups", "u1", "SecurityAdmin", "SecurityAdmin");
    let groups = names(&s.by("Admin", "GET", "Users('u1')/Groups?$select=Name", Value::Null).body);
    assert_eq!(groups, ["SecurityAdmin", "G1"]);
    // (G1: WRITE on C and on the attribute cube.)
    let c = cells(&s, "u1", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]").unwrap();
    assert_eq!(c, [("a".to_string(), Value::Null, READ_ONLY)]);
    assert_eq!(put(&s, "u1", "C", &["a", "v"], json!(9)), (400, "67".into()));
    let q = "SELECT {[}ElementAttributes_M].[}ElementAttributes_M].[Cap]} ON 0, {[M].[M].[v]} ON 1 FROM [}ElementAttributes_M]";
    assert_eq!(cells(&s, "u1", q).unwrap(), [("v".to_string(), Value::Null, READ_ONLY)]);
    assert_eq!(put(&s, "u1", "}ElementAttributes_M", &["v", "Cap"], json!("capw")), (400, "67".into()));
    // Out of SecurityAdmin: G1's rights again.
    right(&s, "}ClientGroups", "u1", "SecurityAdmin", "");
    assert_eq!(put(&s, "u1", "C", &["a", "v"], json!(9)).0, 204);
    assert_eq!(put(&s, "u1", "}ElementAttributes_M", &["v", "Cap"], json!("capw")).0, 204);
}

/// A cellset of one cell queried as `who`, its cell written by a `PATCH`:
/// the status and the error code if any.
fn patch_one(s: &Server, who: &str, q: &str, v: Value) -> (u16, String) {
    let r = s.by(who, "POST", "ExecuteMDX", json!({ "MDX": q }));
    assert_eq!(r.status, 201, "{}", r.text);
    let id = r.body["ID"].as_str().unwrap().to_string();
    let p = s.by(who, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": v }]));
    (p.status, p.body["error"]["code"].as_str().unwrap_or("").to_string())
}

/// A user in both `DataAdmin` and `SecurityAdmin` is a security
/// administrator first, as on the reference server (where such a user is
/// made by a process's `AssignClientToGroup`): data cubes and attribute
/// cubes read masked (cells empty and read-only, writes refused `67`),
/// every element shown, the security cubes written.
#[test]
fn a_data_administrator_also_in_security_admin_reads_data_masked() {
    let s = served(true);
    admin(&s, "POST", "Dimensions('M')/Hierarchies('M')/ElementAttributes", json!({ "Name": "Cap", "Type": "String" }));
    let attr = format!("Cubes('%7DElementAttributes_M')/{SCHEMA_ALIAS}.Update");
    admin(&s, "POST", &attr, json!({ "Cells": [{ "Tuple": ["v", "Cap"] }], "Value": "capv" }));
    admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update("a", "v", 7));
    right(&s, "}ClientGroups", "d", "SecurityAdmin", "SecurityAdmin");
    let groups = names(&s.by("Admin", "GET", "Users('d')/Groups?$select=Name", Value::Null).body);
    assert_eq!(groups, ["DataAdmin", "SecurityAdmin"]);
    let c = cells(&s, "d", "SELECT {[M].[M].[v]} ON 0, {[A].[A].Members} ON 1 FROM [C]").unwrap();
    assert_eq!(c, ["Tot", "a", "b", "c"].map(|r| (r.to_string(), Value::Null, READ_ONLY)));
    assert_eq!(put(&s, "d", "C", &["a", "v"], json!(9)), (400, "67".into()));
    assert_eq!(
        patch_one(&s, "d", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]", json!(9)),
        (400, "67".into())
    );
    let q = "SELECT {[}ElementAttributes_M].[}ElementAttributes_M].[Cap]} ON 0, {[M].[M].[v]} ON 1 FROM [}ElementAttributes_M]";
    assert_eq!(cells(&s, "d", q).unwrap(), [("v".to_string(), Value::Null, READ_ONLY)]);
    assert_eq!(put(&s, "d", "}ElementAttributes_M", &["v", "Cap"], json!("capw")), (400, "67".into()));
    assert_eq!(cells(&s, "d", CLIENT_GROUPS).unwrap(), [("u1".to_string(), json!("G1"), PLAIN)]);
    let c = cells(&s, "Admin", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]").unwrap();
    assert_eq!(c[0].1, json!(7));
    // Out of SecurityAdmin: DataAdmin's again.
    right(&s, "}ClientGroups", "d", "SecurityAdmin", "");
    assert_eq!(put(&s, "d", "C", &["a", "v"], json!(9)).0, 204);
}

/// What refuses a write to a cell of a control cube a user reads but may
/// not write, as on the reference server: the update action, a number of
/// a cube read but not written (`}ClientProperties`) `144`, but a number of
/// an attribute cube and any string `285`, and an element read but not
/// written `285`; a cellset's `PATCH` of a cell with an element read but
/// not written `149` (an attribute cube's numbers and strings, a security
/// cube's rows alike).
#[test]
fn writes_to_control_cube_cells_read_only_are_refused_as_on_the_reference_server() {
    let s = served(true);
    for (name, kind) in [("Num", "Numeric"), ("Txt", "String")] {
        admin(&s, "POST", "Dimensions('A')/Hierarchies('A')/ElementAttributes", json!({ "Name": name, "Type": kind }));
    }
    // (G1: WRITE on the attribute cube, written when it was made; elements
    // a WRITE, b READ.)
    assert_eq!(put(&s, "u1", "}ElementAttributes_A", &["a", "Num"], json!(1)).0, 204);
    assert_eq!(put(&s, "u1", "}ElementAttributes_A", &["b", "Num"], json!(1)), (400, "285".into()));
    assert_eq!(put(&s, "u1", "}ElementAttributes_A", &["b", "Txt"], json!("x")), (400, "285".into()));
    let attr = |e: &str, a: &str| {
        format!("SELECT {{[}}ElementAttributes_A].[}}ElementAttributes_A].[{a}]}} ON 0, {{[A].[A].[{e}]}} ON 1 FROM [}}ElementAttributes_A]")
    };
    assert_eq!(patch_one(&s, "u1", &attr("b", "Num"), json!(2)), (400, "149".into()));
    assert_eq!(patch_one(&s, "u1", &attr("b", "Txt"), json!("x")), (400, "149".into()));
    assert_eq!(patch_one(&s, "u1", &attr("a", "Txt"), json!("x")), (204, String::new()));
    right(&s, "}CubeSecurity", "}ElementSecurity_A", "G1", "WRITE");
    let row_b = "SELECT {[}Groups].[}Groups].[G2]} ON 0, {[A].[A].[b]} ON 1 FROM [}ElementSecurity_A]";
    assert_eq!(patch_one(&s, "u1", row_b, json!("READ")), (400, "149".into()));
    assert_eq!(put(&s, "u1", "}ElementSecurity_A", &["b", "G2"], json!("READ")), (400, "285".into()));
    // The attribute cube read but not written: numbers and strings 285.
    right(&s, "}CubeSecurity", "}ElementAttributes_A", "G1", "READ");
    assert_eq!(put(&s, "u1", "}ElementAttributes_A", &["a", "Num"], json!(3)), (400, "285".into()));
    assert_eq!(put(&s, "u1", "}ElementAttributes_A", &["a", "Txt"], json!("y")), (400, "285".into()));
    assert_eq!(patch_one(&s, "u1", &attr("a", "Num"), json!(3)), (400, "188".into()));
    // }ClientProperties read but not written: a number 144, a string 285
    // (DataAdmin, reading every security cube, alike).
    right(&s, "}CubeSecurity", "}ClientProperties", "G1", "READ");
    for who in ["u1", "d"] {
        assert_eq!(put(&s, who, "}ClientProperties", &["u1", "MaximumPorts"], json!(3)), (400, "144".into()), "{who}");
        assert_eq!(put(&s, who, "}ClientProperties", &["u1", "UniqueID"], json!("x")), (400, "285".into()), "{who}");
    }
    right(&s, "}CubeSecurity", "}ClientProperties", "G1", "WRITE");
    assert_eq!(put(&s, "u1", "}ClientProperties", &["u1", "MaximumPorts"], json!(3)).0, 204);
}

/// The groups of a user, as the administrator sees them.
fn groups_of(s: &Server, user: &str) -> Vec<String> {
    names(&s.by("Admin", "GET", &format!("Users('{user}')/Groups?$select=Name"), Value::Null).body)
}

/// Shows `G1` and `G2` every user, to write at each: by itself a right on
/// `}ClientGroups` is for one's own row.
fn users_open(s: &Server) {
    admin(s, "POST", "Cubes", cube("}ElementSecurity_}Clients", &["}Clients", "}Groups"]));
    admin(
        s,
        "PATCH",
        "Cubes('%7DElementSecurity_%7DClients')",
        json!({ "Rules": "['G1'] = S: 'WRITE'; ['G2'] = S: 'WRITE';" }),
    );
}

/// A writer of `}ClientGroups` writes memberships of `ADMIN` as any other,
/// as on the reference server: a user makes itself or another an
/// administrator (the rights counting at once, in the same session too),
/// takes another administrator, the configured one among them, out of
/// `ADMIN` (the last too: nothing stops it), and writes itself into
/// `SecurityAdmin`, `DataAdmin` and `OperationsAdmin` (out of
/// `DataAdmin` it cannot write itself: `DataAdmin` reads security cubes
/// read-only). By the cube's update action and a cellset's `PATCH` alike.
/// To a security administrator the `ADMIN` column is read-only (whatever
/// its other groups may write): `Updateable` read-only, `PATCH` `149`,
/// the update action `285`. With `READ` alone a write is refused (`285`,
/// `PATCH` `188`).
#[test]
fn writers_of_client_groups_give_and_take_admin_memberships() {
    let s = served(true);
    let made = |who: &str, cookie: Option<&str>, name: &str| {
        let body = dimension(name, "x", "");
        match cookie {
            Some(c) => s.send("POST", "Dimensions", &[("Cookie", c)], &body).status,
            None => s.by(who, "POST", "Dimensions", body).status,
        }
    };
    users_open(&s);
    // In one session: before, an administrator at once, and not after.
    let first = s.by("u1", "GET", "ActiveUser?$select=Name", Value::Null);
    let session = first.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
    assert_eq!(made("u1", Some(&session), "D1"), 400);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "ADMIN"], json!("ADMIN")).0, 204);
    assert_eq!(groups_of(&s, "u1"), ["ADMIN", "G1"]);
    assert_eq!(made("u1", Some(&session), "D1"), 201);
    let out = json!({ "Cells": [{ "Tuple": ["u1", "ADMIN"] }], "Value": "" });
    let path = format!("Cubes('%7DClientGroups')/{SCHEMA_ALIAS}.Update");
    assert_eq!(s.send("POST", &path, &[("Cookie", &session)], &out).status, 204);
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
    assert_eq!(made("u1", Some(&session), "D2"), 400);

    // Another user, by a cellset's PATCH, and out again.
    let q = |user: &str, group: &str| {
        format!("SELECT {{[}}Groups].[}}Groups].[{group}]}} ON 0, {{[}}Clients].[}}Clients].[{user}]}} ON 1 FROM [}}ClientGroups]")
    };
    assert_eq!(patch_one(&s, "u1", &q("u2", "ADMIN"), json!("ADMIN")).0, 204);
    assert_eq!(groups_of(&s, "u2"), ["ADMIN", "G2"]);
    assert_eq!(made("u2", None, "D3"), 201);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u2", "ADMIN"], json!("")).0, 204);
    assert_eq!(groups_of(&s, "u2"), ["G2"]);

    // The configured administrator out of ADMIN, the last member: written,
    // and back.
    assert_eq!(put(&s, "u1", "}ClientGroups", &["Admin", "ADMIN"], json!("")).0, 204);
    let column = "SELECT {[}Groups].[}Groups].[ADMIN]} ON 0, {[}Clients].[}Clients].Members} ON 1 FROM [}ClientGroups]";
    assert!(cells(&s, "u1", column).unwrap().iter().all(|(_, v, _)| v == &json!("")));
    assert_eq!(put(&s, "u1", "}ClientGroups", &["Admin", "ADMIN"], json!("ADMIN")).0, 204);
    assert_eq!(groups_of(&s, "Admin"), ["ADMIN"]);

    // The other administrators' groups.
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "OperationsAdmin"], json!("OperationsAdmin")).0, 204);
    assert_eq!(groups_of(&s, "u1"), ["OperationsAdmin", "G1"]);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "OperationsAdmin"], json!("")).0, 204);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "DataAdmin"], json!("DataAdmin")).0, 204);
    assert_eq!(made("u1", None, "D4"), 201);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["u1", "DataAdmin"], json!("")), (400, "285".into()));
    assert_eq!(put(&s, "Admin", "}ClientGroups", &["u1", "DataAdmin"], json!("")).0, 204);
    assert_eq!(patch_one(&s, "u1", &q("u1", "SecurityAdmin"), json!("SecurityAdmin")).0, 204);
    assert_eq!(groups_of(&s, "u1"), ["SecurityAdmin", "G1"]);
    // Now a security administrator (and still a writer through G1): ADMIN
    // read-only, the other columns written.
    let row = |who: &str| {
        let q = "SELECT {[}Groups].[}Groups].[ADMIN],[}Groups].[}Groups].[G2]} ON 0, {[}Clients].[}Clients].[u2]} ON 1 FROM [}ClientGroups]";
        cells(&s, who, q).unwrap().into_iter().map(|(_, _, u)| u).collect::<Vec<_>>()
    };
    for who in ["u1", "sa"] {
        assert_eq!(row(who), [READ_ONLY, PLAIN], "{who}");
        assert_eq!(patch_one(&s, who, &q("u2", "ADMIN"), json!("ADMIN")), (400, "149".into()), "{who}");
        assert_eq!(put(&s, who, "}ClientGroups", &["u2", "ADMIN"], json!("ADMIN")), (400, "285".into()), "{who}");
        assert_eq!(put(&s, who, "}ClientGroups", &["Admin", "ADMIN"], json!("")), (400, "285".into()), "{who}");
    }
    assert_eq!(groups_of(&s, "u2"), ["G2"]);
    assert_eq!(groups_of(&s, "Admin"), ["ADMIN"]);
    assert_eq!(patch_one(&s, "u1", &q("u1", "SecurityAdmin"), json!("")).0, 204);
    assert_eq!(groups_of(&s, "u1"), ["G1"]);

    // READ alone.
    right(&s, "}CubeSecurity", "}ClientGroups", "G2", "READ");
    assert_eq!(put(&s, "u2", "}ClientGroups", &["u2", "ADMIN"], json!("ADMIN")), (400, "285".into()));
    assert_eq!(patch_one(&s, "u2", &q("u2", "ADMIN"), json!("ADMIN")), (400, "188".into()));
    assert_eq!(groups_of(&s, "u2"), ["G2"]);
}

/// A process run by a user outside `ADMIN` writes a security cube only
/// with security access (`HasSecurityAccess`), as the security functions
/// need it, as on the reference server: without it the run is aborted,
/// whatever the user may write in the cube (`WRITE`, or no entry); with
/// it whoever may run the process writes them. The administrator's run
/// writes them either way.
#[test]
fn processes_write_security_cubes_only_with_security_access() {
    let s = served(true);
    admin(&s, "POST", "Cubes", cube("}ProcessSecurity", &["}Processes", "}Groups"]));
    for (name, code, access) in [
        ("P1", "CellPutS('ADMIN','}ClientGroups','u1','ADMIN');", false),
        ("P2", "CellPutS('ADMIN','}ClientGroups','u1','ADMIN');", true),
        ("P3", "CellPutS('READ','}CubeSecurity','C','G2');", false),
        ("P4", "x = CellGetS('}ClientGroups','u1','G1');", false),
    ] {
        admin(&s, "POST", "Processes", json!({ "Name": name, "PrologProcedure": code, "HasSecurityAccess": access }));
        for g in ["G1", "G2"] {
            right(&s, "}ProcessSecurity", name, g, "READ");
        }
    }
    let run = |who: &str, p: &str| {
        let r = s.by(who, "POST", &format!("Processes('{p}')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}));
        assert_eq!(r.status, 201, "{}", r.text);
        r.body["ProcessExecuteStatusCode"].as_str().unwrap().to_string()
    };
    let take_back = || assert_eq!(put(&s, "Admin", "}ClientGroups", &["u1", "ADMIN"], json!("")).0, 204);
    for who in ["u1", "u2"] {
        assert_eq!(run(who, "P1"), "Aborted", "{who}");
        assert_eq!(groups_of(&s, "u1"), ["G1"], "{who}");
        assert_eq!(run(who, "P3"), "Aborted", "{who}");
        assert_eq!(run(who, "P4"), "CompletedSuccessfully", "{who}");
        assert_eq!(run(who, "P2"), "CompletedSuccessfully", "{who}");
        assert_eq!(groups_of(&s, "u1"), ["ADMIN", "G1"], "{who}");
        take_back();
    }
    let rights = "SELECT {[}Groups].[}Groups].[G2]} ON 0, {[}Cubes].[}Cubes].[C]} ON 1 FROM [}CubeSecurity]";
    assert_eq!(cells(&s, "Admin", rights).unwrap()[0].1, json!(""));
    assert_eq!(run("Admin", "P1"), "CompletedSuccessfully");
    assert_eq!(groups_of(&s, "u1"), ["ADMIN", "G1"]);
    assert_eq!(run("Admin", "P3"), "CompletedSuccessfully");
    assert_eq!(cells(&s, "Admin", rights).unwrap()[0].1, json!("READ"));
}

/// A process called by another (`ExecuteProcess`) changes security by its
/// own `HasSecurityAccess`, not its caller's, as on the reference server
/// (probed): called from a process with it, one without is aborted (its
/// caller ends with minor errors); called from a process without it, one
/// with it writes the security cubes and runs the security functions.
/// The administrator's run changes security in every process it calls.
#[test]
fn called_processes_change_security_by_their_own_access() {
    let s = served(true);
    admin(&s, "POST", "Cubes", cube("}ProcessSecurity", &["}Processes", "}Groups"]));
    for (name, code, access) in [
        ("Q1", "ExecuteProcess('Q2');", true),
        ("Q2", "CellPutS('G2','}ClientGroups','u1','G2');", false),
        ("Q3", "ExecuteProcess('Q4');", false),
        ("Q4", "CellPutS('G2','}ClientGroups','u1','G2');", true),
        ("Q5", "ExecuteProcess('Q6');", true),
        ("Q6", "RemoveClientFromGroup('u1','G2');", false),
    ] {
        admin(&s, "POST", "Processes", json!({ "Name": name, "PrologProcedure": code, "HasSecurityAccess": access }));
        right(&s, "}ProcessSecurity", name, "G1", "READ");
    }
    let run = |who: &str, p: &str| {
        let r = s.by(who, "POST", &format!("Processes('{p}')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}));
        assert_eq!(r.status, 201, "{}", r.text);
        r.body["ProcessExecuteStatusCode"].as_str().unwrap().to_string()
    };
    assert_eq!(run("u1", "Q1"), "HasMinorErrors");
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
    assert_eq!(run("u1", "Q3"), "CompletedSuccessfully");
    assert_eq!(groups_of(&s, "u1"), ["G1", "G2"]);
    assert_eq!(run("u1", "Q5"), "HasMinorErrors");
    assert_eq!(groups_of(&s, "u1"), ["G1", "G2"]);
    assert_eq!(run("Admin", "Q5"), "CompletedSuccessfully");
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
}

/// The configured administrator (`Security.AdminUser`) is an administrator
/// whatever its groups, as the reference server's built-in `Admin` is
/// (probed): taken out of `ADMIN` by a writer of `}ClientGroups`, the
/// last member, and put in a group with no right on a cube, no right on
/// an element and only `READ` on a cell, it is still `Type` `Admin`,
/// lists every user, finds that cube, reads and writes those cells
/// (`Updateable` plain), makes a dimension and runs a process. It may not
/// be deleted, by another administrator or a security administrator
/// (`20`) or by a process (`DeleteClient`: a minor error), nor disabled
/// (`67`), nor taken out of `ADMIN` by a user's `PATCH` (`19`) while it is
/// in it; out of it, its groups are set as anyone's.
#[test]
fn the_configured_administrator_is_one_whatever_its_groups() {
    let s = served(true);
    admin(&s, "POST", "Cubes", cube("K", &["A", "M"]));
    right(&s, "}CubeSecurity", "K", "G1", "NONE");
    admin(&s, "POST", "Cubes", cube("}CellSecurity_C", &["A", "M", "}Groups"]));
    right3(&s, "}CellSecurity_C", ["a", "v", "G1"], "READ");
    // By a writer of }ClientGroups (u1, through G1): into G1, out of ADMIN.
    assert_eq!(put(&s, "u1", "}ClientGroups", &["Admin", "G1"], json!("G1")).0, 404);
    users_open(&s);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["Admin", "G1"], json!("G1")).0, 204);
    assert_eq!(put(&s, "u1", "}ClientGroups", &["Admin", "ADMIN"], json!("")).0, 204);
    let column = "SELECT {[}Groups].[}Groups].[ADMIN]} ON 0, {[}Clients].[}Clients].Members} ON 1 FROM [}ClientGroups]";
    assert!(cells(&s, "u1", column).unwrap().iter().all(|(_, v, _)| v == &json!("")));

    let me = s.by("Admin", "GET", "ActiveUser?$select=Name,Type&$expand=Groups($select=Name)", Value::Null).body;
    assert_eq!((&me["Type"], names(&json!({ "value": me["Groups"] }))), (&json!("Admin"), vec!["G1".to_string()]));
    let users = s.by("Admin", "GET", "Users?$select=Name,Type", Value::Null).body;
    assert_eq!(names(&users), ["Admin", "u1", "u2", "d", "d2", "sa"]);
    assert_eq!(users["value"][0]["Type"], json!("Admin"));
    let review = s.by("Admin", "POST", "saltydb.AccessReview", json!({})).body;
    let me = review["Users"].as_array().unwrap().iter().find(|u| u["Name"] == json!("Admin")).unwrap().clone();
    assert_eq!((&me["Groups"], &me["Roles"]), (&json!(["G1"]), &json!(["ADMIN"])), "{review}");
    assert_eq!(s.by("Admin", "GET", "Cubes('K')?$select=Name", Value::Null).status, 200);
    let q = "SELECT {[A].[A].[a],[A].[A].[c]} ON 0, {[M].[M].[v]} ON 1 FROM [C]";
    let updateable: Vec<u64> = cells(&s, "Admin", q).unwrap().into_iter().map(|c| c.2).collect();
    assert_eq!(updateable, [PLAIN, PLAIN]);
    assert_eq!(put(&s, "Admin", "C", &["a", "v"], json!(6)).0, 204);
    assert_eq!(put(&s, "Admin", "C", &["c", "v"], json!(5)).0, 204);
    assert_eq!(cells(&s, "Admin", q).unwrap().into_iter().map(|c| c.1).collect::<Vec<_>>(), [json!(6), json!(5)]);
    // (u1, in G1 too, for contrast.)
    assert_eq!(s.by("u1", "GET", "Cubes('K')?$select=Name", Value::Null).status, 404);
    assert_eq!(put(&s, "u1", "C", &["a", "v"], json!(7)).0, 400);
    assert_eq!(s.by("Admin", "POST", "Dimensions", dimension("D1", "x", "")).status, 201);
    let run = s.by(
        "Admin",
        "POST",
        "ExecuteProcessWithReturn",
        json!({ "Process": { "PrologProcedure": "CellPutN(CellGetN('C','c','v'),'K','a','v');" } }),
    );
    assert_eq!(run.body["ProcessExecuteStatusCode"], json!("CompletedSuccessfully"), "{}", run.text);
    let k = "SELECT {[A].[A].[a]} ON 0, {[M].[M].[v]} ON 1 FROM [K]";
    assert_eq!(cells(&s, "Admin", k).unwrap()[0].1, json!(5));

    // Not deleted, nor disabled.
    add_user(&s, "x", &["ADMIN"]);
    for who in ["x", "sa", "Admin"] {
        let r = s.by(who, "DELETE", "Users('Admin')", Value::Null);
        assert_eq!((r.status, &r.body["error"]["code"]), (400, &json!("20")), "{who}: {}", r.text);
    }
    let run = s.by(
        "x",
        "POST",
        "ExecuteProcessWithReturn",
        json!({ "Process": { "PrologProcedure": "DeleteClient('Admin');" } }),
    );
    assert_eq!(run.body["ProcessExecuteStatusCode"], json!("HasMinorErrors"), "{}", run.text);
    let r = s.by("x", "PATCH", "Users('Admin')", json!({ "Enabled": false }));
    assert_eq!((r.status, &r.body["error"]["code"]), (400, &json!("67")), "{}", r.text);
    let user = s.by("x", "GET", "Users('Admin')?$select=Name,Enabled", Value::Null);
    assert_eq!((user.status, &user.body["Enabled"]), (200, &json!(true)), "{}", user.text);

    // Its groups: set as anyone's while it is out of ADMIN; not without
    // ADMIN while it is in it.
    let groups =
        |gs: &[&str]| json!({ "Groups@odata.bind": gs.iter().map(|g| format!("Groups('{g}')")).collect::<Vec<_>>() });
    assert_eq!(s.by("x", "PATCH", "Users('Admin')", groups(&["G2"])).status, 200);
    assert_eq!(groups_of(&s, "Admin"), ["G2"]);
    assert_eq!(s.by("x", "PATCH", "Users('Admin')", groups(&["ADMIN", "G2"])).status, 200);
    for who in ["x", "Admin"] {
        let r = s.by(who, "PATCH", "Users('Admin')", groups(&["G1"]));
        assert_eq!((r.status, &r.body["error"]["code"]), (400, &json!("19")), "{who}: {}", r.text);
    }
    assert_eq!(groups_of(&s, "Admin"), ["ADMIN", "G2"]);
}

/// The configured administrator outside `ADMIN`, more of what the
/// reference server answered for its built-in `Admin` (probed): in
/// `SecurityAdmin` and `DataAdmin` only it is `Type` `Admin`; in a group
/// with `NONE` on a cell it reads and writes that cell (`Updateable`
/// plain), writes `}CubeSecurity` and makes an administrator; a security
/// administrator setting its password is refused (`67`, as for any
/// administrator); it puts itself back in `ADMIN`. It is known by any
/// spelling of its name: a process's `DeleteClient` of it in other case
/// and spacing is a minor error, it stays.
#[test]
fn the_configured_administrator_outside_admin_by_any_spelling() {
    let s = served(true);
    admin(&s, "POST", "Cubes", cube("}CellSecurity_C", &["A", "M", "}Groups"]));
    right3(&s, "}CellSecurity_C", ["a", "v", "G1"], "NONE");
    let me =
        |s: &Server| s.by("sa", "GET", "Users('Admin')?$select=Type&$expand=Groups($select=Name)", Value::Null).body;
    // (u1 writes }ClientGroups, through G1.)
    users_open(&s);
    for (g, v) in [("SecurityAdmin", "SecurityAdmin"), ("DataAdmin", "DataAdmin"), ("ADMIN", "")] {
        assert_eq!(put(&s, "u1", "}ClientGroups", &["Admin", g], json!(v)).0, 204);
    }
    // (In the order of `}Groups`; the reference server listed them as given.)
    let m = me(&s);
    assert_eq!(
        (&m["Type"], names(&json!({ "value": m["Groups"] }))),
        (&json!("Admin"), vec!["DataAdmin".into(), "SecurityAdmin".into()])
    );
    for (g, v) in [("G1", "G1"), ("SecurityAdmin", ""), ("DataAdmin", "")] {
        assert_eq!(put(&s, "u1", "}ClientGroups", &["Admin", g], json!(v)).0, 204);
    }
    assert_eq!(groups_of(&s, "Admin"), ["G1"]);
    let q = "SELECT {[A].[A].[a]} ON 0, {[M].[M].[v]} ON 1 FROM [C]";
    assert_eq!(cells(&s, "Admin", q).unwrap()[0].2, PLAIN);
    assert_ne!(cells(&s, "u1", q).unwrap()[0].2, PLAIN);
    assert_eq!(put(&s, "Admin", "C", &["a", "v"], json!(11)).0, 204);
    assert_eq!(put(&s, "Admin", "}CubeSecurity", &["C", "G2"], json!("READ")).0, 204);
    let made = s.by(
        "Admin",
        "POST",
        "Users",
        json!({ "Name": "n", "Password": "pw", "Groups@odata.bind": ["Groups('ADMIN')"] }),
    );
    assert_eq!((made.status, &made.body["Type"]), (201, &json!("Admin")), "{}", made.text);
    let r = s.by("sa", "PATCH", "Users('Admin')", json!({ "Password": "Tide-Rope-90311" }));
    assert_eq!((r.status, &r.body["error"]["code"]), (400, &json!("67")), "{}", r.text);
    let r = s.by("sa", "PATCH", "Users('n')", json!({ "Password": "Tide-Rope-90311" }));
    assert_eq!((r.status, &r.body["error"]["code"]), (400, &json!("67")), "{}", r.text);
    let run = s.by(
        "n",
        "POST",
        "ExecuteProcessWithReturn",
        json!({ "Process": { "PrologProcedure": "DeleteClient('ad MIN');" } }),
    );
    assert_eq!(run.body["ProcessExecuteStatusCode"], json!("HasMinorErrors"), "{}", run.text);
    assert_eq!(s.by("n", "GET", "Users('Admin')?$select=Name", Value::Null).status, 200);
    let back = json!({ "Groups@odata.bind": ["Groups('ADMIN')"] });
    assert_eq!(s.by("Admin", "PATCH", "Users('Admin')", back).status, 200);
    assert_eq!(groups_of(&s, "Admin"), ["ADMIN"]);
}

/// An element at `NONE` for a user's only group (`c`, holding 4, text and
/// an attribute) is read and written by no route. The reference server
/// answered the same requests alike but where noted:
/// - A query that names it alone on an axis (by its name, `StrToMember`,
///   a view's query) gives one tuple of no members and one cell, the
///   user's own cell at the first member of the dimension it reads (here
///   the total, which it may write: 258), as for a member that is not
///   there (`{Tot.Parent}`). The reference server gives the user an axis
///   of no tuples and no cell there (one tuple of no members only for a
///   member that is not there, as here).
/// - In a set beside others, from a set function, a subset or a view's
///   subset it is left out; as a slicer it is an error.
/// - A calculated member reading it (by the cube's name, in a sum, by a
///   property) reads nothing. (The reference server gave the user its
///   attribute and `Aggregate({a, c})` with its value in.)
/// - The total over it shows its value in (both servers).
/// - A cellset read first for its values and then for `Updateable` (the
///   write checks left to that first reader), or the other way round, has
///   the same cells: the element in neither.
/// - The element is not found (`404`, `278`) as an element, in a write by
///   the cube's update action and in a private subset's elements; lists of
///   elements, components and subsets are without it; a cellset has no
///   cell of it to write (`400`, `90`).
/// - A cellset made while the user read the element keeps, once the
///   element is hidden, what it showed then (never a value written
///   since), its cell read-only, and a write to that cell is not found
///   (`404`, `278`). (The reference server reads such a cellset's cells
///   again: no value at the element, read-only, the write refused `149`.)
#[test]
fn an_element_at_none_is_read_and_written_by_no_route() {
    let s = served(true);
    for (a, m, v) in [("a", "v", json!(1)), ("b", "v", json!(2)), ("c", "v", json!(4)), ("c", "s", json!("secret"))] {
        assert_eq!(put(&s, "Admin", "C", &[a, m], v).0, 204);
    }
    let h = "Dimensions('A')/Hierarchies('A')";
    let element = |e: &str| format!("{h}/Elements('{e}')");
    admin(&s, "POST", &format!("{h}/ElementAttributes"), json!({ "Name": "Note", "Type": "String" }));
    assert_eq!(put(&s, "Admin", "}ElementAttributes_A", &["c", "Note"], json!("hid")).0, 204);
    admin(
        &s,
        "POST",
        &format!("{h}/Subsets"),
        json!({ "Name": "ac", "Elements@odata.bind": [element("a"), element("c")] }),
    );
    let view = json!({
        "@odata.type": concat!("#", type_namespace!(), ".NativeView"),
        "Name": "N",
        "Columns": [{ "Subset@odata.bind": format!("{h}/Subsets('ac')") }],
        "Rows": [{ "Subset": { "Hierarchy@odata.bind": "Dimensions('M')/Hierarchies('M')", "Expression": "{[M].[M].[v]}" } }],
        "Titles": []
    });
    admin(&s, "POST", "Cubes('C')/Views", view);
    let mdx_view = json!({ "@odata.type": concat!("#", type_namespace!(), ".MDXView"), "Name": "X", "MDX": "SELECT {[A].[A].[c]} ON 0, {[M].[M].[v]} ON 1 FROM [C]" });
    admin(&s, "POST", "Cubes('C')/Views", mdx_view);

    const SHOWN: &str = "$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value,Updateable,RuleDerived,HasPicklist)";
    // The first axis's members and each cell's (value, Updateable); no
    // answer of u1's names the element or holds what is stored at it.
    let seen = |r: Answer| -> (Vec<String>, Vec<(Value, u64)>) {
        assert_eq!(r.status, 201, "{}", r.text);
        for kept in ["\"c\"", "secret", "hid", ":4,", ":4}"] {
            assert!(!r.text.contains(kept), "{kept} in {}", r.text);
        }
        let members = r.body["Axes"][0]["Tuples"].as_array().unwrap().iter();
        let members = members
            .flat_map(|t| t["Members"].as_array().unwrap().iter().map(|m| m["Name"].as_str().unwrap().to_string()));
        let cells = r.body["Cells"].as_array().unwrap().iter();
        (members.collect(), cells.map(|c| (c["Value"].clone(), c["Updateable"].as_u64().unwrap())).collect())
    };
    let ask = |q: &str| seen(s.by("u1", "POST", &format!("ExecuteMDX?{SHOWN}"), json!({ "MDX": q })));
    let over = |set: &str| ask(&format!("SELECT {set} ON 0, {{[M].[M].[v]}} ON 1 FROM [C]"));
    let none: Vec<String> = Vec::new();
    let total = (json!(-1), PLAIN);
    let (a, b) = ((json!(1), PLAIN), (json!(2), READ_ONLY));

    // Named alone: no member, and the user's own cell at the total.
    assert_eq!(over("{[A].[A].[Tot]}"), (vec!["Tot".to_string()], vec![total.clone()]));
    for set in ["{[A].[A].[c]}", "{[A].[A].[C]}", "{StrToMember(\"[A].[A].[c]\")}", "{[A].[A].[Tot].LastChild}"] {
        assert_eq!(over(set), (none.clone(), vec![total.clone()]), "{set}");
    }
    assert_eq!(over("{[A].[A].[Tot].Parent}"), (none.clone(), vec![total.clone()]));
    let run = |v: &str| {
        seen(s.by("u1", "POST", &format!("Cubes('C')/Views('{v}')/{SCHEMA_ALIAS}.Execute?{SHOWN}"), Value::Null))
    };
    assert_eq!(run("X"), (none.clone(), vec![total.clone()]));
    assert_eq!(
        over("{[A].[A].[c]}").0.len() + ask("SELECT {[A].[A].[c]} ON 0, {[M].[M].[s]} ON 1 FROM [C]").0.len(),
        0
    );
    // Beside others, from set functions, a subset and a view's subset: left out.
    assert_eq!(over("{[A].[A].[a], [A].[A].[c]}"), (vec!["a".to_string()], vec![a.clone()]));
    assert_eq!(run("N"), (vec!["a".to_string()], vec![a.clone()]));
    let all = (vec!["Tot".to_string(), "a".into(), "b".into()], vec![total.clone(), a.clone(), b.clone()]);
    let every = format!("{{{NAME_PREFIX}SUBSETALL([A].[A])}}");
    for set in ["{[A].[A].Members}", &every, "{Descendants([A].[A].[Tot])}"] {
        assert_eq!(over(set), all, "{set}");
    }
    let leaves = format!("{{{NAME_PREFIX}FILTERBYLEVEL({every}, 0)}}");
    for set in ["{[A].[A].[Tot].Children}", &leaves] {
        assert_eq!(over(set), (vec!["a".to_string(), "b".into()], vec![a.clone(), b.clone()]), "{set}");
    }
    assert_eq!(
        over(&format!("{{{NAME_PREFIX}SubsetToSet([A].[A], \"ac\")}}")),
        (vec!["a".to_string()], vec![a.clone()])
    );
    // A slicer at it: an error.
    let sliced =
        s.by("u1", "POST", "ExecuteMDX", json!({ "MDX": "SELECT {[M].[M].[v]} ON 0 FROM [C] WHERE ([A].[A].[c])" }));
    assert_eq!((sliced.status, sliced.code()), (400, "501"), "{}", sliced.text);
    // Calculated members reading it: nothing of it.
    let calc = |x: &str| {
        let q = format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[A].[A].[a]}} ON 0, {{[M].[M].[x]}} ON 1 FROM [C]");
        ask(&q).1[0].0.clone()
    };
    assert_eq!(calc("[C].([A].[A].[c], [M].[M].[v])"), Value::Null);
    assert_eq!(calc("[C].([A].[A].[c], [M].[M].[s])"), Value::Null);
    assert_eq!(calc("Sum({[A].[A].[c]}, [M].[M].[v])"), Value::Null);
    assert_eq!(calc("Aggregate({[A].[A].[a], [A].[A].[c]}, [M].[M].[v])"), json!(1));
    assert_eq!(calc("Sum([A].[A].Members, [M].[M].[v])"), json!(2));
    assert_eq!(calc("[A].[A].[c].Properties(\"Note\")"), Value::Null);

    // Values first and the write checks after, and the other way round.
    let made = || {
        let r = s.by(
            "u1",
            "POST",
            "ExecuteMDX",
            json!({ "MDX": "SELECT {[A].[A].Members} ON 0, {[M].[M].[v]} ON 1 FROM [C]" }),
        );
        assert_eq!(r.status, 201, "{}", r.text);
        r.body["ID"].as_str().unwrap().to_string()
    };
    let column = |id: &str, select: &str, of: &str| -> Vec<Value> {
        let r = s.by("u1", "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal,{select}"), Value::Null);
        assert_eq!(r.status, 200, "{}", r.text);
        r.body["value"].as_array().unwrap().iter().map(|c| c[of].clone()).collect()
    };
    let values = [json!(-1), json!(1), json!(2)];
    let rights = [json!(PLAIN), json!(PLAIN), json!(READ_ONLY)];
    let id = made();
    assert_eq!(column(&id, "Value", "Value"), values);
    assert_eq!(column(&id, "Updateable,RuleDerived,HasPicklist", "Updateable"), rights);
    // No cell of it in the cellset to write.
    let r = s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 9 }]));
    assert_eq!((r.status, r.code()), (400, "90"), "{}", r.text);
    let id = made();
    assert_eq!(column(&id, "Updateable,RuleDerived,HasPicklist", "Updateable"), rights);
    assert_eq!(column(&id, "Value", "Value"), values);

    // By REST: not found, and in no list.
    let get = |path: &str| s.by("u1", "GET", path, Value::Null);
    for path in [element("c"), format!("{}/Parents", element("c")), format!("{h}/Members('c')")] {
        let r = get(&path);
        assert_eq!((r.status, r.code()), (404, "278"), "{path}: {}", r.text);
    }
    assert_eq!(names(&get(&format!("{h}/Elements?$select=Name")).body), ["Tot", "a", "b"]);
    assert_eq!(names(&get(&format!("{h}/Members?$select=Name")).body), ["Tot", "a", "b"]);
    assert_eq!(names(&get(&format!("{}/Components?$select=Name", element("Tot"))).body), ["a", "b"]);
    assert_eq!(names(&get(&format!("{h}/Subsets('ac')/Elements?$select=Name")).body), ["a"]);
    let edges = get(&format!("{h}/Edges"));
    assert!(!edges.text.contains("\"c\""), "{}", edges.text);
    // Written: not found, by its name and by its path; the others by their rights.
    assert_eq!(put(&s, "u1", "C", &["c", "v"], json!(9)), (404, "278".into()));
    assert_eq!(put(&s, "u1", "C", &["c", "s"], json!("x")), (404, "278".into()));
    let bound = json!({ "Cells": [{ "Tuple@odata.bind": [element("c"), "Dimensions('M')/Hierarchies('M')/Elements('v')"] }], "Value": 9 });
    let r = s.by("u1", "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), bound);
    assert_eq!((r.status, r.code()), (404, "278"), "{}", r.text);
    assert_eq!(put(&s, "u1", "C", &["b", "v"], json!(9)), (400, "149".into()));
    assert_eq!(put(&s, "u1", "C", &["a", "v"], json!(1)).0, 204);
    let trace = json!({ "Tuple@odata.bind": [element("c"), "Dimensions('M')/Hierarchies('M')/Elements('v')"] });
    let r = s.by("u1", "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.TraceCellCalculation"), trace);
    assert_eq!((r.status, r.code()), (404, "278"), "{}", r.text);
    let kept = cells(&s, "Admin", "SELECT {[M].[M].[v], [M].[M].[s]} ON 0, {[A].[A].[c]} ON 1 FROM [C]").unwrap();
    assert_eq!(kept, [("c".to_string(), json!(4), PLAIN), ("c".to_string(), json!("secret"), PLAIN)]);

    // A cellset made while the element was read, and the element hidden
    // and written since: the cells as they were read, none read again, the
    // element's cell read-only and not found by a write.
    right(&s, "}ElementSecurity_A", "c", "G1", "READ");
    let id = made();
    right(&s, "}ElementSecurity_A", "c", "G1", "NONE");
    assert_eq!(put(&s, "Admin", "C", &["c", "v"], json!(7)).0, 204);
    let then = [json!(-1), json!(1), json!(2), json!(4)];
    assert_eq!(column(&id, "Value", "Value"), then);
    assert_eq!(
        column(&id, "Updateable", "Updateable"),
        [json!(PLAIN), json!(PLAIN), json!(READ_ONLY), json!(READ_ONLY)]
    );
    let r = s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 9 }]));
    assert_eq!((r.status, r.code()), (404, "278"), "{}", r.text);
    let r = s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 1, "Value": 1 }]));
    assert_eq!(r.status, 204, "{}", r.text);
    assert_eq!(column(&id, "Value", "Value"), then);
    // (A query made now: the total over what the element holds now.)
    assert_eq!(over("{[A].[A].Members}").1, [(json!(-4), PLAIN), a, b]);
    let kept = cells(&s, "Admin", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[c]} ON 1 FROM [C]").unwrap();
    assert_eq!(kept, [("c".to_string(), json!(7), PLAIN)]);
}

/// The built-in groups and the configured administrator stay as elements
/// too: `DELETE Groups` refused a built-in group, but its element was
/// deleted from `}Groups` over REST and by every function of a process
/// that deletes elements, and with the administrator's element gone from
/// `}Clients` nobody signed in any more, after a restart either.
#[test]
fn the_administrators_are_not_deleted_as_elements() {
    let s = served(true);
    let elements = |d: &str| {
        names(
            &s.by("Admin", "GET", &format!("Dimensions('{d}')/Hierarchies('{d}')/Elements?$select=Name"), Value::Null)
                .body,
        )
    };
    let (groups, clients) = (elements("}Groups"), elements("}Clients"));
    assert!(["ADMIN", "DataAdmin", "SecurityAdmin", "OperationsAdmin"].iter().all(|g| groups.contains(&g.to_string())));
    for (d, e) in
        [("}Groups", "ADMIN"), ("}Groups", "Data Admin"), ("}Groups", "OperationsAdmin"), ("}Clients", "ad min")]
    {
        let a = s.by("Admin", "DELETE", &format!("Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')"), Value::Null);
        assert_eq!(a.status, 400, "{e}: {}", a.text);
        assert!(a.text.contains("cannot be deleted"), "{}", a.text);
    }
    // The hierarchy replaced by one without them.
    for d in ["}Groups", "}Clients"] {
        let a = s.by("Admin", "PATCH", &format!("Dimensions('{d}')/Hierarchies('{d}')"), hierarchy(d, "zed:S", ""));
        assert_eq!(a.status, 400, "{d}: {}", a.text);
    }
    for code in [
        "DimensionElementDelete('}Groups', 'ADMIN');",
        "DimensionElementDeleteDirect('}Groups', 'SecurityAdmin');",
        "HierarchyElementDelete('}Clients', '}Clients', 'Admin');",
        "DimensionDeleteAllElements('}Groups');",
        "HierarchyDeleteAllElements('}Clients', '}Clients');",
        // (The administrator last of those listed.)
        "SubsetCreate('}Clients', 'some'); SubsetElementInsert('}Clients', 'some', 'u2', 0);
         SubsetElementInsert('}Clients', 'some', 'Admin', 0); DimensionDeleteElements('}Clients', 'some');",
    ] {
        let run = s.by(
            "Admin",
            "POST",
            "ExecuteProcessWithReturn",
            json!({ "Process": { "PrologProcedure": code, "HasSecurityAccess": true } }),
        );
        assert_eq!(run.body["ProcessExecuteStatusCode"], json!("HasMinorErrors"), "{code} {}", run.text);
        // (Of several to delete none was.)
        assert_eq!((elements("}Groups"), elements("}Clients")), (groups.clone(), clients.clone()), "{code}");
    }
    // The dimension deleted whole, once no cube is over it.
    for c in names(&s.by("Admin", "GET", "Cubes?$select=Name", Value::Null).body) {
        let a = s.by("Admin", "DELETE", &format!("Cubes('{c}')"), Value::Null);
        assert_eq!(a.status, 204, "{c}: {}", a.text);
    }
    for d in ["}Groups", "}Clients"] {
        let a = s.by("Admin", "DELETE", &format!("Dimensions('{d}')"), Value::Null);
        assert!(a.status == 400 && a.text.contains("cannot be deleted"), "{d}: {} {}", a.status, a.text);
        let code = format!("DimensionDestroy('{d}');");
        let run = s.by(
            "Admin",
            "POST",
            "ExecuteProcessWithReturn",
            json!({ "Process": { "PrologProcedure": code, "HasSecurityAccess": true } }),
        );
        assert_eq!(run.body["ProcessExecuteStatusCode"], json!("Aborted"), "{code} {}", run.text);
    }
    assert_eq!((elements("}Groups"), elements("}Clients")), (groups, clients));
    assert_eq!(s.by("Admin", "GET", "ActiveUser", Value::Null).status, 200);
    // Another group and another user are deleted as before.
    for (d, e) in [("}Groups", "G2"), ("}Clients", "u2")] {
        let a = s.by("Admin", "DELETE", &format!("Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')"), Value::Null);
        assert_eq!(a.status, 204, "{e}: {}", a.text);
        assert!(!elements(d).contains(&e.to_string()));
    }
}
