//! What users may do through REST: cubes, dimensions, elements, cells,
//! processes, chores, views and subsets of others, the built-in groups,
//! read-only users.

use saltydb_server::schema_alias;
use saltydb_server::type_namespace;

use saltydb_server::compat::SCHEMA_ALIAS;

use crate::*;

fn sec_cube(s: &Server, name: &str, dims: &[&str]) {
    admin(s, "POST", "Cubes", cube(name, dims));
}

fn read_as(s: &Server, who: &str, q: &str) -> Answer {
    s.by(
        who,
        "POST",
        "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Ordinal,Value)",
        json!({ "MDX": q }),
    )
}

/// Without security cubes a user reads and writes cells but changes no
/// model, whichever part of it.
#[test]
fn a_user_changes_no_model() {
    let s = guarded();
    let h = "Dimensions('A')/Hierarchies('A')";
    for (method, path, body) in [
        ("POST", "Dimensions".to_string(), json!({ "Name": "X" })),
        ("DELETE", "Dimensions('A')".into(), Value::Null),
        ("POST", "Cubes".into(), cube("K", &["A", "M"])),
        ("DELETE", "Cubes('C')".into(), Value::Null),
        ("PATCH", "Cubes('C')".into(), json!({ "Rules": "['v'] = N: 1;" })),
        ("POST", format!("{h}/Elements"), json!({ "Name": "x" })),
        ("DELETE", format!("{h}/Elements('a')"), Value::Null),
        ("POST", format!("{h}/Edges"), json!({ "ParentName": "Tot", "ComponentName": "a" })),
        ("POST", format!("{h}/ElementAttributes"), json!({ "Name": "x", "Type": "String" })),
        ("POST", format!("{h}/Subsets"), json!({ "Name": "x", "Expression": "{[A].[A].[a]}" })),
        (
            "POST",
            "Cubes('C')/Views".into(),
            json!({ "@odata.type": concat!("#", type_namespace!(), ".MDXView"), "Name": "x", "MDX": "SELECT {[A].[A].[a]} ON 0 FROM [C]" }),
        ),
        ("POST", "Processes".into(), json!({ "Name": "x" })),
        (
            "POST",
            "Chores".into(),
            json!({ "Name": "x", "StartTime": "2030-01-01T00:00:00Z", "Frequency": "P1DT00H00M00S", "Tasks": [] }),
        ),
        ("POST", "Users".into(), json!({ "Name": "x" })),
        ("POST", "Groups".into(), json!({ "Name": "x" })),
        ("DELETE", "Groups('G1')".into(), Value::Null),
        ("PATCH", "Users('u2')".into(), json!({ "Password": "x" })),
        ("PATCH", "ActiveConfiguration".into(), json!({ "Server": { "BatchParallelReads": 1 } })),
    ] {
        let a = s.by("u1", method, &path, body);
        assert!(a.status >= 400, "{method} {path}: {} {}", a.status, a.text);
    }
    assert_eq!(s.by("u1", "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("a", "v", 5)).status, 204);
    assert_eq!(
        read_as(&s, "u1", "SELECT {[A].[A].[Tot]} ON 0 FROM [C] WHERE ([M].[M].[v])").body["Cells"][0]["Value"],
        5
    );
}

/// A cube the user may only read: cells, but no writes by any of the ways.
#[test]
fn a_cube_to_read_takes_no_write_by_any_way() {
    let s = guarded();
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "READ");
    let q = "SELECT {[A].[A].[a]} ON 0 FROM [C] WHERE ([M].[M].[v])";
    let cs = read_as(&s, "u1", q);
    assert_eq!(cs.status, 201);
    let id = cs.body["ID"].as_str().unwrap().to_string();
    for (method, path, body) in [
        ("POST", concat!("Cubes('C')/", schema_alias!(), ".Update").to_string(), update("a", "v", 5)),
        ("POST", concat!("Cubes('C')/", schema_alias!(), ".Update").into(), update("Tot", "v", "S5")),
        (
            "POST",
            concat!("Cubes('C')/", schema_alias!(), ".UpdateCells").into(),
            json!({ "Updates": [{ "Tuple": ["a", "v"], "Value": 5 }] }),
        ),
        (
            "POST",
            format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells"),
            json!({ "Updates": [{ "Ordinal": 0, "Value": 5 }] }),
        ),
        ("PATCH", format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 5 }])),
    ] {
        let a = s.by("u1", method, &path, body);
        assert!(a.status >= 400, "{method} {path}: {}", a.status);
    }
    assert_eq!(read_as(&s, "Admin", q).body["Cells"][0]["Value"], Value::Null);
}

/// A cube the user may not read is not listed, not found, not queried, not
/// named by its views, rules or dimensions.
#[test]
fn a_hidden_cube_is_nowhere() {
    let s = guarded();
    admin(&s, "POST", "Cubes", cube("Hidden", &["A", "M"]));
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "WRITE");
    let listed = s.by("u1", "GET", "Cubes?$select=Name", Value::Null);
    assert!(names(&listed.body).contains(&"C".to_string()) && !listed.text.contains("Hidden"), "{}", listed.text);
    assert_eq!(s.by("u1", "GET", "Cubes/$count?$filter=Name eq 'Hidden'", Value::Null).text, "0");
    for (m, p) in [
        ("GET", "Cubes('Hidden')"),
        ("GET", "Cubes('Hidden')/Views"),
        ("GET", "Cubes('Hidden')/Dimensions"),
        ("POST", concat!("Cubes('Hidden')/", schema_alias!(), ".Update")),
        ("POST", concat!("Cubes('Hidden')/", schema_alias!(), ".TraceCellCalculation")),
    ] {
        let a = s.by("u1", m, p, if m == "POST" { update("a", "v", 1) } else { Value::Null });
        assert!(a.status >= 400, "{m} {p}: {} {}", a.status, a.text);
    }
    assert_eq!(read_as(&s, "u1", "SELECT {[A].[A].[a]} ON 0 FROM [Hidden]").status, 400);
}

/// A hidden dimension: not listed nor found by itself, while the
/// administrator's view of it stays.
#[test]
fn a_hidden_dimension_is_not_listed() {
    let s = guarded();
    admin(&s, "POST", "Dimensions", dimension("Secret", "x y", ""));
    sec_cube(&s, "}DimensionSecurity", &["}Dimensions", "}Groups"]);
    for d in ["A", "M"] {
        right(&s, "}DimensionSecurity", d, "G1", "READ");
    }
    let listed = s.by("u1", "GET", "Dimensions?$select=Name&$filter=not startswith(Name,'}')", Value::Null);
    assert_eq!(names(&listed.body), ["A", "M"]);
    assert_eq!(s.by("u1", "GET", "Dimensions('Secret')", Value::Null).status, 404);
    assert_eq!(s.by("u1", "GET", "Dimensions('Secret')/Hierarchies('Secret')/Elements", Value::Null).status, 404);
    assert_eq!(s.by("Admin", "GET", "Dimensions('Secret')", Value::Null).status, 200);
}

/// The total over hidden elements is the whole; the hidden ones are not
/// among its children.
#[test]
fn hidden_elements_count_in_totals() {
    let s = guarded();
    for (a, v) in [("a", 1), ("b", 10)] {
        admin(&s, "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update(a, "v", v));
    }
    sec_cube(&s, "}ElementSecurity_A", &["A", "}Groups"]);
    for e in ["Tot", "a"] {
        right(&s, "}ElementSecurity_A", e, "G1", "READ");
    }
    let a = read_as(&s, "u1", "SELECT {[A].[A].[Tot],[A].[A].[Tot].Children} ON 0 FROM [C] WHERE ([M].[M].[v])");
    assert_eq!(a.body["Cells"].as_array().unwrap().len(), 2, "{}", a.text);
    assert_eq!((&a.body["Cells"][0]["Value"], &a.body["Cells"][1]["Value"]), (&json!(11), &json!(1)));
}

/// An element to read only: its cells are not written, those of another
/// are, in one request none of them.
#[test]
fn an_element_to_read_refuses_the_whole_list() {
    let s = guarded();
    sec_cube(&s, "}ElementSecurity_A", &["A", "}Groups"]);
    right(&s, "}ElementSecurity_A", "a", "G1", "READ");
    right(&s, "}ElementSecurity_A", "b", "G1", "WRITE");
    assert_eq!(s.by("u1", "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("a", "v", 1)).status, 400);
    assert_eq!(s.by("u1", "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("b", "v", 1)).status, 204);
    let both = json!({ "Updates": [{ "Tuple": ["b", "v"], "Value": 7 }, { "Tuple": ["a", "v"], "Value": 7 }] });
    assert!(s.by("u1", "POST", concat!("Cubes('C')/", schema_alias!(), ".UpdateCells"), both).status >= 400);
    assert_eq!(
        read_as(&s, "Admin", "SELECT {[A].[A].[b]} ON 0 FROM [C] WHERE ([M].[M].[v])").body["Cells"][0]["Value"],
        1
    );
}

/// A user runs no unsaved process and compiles none.
#[test]
fn a_user_runs_no_unsaved_process() {
    let s = guarded();
    let p = json!({ "Process": { "Name": "x", "PrologProcedure": "CellPutN(1, 'C', 'a', 'v');" } });
    for path in ["ExecuteProcess", "ExecuteProcessWithReturn", "CompileProcess"] {
        assert!(s.by("u1", "POST", path, p.clone()).status >= 400, "{path}");
    }
    assert_eq!(
        read_as(&s, "Admin", "SELECT {[A].[A].[a]} ON 0 FROM [C] WHERE ([M].[M].[v])").body["Cells"][0]["Value"],
        Value::Null
    );
}

/// A user who runs nothing of the server reads the two facts clients ask
/// for when they connect, and no setting of the server.
#[test]
fn a_user_reads_what_clients_ask_at_connect_and_no_setting() {
    let s = guarded();
    let a = s.by("u1", "GET", "ActiveConfiguration/Administration/DisableSandboxing", Value::Null);
    assert_eq!((a.status, &a.body["value"]), (200, &json!(false)), "{}", a.text);
    let a = s.by("u1", "GET", "ActiveConfiguration/Modelling/EnableNewHierarchyCreation", Value::Null);
    assert_eq!((a.status, &a.body["value"]), (200, &json!(true)), "{}", a.text);
    let a = s.by("u1", "GET", "ActiveConfiguration/Administration", Value::Null);
    assert_eq!((a.status, &a.body["value"]), (200, &json!({ "DisableSandboxing": false })), "{}", a.text);
    for path in [
        "ActiveConfiguration",
        "ActiveConfiguration/Server",
        "ActiveConfiguration/Server/Port",
        "ActiveConfiguration/Database",
        "StaticConfiguration",
        "StaticConfiguration/Administration",
        "StaticConfiguration/Administration/DisableSandboxing",
    ] {
        let a = s.by("u1", "GET", path, Value::Null);
        assert_eq!(a.status, 403, "{path}: {}", a.text);
    }
    let a = s.by("u1", "PATCH", "ActiveConfiguration", json!({ "Administration": { "DisableSandboxing": true } }));
    assert_eq!(a.status, 403, "{}", a.text);
}

/// The data administrator changes the model, not the users; the security
/// administrator the users, not the model; neither runs the server.
#[test]
fn the_administrators_of_parts() {
    let s = guarded();
    add_user(&s, "da", &["DataAdmin"]);
    add_user(&s, "sa", &["SecurityAdmin"]);
    let dim = |n: &str| dimension(n, "x", "");
    assert_eq!(s.by("da", "POST", "Dimensions", dim("D1")).status, 201);
    assert!(s.by("da", "POST", "Users", json!({ "Name": "x" })).status >= 400);
    assert!(s.by("sa", "POST", "Dimensions", dim("D2")).status >= 400);
    assert_eq!(s.by("sa", "POST", "Users", json!({ "Name": "x" })).status, 201);
    for u in ["da", "sa"] {
        assert!(
            s.by(u, "PATCH", "ActiveConfiguration", json!({ "Server": { "BatchParallelReads": 2 } })).status >= 400
        );
    }
    // Neither takes the administrators' place.
    for u in ["da", "sa"] {
        assert!(
            s.by(u, "PATCH", &format!("Users('{u}')"), json!({ "Groups@odata.bind": ["Groups('ADMIN')"] })).status
                >= 400
        );
    }
}

/// A right taken away counts at once, in a session opened before.
#[test]
fn a_right_taken_away_counts_at_once() {
    let s = guarded();
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "WRITE");
    let first = s.by("u1", "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("a", "v", 1));
    assert_eq!(first.status, 204);
    let cookie = first.header("Set-Cookie").unwrap().split(';').next().unwrap().to_string();
    right(&s, "}CubeSecurity", "C", "G1", "NONE");
    let again = s.send(
        "POST",
        concat!("Cubes('C')/", schema_alias!(), ".Update"),
        &[("Cookie", &cookie)],
        &update("a", "v", 2),
    );
    assert!(again.status >= 400, "{}", again.status);
    right(&s, "}CubeSecurity", "C", "G1", "READ");
    assert_eq!(s.send("GET", "Cubes('C')?$select=Name", &[("Cookie", &cookie)], &Value::Null).status, 200);
}

/// A stored cellset read after its user lost the cube shows nothing new,
/// and is not written through.
#[test]
fn a_cellset_is_not_written_once_the_right_is_gone() {
    let s = guarded();
    let cs = read_as(&s, "u1", "SELECT {[A].[A].[a]} ON 0 FROM [C] WHERE ([M].[M].[v])");
    let id = cs.body["ID"].as_str().unwrap().to_string();
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    let a = s.by(
        "u1",
        "POST",
        &format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells"),
        json!({ "Updates": [{ "Ordinal": 0, "Value": 5 }] }),
    );
    assert!(a.status >= 400, "{}", a.status);
}

/// A batch does each request with the sender's rights.
#[test]
fn a_batch_has_its_senders_rights() {
    let s = guarded();
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "READ");
    let a = s.by("u1", "POST", "$batch", json!({ "requests": [
        { "id": "1", "method": "GET", "url": "Cubes('C')?$select=Name" },
        { "id": "2", "method": "POST", "url": concat!("Cubes('C')/", schema_alias!(), ".Update"), "headers": { "Content-Type": "application/json" }, "body": update("a", "v", 1) },
        { "id": "3", "method": "POST", "url": "Dimensions", "headers": { "Content-Type": "application/json" }, "body": { "Name": "X" } } ] }));
    let statuses: Vec<i64> =
        a.body["responses"].as_array().unwrap().iter().map(|r| r["status"].as_i64().unwrap()).collect();
    assert_eq!(statuses[0], 200);
    assert!(statuses[1] >= 400 && statuses[2] >= 400, "{statuses:?}");
}

/// The access review names every user with its groups, roles and the
/// rights they give; it is the administrators' and security
/// administrators' to read.
#[test]
fn an_access_review_says_who_may_do_what() {
    let s = guarded();
    admin(&s, "POST", "Cubes", cube("}CubeSecurity", &["}Cubes", "}Groups"]));
    right(&s, "}CubeSecurity", "C", "G1", "WRITE");
    let r = admin(&s, "POST", "saltydb.AccessReview", json!({}));
    assert_eq!(r.status, 200, "{}", r.text);
    let user = |name: &str| {
        r.body["Users"].as_array().unwrap().iter().find(|u| u["Name"] == name).cloned().unwrap_or(Value::Null)
    };
    assert_eq!(user("u1")["Groups"], json!(["G1"]));
    assert_eq!(user("u1")["Cubes"]["C"], "WRITE");
    assert_eq!(user("u1")["Enabled"], true);
    assert_eq!(user("u1")["Roles"], json!([]));
    // (No right: the cube is not named.)
    assert!(user("u2")["Cubes"].get("C").is_none(), "{}", user("u2"));
    assert_eq!(user("Admin")["Roles"], json!(["ADMIN"]));
    assert_eq!(user("Admin")["Cubes"]["C"], "ADMIN");
    assert!(r.body["CellSecurity"].as_array().unwrap().is_empty());
    assert!(s.by("u1", "POST", "saltydb.AccessReview", json!({})).status >= 400);
}

/// A write into a sandbox needs what a write to the cube needs, in a
/// sandbox that is the user's: refused as the write to the cube is where
/// the user may only read, and no sandbox of another's name is written.
#[test]
fn a_sandbox_write_is_checked_as_a_write_to_the_cube() {
    let s = guarded();
    for u in ["u1", "u2"] {
        let made = s.by(u, "POST", "Sandboxes", json!({ "Name": "S", "IncludeInSandboxDimension": false }));
        assert_eq!(made.status, 201, "{}", made.text);
    }
    let inside = concat!("Cubes('C')/", schema_alias!(), ".Update?!sandbox=S");
    assert_eq!(s.by("u1", "POST", inside, update("a", "v", 5)).status, 204);
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "READ");
    right(&s, "}CubeSecurity", "C", "G2", "WRITE");
    let base = s.by("u1", "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("a", "v", 6));
    let boxed = s.by("u1", "POST", inside, update("a", "v", 6));
    assert!(base.status >= 400 && base.text.contains("No write access"), "{} {}", base.status, base.text);
    assert_eq!(
        (boxed.status, boxed.body["error"]["code"].clone()),
        (base.status, base.body["error"]["code"].clone()),
        "{}",
        boxed.text
    );
    assert_eq!(s.by("u2", "POST", inside, update("a", "v", 7)).status, 204);
    // What each sees in its own: u1 what it wrote before, u2 its 7.
    let q = "SELECT {[A].[A].[a]} ON 0 FROM [C] WHERE ([M].[M].[v])";
    let seen = |u: &str| {
        s.by(u, "POST", "ExecuteMDX?$expand=Cells($select=Value)&!sandbox=S", json!({ "MDX": q })).body["Cells"][0]
            ["Value"]
            .clone()
    };
    assert_eq!((seen("u1"), seen("u2")), (json!(5), json!(7)));
    // A sandbox the user has none of.
    let none =
        s.by("u1", "POST", concat!("Cubes('C')/", schema_alias!(), ".Update?!sandbox=Other"), update("a", "v", 8));
    assert!(none.status >= 400, "{} {}", none.status, none.text);
}

/// Drill-through endpoints enforce `}ProcessSecurity`,
/// reject non-`}Drill_` processes on unbound actions, and hide drill scripts
/// on cells masked by `}CellSecurity`.
#[test]
fn drill_through_respects_process_and_cell_security() {
    let s = guarded();
    admin(
        &s,
        "POST",
        "Processes",
        json!({
            "Name": "Elevate",
            "HasSecurityAccess": true,
            "PrologProcedure": "AssignClientToGroup('u1', 'ADMIN');"
        }),
    );
    let params = json!([
        { "Name": "cube", "Value": "", "Type": "String" },
        { "Name": "A", "Value": "", "Type": "String" },
        { "Name": "M", "Value": "", "Type": "String" }
    ]);
    admin(
        &s,
        "POST",
        "Processes",
        json!({
            "Name": "}Drill_Detail",
            "Parameters": params,
            "PrologProcedure": "IF(ViewExists('C', 'dv') = 1); ViewDestroy('C', 'dv'); ENDIF; ViewCreate('C', 'dv');",
            "EpilogProcedure": "ReturnViewHandle('C', 'dv');"
        }),
    );
    admin(&s, "PATCH", "Cubes('C')", json!({ "DrillthroughRules": "['v'] = S: 'Detail';" }));
    admin(&s, "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("a", "v", 42));
    admin(&s, "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("b", "v", 99));

    // Unbound drill-through must reject non-}Drill_ processes (even for admins
    // or non-admins) and must reject }Drill_ processes without }ProcessSecurity READ.
    for action in ["ExecuteCubeDrillthrough", "ExecuteRelationalDrillthrough"] {
        let r = s.by(
            "u1",
            "POST",
            action,
            json!({ "DrillthroughProcess@odata.bind": "Processes('Elevate')", "Parameters": [] }),
        );
        assert!(r.status >= 400, "{action} Elevate: {} {}", r.status, r.text);
        let r2 = s.by(
            "u1",
            "POST",
            action,
            json!({ "DrillthroughProcess@odata.bind": "Processes('}Drill_Detail')", "Parameters": [] }),
        );
        assert!(r2.status >= 400, "{action} unpermitted }}Drill_Detail: {} {}", r2.status, r2.text);
    }
    // Verify u1 did NOT gain ADMIN rights.
    assert!(s.by("u1", "POST", "Dimensions", json!({ "Name": "Pwned" })).status >= 400);

    // Hide cell ("a", "v") from G1 via }CellSecurity_C, allow ("b", "v"),
    // and grant READ on }Drill_Detail in }ProcessSecurity.
    sec_cube(&s, "}ProcessSecurity", &["}Processes", "}Groups"]);
    right(&s, "}ProcessSecurity", "}Drill_Detail", "G1", "READ");
    sec_cube(&s, "}CellSecurity_C", &["A", "M", "}Groups"]);
    admin(
        &s,
        "POST",
        concat!("Cubes('}CellSecurity_C')/", schema_alias!(), ".UpdateCells"),
        json!({
            "Updates": [
                { "Tuple": ["a", "v", "G1"], "Value": "NONE" },
                { "Tuple": ["b", "v", "G1"], "Value": "READ" }
            ]
        }),
    );

    let cs = s.by(
        "u1",
        "POST",
        "ExecuteMDX?$expand=Cells($select=Ordinal,Value,HasDrillthrough)",
        json!({ "MDX": "SELECT {[A].[A].[a], [A].[A].[b]} ON 0 FROM [C] WHERE ([M].[M].[v])" }),
    );
    assert_eq!(cs.status, 201, "{}", cs.text);
    let id = cs.body["ID"].as_str().unwrap();
    // Cell 0 ("a", "v") is hidden by cell security -> HasDrillthrough must be false,
    // no scripts listed, and execution refused.
    assert_eq!(cs.body["Cells"][0]["HasDrillthrough"], json!(false), "{}", cs.text);
    assert_eq!(cs.body["Cells"][1]["HasDrillthrough"], json!(true), "{}", cs.text);
    let scripts0 = s.by("u1", "GET", &format!("Cellsets('{id}')/Cells(0)/DrillthroughScripts"), Value::Null);
    assert_eq!(scripts0.status, 204, "no scripts, no content: {}", scripts0.text);
    let exec0 = s.by(
        "u1",
        "POST",
        &format!("Cellsets('{id}')/Cells(0)/DrillthroughScripts('Detail')/{SCHEMA_ALIAS}.Execute"),
        json!({}),
    );
    assert!(exec0.status >= 400, "hidden cell drill ran: {} {}", exec0.status, exec0.text);

    // Cell 1 ("b", "v") is readable and }Drill_Detail has READ -> allowed.
    let exec1 = s.by(
        "u1",
        "POST",
        &format!("Cellsets('{id}')/Cells(1)/DrillthroughScripts('Detail')/{SCHEMA_ALIAS}.Execute"),
        json!({}),
    );
    assert_eq!(exec1.status, 201, "{}", exec1.text);
}

/// Converting a private dynamic subset to static (via `PATCH` with
/// `Elements@odata.bind` or `DELETE .../Elements(...)`) evaluates its
/// expression under the caller's security: no cube, cell or element the
/// caller may not read shows through the list it becomes.
#[test]
fn dynamic_subset_materialization_respects_cube_cell_and_element_security() {
    let s = guarded();
    admin(&s, "POST", "Cubes", cube("Secret", &["A", "M"]));
    admin(
        &s,
        "POST",
        concat!("Cubes('Secret')/", schema_alias!(), ".Update"),
        json!({ "Cells": [{ "Tuple": ["a", "v"] }], "Value": 777 }),
    );
    admin(&s, "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("a", "v", 555));

    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "READ");
    // Secret has NONE for G1.

    sec_cube(&s, "}ElementSecurity_A", &["A", "}Groups"]);
    right(&s, "}ElementSecurity_A", "a", "G1", "READ");
    right(&s, "}ElementSecurity_A", "c", "G1", "READ");
    // Element "b" is NONE for G1.

    sec_cube(&s, "}CellSecurity_C", &["A", "M", "}Groups"]);
    admin(
        &s,
        "POST",
        concat!("Cubes('}CellSecurity_C')/", schema_alias!(), ".Update"),
        json!({ "Cells": [{ "Tuple": ["a", "v", "G1"] }], "Value": "NONE" }),
    );

    let h = "Dimensions('A')/Hierarchies('A')";

    // 1. Oracle on hidden cube `Secret` via PATCH Elements@odata.bind
    let mk = s.by(
        "u1",
        "POST",
        &format!("{h}/PrivateSubsets"),
        json!({
            "Name": "probe_cube",
            "Expression": "Filter({[A].[A].[a]}, [Secret].([A].[A].[a], [M].[M].[v]) > 100)"
        }),
    );
    assert_eq!(mk.status, 201, "{}", mk.text);
    let patch_cube =
        s.by("u1", "PATCH", &format!("{h}/PrivateSubsets('probe_cube')"), json!({ "Elements@odata.bind": [] }));
    // Either refused because cube `Secret` is unreadable or yields empty elements when read back.
    if patch_cube.status < 300 {
        let got_cube =
            s.by("u1", "GET", &format!("{h}/PrivateSubsets('probe_cube')?$expand=Elements($select=Name)"), Value::Null);
        assert_eq!(got_cube.body["Elements"], json!([]), "leaked hidden cube via PATCH: {}", got_cube.text);
    }

    // 2. Oracle on hidden cell ("a", "v") of readable cube `C` via PATCH Elements@odata.bind
    s.by(
        "u1",
        "POST",
        &format!("{h}/PrivateSubsets"),
        json!({
            "Name": "probe_cell",
            "Expression": "Filter({[A].[A].[a]}, [C].([A].[A].[a], [M].[M].[v]) > 100)"
        }),
    );
    let patch_cell =
        s.by("u1", "PATCH", &format!("{h}/PrivateSubsets('probe_cell')"), json!({ "Elements@odata.bind": [] }));
    assert_eq!(patch_cell.status, 200, "{}", patch_cell.text);
    let got_cell =
        s.by("u1", "GET", &format!("{h}/PrivateSubsets('probe_cell')?$expand=Elements($select=Name)"), Value::Null);
    assert_eq!(got_cell.body["Elements"], json!([]), "leaked hidden cell via PATCH: {}", got_cell.text);

    // 3. Hidden element "b" must not be materialized via DELETE .../Elements('c')
    s.by(
        "u1",
        "POST",
        &format!("{h}/PrivateSubsets"),
        json!({
            "Name": "probe_elem",
            "Expression": "{[A].[A].Members}"
        }),
    );
    let del = s.by("u1", "DELETE", &format!("{h}/PrivateSubsets('probe_elem')/Elements('c')"), Value::Null);
    assert_eq!(del.status, 204, "{}", del.text);
    let got =
        s.by("u1", "GET", &format!("{h}/PrivateSubsets('probe_elem')?$expand=Elements($select=Name)"), Value::Null);
    let elems: Vec<&str> = got.body["Elements"].as_array().unwrap().iter().filter_map(|e| e["Name"].as_str()).collect();
    assert!(!elems.contains(&"b"), "leaked hidden element 'b' via DELETE materialization: {elems:?}");
    assert_eq!(elems, vec!["a"]);
}

/// A public dynamic subset made a list by a data administrator (by
/// `DELETE` of one of its elements, or by binding elements to it) keeps
/// every member: element security does not reach `DataAdmin`, its other
/// groups' rights notwithstanding, as on the reference server, so the
/// administrator sees and keeps them all, and its expression reads the
/// cells of elements those groups may not read.
#[test]
fn a_public_subset_made_a_list_by_a_data_administrator_keeps_every_member() {
    let s = guarded();
    add_user(&s, "da", &["DataAdmin", "G1"]);
    admin(&s, "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("b", "v", 555));
    sec_cube(&s, "}ElementSecurity_A", &["A", "}Groups"]);
    right(&s, "}ElementSecurity_A", "a", "G1", "READ");
    right(&s, "}ElementSecurity_A", "c", "G1", "READ");
    // ("b" is NONE for G1.)
    let h = "Dimensions('A')/Hierarchies('A')";
    let names = |who: &str, subset: &str| -> Vec<String> {
        let got = s.by(who, "GET", &format!("{h}/Subsets('{subset}')?$expand=Elements($select=Name)"), Value::Null);
        assert_eq!(got.status, 200, "{}", got.text);
        got.body["Elements"].as_array().unwrap().iter().filter_map(|e| e["Name"].as_str().map(String::from)).collect()
    };
    for name in ["by delete", "by bind"] {
        admin(&s, "POST", &format!("{h}/Subsets"), json!({ "Name": name, "Expression": "{[A].[A].Members}" }));
    }
    let every = names("Admin", "by delete");
    assert!(every.iter().any(|e| e == "b") && every.iter().any(|e| e == "c"), "{every:?}");

    let del = s.by("da", "DELETE", &format!("{h}/Subsets('by delete')/Elements('c')"), Value::Null);
    assert_eq!(del.status, 204, "{}", del.text);
    let without_c: Vec<String> = every.iter().filter(|e| *e != "c").cloned().collect();
    assert_eq!(names("Admin", "by delete"), without_c, "every other member stays");
    assert_eq!(names("da", "by delete"), without_c, "da sees b");

    let bind = s.by("da", "PATCH", &format!("{h}/Subsets('by bind')"), json!({ "Elements@odata.bind": [] }));
    assert_eq!(bind.status, 200, "{}", bind.text);
    assert_eq!(names("Admin", "by bind"), every, "every member stays");

    admin(
        &s,
        "POST",
        &format!("{h}/Subsets"),
        json!({ "Name": "probe", "Expression": "Filter({[A].[A].[a]}, [C].([A].[A].[b], [M].[M].[v]) > 100)" }),
    );
    assert_eq!(names("Admin", "probe"), ["a"]);
    let bind = s.by("da", "PATCH", &format!("{h}/Subsets('probe')"), json!({ "Elements@odata.bind": [] }));
    assert_eq!(bind.status, 200, "{}", bind.text);
    assert_eq!(names("Admin", "probe"), ["a"], "b's cell is read by da");
}

/// A document upload (`Contents('Blobs')/Contents('<id>')/Content`) is
/// checked before its body is written anywhere: a user who may not change
/// documents is refused without a file left behind, and the document keeps
/// its content. The refusal does not wait for the body: with the body
/// stalled, it comes as a refusal, not as `408` once the body's idle time
/// has run out (as when the body was written to disk first).
#[test]
fn blob_uploads_check_rights_before_filling_disk() {
    let dir = tempfile::tempdir().unwrap();
    let db_dir = dir.path().join("db");
    let mut cfg = Config {
        databases: vec![{
            let mut d = database(dir.path(), "db");
            d.security.mode = saltydb_server::config::SecurityMode::Basic;
            d.security.admin_password = ADMIN_PASSWORD.into();
            d
        }],
        ..Default::default()
    };
    cfg.server.port = 0;
    cfg.server.request_body_idle_seconds = 5;
    let s = serve_config(dir, &cfg);
    add_user(&s, "u1", &[]);
    admin(
        &s,
        "POST",
        "Contents('Blobs')/Contents",
        json!({ "@odata.type": concat!("#", type_namespace!(), ".Document"), "ID": "doc.bin" }),
    );
    let admin_auth = basic("Admin", ADMIN_PASSWORD);
    let ok = s.send_text(
        "PUT",
        "Contents('Blobs')/Contents('doc.bin')/Content",
        &[("Authorization", &admin_auth), ("Content-Type", "application/octet-stream")],
        Some("hello"),
    );
    assert_eq!(ok.status, 204, "{} {}", ok.status, ok.text);
    let u1_auth = basic("u1", "pw");
    let denied = s.send_text(
        "PUT",
        "Contents('Blobs')/Contents('doc.bin')/Content",
        &[("Authorization", &u1_auth), ("Content-Type", "application/octet-stream")],
        Some(&"x".repeat(512)),
    );
    assert_eq!(denied.status, 403, "{} {}", denied.status, denied.text);
    let got =
        s.send_text("GET", "Contents('Blobs')/Contents('doc.bin')/Content", &[("Authorization", &admin_auth)], None);
    assert_eq!(got.text, "hello");
    let leftovers: Vec<String> = std::fs::read_dir(&db_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".upload-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover upload files: {leftovers:?}");
    use std::io::{Read, Write};
    let url = format!("{}/Contents('Blobs')/Contents('doc.bin')/Content", s.base);
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_at(rest.find('/').unwrap());
    let mut sock = std::net::TcpStream::connect(host).unwrap();
    sock.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    write!(
        sock,
        "PUT {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: {u1_auth}\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: 1000\r\n\r\npart of it"
    )
    .unwrap();
    let mut head = [0u8; 12];
    sock.read_exact(&mut head).unwrap();
    assert_eq!(&head, b"HTTP/1.1 403", "{}", String::from_utf8_lossy(&head));
}

/// `saltydb.CopyTo` checks `UseSandbox` on the recipient and refuses to
/// copy a sandbox into an administrator's namespace.
#[test]
fn sandbox_copy_to_checks_capability_and_admin_isolation() {
    let s = guarded();
    assert_eq!(
        s.by("u1", "POST", "Sandboxes", json!({ "Name": "Draft", "IncludeInSandboxDimension": false })).status,
        201
    );
    // 1. Non-admin u1 cannot plant a sandbox into Admin's namespace.
    let to_admin =
        s.by("u1", "POST", "Sandboxes('Draft')/saltydb.CopyTo", json!({ "User": "Admin", "Name": "Injected" }));
    assert!(to_admin.status >= 400, "copied sandbox to Admin: {} {}", to_admin.status, to_admin.text);
    assert_eq!(admin(&s, "GET", "Sandboxes", Value::Null).body["value"], json!([]));

    // 2. When UseSandbox is denied to G2 (u2's group), u1 cannot copy a sandbox to u2.
    admin(
        &s,
        "POST",
        concat!("Cubes('}Capabilities')/", schema_alias!(), ".UpdateCells"),
        json!({
            "Updates": [
                { "Tuple": ["UseSandbox", "EXECUTE", "G2"], "Value": "DENY" }
            ]
        }),
    );
    let to_denied_u2 =
        s.by("u1", "POST", "Sandboxes('Draft')/saltydb.CopyTo", json!({ "User": "u2", "Name": "ForU2" }));
    assert!(
        to_denied_u2.status >= 400,
        "copied sandbox to user without UseSandbox: {} {}",
        to_denied_u2.status,
        to_denied_u2.text
    );
}

/// Publishing a sandbox needs what writes of its changes to the cube need:
/// refused where the user may only read, with the sandbox kept.
#[test]
fn a_publish_is_checked_as_writes_to_the_cube() {
    let s = guarded();
    for u in ["u1", "u2"] {
        let made = s.by(u, "POST", "Sandboxes", json!({ "Name": "S", "IncludeInSandboxDimension": false }));
        assert_eq!(made.status, 201, "{}", made.text);
        assert_eq!(
            s.by(u, "POST", concat!("Cubes('C')/", schema_alias!(), ".Update?!sandbox=S"), update("a", "v", 5)).status,
            204
        );
    }
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "READ");
    right(&s, "}CubeSecurity", "C", "G2", "WRITE");
    let refused = s.by("u1", "POST", concat!("Sandboxes('S')/", schema_alias!(), ".Publish"), json!({}));
    assert!(refused.status >= 400 && refused.text.contains("No write access"), "{} {}", refused.status, refused.text);
    let changed =
        |u: &str| s.by(u, "GET", "Sandboxes('S')?$select=ChangedCells", Value::Null).body["ChangedCells"].clone();
    assert_eq!(changed("u1"), 1);
    assert_eq!(s.by("u2", "POST", concat!("Sandboxes('S')/", schema_alias!(), ".Publish"), json!({})).status, 204);
    assert_eq!(changed("u2"), 0);
}

/// A drill process (`}Drill_Detail`, cell drill rule `Detail`) on the small
/// cube, whose run answers with a view of it.
fn drill_process(s: &Server) {
    admin(
        s,
        "POST",
        "Processes",
        json!({
            "Name": "}Drill_Detail",
            "Parameters": [
                { "Name": "cube", "Value": "", "Type": "String" },
                { "Name": "A", "Value": "", "Type": "String" },
                { "Name": "M", "Value": "", "Type": "String" }
            ],
            "PrologProcedure": "IF(ViewExists('C', 'dv') = 1); ViewDestroy('C', 'dv'); ENDIF; ViewCreate('C', 'dv');",
            "EpilogProcedure": "ReturnViewHandle('C', 'dv');"
        }),
    );
    admin(s, "PATCH", "Cubes('C')", json!({ "DrillthroughRules": "['v'] = S: 'Detail';" }));
    admin(s, "POST", concat!("Cubes('C')/", schema_alias!(), ".Update"), update("a", "v", 42));
}

/// A process named for an unbound drill is checked for `}Drill_` by
/// characters, as names are compared (case and spaces aside): names whose
/// seventh byte is inside a character of several bytes are refused (400),
/// not a slice out of the middle of a character (a failure that stopped the
/// server), and the server answers on.
#[test]
fn a_drill_process_name_of_wide_characters_is_refused_cleanly() {
    let s = guarded();
    drill_process(&s);
    for who in ["Admin", "u1"] {
        for name in ["}Dril€x", "ÄÄÄÄx", "}Drill€", "}Drill_"] {
            let r = s.by(
                who,
                "POST",
                "ExecuteCubeDrillthrough",
                json!({ "DrillthroughProcess@odata.bind": format!("Processes('{name}')"), "Parameters": [] }),
            );
            assert_eq!(r.status, 400, "{who} {name}: {}", r.text);
        }
    }
    // (Case and spaces aside, as for every name.)
    let r = s.by(
        "Admin",
        "POST",
        "ExecuteCubeDrillthrough",
        json!({ "DrillthroughProcess@odata.bind": "Processes('} drill_detail')", "Parameters": [] }),
    );
    assert!(r.status < 300, "{} {}", r.status, r.text);
    assert_eq!(s.by("u1", "GET", "Cubes('C')?$select=Name", Value::Null).status, 200);
}

/// What each user gets of a drill, as the reference server answers (probed
/// there with the same model, rights and calls): a drill process is run as
/// any process is, by an administrator or by a user one of whose groups has
/// `READ` on it in `}ProcessSecurity`. Without that cube (A), with it but no
/// entry for the user's groups (B) or with `NONE` (D) no other user drills:
/// the cell shows no drill, its scripts are no content (204), executing one
/// is a resource that is not there (400), the unbound drill, the process's own
/// run and the process itself are not found (404), and so is an ordinary
/// process. `READ` (C) gives all of it. A user of no group reads no cell of
/// a cube under cube security and runs no process.
#[test]
fn both_ways_to_drill_follow_process_security_with_and_without_its_cube() {
    let s = guarded();
    add_user(&s, "u3", &[]);
    drill_process(&s);
    admin(&s, "POST", "Processes", json!({ "Name": "Plain", "PrologProcedure": "x = 1;" }));
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "READ");
    right(&s, "}CubeSecurity", "C", "G2", "READ");
    #[derive(Debug, PartialEq)]
    struct Got {
        mdx: u16,
        has: Option<bool>,
        listed: Option<(u16, Vec<String>)>,
        cell: Option<u16>,
        unbound: u16,
        run: u16,
        get: u16,
        plain: u16,
        processes: Vec<String>,
    }
    let q = json!({ "MDX": "SELECT {[A].[A].[a]} ON 0 FROM [C] WHERE ([M].[M].[v])" });
    let args = json!({ "Parameters": [
        { "Name": "cube", "Value": "C" }, { "Name": "A", "Value": "a" }, { "Name": "M", "Value": "v" }
    ] });
    let got = |who: &str| -> Got {
        let cs = s.by(who, "POST", "ExecuteMDX?$expand=Cells($select=Ordinal,HasDrillthrough)", q.clone());
        let (mut has, mut listed, mut cell) = (None, None, None);
        if let Some(id) = cs.body["ID"].as_str() {
            has = cs.body["Cells"][0]["HasDrillthrough"].as_bool();
            let l = s.by(who, "GET", &format!("Cellsets('{id}')/Cells(0)/DrillthroughScripts"), Value::Null);
            let names = l.body["value"]
                .as_array()
                .map_or(vec![], |v| v.iter().map(|x| x["Name"].as_str().unwrap_or_default().to_string()).collect());
            listed = Some((l.status, names));
            let path = format!("Cellsets('{id}')/Cells(0)/DrillthroughScripts('Detail')/{SCHEMA_ALIAS}.Execute");
            cell = Some(s.by(who, "POST", &path, json!({})).status);
        }
        let mut bound = args.clone();
        bound["DrillthroughProcess@odata.bind"] = json!("Processes('}Drill_Detail')");
        let unbound = s.by(who, "POST", "ExecuteCubeDrillthrough", bound).status;
        let run =
            s.by(who, "POST", &format!("Processes('}}Drill_Detail')/{SCHEMA_ALIAS}.ExecuteWithReturn"), args.clone());
        let get = s.by(who, "GET", "Processes('}Drill_Detail')?$select=Name", Value::Null).status;
        let plain = s.by(who, "POST", &format!("Processes('Plain')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}));
        let all = s.by(who, "GET", "Processes?$select=Name", Value::Null);
        let mut processes: Vec<String> = all.body["value"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["Name"].as_str().map(str::to_string))
            .collect();
        processes.sort();
        Got { mdx: cs.status, has, listed, cell, unbound, run: run.status, get, plain: plain.status, processes }
    };
    let all = || vec!["Plain".to_string(), "}Drill_Detail".to_string()];
    let drills = || Got {
        mdx: 201,
        has: Some(true),
        listed: Some((200, vec!["Detail".to_string()])),
        cell: Some(201),
        unbound: 201,
        run: 201,
        get: 200,
        plain: 201,
        processes: all(),
    };
    let reads_only = || Got {
        mdx: 201,
        has: Some(false),
        listed: Some((204, vec![])),
        cell: Some(400),
        unbound: 404,
        run: 404,
        get: 404,
        plain: 404,
        processes: vec![],
    };
    let no_group = || Got {
        mdx: 400,
        has: None,
        listed: None,
        cell: None,
        unbound: 404,
        run: 404,
        get: 404,
        plain: 404,
        processes: vec![],
    };
    let check = |case: &str, u1: Got| {
        assert_eq!(got("Admin"), drills(), "{case}: Admin");
        assert_eq!(got("u1"), u1, "{case}: u1");
        assert_eq!(got("u2"), reads_only(), "{case}: u2");
        assert_eq!(got("u3"), no_group(), "{case}: u3");
    };
    // (A) No }ProcessSecurity: the administrator only.
    check("A", reads_only());
    // (B) The cube, no entry.
    sec_cube(&s, "}ProcessSecurity", &["}Processes", "}Groups"]);
    check("B", reads_only());
    // (C) READ for G1.
    right(&s, "}ProcessSecurity", "}Drill_Detail", "G1", "READ");
    right(&s, "}ProcessSecurity", "Plain", "G1", "READ");
    check("C", drills());
    // (D) NONE for G1.
    right(&s, "}ProcessSecurity", "}Drill_Detail", "G1", "NONE");
    right(&s, "}ProcessSecurity", "Plain", "G1", "NONE");
    check("D", reads_only());
    // A cell that offers scripts has no other: not found (404), where a cell
    // that offers none is no resource (400, above).
    let cs = s.by("Admin", "POST", "ExecuteMDX", q.clone());
    let id = cs.body["ID"].as_str().unwrap();
    for (method, tail) in [("GET", String::new()), ("POST", format!("/{SCHEMA_ALIAS}.Execute"))] {
        let path = format!("Cellsets('{id}')/Cells(0)/DrillthroughScripts('Nope'){tail}");
        let r = s.by("Admin", method, &path, if method == "POST" { json!({}) } else { Value::Null });
        assert_eq!(r.status, 404, "{method} {path}: {}", r.text);
    }
}

/// A copy of a sandbox for a user who is not there: that user is not found
/// (404), not a capability refused.
#[test]
fn a_sandbox_copied_to_no_user_finds_no_user() {
    let s = guarded();
    let made = s.by("u1", "POST", "Sandboxes", json!({ "Name": "Draft", "IncludeInSandboxDimension": false }));
    assert_eq!(made.status, 201, "{}", made.text);
    let r = s.by("u1", "POST", "Sandboxes('Draft')/saltydb.CopyTo", json!({ "User": "Nobody", "Name": "Copy" }));
    assert_eq!(r.status, 404, "{}", r.text);
    assert!(r.text.contains("Nobody"), "{}", r.text);
    // (A user who is there is copied to.)
    let r = s.by("u1", "POST", "Sandboxes('Draft')/saltydb.CopyTo", json!({ "User": "u2", "Name": "Copy" }));
    assert_eq!(r.status, 204, "{}", r.text);
}

/// A cell's `HasDrillthrough` filters and orders the cells as it shows:
/// true where a drill rule names a process there is, false elsewhere, and
/// as `$filter=HasDrillthrough eq true` and `eq false` (a filter read it as
/// false for every cell while the cell showed true). A path into a cell
/// property is refused, not waited on.
#[test]
fn cells_are_filtered_by_their_drill_as_they_show_it() {
    let s = serve();
    small(&s);
    s.ok(
        "POST",
        "Processes",
        json!({
            "Name": "}Drill_Detail",
            "Parameters": [{ "Name": "cube", "Value": "", "Type": "String" }],
            "EpilogProcedure": "ReturnViewHandle('C', 'dv');"
        }),
    );
    s.ok("PATCH", "Cubes('C')", json!({ "DrillthroughRules": "['v'] = S: 'Detail';" }));
    let cs = s.ok(
        "POST",
        "ExecuteMDX?$expand=Cells($select=Ordinal,HasDrillthrough)",
        json!({ "MDX": "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[A].[A].[a], [A].[A].[b]} ON 1 FROM [C]" }),
    );
    let shown: Vec<bool> =
        cs["Cells"].as_array().unwrap().iter().map(|c| c["HasDrillthrough"].as_bool().unwrap()).collect();
    assert_eq!(shown, [true, false, true, false], "{cs}");
    let id = cs["ID"].as_str().unwrap().to_string();
    let ordinals = |query: &str| -> Vec<u64> {
        let v = s.ok("GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal&{query}"), Value::Null);
        v["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect()
    };
    assert_eq!(ordinals("$filter=HasDrillthrough%20eq%20true"), [0, 2]);
    assert_eq!(ordinals("$filter=HasDrillthrough%20eq%20false"), [1, 3]);
    assert_eq!(ordinals("$filter=HasDrillthrough"), [0, 2]);
    assert_eq!(ordinals("$orderby=HasDrillthrough%20desc"), [0, 2, 1, 3]);
    assert_eq!(ordinals("$orderby=HasDrillthrough"), [1, 3, 0, 2]);
    // The same through the cellset's expansion.
    let v = s.ok(
        "GET",
        &format!("Cellsets('{id}')?$expand=Cells($select=Ordinal;$filter=HasDrillthrough%20eq%20false)"),
        Value::Null,
    );
    assert_eq!(v["Cells"], json!([{ "Ordinal": 1 }, { "Ordinal": 3 }]), "{v}");
    // A path into a cell property names nothing.
    let a = s.get(&format!("Cellsets('{id}')/Cells?$filter=Value/Amount%20eq%201"));
    assert_eq!(a.status, 400, "{}", a.text);
}

/// The model of the control-cube tests: `}CubeSecurity` first, G1 `WRITE`
/// and G2 `READ` on C; then attribute `Cap` of A and `}PickList_C` (the
/// rights written as they are made: see `database::control`), a value in
/// each; then group G3 with user u3 (made after them: nothing written for
/// it), `WRITE` on C; users d (`DataAdmin`) and sa (`SecurityAdmin`).
fn control_model() -> Server {
    let s = guarded();
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "WRITE");
    right(&s, "}CubeSecurity", "C", "G2", "READ");
    admin(&s, "POST", "Dimensions('A')/Hierarchies('A')/ElementAttributes", json!({ "Name": "Cap", "Type": "String" }));
    admin(&s, "POST", "Dimensions", dimension("}PickList", "Value:S", ""));
    admin(&s, "POST", "Cubes", cube("}PickList_C", &["A", "M", "}PickList"]));
    put_as(&s, "Admin", "}ElementAttributes_A", &["a", "Cap"], "capA", 204);
    put_as(&s, "Admin", "}PickList_C", &["a", "v", "Value"], "static:k:l", 204);
    admin(&s, "POST", "Groups", json!({ "Name": "G3" }));
    add_user(&s, "u3", &["G3"]);
    right(&s, "}CubeSecurity", "C", "G3", "WRITE");
    add_user(&s, "d", &["DataAdmin"]);
    add_user(&s, "sa", &["SecurityAdmin"]);
    s
}

/// Writes one cell as `who`, the status it must get.
#[track_caller]
fn put_as(s: &Server, who: &str, cube: &str, tuple: &[&str], v: &str, status: u16) -> Answer {
    let r = s.by(
        who,
        "POST",
        &format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D")),
        json!({ "Cells": [{ "Tuple": tuple }], "Value": v }),
    );
    assert_eq!(r.status, status, "{who} {cube}: {}", r.text);
    r
}

const CONTROL_QUERIES: [(&str, &str); 3] = [
    ("}PickList_C", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [}PickList_C] WHERE ([}PickList].[}PickList].[Value])"),
    ("}ElementAttributes_A", "SELECT {[}ElementAttributes_A].[}ElementAttributes_A].[Cap]} ON 0, {[A].[A].[a]} ON 1 FROM [}ElementAttributes_A]"),
    ("}CubeSecurity", "SELECT {[}Groups].[}Groups].[G1]} ON 0, {[}Cubes].[}Cubes].[C]} ON 1 FROM [}CubeSecurity]"),
];

/// Which control cubes a user reads, the listing, a lookup and a query
/// agreeing on each, with the value and `Updateable` of each one's cell.
fn reads(s: &Server, who: &str) -> Vec<(&'static str, Value, u64)> {
    let listed = names(&s.by(who, "GET", "Cubes?$select=Name", Value::Null).body);
    let mut read = Vec::new();
    for (cube, q) in CONTROL_QUERIES {
        let found = s.by(who, "GET", &format!("Cubes('{}')", cube.replace('}', "%7D")), Value::Null).status;
        let mdx = s.by(who, "POST", "ExecuteMDX?$expand=Cells($select=Value,Updateable)", json!({ "MDX": q }));
        if listed.iter().any(|n| n == cube) {
            assert_eq!((found, mdx.status), (200, 201), "{who} {cube}: {}", mdx.text);
            let c = &mdx.body["Cells"][0];
            read.push((cube, c["Value"].clone(), c["Updateable"].as_u64().unwrap()));
        } else {
            assert_eq!(found, 404, "{who} {cube}");
            assert_eq!((mdx.status, &mdx.body["error"]["code"]), (400, &json!("65")), "{who} {cube}: {}", mdx.text);
        }
    }
    read
}

/// The control cubes a user reads, by name.
fn read_names(s: &Server, who: &str) -> Vec<&'static str> {
    reads(s, who).into_iter().map(|(c, _, _)| c).collect()
}

/// Control cubes are read, as on the reference server, by the groups
/// `}CubeSecurity` gives `READ` on them, the rights written when the cube
/// was made among them: a group made before the attribute cube writes it
/// (G1, G2), one with `WRITE` on C before `}PickList_C` reads it (G1, not
/// G2 with `READ`); a group made after them (G3) has nothing, and without
/// a right (no entry, a blank cell, `NONE`) lists none, finds none (`404`)
/// and queries none (`400`, `65`), names none inside a query of C, and is
/// shown no picklist of C's cells. `READ` given (the cubes are listed in
/// `}Cubes`: no element to add) opens them. Attribute values stay readable
/// without a right, through the elements and by `Properties`. `DataAdmin`
/// writes the picklists and attributes without an entry and reads the
/// security cubes (`Security.SecurityCubesByRights`); `SecurityAdmin`
/// writes the security cubes and lists the others, their values masked.
#[test]
fn control_cubes_are_read_only_by_the_groups_given_a_right() {
    let s = control_model();
    for (cube, group, want) in [
        ("}ElementAttributes_A", "G1", "WRITE"),
        ("}ElementAttributes_A", "G2", "WRITE"),
        ("}ElementAttributes_A", "G3", ""),
        ("}ElementAttributes_A", "DataAdmin", ""),
        ("}PickList_C", "G1", "READ"),
        ("}PickList_C", "G2", ""),
        ("}PickList_C", "G3", ""),
    ] {
        let q = format!("SELECT {{[}}Groups].[}}Groups].[{group}]}} ON 0, {{[}}Cubes].[}}Cubes].[{cube}]}} ON 1 FROM [}}CubeSecurity]");
        assert_eq!(read_as(&s, "Admin", &q).body["Cells"][0]["Value"], want, "{cube} {group}");
    }
    let has_picklist = |who: &str| {
        let r = s.by(
            who,
            "POST",
            "ExecuteMDX?$expand=Cells($select=HasPicklist,PicklistValues)",
            json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]" }),
        );
        assert_eq!(r.status, 201, "{}", r.text);
        r.body["Cells"][0]["HasPicklist"].as_bool().unwrap()
    };
    // The attribute cube named inside a query of C.
    let named = |who: &str| {
        read_as(
            &s,
            who,
            "WITH MEMBER [M].[M].[x] AS [}ElementAttributes_A].([}ElementAttributes_A].[}ElementAttributes_A].[Cap]) \
             SELECT {[M].[M].[x]} ON 0, {[A].[A].[a]} ON 1 FROM [C]",
        )
    };
    let attributes_read = |who: &str| {
        let e = s.by(who, "GET", "Dimensions('A')/Hierarchies('A')/Elements('a')?$select=Attributes", Value::Null);
        assert_eq!(e.body["Attributes"]["Cap"], "capA", "{who}: {}", e.text);
        let q = "WITH MEMBER [M].[M].[x] AS [A].[A].CurrentMember.Properties(\"Cap\") \
                 SELECT {[M].[M].[x]} ON 0, {[A].[A].[a]} ON 1 FROM [C]";
        assert_eq!(read_as(&s, who, q).body["Cells"][0]["Value"], "capA", "{who}");
    };
    // Groups made before the control cubes: what was written then.
    assert_eq!(read_names(&s, "u1"), ["}PickList_C", "}ElementAttributes_A"]);
    assert_eq!(read_names(&s, "u2"), ["}ElementAttributes_A"]);
    assert!(has_picklist("u1"));
    assert_eq!(named("u1").body["Cells"][0]["Value"], "capA");
    attributes_read("u1");
    // A group made after them: nothing until a right is given.
    assert_eq!(read_names(&s, "u3"), Vec::<&str>::new());
    assert!(!has_picklist("u3"));
    let n = named("u3");
    assert_eq!((n.status, &n.body["error"]["code"]), (400, &json!("65")), "{}", n.text);
    attributes_read("u3");
    for level in ["", "NONE", "READ", ""] {
        for cube in ["}PickList_C", "}ElementAttributes_A"] {
            right(&s, "}CubeSecurity", cube, "G3", level);
        }
        let want: &[&str] = if level == "READ" { &["}PickList_C", "}ElementAttributes_A"] } else { &[] };
        assert_eq!(read_names(&s, "u3"), want, "{level:?}");
        assert_eq!(has_picklist("u3"), level == "READ", "{level:?}");
        assert_eq!(named("u3").status, if level == "READ" { 201 } else { 400 }, "{level:?}");
        attributes_read("u3");
    }
    // The administrators of the cubes' content, without an entry.
    let (plain, read_only) = (json!(258), json!(0x1000_0101));
    let d = reads(&s, "d");
    assert_eq!(
        d.iter().map(|(c, v, u)| (*c, v.clone(), json!(u))).collect::<Vec<_>>(),
        [
            ("}PickList_C", json!("static:k:l"), plain.clone()),
            ("}ElementAttributes_A", json!("capA"), plain.clone()),
            ("}CubeSecurity", json!("WRITE"), read_only.clone()),
        ]
    );
    let sa = reads(&s, "sa");
    assert_eq!(
        sa.iter().map(|(c, v, u)| (*c, v.clone(), json!(u))).collect::<Vec<_>>(),
        [
            ("}PickList_C", Value::Null, read_only.clone()),
            ("}ElementAttributes_A", Value::Null, read_only.clone()),
            ("}CubeSecurity", json!("WRITE"), plain.clone()),
        ]
    );
    let e = s.by("sa", "GET", "Dimensions('A')/Hierarchies('A')/Elements('a')?$select=Attributes", Value::Null);
    assert_eq!(e.body["Attributes"]["Cap"], "capA", "{}", e.text);
    // A security administrator whose other group (G3) reads C: C is read
    // masked all the same, as on the reference server, so the attribute
    // cube named in a query of C and its values by `Properties` read
    // empty there; the element still shows its attribute.
    add_user(&s, "sa3", &["SecurityAdmin", "G3"]);
    let n = named("sa3");
    assert_eq!((n.status, &n.body["Cells"][0]["Value"]), (201, &Value::Null), "{}", n.text);
    let e = s.by("sa3", "GET", "Dimensions('A')/Hierarchies('A')/Elements('a')?$select=Attributes", Value::Null);
    assert_eq!(e.body["Attributes"]["Cap"], "capA", "{}", e.text);
    let q = "WITH MEMBER [M].[M].[x] AS [A].[A].CurrentMember.Properties(\"Cap\") \
             SELECT {[M].[M].[x]} ON 0, {[A].[A].[a]} ON 1 FROM [C]";
    assert_eq!(read_as(&s, "sa3", q).body["Cells"][0]["Value"], Value::Null);
    // (Nor the picklists of a control cube read masked.)
    assert!(!has_picklist("sa3"));
    assert_eq!(read_names(&s, "Admin"), ["}PickList_C", "}ElementAttributes_A", "}CubeSecurity"]);
}

/// Control cubes are written as on the reference server: by a group with
/// `WRITE` on them (the right written when an attribute cube is made lets
/// its groups write attributes), by `DataAdmin` without an entry; not with
/// `READ` (`285`, as a string cell read only), nor by `SecurityAdmin`
/// without an entry (`67`), who writes the security cubes; nor by a user
/// who may not read the cube (`404`).
#[test]
fn control_cubes_are_written_by_the_groups_given_write_and_by_data_admin() {
    let s = control_model();
    let attribute = |who: &str| {
        let e = s.by(who, "GET", "Dimensions('A')/Hierarchies('A')/Elements('b')?$select=Attributes", Value::Null);
        e.body["Attributes"]["Cap"].clone()
    };
    put_as(&s, "u1", "}ElementAttributes_A", &["b", "Cap"], "capU", 204);
    assert_eq!(attribute("u1"), "capU");
    // (A cube the user may not read is not found.)
    put_as(&s, "u3", "}ElementAttributes_A", &["b", "Cap"], "capX", 404);
    let r = put_as(&s, "u1", "}PickList_C", &["b", "v", "Value"], "static:x:y", 400);
    assert_eq!(r.body["error"]["code"], "285", "{}", r.text);
    right(&s, "}CubeSecurity", "}PickList_C", "G1", "WRITE");
    put_as(&s, "u1", "}PickList_C", &["b", "v", "Value"], "static:x:y", 204);
    put_as(&s, "d", "}ElementAttributes_A", &["b", "Cap"], "capD", 204);
    put_as(&s, "d", "}PickList_C", &["c", "v", "Value"], "static:d:e", 204);
    assert_eq!(attribute("Admin"), "capD");
    for (cube, tuple) in [("}PickList_C", ["c", "w", "Value"].as_slice()), ("}ElementAttributes_A", &["c", "Cap"])] {
        let r = put_as(&s, "sa", cube, tuple, "static:s:t", 400);
        assert_eq!(r.body["error"]["code"], "67", "{cube}: {}", r.text);
    }
    put_as(&s, "sa", "}CubeSecurity", &["C", "G2"], "WRITE", 204);
}

/// `}Cubes` lists every cube, the control cubes too, as on the reference
/// server: a right is given on one directly, with no element to add, and
/// a control cube deleted leaves the listing.
#[test]
fn cubes_lists_the_control_cubes() {
    let s = control_model();
    let listing = || {
        names(
            &s.by("Admin", "GET", "Dimensions('%7DCubes')/Hierarchies('%7DCubes')/Elements?$select=Name", Value::Null)
                .body,
        )
    };
    let all = listing();
    for c in [
        "C",
        "}ClientGroups",
        "}CubeSecurity",
        "}CubeProperties",
        "}ClientProperties",
        "}PickList_C",
        "}ElementAttributes_A",
    ] {
        assert!(all.iter().any(|n| n == c), "{c} in {all:?}");
    }
    admin(&s, "DELETE", "Cubes('%7DPickList_C')", Value::Null);
    assert!(!listing().iter().any(|n| n == "}PickList_C"));
}

/// A cube deleted takes its cube of picklists with it, as on the reference
/// server (by REST and by a process alike), and leaves `}Cubes` without
/// either: a cube made again with the name gets no picklists, nor the
/// rights written when the old cube's were made.
#[test]
fn a_cube_deleted_takes_its_cube_of_picklists_with_it() {
    let s = control_model();
    let listing = || {
        names(
            &s.by("Admin", "GET", "Dimensions('%7DCubes')/Hierarchies('%7DCubes')/Elements?$select=Name", Value::Null)
                .body,
        )
    };
    admin(&s, "DELETE", "Cubes('C')", Value::Null);
    assert_eq!(s.by("Admin", "GET", "Cubes('%7DPickList_C')", Value::Null).status, 404);
    let all = listing();
    assert!(!all.iter().any(|n| n == "C" || n == "}PickList_C"), "{all:?}");
    admin(&s, "POST", "Cubes", cube("C", &["A", "M"]));
    let r = s.by(
        "Admin",
        "POST",
        "ExecuteMDX?$expand=Cells($select=HasPicklist)",
        json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]" }),
    );
    assert_eq!(r.body["Cells"][0]["HasPicklist"], false, "{}", r.text);
}

/// A cell traced is read as a query reads it, as on the reference server:
/// a control cube read masked is refused (`65`), an element the user may
/// not read is not found (`404`), a cell that cell security hides traces
/// empty.
#[test]
fn a_traced_cell_is_read_as_a_query_reads_it() {
    let s = control_model();
    let trace = |who: &str, cube: &str, tuple: [(&str, &str); 2]| {
        let binds = tuple.map(|(d, e)| format!("Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')"));
        s.by(
            who,
            "POST",
            &format!("Cubes('{}')/{SCHEMA_ALIAS}.TraceCellCalculation", cube.replace('}', "%7D")),
            json!({ "Tuple@odata.bind": binds }),
        )
    };
    let attribute = [("A", "a"), ("}ElementAttributes_A", "Cap")];
    let d = trace("d", "}ElementAttributes_A", attribute);
    assert_eq!((d.status, &d.body["Value"]), (201, &json!("capA")), "{}", d.text);
    let sa = trace("sa", "}ElementAttributes_A", attribute);
    assert_eq!((sa.status, &sa.body["error"]["code"]), (400, &json!("65")), "{}", sa.text);
    for (a, v) in [("a", 5), ("b", 7)] {
        admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update(a, "w", v));
    }
    sec_cube(&s, "}CellSecurity_C", &["A", "M", "}Groups"]);
    admin(
        &s,
        "POST",
        &format!("Cubes('%7DCellSecurity_C')/{SCHEMA_ALIAS}.UpdateCells"),
        json!({ "Updates": [
            { "Tuple": ["a", "w", "G1"], "Value": "NONE" },
            { "Tuple": ["b", "w", "G1"], "Value": "READ" }
        ] }),
    );
    let value = |who: &str, a: &str| {
        let r = trace(who, "C", [("A", a), ("M", "w")]);
        assert_eq!(r.status, 201, "{who} {a}: {}", r.text);
        r.body["Value"].clone()
    };
    assert_eq!(value("u1", "a"), "");
    assert_eq!(value("u1", "b"), 7);
    assert_eq!(value("Admin", "a"), 5);
    sec_cube(&s, "}ElementSecurity_A", &["A", "}Groups"]);
    right(&s, "}ElementSecurity_A", "a", "G1", "READ");
    let r = trace("u1", "C", [("A", "b"), ("M", "w")]);
    assert_eq!(r.status, 404, "{}", r.text);
    assert_eq!(value("u1", "a"), "");
}

/// A deleted user's locks are released with them (as their reservations
/// are), so a user made later under the name has none to unlock (`248`)
/// and the cube takes writes again. (The reference server keeps them, and
/// the new user unlocks them.)
#[test]
fn a_deleted_users_locks_are_released() {
    let s = guarded();
    sec_cube(&s, "}CubeSecurity", &["}Cubes", "}Groups"]);
    right(&s, "}CubeSecurity", "C", "G1", "LOCK");
    let lock = |who: &str, action: &str| {
        let r = s.by(who, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.{action}"), json!({}));
        (r.status, r.code().to_string())
    };
    assert_eq!(lock("u1", "Lock").0, 204);
    let write = || s.by("Admin", "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update("a", "v", 1)).status;
    assert_eq!(write(), 400);
    admin(&s, "DELETE", "Users('u1')", Value::Null);
    assert_eq!(write(), 204);
    add_user(&s, "u1", &["G1"]);
    assert_eq!(lock("u1", "Unlock"), (400, "248".into()));
    assert_eq!(lock("Admin", "Unlock"), (400, "248".into()));
}

/// An element security cube a process makes counts for a user's queries
/// from the moment the process has ended: before it nothing is hidden (no
/// such cube at all), after it only what the process gave is shown.
#[test]
fn element_security_made_by_a_process_counts_at_once() {
    let s = guarded();
    let q = "SELECT {HEAD(FILTER([A].[A].Members, 1 = 1), 2)} ON 0 FROM [C] WHERE ([M].[M].[v])";
    let shown = || {
        let a = read_as(&s, "u1", q);
        assert_eq!(a.status, 201, "{}", a.text);
        let tuples = a.body["Axes"][0]["Tuples"].as_array().unwrap().clone();
        tuples.iter().map(|t| t["Members"][0]["Name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(shown(), ["Tot", "a"]);
    let prolog = "CubeCreate('}ElementSecurity_A', 'A', '}Groups');\n\
                  CellPutS('READ', '}ElementSecurity_A', 'b', 'G1');\n\
                  CellPutS('READ', '}ElementSecurity_A', 'c', 'G1');";
    admin(&s, "POST", "Processes", json!({ "Name": "Secure", "HasSecurityAccess": true, "PrologProcedure": prolog }));
    admin(&s, "POST", &format!("Processes('Secure')/{SCHEMA_ALIAS}.Execute"), json!({}));
    assert_eq!(shown(), ["b", "c"]);
}
