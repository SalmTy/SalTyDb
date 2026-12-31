//! What is read by address: elements, cells, users, logs. A filter, an
//! order, a count or another address of a hidden thing tells no more of it
//! than its own.

use super::kit::*;
use serde_json::{json, Value};

/// [`started`], a's v hidden from `G1` by cell security.
fn a_hidden_cell() -> Server {
    let s = started();
    s.cells("G1", &[("a", "v", "NONE")]);
    s
}

const LEAVES: &str = "SELECT {[A].[A].[a], [A].[A].[b], [A].[A].[c]} ON 0 FROM [C]";

// ----- cells -----

#[test]
fn a_hidden_cell_passes_a_filter_as_an_empty_one() {
    let s = a_hidden_cell();
    let ids = [s.cellset("u1", LEAVES), s.cellset(ADMIN, LEAVES)];
    let found = |who: usize, filter: &str| -> Vec<u64> {
        let path = format!("Cellsets('{}')/Cells?$select=Ordinal&$filter={filter}", ids[who]);
        let r = s.get(["u1", ADMIN][who], &path);
        assert_eq!(r.status, 200, "{filter}: {}", r.text);
        r.body["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect()
    };
    for (filter, u1, all) in [
        ("Value gt 0", vec![1, 2], vec![0, 1, 2]),
        ("Value lt 15", vec![], vec![0]),
        ("Value eq 10", vec![], vec![0]),
        ("Value eq null", vec![0], vec![]),
        ("FormattedValue ne ''", vec![1, 2], vec![0, 1, 2]),
    ] {
        // (`Value lt 15` of an empty cell: null is less than nothing.)
        assert_eq!((found(0, filter), found(1, filter)), (u1, all), "{filter}");
    }
    let count = |who: usize| {
        s.get(["u1", ADMIN][who], &format!("Cellsets('{}')/Cells/$count?$filter=Value%20gt%200", ids[who])).text
    };
    assert_eq!((count(0), count(1)), ("2".to_string(), "3".to_string()));
}

#[test]
fn an_order_of_the_cells_goes_by_no_hidden_value() {
    let s = a_hidden_cell();
    let order = |v: i32| {
        s.put("C", &["a", "v"], v);
        let id = s.cellset("u1", LEAVES);
        let r = s.get("u1", &format!("Cellsets('{id}')/Cells?$select=Ordinal,Value&$orderby=Value"));
        assert_eq!(r.status, 200, "{}", r.text);
        r.body["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect::<Vec<_>>()
    };
    let low = order(1);
    assert_eq!(low, order(1000));
    let place = |o: u64| low.iter().position(|x| *x == o);
    assert!(place(1) < place(2), "20 before 40: {low:?}");
}

#[test]
fn a_part_of_the_cells_shows_no_hidden_one() {
    let s = a_hidden_cell();
    let id = s.cellset("u1", LEAVES);
    let part = act(&format!("Cellsets('{id}')"), "GetPartition(Begin=0,End=1)");
    for expand in ["", "?$expand=Members($select=Name)"] {
        let r = s.get("u1", &format!("{part}{expand}"));
        assert_eq!(r.status, 200, "{}", r.text);
        let v = &r.body["value"];
        assert_eq!((&v[0]["Value"], &v[1]["Value"]), (&Value::Null, &json!(20)), "{}", r.text);
        assert!(v[0]["FormattedValue"].as_str().is_none_or(str::is_empty), "{}", r.text);
    }
}

#[test]
fn a_hidden_cell_is_empty_in_every_form_of_an_answer() {
    let s = a_hidden_cell();
    s.put("C", &["a", "v"], 98765);
    let schema = saltydb_server::compat::SCHEMA_ALIAS;
    for format in
        ["", "&$format=application/json;odata.metadata=none", &format!("&$format=application/json;{schema}.compact=v0")]
    {
        let r = s.mdx("u1", &format!("$expand=Cells($select=Value,FormattedValue){format}"), LEAVES);
        r.ok();
        assert!(!r.text.contains("98765") && !r.text.contains("98,765"), "{}", r.text);
        assert!(s.mdx(ADMIN, "$expand=Cells($select=Value)", LEAVES).text.contains("98765"));
        assert!(r.text.contains("20") && r.text.contains("40"), "{}", r.text);
    }
    let id = s.cellset("u1", LEAVES);
    let one = |n: u32| s.get("u1", &format!("Cellsets('{id}')/Cells({n})?$select=Value")).body["Value"].clone();
    assert_eq!((one(0), one(1)), (Value::Null, json!(20)));
}

#[test]
fn a_large_answer_written_as_it_is_sent_hides_the_same_cells() {
    // (Over 100,000 cells: written cell by cell, on another thread.)
    let s = started();
    let list = |p: &str, n: usize| (0..n).map(|i| format!("{p}{i}")).collect::<Vec<_>>().join(" ");
    s.dim("R", &list("r", 400), "");
    s.dim("K", &list("k", 260), "");
    s.cube("Big", &["R", "K"]);
    for (r, v) in [("r0", 111), ("r399", 222)] {
        s.put("Big", &[r, "k7"], v);
    }
    s.cube("}CellSecurity_Big", &["R", "}Groups"]);
    s.put("}CellSecurity_Big", &["r0", "G1"], "NONE");
    let q = "SELECT {[K].[K].Members} ON 0, {[R].[R].Members} ON 1 FROM [Big]";
    let shown = |who: &str| {
        let r = s.mdx(who, "$expand=Cells($select=Value)", q);
        assert_eq!(r.status, 201);
        let cells = r.body["Cells"].as_array().unwrap();
        assert_eq!(cells.len(), 104_000);
        (cells[7]["Value"].clone(), cells[399 * 260 + 7]["Value"].clone())
    };
    assert_eq!(shown("u1"), (Value::Null, json!(222)));
    assert_eq!(shown(ADMIN), (json!(111), json!(222)));
}

#[test]
fn a_picklist_made_of_hidden_values_is_not_shaped_by_them() {
    // The list of a cell is a public subset filtered by a cell the reader
    // may not see.
    let s = a_hidden_cell();
    let set = "FILTER({[A].[A].[Tot].Children}, [C].([M].[M].[v]) > 5)";
    s.admin("POST", &format!("{}/Subsets", hier("A")), json!({ "Name": "large", "Expression": set }));
    s.attribute("M", "Picklist", "String");
    s.put("}ElementAttributes_M", &["s", "Picklist"], "subset:A:large");
    let list = |who: &str| {
        let q = "SELECT {[M].[M].[s]} ON 0, {[A].[A].[b]} ON 1 FROM [C]";
        s.mdx(who, "$expand=Cells($select=PicklistValues)", q).ok().body["Cells"][0]["PicklistValues"].clone()
    };
    for v in [1, 10] {
        s.put("C", &["a", "v"], v);
        assert_eq!(list("u1"), json!(["b", "c"]));
    }
    assert_eq!(list(ADMIN), json!(["a", "b", "c"]));
}

// ----- elements -----

#[test]
fn the_counts_of_a_listing_count_what_is_listed() {
    let s = c_hidden();
    let count = |who: &str, at: &str| s.get(who, &format!("{}/{at}/$count", hier("A"))).text;
    for (at, u1, all) in
        [("Elements", "3", "4"), ("Edges", "2", "3"), ("Elements('Tot')/Components", "2", "3"), ("Members", "3", "4")]
    {
        assert_eq!((count("u1", at), count(ADMIN, at)), (u1.to_string(), all.to_string()), "{at}");
    }
    let expanded = |who: &str| {
        let r = s.get(who, &format!("{}/Elements('Tot')?$expand=Components($count=true;$top=0)", hier("A")));
        r.body["Components@odata.count"].clone()
    };
    assert_eq!((expanded("u1"), expanded(ADMIN)), (json!(2), json!(3)));
}

#[test]
fn a_filter_of_the_elements_sees_no_hidden_relative() {
    let s = started();
    s.attribute("A", "Note", "String");
    for (e, note) in [("Tot", "top"), ("c", "hush")] {
        s.put("}ElementAttributes_A", &[e, "Note"], note);
    }
    s.elements("A", "G1", "Tot:READ a:READ b:READ");
    let found = |who: &str, filter: &str| s.names(who, &format!("{}/Elements?$filter={filter}", hier("A")));
    let by_child = "Components/any(e: e/Attributes/Note eq 'hush')";
    assert_eq!((found("u1", by_child), found(ADMIN, by_child)), (vec![], vec!["Tot".to_string()]));
    assert_eq!(found("u1", "Components/$count eq 2"), ["Tot"]);
    // The parent hidden, its children found by nothing of it.
    let by_parent = "Parents/any(e: e/Attributes/Note eq 'top')";
    assert_eq!(found("u1", by_parent), ["a", "b"]);
    s.elements("A", "G1", "Tot:NONE");
    assert_eq!(found("u1", by_parent), Vec::<String>::new());
}

#[test]
fn a_long_listing_names_no_hidden_element() {
    // (Over 2,000 elements: written as it is sent.)
    let s = started();
    let leaves: Vec<String> = (0..2_500).map(|i| format!("e{i}")).collect();
    s.dim("L", &format!("All:C Hush:C {}", leaves.join(" ")), "All>e0 All>e7 Hush>e7 Hush>e9");
    s.cube("}ElementSecurity_L", &["L", "}Groups"]);
    s.rules("}ElementSecurity_L", "['G1'] = S: IF(!L @= 'Hush' % !L @= 'e9', 'NONE', 'READ');");
    let schema = saltydb_server::compat::SCHEMA_ALIAS;
    let listing = format!("{}?$expand=Elements($select=Name;$expand=Parents($select=Name)),Edges", hier("L"));
    let compact = format!("{listing}&$format=application/json;{schema}.compact=v0");
    for path in [&listing, &compact] {
        let r = s.get("u1", path);
        r.ok().silent_of("Hush").silent_of("\"e9\"");
        assert!(r.text.contains("\"e2499\"") && r.text.contains("\"e7\""));
        assert!(s.get(ADMIN, path).ok().text.contains("\"e9\""));
    }
}

#[test]
fn elements_asked_for_by_name_leave_a_gap_for_a_hidden_one() {
    let s = c_hidden();
    let list = |who: &str| {
        let r = s.by(
            who,
            "POST",
            &act(&format!("{}/Elements", hier("A")), "SubList()"),
            json!({ "Keys": ["a", "c", "nope"] }),
        );
        r.ok().body["value"].as_array().unwrap().iter().map(|e| e["Name"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(list("u1"), [json!("a"), Value::Null, Value::Null]);
    assert_eq!(list(ADMIN), [json!("a"), json!("c"), Value::Null]);
}

#[test]
fn every_address_of_a_hidden_element_is_that_of_a_missing_one() {
    let s = c_hidden();
    s.attribute("A", "Note", "String");
    let of = |e: &str| {
        let e = format!("{}/Elements('{e}')", hier("A"));
        ["", "/Name", "/Name/$value", "/$ref", "/Attributes/Note", "/Parents", "/Parents/$count", "/Hierarchy"]
            .map(|p| format!("{e}{p}"))
    };
    for ((hidden, missing), there) in of("c").iter().zip(of("nope")).zip(of("a")) {
        let (h, m) = (s.get("u1", hidden), s.get("u1", &missing));
        assert_eq!((h.status, h.text.replace("'c'", "'nope'")), (m.status, m.text), "{hidden}");
        assert_eq!(h.status, 404, "{hidden}");
        s.get("u1", &there).ok();
    }
}

#[test]
fn an_element_is_hidden_in_every_hierarchy_of_its_dimension() {
    let s = c_hidden();
    let alt = json!({ "Name": "Alt", "Elements": [{ "Name": "Half", "Type": "Consolidated" }, { "Name": "b" }, { "Name": "c" }],
        "Edges": [{ "ParentName": "Half", "ComponentName": "b" }, { "ParentName": "Half", "ComponentName": "c" }] });
    s.admin("POST", "Dimensions('A')/Hierarchies", alt);
    s.elements("A", "G1", "Alt:Half:READ");
    let at = |h: &str| format!("Dimensions('A')/Hierarchies('{h}')");
    for h in ["Alt", "Leaves"] {
        for of in ["Elements", "Members"] {
            let path = format!("{}/{of}", at(h));
            let (u1, all) = (s.names("u1", &path), s.names(ADMIN, &path));
            assert!(u1.contains(&"b".to_string()) && !u1.contains(&"c".to_string()), "{path}: {u1:?}");
            assert!(all.contains(&"c".to_string()), "{path}: {all:?}");
        }
        s.get("u1", &format!("{}/Elements('c')", at(h))).refused(404, "278");
    }
    s.get("u1", &format!("{}/Edges", at("Alt"))).ok().silent_of("\"c\"");
    assert_eq!(s.set("u1", "{[A].[Alt].[Half].Children}"), ["b"]);
}

#[test]
fn a_cubes_named_dimension_hidden_from_its_reader_is_not_shown() {
    let s = started();
    s.rights("}DimensionSecurity", "G1", "A:READ");
    s.admin("PATCH", "Cubes('C')", json!({ "MeasuresDimension@odata.bind": "Dimensions('M')" }));
    assert_eq!(s.get(ADMIN, "Cubes('C')/MeasuresDimension").body["Name"], "M");
    let r = s.get("u1", "Cubes('C')/MeasuresDimension");
    assert!(r.status == 404 || r.status == 204 || !r.text.contains("Hierarchies"), "{}", r.text);
    s.get("u1", "Cubes('C')/MeasuresDimension/Hierarchies('M')/Elements('v')").refused(404, "278");
    s.admin("PATCH", "Cubes('C')", json!({ "MeasuresDimension@odata.bind": "Dimensions('A')" }));
    assert_eq!(s.get("u1", "Cubes('C')/MeasuresDimension").body["Name"], "A");
}

// ----- processes -----

#[test]
fn a_process_is_not_found_by_the_code_its_reader_may_not_see() {
    let s = started();
    s.admin("POST", "Processes", json!({ "Name": "Load", "PrologProcedure": "s = 'hush';" }));
    s.rights("}ProcessSecurity", "G1", "Load:READ");
    let count = |who: &str, filter: &str| s.get(who, &format!("Processes/$count?$filter={filter}")).text;
    for (filter, u1, all) in [
        ("contains(PrologProcedure,'hush')", "0", "1"),
        ("PrologProcedure eq ''", "1", "0"),
        ("Name eq 'Load'", "1", "1"),
    ] {
        assert_eq!((count("u1", filter), count(ADMIN, filter)), (u1.to_string(), all.to_string()), "{filter}");
    }
    s.get("u1", "Processes('Load')?$select=PrologProcedure").ok().silent_of("hush");
}

// ----- users, sessions, logs -----

#[test]
fn a_user_reads_only_themselves_of_the_users() {
    let s = started();
    s.user("u2", &["G1"]);
    s.user("da", &["DataAdmin"]);
    for who in ["u1", "da"] {
        assert_eq!(s.names(who, "Users"), [who]);
        s.get(who, "Users/$count").silent_of("4");
        s.get(who, "Users('u2')").refused(404, "278");
        s.get(who, "Users('u2')/Groups").refused(404, "278");
        s.get(who, "Users('u2')/saltydb.ApiTokens").refused(404, "278");
        s.get(who, &format!("Users('{who}')")).ok();
    }
    assert_eq!(s.names("u1", "Groups('G1')/Users"), ["u1"]);
    let r = s.get("u1", "Groups?$expand=Users($select=Name)");
    r.ok().silent_of("u2");
    assert!(r.text.contains("u1"), "{}", r.text);
    assert!(s.names(ADMIN, "Groups('G1')/Users").contains(&"u2".to_string()));
}

#[test]
fn a_user_sees_no_other_users_sessions_or_requests() {
    let s = started();
    s.user("u2", &["G1"]);
    s.user("op", &["OperationsAdmin"]);
    let sessions = |who: &str| {
        let r = s.get(who, "Sessions?$expand=User($select=Name)");
        (r.status, r.text)
    };
    s.get("u2", "Cubes").ok();
    let id = {
        let r = s.get("u2", "ActiveSession");
        r.ok().body["ID"].clone()
    };
    let (_, seen) = sessions("u1");
    assert!(!seen.contains("\"u2\""), "{seen}");
    assert!(sessions("op").1.contains("\"u2\""), "{}", sessions("op").1);
    let close = |who: &str| s.by(who, "POST", &act(&format!("Sessions({id})"), "Close"), Value::Null);
    assert!(close("u1").status >= 400);
    s.get("u2", "Cubes").ok();
    close("op").ok();
    assert_eq!(s.get("u2", "Cubes").status, 401);
}

#[test]
fn the_logs_and_the_review_of_rights_are_for_those_they_are_given_to() {
    let s = started();
    for (user, group) in [("da", "DataAdmin"), ("sa", "SecurityAdmin"), ("op", "OperationsAdmin")] {
        s.user(user, &[group]);
    }
    for log in ["TransactionLogEntries", "AuditLogEntries", "MessageLogEntries"] {
        for who in ["u1", "da", "sa"] {
            for path in [log.to_string(), format!("{log}/$count")] {
                let r = s.get(who, &path);
                assert!(r.status == 403 || r.status == 400, "{who} {path}: {} {}", r.status, r.text);
            }
        }
        // (The cells written, an administrator's alone.)
        match log {
            "TransactionLogEntries" => s.get("op", log).refused(403, "63"),
            _ => s.get("op", log).ok(),
        };
    }
    let review = |who: &str| s.by(who, "POST", "saltydb.AccessReview", json!({})).status;
    assert!([review("u1"), review("da"), review("op")].iter().all(|r| *r >= 400));
    assert_eq!((review("sa"), review(ADMIN)), (200, 200));
}

#[test]
fn an_answer_kept_for_later_is_its_senders() {
    let s = started();
    s.user("u2", &["G1"]);
    let r = s.raw(
        "u1",
        &[("Prefer", "respond-async")],
        "POST",
        "ExecuteMDX?$expand=Cells",
        json!({ "MDX": LEAVES }).to_string().as_bytes(),
    );
    assert_eq!(r.status, 202, "{}", r.text);
    let place = r.header("Location").to_string();
    let id = &place[place.find("_async(").expect("a place")..];
    for who in ["u2", ADMIN] {
        assert_eq!(s.get(who, id).status, 404, "{who}");
        assert_eq!(s.by(who, "DELETE", id, Value::Null).status, 404, "{who}");
    }
    let mut done = s.get("u1", id);
    for _ in 0..200 {
        if done.status != 202 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        done = s.get("u1", id);
    }
    assert!(done.status < 300 && done.text.contains("40"), "{} {}", done.status, done.text);
}

#[test]
fn a_batch_goes_by_the_rights_each_request_finds() {
    // A right taken away by the first request is gone for the next.
    let s = started();
    s.elements("A", "G1", "a:READ b:READ");
    s.rights("}CubeSecurity", "G1", "C:READ }ElementSecurity_A:WRITE");
    s.elements("A", "G1", "a:WRITE b:WRITE");
    let get = |id: &str| json!({ "id": id, "method": "GET", "url": "Dimensions('A')/Hierarchies('A')/Elements('a')" });
    let give_up = json!({ "id": "2", "method": "POST", "url": act(&at_cube("}ElementSecurity_A"), "Update"),
        "headers": { "Content-Type": "application/json" }, "body": { "Cells": [{ "Tuple": ["a", "G1"] }], "Value": "NONE" } });
    let r = s.by("u1", "POST", "$batch", json!({ "requests": [get("1"), give_up, get("3")] }));
    assert_eq!(r.status, 200, "{}", r.text);
    let status: Vec<u64> =
        r.body["responses"].as_array().unwrap().iter().map(|r| r["status"].as_u64().unwrap()).collect();
    assert_eq!(status, [200, 204, 404], "{}", r.text);
}

#[test]
fn another_users_sandbox_is_named_as_one_that_is_not_there() {
    let s = started();
    s.user("u2", &["G1"]);
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "plan" })).ok();
    let q = json!({ "MDX": LEAVES });
    let ask = |who: &str, name: &str| s.by(who, "POST", &format!("ExecuteMDX?!sandbox={name}"), q.clone());
    let (theirs, none) = (ask("u2", "plan"), ask("u2", "nope"));
    assert!(theirs.status >= 400, "{}", theirs.text);
    assert_eq!((theirs.status, theirs.text.replace("plan", "nope")), (none.status, none.text));
    for path in ["Sandboxes('plan')", "Sandboxes('plan')/saltydb.Share"] {
        let method = if path.ends_with("Share") { "POST" } else { "GET" };
        s.by("u2", method, path, json!({ "Users": ["u2"] })).refused(404, "278");
    }
    ask("u1", "plan").ok();
}

#[test]
fn files_kept_on_the_server_are_for_those_who_may_put_them_there() {
    let s = started();
    let blob = "Contents('Blobs')/Contents";
    let made =
        json!({ "@odata.type": format!("#{}.Document", saltydb_server::compat::TYPE_NAMESPACE), "Name": "pay.csv" });
    s.admin("POST", blob, made);
    let content = format!("{blob}('pay.csv')/Content");
    let put = |who: &str| s.raw(who, &[("Content-Type", "application/octet-stream")], "PUT", &content, b"hush");
    put(ADMIN).ok();
    for (method, path) in
        [("GET", content.as_str()), ("GET", blob), ("DELETE", "Contents('Blobs')/Contents('pay.csv')")]
    {
        let r = s.by("u1", method, path, Value::Null);
        r.silent_of("hush").silent_of("\"pay.csv\"");
        assert!(r.status >= 400 || names(&r.body["value"]).is_empty(), "{method} {path}: {}", r.text);
    }
    assert!(put("u1").status >= 400);
    assert_eq!(s.get(ADMIN, &content).text, "hush");
}
