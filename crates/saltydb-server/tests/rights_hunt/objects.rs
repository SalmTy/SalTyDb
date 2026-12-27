//! Locks, reservations, sandboxes, subsets, views, annotations, chores and
//! the model's other changes: whose they are to make, and what a refusal
//! tells of what the user may not see.

use super::kit::*;
use serde_json::{json, Value};

fn element(d: &str, e: &str) -> String {
    format!("{}/Elements('{e}')", hier(d))
}

/// Two answers that differ in the name asked for alone: a hidden thing is
/// not told from one that is not there.
#[track_caller]
fn alike(hidden: (&str, &Answer), missing: (&str, &Answer)) {
    assert!(hidden.1.status >= 400, "{} {}", hidden.1.status, hidden.1.text);
    assert_eq!(hidden.1.status, missing.1.status, "{}\n{}", hidden.1.text, missing.1.text);
    assert_eq!(hidden.1.text.replace(hidden.0, missing.0), missing.1.text);
}

// ----- locks -----

#[test]
fn an_object_is_locked_only_with_the_right_to_lock_it() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.rights("}CubeSecurity", "G1", "C:RESERVE");
    s.rights("}DimensionSecurity", "G1", "A:WRITE");
    s.rights("}DimensionSecurity", "SecurityAdmin", "A:WRITE");
    s.elements("A", "G1", "a:LOCK b:RESERVE");
    let lock = |who: &str, at: &str| s.by(who, "POST", &act(at, "Lock"), Value::Null);
    // (A security administrator sees every element; to lock one is an
    // administrator's, or whoever was given LOCK.)
    for (who, at) in [
        ("u1", "Cubes('C')".to_string()),
        ("u1", "Dimensions('A')".to_string()),
        ("u1", element("A", "b")),
        ("sa", "Cubes('C')".to_string()),
        ("sa", element("A", "a")),
    ] {
        lock(who, &at).refused(400, "64");
    }
    lock("u1", &element("A", "a")).ok();
    s.write(ADMIN, "C", &["a", "v"], 1).refused(400, "149");
    s.write(ADMIN, "C", &["b", "v"], 1).ok();
}

#[test]
fn a_lock_is_released_by_its_holder_or_an_administrator() {
    let s = started();
    s.group("G2");
    s.user("u2", &["G2"]);
    for g in ["G1", "G2"] {
        s.elements("A", g, "a:LOCK b:LOCK");
    }
    for e in ["a", "b"] {
        s.by("u1", "POST", &act(&element("A", e), "Lock"), Value::Null).ok();
        s.by("u2", "POST", &act(&element("A", e), "Unlock"), Value::Null).refused(400, "63");
        s.by("u2", "POST", &act(&element("A", e), "Lock"), Value::Null).refused(400, "63");
    }
    s.by("u1", "POST", &act(&element("A", "a"), "Unlock"), Value::Null).ok();
    s.by(ADMIN, "POST", &act(&element("A", "b"), "Unlock"), Value::Null).ok();
    s.write(ADMIN, "C", &["a", "v"], 1).ok();
}

#[test]
fn a_lock_on_another_hierarchys_element_locks_none_of_its_name() {
    // A consolidation of one name in each of two hierarchies: two elements.
    let s = started();
    let alt = json!({ "Name": "Alt", "Elements": [{ "Name": "Tot", "Type": "Consolidated" }, { "Name": "a" }],
        "Edges": [{ "ParentName": "Tot", "ComponentName": "a" }] });
    s.admin("POST", "Dimensions('A')/Hierarchies", alt);
    let lock = |h: &str| {
        let at = format!("Dimensions('A')/Hierarchies('{h}')/Elements('Tot')");
        s.by(ADMIN, "POST", &act(&at, "Lock"), Value::Null)
    };
    assert_eq!(lock("Alt").status, 400);
    s.write(ADMIN, "C", &["Tot", "v"], "P140").ok();
    lock("A").ok();
    s.write(ADMIN, "C", &["Tot", "v"], "P70").refused(400, "149");
}

#[test]
fn a_locked_dimension_is_not_sorted_nor_added_to() {
    let s = started();
    s.dim("D", "T:C z y", "T>z T>y");
    s.admin("POST", &act("Dimensions('D')", "Lock"), Value::Null);
    let shape = |s: &Server| s.names(ADMIN, &format!("{}/Elements", hier("D")));
    let more = json!({ "Elements": [{ "Name": "z" }, { "Name": "y" }, { "Name": "x" }] });
    s.by(ADMIN, "PATCH", &hier("D"), more).refused(400, "67");
    for change in [
        "DimensionSortOrder('D', 'ByName', 'ASCENDING', 'ByName', 'ASCENDING');",
        "DimensionElementInsert('D', '', 'x', 'N');",
    ] {
        s.unsaved(ADMIN, change);
    }
    assert_eq!(shape(&s), ["T", "z", "y"]);
    s.admin("POST", &act("Dimensions('D')", "Unlock"), Value::Null);
    s.run("DimensionSortOrder('D', 'ByName', 'ASCENDING', 'ByName', 'ASCENDING');");
    assert_ne!(shape(&s), ["T", "z", "y"]);
}

/// A dimension that keeps itself sorted, changed and then locked in one
/// change set: sorted at the end of it, as it was before the lock.
#[test]
fn a_change_set_changes_a_sorted_dimension_and_locks_it() {
    let s = started();
    s.dim("D", "z y", "");
    s.put("}DimensionProperties", &["D", "SORTELEMENTSTYPE"], "ByName");
    s.put("}DimensionProperties", &["D", "SORTELEMENTSSENSE"], "ASCENDING");
    let cookie = s.session(ADMIN, "pw");
    let elements = format!("{}/Elements", hier("D"));
    let lock = act("Dimensions('D')", "Lock");
    let done = s.batch(&cookie, &[("g", "POST", &elements, json!({ "Name": "x" })), ("g", "POST", &lock, json!({}))]);
    assert!(done.iter().all(|(status, _)| *status < 300), "{done:?}");
    assert_eq!(s.names(ADMIN, &elements), ["x", "y", "z"]);
    s.by(ADMIN, "POST", &elements, json!({ "Name": "w" })).refused(400, "67");
}

// ----- data reservations -----

/// [`started`] with a second user `u2` (of `G2`), the cube's reservations
/// in `mode`, and a process `Hold` that any of them may run: `pDo` 1
/// acquires `pAt` for whoever runs it, 2 by force, 0 releases it.
fn reserving(mode: &str) -> Server {
    let s = started();
    s.group("G2");
    s.user("u2", &["G2"]);
    s.put("}CubeProperties", &["C", "DATARESERVATIONMODE"], mode);
    let me = saltydb_ti::compat::CLIENT_USER;
    let code = format!(
        "sMe = {me}();\nIF(pDo = 0);\n  nDone = CubeDataReservationRelease('C', sMe, pAt);\nELSE;\n  \
         nDone = CubeDataReservationAcquire('C', sMe, pDo - 1, pAt);\nENDIF;\nIF(nDone = 0);\n  ProcessQuit;\nENDIF;"
    );
    let parameters =
        json!([{ "Name": "pDo", "Type": "Numeric", "Value": 0 }, { "Name": "pAt", "Type": "String", "Value": "" }]);
    s.admin("POST", "Processes", json!({ "Name": "Hold", "PrologProcedure": code, "Parameters": parameters }));
    for g in ["G1", "G2"] {
        s.rights("}ProcessSecurity", g, "Hold:READ");
    }
    s
}

/// Whether it was done.
fn reserve(s: &Server, who: &str, what: u32, at: &str) -> bool {
    let body = json!({ "Parameters": [{ "Name": "pDo", "Value": what }, { "Name": "pAt", "Value": at }] });
    let r = s.by(who, "POST", &act("Processes('Hold')", "ExecuteWithReturn"), body);
    assert!(r.status < 300, "{}", r.text);
    r.body["ProcessExecuteStatusCode"] == "CompletedSuccessfully"
}

#[test]
fn another_users_reservation_is_released_only_with_the_capability() {
    let s = reserving("ALLOWED");
    s.put("}Capabilities", &["ManageDataReservation", "EXECUTE", "G1"], "DENY");
    assert!(reserve(&s, "u2", 1, "a|"));
    assert!(!reserve(&s, "u1", 0, "a|"), "u1 has none there to release");
    s.write("u1", "C", &["a", "v"], 1).refused(400, "239");
    // Its own it releases.
    assert!(reserve(&s, "u1", 1, "b|") && reserve(&s, "u1", 0, "b|"));
    assert!(reserve(&s, "u2", 0, "a|"));
    s.write("u1", "C", &["a", "v"], 1).ok();
}

#[test]
fn another_users_reservation_is_taken_over_only_with_the_capability() {
    let s = reserving("ALLOWED");
    s.put("}Capabilities", &["DataReservationOverride", "EXECUTE", "G1"], "DENY");
    assert!(reserve(&s, "u2", 1, "a|"));
    assert!(!reserve(&s, "u1", 2, "a|"));
    s.write("u1", "C", &["a", "v"], 1).refused(400, "239");
    s.write("u2", "C", &["a", "v"], 2).ok();
    s.put("}Capabilities", &["DataReservationOverride", "EXECUTE", "G1"], "");
    assert!(reserve(&s, "u1", 2, "a|"));
    s.write("u2", "C", &["a", "v"], 3).refused(400, "239");
}

#[test]
fn a_spread_over_cells_not_all_reserved_is_refused_whole() {
    let s = reserving("REQUIRED");
    assert!(reserve(&s, "u1", 1, "a|"));
    s.write("u1", "C", &["Tot", "v"], "P140").refused(400, "238");
    assert_eq!(s.cell("a", "v"), 10);
    s.write("u1", "C", &["a", "v"], 11).ok();
    assert!(reserve(&s, "u1", 1, "Tot|"));
    s.write("u1", "C", &["Tot", "v"], "P142").ok();
    assert_eq!(s.cell("a", "v"), 22);
}

// ----- sandboxes -----

fn in_sandbox(s: &Server, who: &str, sandbox: &str, a: &str, v: Value) -> Answer {
    let body = json!({ "Cells": [{ "Tuple": [a, "v"] }], "Value": v });
    s.by(who, "POST", &format!("{}?!sandbox={sandbox}", act("Cubes('C')", "Update")), body)
}

/// The value of (a, v) as a user reads it in a sandbox.
fn read_in(s: &Server, who: &str, sandbox: &str, a: &str) -> Value {
    let q = json!({ "MDX": format!("SELECT {{[A].[A].[{a}]}} ON 0 FROM [C] WHERE ([M].[M].[v])") });
    let r = s.by(who, "POST", &format!("ExecuteMDX?!sandbox={sandbox}&$expand=Cells($select=Value)"), q);
    assert_eq!(r.status, 201, "{}", r.text);
    r.body["Cells"][0]["Value"].clone()
}

#[test]
fn a_publish_over_a_reserved_cell_publishes_nothing() {
    let s = reserving("ALLOWED");
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    for (a, v) in [("a", 1), ("b", 2)] {
        in_sandbox(&s, "u1", "mine", a, v.into()).ok();
    }
    assert!(reserve(&s, "u2", 1, "b|"));
    let publish = || s.by("u1", "POST", &act("Sandboxes('mine')", "Publish"), Value::Null);
    publish().refused(400, "239");
    assert_eq!((s.cell("a", "v"), s.cell("b", "v")), (json!(10), json!(20)));
    assert_eq!(read_in(&s, "u1", "mine", "a"), 1, "the sandbox is as it was");
    assert!(reserve(&s, "u2", 0, "b|"));
    publish().ok();
    assert_eq!((s.cell("a", "v"), s.cell("b", "v")), (json!(1), json!(2)));
}

/// A sandbox `ours` of an administrator with `Secretum` changed, shared
/// with `u1`, and one of `u1`'s, `mine`.
fn shared_secretum() -> Server {
    let s = secretum();
    s.admin("POST", "Sandboxes", json!({ "Name": "ours" }));
    let body = json!({ "Cells": [{ "Tuple": ["Secretum", "v"] }], "Value": 6 });
    s.admin("POST", &format!("{}?!sandbox=ours", act("Cubes('D')", "Update")), body);
    s.admin("POST", "Sandboxes('ours')/saltydb.Share", json!({ "Users": ["u1"] }));
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    s
}

#[test]
fn publishing_a_shared_sandbox_names_no_hidden_element() {
    let s = shared_secretum();
    let publish = |who: &str| s.by(who, "POST", &act("Sandboxes('ours')", "Publish"), Value::Null);
    publish("u1").silent_of("Secretum").refused(400, "149");
    let stored = || s.cell_of(ADMIN, "D", &[("P", "Secretum"), ("M", "v")]);
    assert_eq!(stored(), 5);
    publish(ADMIN).ok();
    assert_eq!(stored(), 6);
}

#[test]
fn merging_a_shared_sandbox_names_no_hidden_element() {
    let s = shared_secretum();
    let merge = || {
        let target = json!({ "Target@odata.bind": "Sandboxes('mine')" });
        s.by("u1", "POST", &act("Sandboxes('ours')", "Merge"), target)
    };
    merge().silent_of("Secretum").refused(400, "149");
    s.elements("P", "G1", "Secretum:WRITE");
    merge().ok();
}

#[test]
fn a_shared_sandbox_is_published_with_the_rights_of_who_publishes() {
    let s = started();
    s.elements("A", "G1", "Tot:WRITE a:WRITE b:READ c:WRITE");
    s.admin("POST", "Sandboxes", json!({ "Name": "ours" }));
    for (a, v) in [("a", 1), ("b", 2)] {
        in_sandbox(&s, ADMIN, "ours", a, v.into()).ok();
    }
    s.admin("POST", "Sandboxes('ours')/saltydb.Share", json!({ "Users": ["u1"] }));
    let publish = || s.by("u1", "POST", &act("Sandboxes('ours')", "Publish"), Value::Null);
    publish().refused(400, "149");
    assert_eq!((s.cell("a", "v"), s.cell("b", "v")), (json!(10), json!(20)));
    assert_eq!(read_in(&s, "u1", "ours", "b"), 2);
    // To delete it, or to share it further, is its owner's.
    s.by("u1", "DELETE", "Sandboxes('ours')", Value::Null).refused(404, "278");
    s.elements("A", "G1", "b:WRITE");
    publish().ok();
    assert_eq!((s.cell("a", "v"), s.cell("b", "v")), (json!(1), json!(2)));
}

#[test]
fn a_copy_to_another_user_replaces_none_of_theirs() {
    let s = started();
    s.user("u2", &["G1"]);
    for (who, v) in [("u1", 1), ("u2", 2)] {
        s.by(who, "POST", "Sandboxes", json!({ "Name": "plan" })).ok();
        in_sandbox(&s, who, "plan", "a", v.into()).ok();
    }
    let copy =
        |name: &str| s.by("u1", "POST", "Sandboxes('plan')/saltydb.CopyTo", json!({ "User": "u2", "Name": name }));
    assert_eq!(copy("plan").status, 400);
    assert_eq!(read_in(&s, "u2", "plan", "a"), 2);
    copy("from u1").ok();
    assert_eq!(read_in(&s, "u2", "from%20u1", "a"), 1);
}

#[test]
fn a_sandbox_opens_no_control_cube() {
    let s = started();
    s.attribute("A", "Note", "String");
    s.rights("}CubeSecurity", "G1", "C:WRITE }ElementAttributes_A:READ");
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    let write = |cube: &str, at: [&str; 2], v: Value| {
        let body = json!({ "Cells": [{ "Tuple": at }], "Value": v });
        s.by("u1", "POST", &format!("{}?!sandbox=mine", act(&at_cube(cube), "Update")), body)
    };
    write("}ElementAttributes_A", ["a", "Note"], "mine".into()).refused(400, "285");
    write("}CubeSecurity", ["C", "G1"], "ADMIN".into()).refused(404, "278");
    write("C", ["a", "v"], 1.into()).ok();
    let note = s.get(ADMIN, &format!("{}?$select=Attributes/Note", element("A", "a")));
    assert_eq!(note.body["Attributes"]["Note"], Value::Null, "{}", note.text);
    assert_eq!(s.cell("a", "v"), 10);
}

// ----- subsets -----

#[test]
fn a_static_copy_of_a_public_subset_lists_what_its_maker_reads() {
    let s = c_hidden();
    let subsets = format!("{}/Subsets", hier("A"));
    s.admin("POST", &subsets, json!({ "Name": "all", "Expression": "{[A].[A].Members}" }));
    let copy = json!({ "Name": "mine", "MakePrivate": true, "MakeStatic": true });
    s.by("u1", "POST", &act(&format!("{subsets}('all')"), "SaveAs"), copy).ok();
    let mine = format!("{}/PrivateSubsets('mine')/Elements", hier("A"));
    // What is not in it is not found, whether or not there is such an
    // element.
    let take = |e: &str| s.by("u1", "DELETE", &format!("{mine}('{e}')/$ref"), Value::Null);
    take("c").refused(404, "278");
    take("a").ok();
    assert_eq!(s.names("u1", &mine), ["Tot", "b"]);
    // Shown the element later, the user has not had it in the list.
    s.elements("A", "G1", "c:READ");
    assert_eq!(s.names("u1", &mine), ["Tot", "b"]);
}

#[test]
fn a_public_subset_tells_no_hidden_element_to_who_may_not_change_it() {
    let s = c_hidden();
    let subsets = format!("{}/Subsets", hier("A"));
    s.admin("POST", &subsets, json!({ "Name": "some", "Elements@odata.bind": bind(&[("A", "a"), ("A", "c")]) }));
    s.admin("POST", &subsets, json!({ "Name": "all", "Expression": "{[A].[A].Members}" }));
    for subset in ["some", "all"] {
        let take = |who: &str, e: &str| {
            s.by(who, "DELETE", &format!("{subsets}('{subset}')/Elements('{e}')/$ref"), Value::Null)
        };
        alike(("'c'", &take("u1", "c")), ("'nope'", &take("u1", "nope")));
        take(ADMIN, "c").ok();
    }
}

#[test]
fn a_public_subset_is_replaced_by_no_ones_copy_of_another() {
    let s = started();
    let subsets = format!("{}/Subsets", hier("A"));
    for (name, e) in [("one", "a"), ("two", "b")] {
        s.admin("POST", &subsets, json!({ "Name": name, "Elements@odata.bind": bind(&[("A", e)]) }));
    }
    let save = |private: bool| {
        let body = json!({ "Name": "two", "MakePrivate": private });
        s.by("u1", "POST", &act(&format!("{subsets}('one')"), "SaveAs"), body)
    };
    save(false).refused(400, "63");
    let refs = json!([{ "@odata.id": bind(&[("A", "c")])[0] }]);
    s.by("u1", "PUT", &format!("{subsets}('two')/Elements/$ref"), refs).refused(400, "63");
    assert_eq!(s.names(ADMIN, &format!("{subsets}('two')/Elements")), ["b"]);
    save(true).ok();
    assert_eq!(s.names("u1", &format!("{}/PrivateSubsets('two')/Elements", hier("A"))), ["a"]);
}

// ----- the model -----

#[test]
fn a_change_of_the_model_tells_no_hidden_element_to_who_may_not_make_it() {
    let s = c_hidden();
    let try_with = |who: &str, e: &str| -> Vec<Answer> {
        let bound = json!({ "Element@odata.bind": bind(&[("A", e)])[0] });
        vec![
            s.by(who, "POST", &act(&hier("A"), "SetElement"), bound.clone()),
            s.by(who, "POST", &act(&element("A", "Tot"), "SetComponent"), bound),
            s.by(who, "POST", &format!("{}/Edges", hier("A")), json!({ "ParentName": "Tot", "ComponentName": e })),
        ]
    };
    for (hidden, missing) in try_with("u1", "c").iter().zip(try_with("u1", "nope")) {
        alike(("'c'", hidden), ("'nope'", &missing));
    }
    let made = try_with(ADMIN, "c");
    assert_eq!((made[0].status, made[1].status), (204, 204), "{} {}", made[0].text, made[1].text);
}

#[test]
fn a_refused_copy_of_a_dimension_deletes_nothing() {
    let s = started();
    s.dim("D", "z y", "");
    let copy = |who: &str, at: &str, name: &str| {
        s.by(who, "POST", &act(at, "SaveAs"), json!({ "Name": name, "Overwrite": true }))
    };
    copy("u1", "Dimensions('A')", "D").refused(400, "63");
    copy("u1", &hier("A"), "Alt").refused(400, "63");
    assert_eq!(s.names(ADMIN, &format!("{}/Elements", hier("D"))), ["z", "y"]);
    copy(ADMIN, "Dimensions('A')", "D").ok();
    assert_eq!(s.names(ADMIN, &format!("{}/Elements", hier("D"))), ["Tot", "a", "b", "c"]);
}

#[test]
fn a_cubes_change_refused_in_part_is_refused_whole() {
    let s = started();
    s.rights("}CubeSecurity", "G1", "C:WRITE }CubeProperties:WRITE");
    let measures = || {
        let r = s.get(ADMIN, "Cubes('C')/MeasuresDimension");
        r.body["Name"].clone()
    };
    let patch = |body: Value| s.by("u1", "PATCH", "Cubes('C')", body);
    patch(json!({ "MeasuresDimension@odata.bind": "Dimensions('A')", "Rules": "" })).refused(400, "63");
    assert_eq!(measures(), "M");
    // (The property alone is a cell of a cube u1 writes.)
    patch(json!({ "MeasuresDimension@odata.bind": "Dimensions('A')" })).ok();
    assert_eq!(measures(), "A");
}

// ----- annotations -----

#[test]
fn a_security_administrator_reads_and_writes_no_note_of_a_masked_cube() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.rights("}CubeSecurity", "G1", "C:READ");
    let made = s.admin("POST", "Annotations", note("ten, up from nine", &[("A", "a"), ("M", "v")]));
    let id = made.body["ID"].as_str().unwrap().to_string();
    for path in ["Annotations".to_string(), "Cubes('C')/Annotations".to_string(), format!("Annotations('{id}')")] {
        s.get("sa", &path).silent_of("ten, up");
        assert!(s.get("u1", &path).text.contains("ten, up"), "{path}");
    }
    let mine = s.by("sa", "POST", "Annotations", note("mine", &[("A", "a"), ("M", "v")]));
    assert_eq!(mine.status, 400, "{}", mine.text);
    let at = format!("Annotations('{id}')");
    s.by("sa", "PATCH", &at, json!({ "Text": "x" })).refused(400, "248");
    s.by("sa", "DELETE", &at, Value::Null).refused(400, "248");
    s.by("u1", "PATCH", &at, json!({ "Text": "eleven" })).ok();
}

#[test]
fn notes_on_cells_hidden_later_are_nowhere() {
    let s = started();
    let ids: Vec<String> = ["a", "b"]
        .iter()
        .map(|a| {
            let r = s.by("u1", "POST", "Annotations", note(&format!("on {a}"), &[("A", a), ("M", "v")]));
            r.ok().body["ID"].as_str().unwrap().to_string()
        })
        .collect();
    s.cells("G1", &[("a", "v", "NONE")]);
    let at = |i: usize| format!("Annotations('{}')", ids[i]);
    s.get("u1", "Annotations").silent_of("on a");
    assert_eq!(s.get("u1", "Annotations/$count").text, "1");
    assert_eq!(s.get("u1", "Annotations/$count?$filter=contains(Text,'on%20a')").text, "0");
    s.by("u1", "PATCH", &at(0), json!({ "Text": "x" })).refused(400, "248");
    s.by("u1", "DELETE", &at(0), Value::Null).refused(400, "248");
    assert_eq!(s.get(ADMIN, &at(0)).body["Text"], "on a");
    s.by("u1", "DELETE", &at(1), Value::Null).ok();
}

#[test]
fn a_list_of_notes_with_one_on_a_hidden_cell_makes_none() {
    let s = started();
    s.cells("G1", &[("b", "v", "NONE")]);
    let list =
        |second: &str| json!([note("one", &[("A", "a"), ("M", "v")]), note("two", &[("A", second), ("M", "v")])]);
    s.by("u1", "POST", "Annotations", list("b")).refused(400, "149");
    assert_eq!(s.get(ADMIN, "Annotations/$count").text, "0");
    s.by("u1", "POST", "Annotations", list("c")).ok();
    assert_eq!(s.get(ADMIN, "Annotations/$count").text, "2");
}

// ----- processes and chores -----

/// A chore `Nightly` of one process `LoadPay`, whose code and defaults say
/// `hush`, `G1` with READ on the chore.
fn with_chore() -> Server {
    let s = started();
    let parameters = json!([{ "Name": "pKey", "Type": "String", "Value": "hush" }]);
    s.admin(
        "POST",
        "Processes",
        json!({ "Name": "LoadPay", "PrologProcedure": "s = 'hush';", "Parameters": parameters }),
    );
    s.admin(
        "POST",
        "Chores",
        json!({ "Name": "Nightly", "StartTime": "2031-01-01T00:00:00Z", "Frequency": "P1DT00H00M00S", "Active": false,
            "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('LoadPay')", "Parameters": [] }] }),
    );
    s.rights("}ChoreSecurity", "G1", "Nightly:READ");
    s
}

#[test]
fn a_chores_task_shows_no_process_hidden_from_its_reader() {
    let s = with_chore();
    let read = ["Chores?$expand=Tasks($expand=Process)", "Chores('Nightly')?$expand=Tasks($expand=*)"];
    s.get("u1", "Processes('LoadPay')").refused(404, "278");
    for path in read {
        let r = s.get("u1", path);
        r.ok().silent_of("hush").silent_of("pKey");
        assert!(r.text.contains("Nightly"), "{}", r.text);
    }
    s.rights("}ProcessSecurity", "G1", "LoadPay:READ");
    for path in read {
        assert!(s.get("u1", path).text.contains("LoadPay"), "{path}");
    }
}

#[test]
fn a_chore_is_changed_by_administrators_alone() {
    let s = with_chore();
    s.user("da", &["DataAdmin"]);
    s.rights("}ChoreSecurity", "G1", "Nightly:READ");
    let before = s.get(ADMIN, "Chores('Nightly')?$expand=Tasks").text;
    for who in ["u1", "da"] {
        for (method, path, body) in [
            ("PATCH", "Chores('Nightly')".to_string(), json!({ "Active": true })),
            ("DELETE", "Chores('Nightly')".to_string(), Value::Null),
            ("DELETE", "Chores('Nightly')/Tasks(0)".to_string(), Value::Null),
            ("POST", act("Chores('Nightly')", "Activate"), Value::Null),
        ] {
            let r = s.by(who, method, &path, body);
            assert!((400..500).contains(&r.status), "{who} {method} {path}: {} {}", r.status, r.text);
        }
    }
    assert_eq!(s.get(ADMIN, "Chores('Nightly')?$expand=Tasks").text, before);
    s.by("u1", "POST", &act("Chores('Nightly')", "Execute"), Value::Null).ok();
    s.admin("POST", &act("Chores('Nightly')", "Activate"), Value::Null);
}

#[test]
fn a_processs_error_logs_are_an_administrators_by_either_road() {
    let s = started();
    s.admin("POST", "Processes", json!({ "Name": "P", "PrologProcedure": "x = CellGetN('Nowhere', 'a');" }));
    s.rights("}ProcessSecurity", "G1", "P:READ");
    s.by(ADMIN, "POST", &act("Processes('P')", "ExecuteWithReturn"), json!({}));
    let expanded = |who: &str| s.get(who, "Processes('P')?$expand=ErrorLogs($select=Timestamp)");
    assert_eq!(expanded(ADMIN).ok().body["ErrorLogs"].as_array().map(Vec::len), Some(1), "one run failed");
    s.get("u1", "Processes('P')/ErrorLogs").refused(400, "63");
    let r = expanded("u1");
    assert!(r.body["ErrorLogs"].as_array().is_none_or(Vec::is_empty), "{}", r.text);
    s.get("u1", "Processes('P')").ok();
}

// ----- actions of a cube -----

#[test]
fn a_cubes_actions_find_a_hidden_element_no_more_than_a_missing_one() {
    let s = c_hidden();
    let ask = |action: &str, e: &str| s.by("u1", "POST", &act("Cubes('C')", action), json!({ "Tuple": [e, "v"] }));
    for action in ["TraceCellCalculation", "TraceFeeders", "CheckFeeders"] {
        alike(("'c'", &ask(action, "c")), ("'nope'", &ask(action, "nope")));
        ask(action, "a").ok();
    }
}

#[test]
fn an_alias_of_a_hidden_element_is_not_answered_with_its_name() {
    let s = started();
    s.dim("P", "All:C north Secretum", "All>north All>Secretum");
    s.cube("D", &["P", "M"]);
    s.attribute("P", "Code", "Alias");
    s.put("}ElementAttributes_P", &["Secretum", "Code"], "P77");
    s.put("}ElementAttributes_P", &["north", "Code"], "P01");
    s.elements("P", "G1", "All:WRITE north:WRITE");
    s.write("u1", "D", &["P77", "v"], 1).silent_of("Secretum").refused(404, "278");
    s.by("u1", "POST", &act("Cubes('D')", "TraceCellCalculation"), json!({ "Tuple": ["P77", "v"] }))
        .silent_of("Secretum")
        .refused(404, "278");
    s.write("u1", "D", &["P01", "v"], 1).ok();
}

#[test]
fn a_rules_check_tells_nothing_of_a_hidden_cube_or_element() {
    let s = c_hidden();
    s.cube("Pay", &["A", "M"]);
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    let check =
        |who: &str, rules: String| s.by(who, "POST", &act("Cubes('C')", "CheckRules"), json!({ "Rules": rules }));
    let lookup = |cube: &str| format!("['w'] = N: DB('{cube}', !A, 'v');");
    let area = |e: &str| format!("['{e}'] = N: 1;");
    for (hidden, missing) in [(lookup("Pay"), lookup("Nope")), (area("c"), area("nope"))] {
        let (h, m) = (check("u1", hidden), check("u1", missing));
        assert_eq!((h.status, h.text.replace("Pay", "Nope").replace("'c'", "'nope'")), (m.status, m.text));
    }
    let areas =
        |who: &str, e: &str| s.by(who, "POST", "Cubes('C')/saltydb.CalculatedAreas", json!({ "Rules": area(e) }));
    let (h, m) = (areas("u1", "c"), areas("u1", "nope"));
    assert_eq!((h.status, h.text.replace("\"c\"", "\"nope\"")), (m.status, m.text));
    // Whoever may change the rules is told all of it.
    assert_eq!(check(ADMIN, area("c")).ok().body["value"], json!([]));
    assert!(areas(ADMIN, "c").ok().text.contains("\"c\""));
}

// ----- views -----

/// A native view of cube `C` with a title over every member of `A`, an
/// element of it selected.
fn titled(name: &str, selected: &str) -> Value {
    let all = |d: &str| json!({ "Subset": { "Hierarchy@odata.bind": hier(d), "Expression": format!("{{[{d}].[{d}].Members}}") } });
    let mut title = all("A");
    title["Selected@odata.bind"] = bind(&[("A", selected)])[0].clone();
    let kind = format!("#{}.NativeView", saltydb_server::compat::TYPE_NAMESPACE);
    json!({ "@odata.type": kind, "Name": name, "Columns": [all("M")], "Rows": [], "Titles": [title] })
}

#[test]
fn a_views_title_shows_no_hidden_element_selected() {
    let s = c_hidden();
    s.attribute("A", "Note", "String");
    s.put("}ElementAttributes_A", &["c", "Note"], "hush");
    s.admin("POST", "Cubes('C')/Views", titled("On c", "c"));
    s.admin("POST", "Cubes('C')/Views", titled("On b", "b"));
    let shown = |who: &str, view: &str| {
        let r = s.get(who, &format!("Cubes('C')/Views('{view}')/Titles?$expand=Selected"));
        assert_eq!(r.status, 200, "{}", r.text);
        r.body["value"][0]["Selected"]["Name"].clone()
    };
    assert_eq!(shown(ADMIN, "On c"), "c");
    assert_eq!(shown("u1", "On b"), "b");
    // Run, the view stands at the first element the user reads: so it says.
    assert_ne!(shown("u1", "On c"), "c");
    s.get("u1", "Cubes('C')/Views('On c')/Titles?$expand=Selected").silent_of("hush");
}

#[test]
fn a_private_view_on_a_hidden_element_shows_none_of_its_cells() {
    let s = c_hidden();
    s.attribute("A", "Note", "String");
    s.put("}ElementAttributes_A", &["c", "Note"], "hush");
    let run = |name: &str| {
        let path = act(&format!("Cubes('C')/PrivateViews('{name}')"), "Execute");
        s.by("u1", "POST", &format!("{path}?$expand=Cells($select=Value)"), Value::Null)
    };
    // (Whether it is made is the compatibility table's: what it shows is not.)
    s.by("u1", "POST", "Cubes('C')/PrivateViews", titled("guess", "c"));
    s.get("u1", "Cubes('C')/PrivateViews?$expand=*").silent_of("hush");
    let r = run("guess");
    assert!(!r.body["Cells"].as_array().is_some_and(|c| c.iter().any(|c| c["Value"] == 40)), "{}", r.text);
    s.by("u1", "POST", "Cubes('C')/PrivateViews", titled("known", "b")).ok();
    let r = run("known");
    assert!(r.ok().body["Cells"].as_array().unwrap().iter().any(|c| c["Value"] == 20), "{}", r.text);
}

/// What reservations and locks hold is worked out for a request, not for
/// each value of it. (Tests beside this one count too: far fewer than the
/// values written here.)
#[test]
fn reservations_and_locks_are_looked_at_once_a_request() {
    use std::sync::atomic::Ordering;
    const VALUES: u64 = 3000;
    let s = reserving("ALLOWED");
    assert!(reserve(&s, "u2", 1, "c|"));
    let id = s.cellset("u1", "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a]} ON 1 FROM [C]");
    let at = [["Dimensions('A')/Hierarchies('A')/Elements('a')", "Dimensions('M')/Hierarchies('M')/Elements('v')"]];
    let counted = |who: &str, method: &str, path: &str, body: serde_json::Value| {
        let now = || {
            (
                saltydb_core::reservation::CHECKERS_MADE.load(Ordering::Relaxed),
                saltydb_core::database::LOCKS_WALKED.load(Ordering::Relaxed),
            )
        };
        let before = now();
        s.by(who, method, path, body).ok();
        let after = now();
        assert!(after.0 - before.0 < VALUES / 2, "{path}: reservations resolved {} times", after.0 - before.0);
        assert!(after.1 - before.1 < VALUES / 2, "{path}: locks walked {} times", after.1 - before.1);
    };
    let list = |one: serde_json::Value| serde_json::Value::Array(vec![one; VALUES as usize]);
    let update = |value: serde_json::Value| json!({ "Tuple@odata.bind": at[0], "Value": value });
    let cells = format!("Cellsets('{id}')/Cells");
    let cube = act("Cubes('C')", "UpdateCells");
    let element = format!("{}/Elements('b')", hier("A"));
    s.admin("POST", &act(&element, "Lock"), Value::Null);
    counted("u1", "PATCH", &cells, list(json!({ "Ordinal": 0, "Value": 7 })));
    counted("u1", "POST", &cube, json!({ "Updates": list(update(json!("P9"))) }));
    counted(ADMIN, "POST", &cube, json!({ "Updates": list(update(json!("P9"))) }));
    assert_eq!(s.cell("a", "v"), 9);
    // And they are looked at.
    s.write("u1", "C", &["c", "v"], 1).refused(400, "239");
    s.write("u1", "C", &["Tot", "v"], "P9").refused(400, "239");
}
