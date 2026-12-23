//! Requests as clients written for the reference server send them: shapes
//! a scripting client's library was seen to send, each answered as it reads
//! the answer. Expected values are worked out by hand.

use saltydb_server::compat::SCHEMA_ALIAS;

use crate::*;

/// A read as the client asks: without the annotations.
#[track_caller]
fn plain(s: &Server, path: &str) -> Value {
    let a = s.send("GET", path, &[("Accept", "application/json;odata.metadata=none,text/plain")], &Value::Null);
    assert!(a.status < 300, "{path}: {} {}", a.status, a.text);
    a.body
}

/// The names of a listing, sorted.
fn sorted(v: &Value) -> Vec<String> {
    let mut n = names(v);
    n.sort();
    n
}

/// A process result expanded with `*` says its error log's file, as one
/// expanded by name does: null after a clean run, the file after one with
/// errors. Not expanded, it is left out.
#[test]
fn a_process_result_expanded_with_a_star_names_its_error_log() {
    let s = serve();
    small(&s);
    runs::process(&s, "Clean", "x = 1;");
    runs::process(&s, "Minor", "CellPutN(1, 'C', 'ghost', 'v');");
    let run = |name: &str, query: &str| {
        s.ok("POST", &format!("Processes('{name}')/{SCHEMA_ALIAS}.ExecuteWithReturn{query}"), json!({}))
    };
    let clean = run("Clean", "?$expand=*");
    assert_eq!(clean["ProcessExecuteStatusCode"], "CompletedSuccessfully");
    assert_eq!(clean.as_object().unwrap().get("ErrorLogFile"), Some(&Value::Null), "{clean}");
    let minor = run("Minor", "?$expand=*");
    let file = minor["ErrorLogFile"]["Filename"].as_str().unwrap_or_else(|| panic!("{minor}"));
    assert!(s.get(&format!("ErrorLogFiles('{file}')/Content")).text.contains("ghost"));
    // (The unbound call, as a client that sends the process itself.)
    let unbound = s.ok(
        "POST",
        "ExecuteProcessWithReturn?$expand=*",
        json!({ "Process": { "Name": "", "PrologProcedure": "y = 2;" } }),
    );
    assert_eq!(unbound.as_object().unwrap().get("ErrorLogFile"), Some(&Value::Null), "{unbound}");
    assert!(run("Clean", "").as_object().unwrap().get("ErrorLogFile").is_none());
}

/// `replace(text, from, to)` in a filter: every occurrence, as written.
/// A name is found whatever its spaces (how a client looks an object up).
#[test]
fn a_filter_replaces_text() {
    let s = serve();
    s.ok("POST", "Dimensions", dimension("Glim Fen", "ab c", ""));
    s.ok("POST", "Dimensions", dimension("Glimfen2", "x", ""));
    let list = |filter: &str| sorted(&s.ok("GET", &format!("Dimensions?$select=Name&$filter={filter}"), Value::Null));
    assert_eq!(list("tolower(replace(Name, ' ', '')) eq 'glimfen'"), ["Glim Fen"]);
    assert_eq!(list("replace(Name, 'Glim', 'x') eq 'xfen2'"), ["Glimfen2"]);
    // Every occurrence; the case counts; nothing to find changes nothing.
    assert_eq!(list("replace(Name, 'e', 'ee') eq 'Glim Feen'"), ["Glim Fen"]);
    assert_eq!(list("replace(Name, 'g', '') eq 'lim Fen'"), Vec::<String>::new());
    assert_eq!(list("replace(Name, '', 'q') eq 'Glim Fen'"), ["Glim Fen"]);
    let elements = "Dimensions('Glim Fen')/Hierarchies('Glim Fen')/Elements?$select=Name&$filter=";
    assert_eq!(names(&s.ok("GET", &format!("{elements}replace(Name, 'ab', '') eq ''"), Value::Null)), ["ab"]);
    // Its arguments are counted.
    let a = s.get("Dimensions?$filter=replace(Name, 'a') eq 'b'");
    assert_eq!(
        (a.status, a.body["error"]["message"].as_str()),
        (400, Some("Incorrect number of parameters specified to function replace."))
    );
}

/// `$count` named alone asks for the count, as `$count=true` does.
#[test]
fn a_count_named_alone_is_asked_for() {
    let s = serve();
    small(&s);
    for query in ["Dimensions?$select=Name&$top=0&$count", "Dimensions?$count&$top=0", "Dimensions?$top=0&$count=true"]
    {
        let v = s.ok("GET", query, Value::Null);
        assert_eq!((&v["@odata.count"], &v["value"]), (&json!(2), &json!([])), "{query}: {v}");
    }
    let v = s.ok("GET", "Dimensions?$top=0&$count=false", Value::Null);
    assert!(v.get("@odata.count").is_none(), "{v}");
    assert_eq!(s.get("Dimensions?$count=yes").status, 400);
}

/// A subset read with `Alias` selected (as a client reads every subset)
/// is answered; its alias is not kept and reads empty.
#[test]
fn a_subset_is_read_with_its_alias_selected() {
    let s = serve();
    small(&s);
    let subsets = "Dimensions('A')/Hierarchies('A')/Subsets";
    s.ok(
        "POST",
        subsets,
        json!({ "Name": "Pick", "Elements@odata.bind": ["Dimensions('A')/Hierarchies('A')/Elements('b')"] }),
    );
    let query = "?$expand=Hierarchy($select=Dimension,Name),Elements($select=Name)&$select=*,Alias";
    let v = s.ok("GET", &format!("{subsets}('Pick'){query}"), Value::Null);
    assert_eq!((&v["Name"], &v["Alias"], &v["Elements"][0]["Name"]), (&json!("Pick"), &json!(""), &json!("b")), "{v}");
    assert_eq!(v["Hierarchy"]["Name"], "A");
    assert_eq!(s.ok("GET", &format!("{subsets}('Pick')?$select=Name,Alias"), Value::Null)["Alias"], "");
    assert!(s.ok("GET", &format!("{subsets}('Pick')"), Value::Null).get("Alias").is_none());
    // A property a subset does not have is still refused.
    let a = s.get(&format!("{subsets}('Pick')?$select=Name,Colour"));
    assert_eq!(a.status, 400, "{}", a.text);
}

/// Elements, edges and attributes posted as lists are made, in the order
/// given; a list with one entry that cannot be made makes none of it.
#[test]
fn elements_edges_and_attributes_are_posted_as_lists() {
    let s = serve();
    s.ok("POST", "Dimensions", dimension("D", "first", ""));
    let h = "Dimensions('D')/Hierarchies('D')";
    let a = s.post(
        &format!("{h}/Elements"),
        json!([{ "Name": "Top", "Type": "Consolidated" }, { "Name": "n1" }, { "Name": "t1", "Type": "String" }]),
    );
    assert_eq!(a.status, 201, "{}", a.text);
    assert_eq!(names(&a.body), ["Top", "n1", "t1"]);
    assert_eq!(a.body["value"][0]["Type"], "Consolidated");
    let a = s.post(
        &format!("{h}/Edges"),
        json!([
            { "ParentName": "Top", "ComponentName": "first", "Weight": 1 },
            { "ParentName": "Top", "ComponentName": "n1", "Weight": -2 },
        ]),
    );
    assert_eq!(a.status, 201, "{}", a.text);
    let edges = s.ok("GET", &format!("{h}/Edges?$select=ParentName,ComponentName,Weight"), Value::Null);
    assert_eq!(
        edges["value"],
        json!([
            { "ParentName": "Top", "ComponentName": "first", "Weight": 1 },
            { "ParentName": "Top", "ComponentName": "n1", "Weight": -2 },
        ])
    );
    let a = s.post(
        &format!("{h}/ElementAttributes"),
        json!([{ "Name": "Shade", "Type": "String" }, { "Name": "Rank", "Type": "Numeric" }, { "Name": "Tag", "Type": "Alias" }]),
    );
    assert_eq!(a.status, 201, "{}", a.text);
    let attributes = s.ok("GET", &format!("{h}/ElementAttributes?$select=Name,Type"), Value::Null);
    assert_eq!(
        attributes["value"],
        json!([
            { "Name": "Shade", "Type": "String" },
            { "Name": "Rank", "Type": "Numeric" },
            { "Name": "Tag", "Type": "Alias" },
        ])
    );
    // All or none: the second entry names an element there is already.
    let a = s.post(&format!("{h}/Elements"), json!([{ "Name": "n2" }, { "Name": "n1" }]));
    assert_eq!(a.status, 400, "{}", a.text);
    let a = s.post(
        &format!("{h}/Edges"),
        json!([{ "ParentName": "Top", "ComponentName": "t1" }, { "ParentName": "Top", "ComponentName": "ghost" }]),
    );
    assert_eq!(a.status, 400, "{}", a.text);
    assert_eq!(s.post(&format!("{h}/Elements"), json!([{ "Name": "n3" }, 5])).status, 400);
    let elements = s.ok("GET", &format!("{h}/Elements?$select=Name"), Value::Null);
    assert_eq!(names(&elements), ["first", "Top", "n1", "t1"]);
    assert_eq!(
        s.ok("GET", &format!("{h}/Edges?$select=ParentName"), Value::Null)["value"].as_array().unwrap().len(),
        2
    );
    // An empty list makes nothing; one entry alone is still an entity.
    assert_eq!(s.post(&format!("{h}/Elements"), json!([])).body["value"], json!([]));
    assert_eq!(s.ok("POST", &format!("{h}/Elements"), json!({ "Name": "n4" }))["Name"], "n4");
}

/// An attribute whose name has spaces is selected with or without them
/// (`Attributes/NetWeight` of "Net Weight"), and answered under its own
/// name: with its value, or null where the element has none.
#[test]
fn an_attribute_is_selected_whatever_its_spaces() {
    let s = serve();
    s.ok("POST", "Dimensions", dimension("D", "e1 e2", ""));
    let h = "Dimensions('D')/Hierarchies('D')";
    s.ok("POST", &format!("{h}/ElementAttributes"), json!({ "Name": "Net Weight", "Type": "String" }));
    s.ok(
        "POST",
        &format!("Cubes('}}ElementAttributes_D')/{SCHEMA_ALIAS}.Update"),
        json!({ "Cells": [{ "Tuple": ["e1", "Net Weight"] }], "Value": "heavy" }),
    );
    for select in ["Attributes/NetWeight", "Attributes/Net Weight", "Attributes/netweight"] {
        let v = plain(&s, &format!("{h}/Elements?$select=Name,{select}"));
        assert_eq!(
            v["value"],
            json!([
                { "Name": "e1", "Attributes": { "Net Weight": "heavy" } },
                { "Name": "e2", "Attributes": { "Net Weight": null } },
            ]),
            "{select}"
        );
    }
    // An attribute the dimension does not have is left out, as before.
    let v = s.ok("GET", &format!("{h}/Elements('e1')?$select=Name,Attributes/Ghost"), Value::Null);
    assert_eq!(v["Attributes"], json!({}), "{v}");
}

/// The answer to a request sent to be worked on meanwhile, fetched as the
/// client asks (`Accept` of JSON) until it is there.
fn fetched(s: &Server, method: &str, path: &str) -> Answer {
    let started = s.send(method, path, &[("Prefer", "respond-async")], &Value::Null);
    assert_eq!(started.status, 202, "{}", started.text);
    let location = started.header("Location").expect("where the result is").to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let a =
            s.send("GET", &location, &[("Accept", "application/json;odata.metadata=none,text/plain")], &Value::Null);
        if a.status != 202 {
            return a;
        }
        assert!(std::time::Instant::now() < deadline, "the request never finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The result of a request that succeeded without content is fetched with
/// `200`, as any result is: a client that waits for `200` or `201` would
/// wait for ever on `204`. How the request ended is in `AsyncResult`, for
/// one that failed too (the client reads the status out of it).
#[test]
fn a_result_without_content_is_fetched_with_200() {
    let s = serve();
    small(&s);
    s.ok("POST", "Dimensions", dimension("Spare", "x", ""));
    let a = fetched(&s, "DELETE", "Dimensions('Spare')");
    assert_eq!((a.status, a.text.as_str()), (200, ""));
    assert_eq!(a.header("AsyncResult"), Some("204 No Content"));
    assert_eq!(s.get("Dimensions('Spare')").status, 404);
    // One with content, and one that failed.
    let a = fetched(&s, "GET", "Dimensions('A')?$select=Name");
    assert_eq!((a.status, &a.body["Name"]), (200, &json!("A")));
    assert_eq!(a.header("AsyncResult"), Some("200 OK"));
    let a = fetched(&s, "GET", "Dimensions('Spare')");
    assert_eq!((a.status, a.header("AsyncResult"), a.code()), (200, Some("404 Not Found"), "278"), "{}", a.text);
}

/// The compact format is asked for in `Accept` as in `$format`; `$format`
/// counts where both are given.
#[test]
fn the_compact_format_is_asked_for_in_accept() {
    let s = serve();
    small(&s);
    put(&s, "a", "v", 5);
    put(&s, "b", "v", 7);
    let id = s.ok(
        "POST",
        "ExecuteMDX",
        json!({ "MDX": "SELECT {[A].[A].[a],[A].[A].[b]} ON 0 FROM [C] WHERE ([M].[M].[v])" }),
    )["ID"]
        .as_str()
        .unwrap()
        .to_string();
    let cells = format!("Cellsets('{id}')?$expand=Cells($select=Value)");
    let compact = format!("application/json;{SCHEMA_ALIAS}.compact=v0");
    let accept = format!("{compact};odata.metadata=none,text/plain");
    let by_accept = s.send("GET", &cells, &[("Accept", &accept)], &Value::Null);
    assert_eq!(by_accept.status, 200, "{}", by_accept.text);
    // The cellset's properties in their order (its ID, then its cells), each cell the list of its values.
    assert_eq!(by_accept.body["value"], json!([id, [[5], [7]]]), "{}", by_accept.text);
    let by_format = s.get(&format!("{cells}&$format={compact}"));
    assert_eq!(by_format.body, by_accept.body);
    // Not asked for: the usual form. `$format` over `Accept`.
    let usual = s.send("GET", &cells, &[("Accept", "application/json;odata.metadata=none")], &Value::Null);
    assert_eq!(usual.body["Cells"], json!([{ "Value": 5 }, { "Value": 7 }]), "{}", usual.text);
    let a = s.send(
        "GET",
        &format!("{cells}&$format=application/json;odata.metadata=none"),
        &[("Accept", &accept)],
        &Value::Null,
    );
    assert_eq!(a.body["Cells"], json!([{ "Value": 5 }, { "Value": 7 }]), "{}", a.text);
}

/// A cube is made with its rules, and changed with the body a client reads
/// and sends back whole (its name, its own dimensions, its rules); other
/// dimensions are refused: a cube's dimensions are not changed.
#[test]
fn a_cube_is_made_and_changed_with_its_whole_definition() {
    let s = serve();
    small(&s);
    put(&s, "a", "v", 4);
    let binds = json!(["Dimensions('A')", "Dimensions('M')"]);
    let a =
        s.post("Cubes", json!({ "Name": "Ruled", "Dimensions@odata.bind": binds, "Rules": "['w'] = N: ['v'] * 3;" }));
    assert_eq!(a.status, 201, "{}", a.text);
    assert_eq!(s.ok("GET", "Cubes('Ruled')?$select=Rules", Value::Null)["Rules"], "['w'] = N: ['v'] * 3;");
    let body = json!({ "Name": "C", "Dimensions@odata.bind": binds, "Rules": "['w'] = N: ['v'] * 2;" });
    let a = s.patch("Cubes('C')", body);
    assert_eq!(a.status, 200, "{}", a.text);
    assert_eq!(cell(&s, "a", "w"), json!(8));
    // (Named as names are compared.)
    let a = s
        .patch("Cubes('C')", json!({ "Dimensions@odata.bind": ["Dimensions('a')", "Dimensions('m')"], "Rules": null }));
    assert_eq!(a.status, 200, "{}", a.text);
    assert_eq!(cell(&s, "a", "w"), Value::Null);
    for other in [json!(["Dimensions('M')", "Dimensions('A')"]), json!(["Dimensions('A')"]), json!("Dimensions('A')")] {
        let a = s.patch("Cubes('C')", json!({ "Dimensions@odata.bind": other, "Rules": "['w'] = N: 1;" }));
        assert_eq!(a.status, 400, "{}", a.text);
    }
    assert_eq!(s.ok("GET", "Cubes('C')?$select=Rules", Value::Null)["Rules"], Value::Null);
    // Rules that are not a text make no cube.
    let a = s.post("Cubes", json!({ "Name": "Odd", "Dimensions@odata.bind": binds, "Rules": 5 }));
    assert_eq!(a.status, 400, "{}", a.text);
    assert_eq!(s.get("Cubes('Odd')").status, 404);
}

/// The dimension a cube's measures are in is its last.
#[test]
fn a_cube_says_which_dimension_its_measures_are_in() {
    let s = serve();
    small(&s);
    let v = s.ok("GET", "Cubes('C')/MeasuresDimension?$select=Name", Value::Null);
    assert_eq!(v["Name"], "M", "{v}");
    assert_eq!(s.ok("GET", "Cubes('c')/measuresdimension", Value::Null)["Name"], "M");
    assert_eq!(s.get("Cubes('Ghost')/MeasuresDimension").status, 404);
}

/// The threads at work in the client's own session are listed under
/// `ActiveSession/Threads`, filtered as asked: the request that lists them
/// is one of them.
#[test]
fn the_threads_of_the_clients_session_are_listed() {
    let s = serve_secured();
    let first = admin(&s, "GET", "ActiveSession", Value::Null);
    let cookie = first.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
    let get = |path: &str| s.send("GET", path, &[("Cookie", &cookie)], &Value::Null);
    let a = get("ActiveSession/Threads");
    assert_eq!(a.status, 200, "{}", a.text);
    let functions: Vec<&str> =
        a.body["value"].as_array().unwrap().iter().filter_map(|t| t["Function"].as_str()).collect();
    assert_eq!(functions.len(), 1, "{}", a.text);
    assert!(functions[0].starts_with("GET ") && functions[0].ends_with("ActiveSession/Threads"), "{}", a.text);
    let own = functions[0].to_string();
    let a = get(&format!("ActiveSession/Threads?$filter=Function ne '{own}' and Function ne 'x'"));
    assert_eq!((a.status, &a.body["value"]), (200, &json!([])), "{}", a.text);
    // By the session's number too, for who may see it.
    let number = first.body["ID"].as_u64().expect("the session's number");
    let a = get(&format!("Sessions('{number}')/Threads?$select=Function"));
    assert_eq!(a.status, 200, "{}", a.text);
    assert_eq!(a.body["value"].as_array().map(Vec::len), Some(1), "{}", a.text);
    assert_eq!(get("ActiveSession/Ghosts").status, 404);
}

/// An edge is read and deleted under its parent by the key it has under
/// the hierarchy.
#[test]
fn an_edge_is_deleted_under_its_parent() {
    let s = serve();
    small(&s);
    let edge = |parent: &str, child: &str| {
        format!("Dimensions('A')/Hierarchies('A')/Elements('{parent}')/Edges(ParentName='{parent}',ComponentName='{child}')")
    };
    assert_eq!(s.ok("GET", &edge("Tot", "c"), Value::Null)["Weight"], json!(-1));
    // (Not another parent's edge, and not one there is not.)
    assert_eq!(s.get(&edge("Tot", "Tot")).status, 404);
    assert_eq!(
        s.delete("Dimensions('A')/Hierarchies('A')/Elements('a')/Edges(ParentName='Tot',ComponentName='b')").status,
        404
    );
    put(&s, "a", "v", 1);
    put(&s, "b", "v", 2);
    put(&s, "c", "v", 4);
    assert_eq!(cell(&s, "Tot", "v"), json!(-1));
    assert_eq!(s.delete(&edge("Tot", "c")).status, 204);
    assert_eq!(cell(&s, "Tot", "v"), json!(3));
    assert_eq!(s.delete(&edge("Tot", "c")).status, 404);
    let left = s.ok("GET", "Dimensions('A')/Hierarchies('A')/Edges?$select=ComponentName", Value::Null);
    assert_eq!(left["value"].as_array().map(Vec::len), Some(2), "{left}");
}

/// A subset's elements are replaced by a list of references; a dynamic
/// subset becomes the static one of them; one element that is not there
/// changes nothing.
#[test]
fn a_subsets_elements_are_replaced_by_references() {
    let s = serve();
    small(&s);
    let subsets = "Dimensions('A')/Hierarchies('A')/Subsets";
    let element = |e: &str| json!({ "@odata.id": format!("Dimensions('A')/Hierarchies('A')/Elements('{e}')") });
    let listed = |name: &str| names(&s.ok("GET", &format!("{subsets}('{name}')/Elements?$select=Name"), Value::Null));
    s.ok(
        "POST",
        subsets,
        json!({ "Name": "Pick", "Elements@odata.bind": ["Dimensions('A')/Hierarchies('A')/Elements('a')"] }),
    );
    let a = s.send(
        "PUT",
        &format!("{subsets}('Pick')/Elements/$ref"),
        &[],
        &json!([element("c"), element("Tot"), element("b")]),
    );
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(listed("Pick"), ["c", "Tot", "b"]);
    let a = s.send("PUT", &format!("{subsets}('Pick')/Elements/$ref"), &[], &json!([element("a"), element("ghost")]));
    assert!(a.status >= 400, "{}", a.text);
    assert_eq!(listed("Pick"), ["c", "Tot", "b"]);
    assert_eq!(s.send("PUT", &format!("{subsets}('Pick')/Elements/$ref"), &[], &json!({ "value": [] })).status, 400);
    s.ok("POST", subsets, json!({ "Name": "Dyn", "Expression": "{[A].[A].[a]}" }));
    let a = s.send("PUT", &format!("{subsets}('Dyn')/Elements/$ref"), &[], &json!([element("b")]));
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(listed("Dyn"), ["b"]);
    assert_eq!(s.ok("GET", &format!("{subsets}('Dyn')"), Value::Null)["Expression"], Value::Null);
    // (Emptied, too.)
    assert_eq!(s.send("PUT", &format!("{subsets}('Dyn')/Elements/$ref"), &[], &json!([])).status, 204);
    assert_eq!(listed("Dyn"), Vec::<String>::new());
}

/// An attribute is deleted by deleting its element of the dimension's
/// attribute dimension, as clients of the reference server do; its values
/// go with it and the other attributes stay.
#[test]
fn an_attribute_is_deleted_through_the_attribute_dimension() {
    let s = serve();
    small(&s);
    let h = "Dimensions('A')/Hierarchies('A')";
    for name in ["Shade", "Rank"] {
        s.ok("POST", &format!("{h}/ElementAttributes"), json!({ "Name": name, "Type": "String" }));
    }
    let control = "Dimensions('}ElementAttributes_A')/Hierarchies('}ElementAttributes_A')/Elements";
    assert_eq!(names(&s.ok("GET", control, Value::Null)), ["Shade", "Rank"]);
    assert_eq!(s.delete(&format!("{control}('Shade')")).status, 204);
    assert_eq!(names(&s.ok("GET", &format!("{h}/ElementAttributes"), Value::Null)), ["Rank"]);
    assert_eq!(names(&s.ok("GET", control, Value::Null)), ["Rank"]);
    assert_eq!(s.delete(&format!("{control}('Shade')")).status, 404);
    // Nothing else of the attribute dimension is changed through it.
    assert_eq!(s.post(control, json!({ "Name": "Sly" })).status, 400);
}

/// A chore is read as a client reads it: its tasks expanded with `*` and
/// with the process and the chore named.
#[test]
fn a_chore_is_read_with_its_tasks_expanded() {
    let s = serve();
    runs::process(&s, "P", "x = 1;");
    s.ok(
        "POST",
        "Chores",
        json!({ "Name": "Nightly", "StartTime": "2031-01-01T00:00:00Z", "Frequency": "P1DT00H00M00S", "Active": false,
            "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('P')", "Parameters": [] }] }),
    );
    let v = plain(&s, "Chores('Nightly')?$expand=Tasks($expand=*,Process($select=Name),Chore($select=Name))");
    assert_eq!(
        v["Tasks"],
        json!([{ "Step": 0, "Parameters": [], "Process": { "Name": "P" }, "Chore": { "Name": "Nightly" } }]),
        "{v}"
    );
    assert_eq!((&v["Name"], &v["Active"]), (&json!("Nightly"), &json!(false)));
    // `*` alone: both, the process whole.
    let v = plain(&s, "Chores('Nightly')?$expand=Tasks($expand=*)");
    assert_eq!(v["Tasks"][0]["Chore"], json!({ "Name": "Nightly" }), "{v}");
    assert_eq!(v["Tasks"][0]["Process"]["PrologProcedure"], "x = 1;", "{v}");
    let v = plain(&s, "Chores?$expand=Tasks($expand=Chore($select=Name))");
    assert_eq!(v["value"][0]["Tasks"][0]["Chore"], json!({ "Name": "Nightly" }), "{v}");
    assert_eq!(s.get("Chores('Nightly')?$expand=Tasks($expand=Ghost)").status, 400);
}

/// A date and time written bare in a filter is compared as a time: with
/// the times of the message log, to the fraction of a second.
#[test]
fn a_filter_compares_with_a_date_and_time_written_bare() {
    let s = serve();
    small(&s);
    put(&s, "a", "v", 1);
    let count = |filter: &str| {
        let a = s.get(&format!("TransactionLogEntries?$filter={filter}"));
        assert_eq!(a.status, 200, "{filter}: {}", a.text);
        a.body["value"].as_array().unwrap().len()
    };
    assert_eq!(count("TimeStamp ge 2001-01-01T00:00:00Z"), 1);
    assert_eq!(count("TimeStamp ge 2001-01-01T00:00:00.25Z and TimeStamp lt 2999-12-31T23:59:59Z"), 1);
    assert_eq!(count("TimeStamp ge 2999-01-01T00:00:00Z"), 0);
    assert_eq!(count("TimeStamp lt 2001-01-01T00:00:00Z"), 0);
    // The entry's own time, to the second: at or after it, and before the next second's start.
    let stamp =
        s.ok("GET", "TransactionLogEntries", Value::Null)["value"][0]["TimeStamp"].as_str().unwrap().to_string();
    let second = format!("{}Z", &stamp[..19]);
    assert_eq!(count(&format!("TimeStamp ge {second}")), 1, "{stamp}");
    assert_eq!(count(&format!("TimeStamp lt {second}")), 0, "{stamp}");
    // What is not one is refused as before.
    assert_eq!(s.get("TransactionLogEntries?$filter=TimeStamp ge 2001-01-01T00:00").status, 400);
}

/// A chore's tasks are counted, and changed one at a time as a client
/// changes a chore: one put after the others, one replaced, one taken out.
#[test]
fn the_tasks_of_a_chore_are_changed_one_at_a_time() {
    let s = serve();
    s.ok("POST", "Processes", json!({ "Name": "P", "Parameters": [{ "Name": "pN", "Value": 0, "Type": "Numeric" }] }));
    runs::process(&s, "Q", "x = 1;");
    let task = |process: &str, parameters: Value| json!({ "Process@odata.bind": format!("Processes('{process}')"), "Parameters": parameters });
    s.ok(
        "POST",
        "Chores",
        json!({ "Name": "Nightly", "StartTime": "2031-01-01T00:00:00Z", "Frequency": "P1DT00H00M00S", "Active": false,
            "Tasks": [task("P", json!([{ "Name": "pN", "Value": 1 }]))] }),
    );
    let count = || s.get("Chores('Nightly')/Tasks/$count").text;
    let tasks = || {
        let v = plain(&s, "Chores('Nightly')?$expand=Tasks($expand=Process($select=Name))");
        let list: Vec<(String, Value)> = v["Tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["Process"]["Name"].as_str().unwrap().to_string(), t["Parameters"].clone()))
            .collect();
        assert_eq!(
            v["Tasks"].as_array().unwrap().iter().map(|t| t["Step"].clone()).collect::<Vec<_>>(),
            (0..list.len()).map(Value::from).collect::<Vec<_>>()
        );
        list
    };
    assert_eq!(count(), "1");
    let a = s.post("Chores('Nightly')/Tasks", task("Q", json!([])));
    assert_eq!((a.status, &a.body["Step"]), (201, &json!(1)), "{}", a.text);
    let a = s.post("Chores('Nightly')/Tasks", task("P", json!([{ "Name": "pN", "Value": 3 }])));
    assert_eq!(a.status, 201, "{}", a.text);
    assert_eq!(count(), "3");
    let a = s.patch("Chores('Nightly')/Tasks(0)", task("P", json!([{ "Name": "pN", "Value": 7 }])));
    assert_eq!((a.status, &a.body["Parameters"]), (200, &json!([{ "Name": "pN", "Value": 7 }])), "{}", a.text);
    assert_eq!(s.delete("Chores('Nightly')/Tasks(1)").status, 204);
    assert_eq!(
        tasks(),
        [
            ("P".to_string(), json!([{ "Name": "pN", "Value": 7 }])),
            ("P".to_string(), json!([{ "Name": "pN", "Value": 3 }]))
        ]
    );
    assert_eq!(count(), "2");
    // A task there is not, and a process there is not: nothing changed.
    assert_eq!(s.delete("Chores('Nightly')/Tasks(2)").status, 404);
    assert_eq!(s.patch("Chores('Nightly')/Tasks(5)", task("Q", json!([]))).status, 404);
    assert_eq!(s.post("Chores('Nightly')/Tasks", task("Ghost", json!([]))).status, 404);
    assert_eq!(s.delete("Chores('Nightly')/Tasks").status, 405);
    assert_eq!(count(), "2");
}

/// A user is taken out of one group by a reference to it; the other groups
/// stay.
#[test]
fn a_user_is_taken_out_of_a_group_by_reference() {
    let s = guarded();
    admin(&s, "PATCH", "Users('u1')", json!({ "Groups@odata.bind": ["Groups('G1')", "Groups('G2')"] }));
    let groups = || sorted(&admin(&s, "GET", "Users('u1')/Groups", Value::Null).body);
    assert_eq!(groups(), ["G1", "G2"]);
    let a = s.by("Admin", "DELETE", "Users('u1')/Groups?$id=Groups('g1')", Value::Null);
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(groups(), ["G2"]);
    // Not in it (any more), no such reference, and not for who may not change users.
    assert_eq!(s.by("Admin", "DELETE", "Users('u1')/Groups?$id=Groups('G1')", Value::Null).status, 404);
    assert_eq!(s.by("Admin", "DELETE", "Users('u1')/Groups?$id=Users('u2')", Value::Null).status, 400);
    assert!(s.by("u2", "DELETE", "Users('u1')/Groups?$id=Groups('G2')", Value::Null).status >= 400);
    assert_eq!(groups(), ["G2"]);
    // Without a reference a collection is still not deleted.
    assert_eq!(s.by("Admin", "DELETE", "Users('u1')/Groups", Value::Null).status, 400);
    // The group is the one the model finds by the name: spaces are not
    // counted, and an alias of the group names it.
    admin(
        &s,
        "POST",
        "Dimensions('}Groups')/Hierarchies('}Groups')/ElementAttributes",
        json!({ "Name": "Nick", "Type": "Alias" }),
    );
    right(&s, "}ElementAttributes_}Groups", "G2", "Nick", "Crew");
    let a = s.by("Admin", "DELETE", "Users('u1')/Groups?$id=Groups('Cr ew')", Value::Null);
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(groups(), Vec::<String>::new());
}

/// The loggers, the files of the process folder and a process's error
/// logs are listings as any: filtered, paged and selected as asked.
#[test]
fn loggers_files_and_error_logs_are_filtered_and_paged() {
    let s = serve();
    small(&s);
    let all = names(&s.ok("GET", "Loggers", Value::Null));
    assert!(all.len() > 2, "{all:?}");
    // (One whose name is no part of the others'.)
    let first = all.iter().rev().find(|n| all.iter().filter(|o| o.contains(n.as_str())).count() == 1).unwrap().clone();
    let found = s.ok("GET", &format!("Loggers?$filter=Name eq '{first}'&$select=Name"), Value::Null);
    assert_eq!(found["value"], json!([{ "Name": first }]), "{found}");
    let part = &first[..first.len() - 1].to_lowercase();
    let found = names(&s.ok("GET", &format!("Loggers?$filter=contains(tolower(Name),'{part}')"), Value::Null));
    assert!(found.contains(&first) && found.len() < all.len(), "{found:?}");
    assert_eq!(names(&s.ok("GET", "Loggers?$top=2&$skip=1", Value::Null)), all[1..3]);
    assert_eq!(s.get("Loggers?$filter=Ghost eq 1").status, 400);
    // Files.
    for name in ["first.csv", "second.csv", "third.txt"] {
        s.ok("POST", "Contents('Blobs')/Contents", json!({ "@odata.type": concat!("#", saltydb_server::type_namespace!(), ".Document"), "ID": name, "Name": name }));
    }
    let files = |query: &str| names(&s.ok("GET", &format!("Contents('Blobs')/Contents{query}"), Value::Null));
    assert_eq!(files(""), ["first.csv", "second.csv", "third.txt"]);
    assert_eq!(files("?$filter=contains(tolower(Name),tolower('SECOND'))"), ["second.csv"]);
    assert_eq!(files("?$filter=endswith(Name,'.csv')&$top=1&$skip=1"), ["second.csv"]);
    let v = s.ok("GET", "Contents('Blobs')/Contents?$select=Name&$top=1", Value::Null);
    let only = v["value"][0].as_object().unwrap();
    assert_eq!((only.get("Name"), only.get("ID"), only.get("Size")), (Some(&json!("first.csv")), None, None), "{v}");
    assert_eq!(v["value"].as_array().map(Vec::len), Some(1));
    // Error logs of a process: the newest by `$top` after an order, and one's text by its time.
    runs::process(&s, "Bad", "CellPutN(1, 'C', 'ghost', 'v');");
    for _ in 0..3 {
        runs::run(&s, "Bad");
    }
    let stamps = |query: &str| -> Vec<String> {
        s.ok("GET", &format!("Processes('Bad')/ErrorLogs{query}"), Value::Null)["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["Timestamp"].as_str().unwrap().to_string())
            .collect()
    };
    let logs = stamps("");
    assert_eq!(logs.len(), 3);
    assert_eq!(stamps("?$top=2"), logs[..2]);
    assert_eq!(stamps("?$skip=2"), logs[2..]);
    let a = s.get(&format!("Processes('Bad')/ErrorLogs('{}')/Content", logs[2]));
    assert_eq!(a.status, 200, "{}", a.text);
    assert!(a.text.contains("ghost"), "{}", a.text);
    assert_eq!(s.get("Processes('Bad')/ErrorLogs('19990101000000')/Content").status, 404);
}

/// A user's sessions are ended by an administrator (`Disconnect`); the
/// user signs in again, and others' sessions go on.
#[test]
fn a_users_sessions_are_ended() {
    let s = guarded();
    let session = |who: &str| {
        let a = s.by(who, "GET", "ActiveUser?$select=Name", Value::Null);
        a.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string()
    };
    let alive = |cookie: &str| s.send("GET", "ActiveUser?$select=Name", &[("Cookie", cookie)], &Value::Null).status;
    let (first, second, other) = (session("u1"), session("u1"), session("u2"));
    assert_eq!((alive(&first), alive(&second), alive(&other)), (200, 200, 200));
    let disconnect = format!("Users('u1')/{SCHEMA_ALIAS}.Disconnect");
    assert!(s.by("u2", "POST", &disconnect, Value::Null).status >= 400);
    assert_eq!(alive(&first), 200);
    assert_eq!(s.by("Admin", "POST", &disconnect, Value::Null).status, 204);
    assert_eq!((alive(&first), alive(&second), alive(&other)), (401, 401, 200));
    assert_eq!(alive(&session("u1")), 200);
    assert_eq!(s.by("Admin", "POST", &format!("Users('ghost')/{SCHEMA_ALIAS}.Disconnect"), Value::Null).status, 404);
}

/// What is asked for under a document (a file in a folder: there are no
/// folders) is not there, `404`, for a client that asks whether it is; a
/// cube without a time dimension answers that it has none.
#[test]
fn what_is_not_there_is_said_so() {
    let s = serve();
    small(&s);
    for path in [
        "Contents('Blobs')/Contents('Folder')/Contents('Sub')/Contents('file.csv')",
        "Contents('Blobs')/Contents('Folder')/Contents('file.csv')",
        "Contents('Blobs')/Contents('Folder')/Contents",
        "Contents('Blobs')/Contents('file.csv')",
    ] {
        assert_eq!(s.get(path).status, 404, "{path}");
        assert_eq!(s.delete(path).status, 404, "{path}");
    }
    let a = s.get("Cubes('C')/TimeDimension?$select=Name");
    assert_eq!((a.status, a.text.as_str()), (204, ""));
    assert_eq!(s.get("Cubes('Ghost')/TimeDimension").status, 404);
    // Named in the cube's properties, it is that dimension; so are the measures.
    // (Where users sign in the cubes have their properties.)
    let s = guarded();
    let get = |path: &str| s.by("Admin", "GET", path, Value::Null);
    let set = |property: &str, value: &str| {
        let code = format!("CellPutS('{value}', '}}CubeProperties', 'C', '{property}');");
        let body = json!({ "Process": { "Name": "", "PrologProcedure": code } });
        let v = admin(&s, "POST", "ExecuteProcessWithReturn", body).body;
        assert_eq!(v["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{v}");
    };
    assert_eq!(get("Cubes('C')/TimeDimension").status, 204);
    set("TIME_DIMENSION", "A");
    assert_eq!(get("Cubes('C')/TimeDimension?$select=Name").body["Name"], "A");
    set("MEASURES_DIMENSION", "a");
    assert_eq!(get("Cubes('C')/MeasuresDimension").body["Name"], "A");
    // One that is not the cube's is none: no time dimension, and the measures in the last.
    set("TIME_DIMENSION", "Ghost");
    assert_eq!(get("Cubes('C')/TimeDimension").status, 204);
    set("MEASURES_DIMENSION", "Ghost");
    assert_eq!(get("Cubes('C')/MeasuresDimension").body["Name"], "M");
}
