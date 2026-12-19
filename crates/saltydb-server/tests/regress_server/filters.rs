//! `$filter` and `$orderby` over cells and elements: a property read by a
//! filter or an order is the property a listing shows, for every property,
//! whatever its case, and what a cellset's query left out is worked out
//! where it is first read, not before.

use crate::*;

/// Cube Q of R (Tot{r0..r5}) and M (v, w, x, s text): values, a string,
/// rules (x), picklists from an attribute of R (r1 static, r2 a dimension)
/// and from the control cube (r4 w: static), a note (r0 v), drill rules
/// (v and w with their process, x without), attributes of R (an alias, a number, a caption,
/// a string given by a rule), and a user `viewer` (group G) who may read
/// every row but r5.
fn model() -> Server {
    let s = serve_secured();
    let ok = |method: &str, path: &str, body: Value| admin(&s, method, path, body);
    ok("POST", "Dimensions", dimension("R", "Tot:C r0 r1 r2 r3 r4 r5", "Tot>r0 Tot>r1 Tot>r2 Tot>r3 Tot>r4 Tot>r5"));
    ok("POST", "Dimensions", dimension("M", "v w x s:S", ""));
    ok("POST", "Dimensions", dimension("}PickList", "Value:S", ""));
    ok("POST", "Cubes", cube("Q", &["R", "M"]));
    ok("POST", "Cubes", cube("}PickList_Q", &["R", "M", "}PickList"]));
    let put = |cube: &str, tuple: &[&str], value: Value| {
        ok(
            "POST",
            &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update"),
            json!({ "Cells": [{ "Tuple": tuple }], "Value": value }),
        );
    };
    for (r, m, v) in [("r0", "v", json!(3)), ("r1", "v", json!(-2)), ("r2", "w", json!(5)), ("r4", "v", json!(0.5))] {
        put("Q", &[r, m], v);
    }
    put("Q", &["r3", "s"], json!("hello"));
    put("}PickList_Q", &["r4", "w", "Value"], json!("static|P|Q"));
    ok("PATCH", "Cubes('Q')", json!({ "Rules": "['x'] = N: ['v'] * 2;" }));
    // (A drill without its process is none: x has none, v has one.)
    let drills = "['w'] = S: 'Detail';\n['x'] = S: 'Missing';\n['v'] = S: 'Missing&Detail';";
    ok("PATCH", "Cubes('Q')", json!({ "DrillthroughRules": drills }));
    let params: Vec<Value> =
        ["cube", "R", "M"].iter().map(|n| json!({ "Name": n, "Value": "", "Type": "String" })).collect();
    ok(
        "POST",
        "Processes",
        json!({ "Name": "}Drill_Detail", "Parameters": params, "PrologProcedure": "", "EpilogProcedure": "" }),
    );
    let member = |d: &str, e: &str| format!("Dimensions('{d}')/Hierarchies('{d}')/Members('{e}')");
    ok(
        "POST",
        "Annotations",
        json!({
            "Text": "a note",
            "ApplicationContext": [{ "Facet@odata.bind": "ApplicationContextFacets('}Cubes')", "Value": "Q" }],
            "DimensionalContext@odata.bind": [member("R", "r0"), member("M", "v")],
        }),
    );
    // The viewer: every row but r5.
    ok("POST", "Groups", json!({ "Name": "G" }));
    add_user(&s, "viewer", &["G"]);
    ok("POST", "Cubes", cube("}ElementSecurity_R", &["R", "}Groups"]));
    for e in ["Tot", "r0", "r1", "r2", "r3", "r4"] {
        right(&s, "}ElementSecurity_R", e, "G", "READ");
    }
    // (A drill is the viewer's with READ on its process.)
    ok("POST", "Cubes", cube("}ProcessSecurity", &["}Processes", "}Groups"]));
    right(&s, "}ProcessSecurity", "}Drill_Detail", "G", "READ");
    // Attributes of R.
    let h = "Dimensions('R')/Hierarchies('R')/ElementAttributes";
    for (name, kind) in
        [("Picklist", "String"), ("Code", "Alias"), ("Size", "Numeric"), ("Caption", "String"), ("Tag", "String")]
    {
        ok("POST", h, json!({ "Name": name, "Type": kind }));
    }
    let attrs = "}ElementAttributes_R";
    for (e, a, v) in [
        ("r0", "Code", json!("first")),
        ("r3", "Code", json!("fourth")),
        ("r0", "Size", json!(3)),
        ("r1", "Size", json!(3)),
        ("r2", "Size", json!(-1.5)),
        ("r1", "Caption", json!("Row one")),
        // (Last: a row's picklist is offered in the attributes' cube too.)
        ("r1", "Picklist", json!("static:Yes:No")),
        ("r2", "Picklist", json!("dimension:M")),
    ] {
        put(attrs, &[e, a], v);
    }
    ok("PATCH", "Cubes('}ElementAttributes_R')", json!({ "Rules": "['Tag'] = S: 'ruled';" }));
    s
}

/// A request as `who` in a session of theirs (signed in once: a
/// password checked for each of the many requests here took minutes).
#[track_caller]
fn by(s: &Server, who: &str, method: &str, path: &str, body: Value) -> Answer {
    thread_local! {
        static COOKIES: std::cell::RefCell<Vec<(String, String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let known =
        COOKIES.with(|c| c.borrow().iter().find(|(b, w, _)| *b == s.base && w == who).map(|(_, _, k)| k.clone()));
    let cookie = known.unwrap_or_else(|| {
        let r = s.by(who, "GET", "Configuration", Value::Null);
        let cookie = r.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
        COOKIES.with(|c| c.borrow_mut().push((s.base.clone(), who.to_string(), cookie.clone())));
        cookie
    });
    s.send(method, path, &[("Cookie", &cookie)], &body)
}

const MDX: &str = "WITH MEMBER [M].[M].[calc] AS [M].[M].[v] + 1 \
    SELECT {[M].[M].[v], [M].[M].[w], [M].[M].[x], [M].[M].[s], [M].[M].[calc]} ON 0, \
    {[R].[R].Members} ON 1 FROM [Q]";

/// A new cellset of the query, as `who`.
#[track_caller]
fn cellset(s: &Server, who: &str) -> String {
    let r = by(s, who, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": MDX }));
    assert_eq!(r.status, 201, "{}", r.text);
    r.body["ID"].as_str().unwrap().to_string()
}

/// The ordinals of a listing of cells (and its count).
#[track_caller]
fn ordinals(s: &Server, who: &str, id: &str, query: &str) -> Vec<u64> {
    let r = by(s, who, "GET", &format!("Cellsets('{id}')/Cells?{query}&$select=Ordinal&$count=true"), Value::Null);
    assert_eq!(r.status, 200, "{query}: {}", r.text);
    let got: Vec<u64> = r.body["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
    if !query.contains("$top") {
        assert_eq!(r.body["@odata.count"], json!(got.len()), "{query}");
    }
    got
}

/// A value as a filter writes it.
fn literal(v: &Value) -> String {
    match v {
        Value::String(t) => format!("'{}'", t.replace('\'', "''")),
        other => other.to_string(),
    }
}

/// The name in another case (every third as written).
fn cased(name: &str, k: usize) -> String {
    match k % 3 {
        0 => name.to_lowercase(),
        1 => name.to_uppercase(),
        _ => name.to_string(),
    }
}

/// Every cell property a filter or an order reads is the property the
/// cell shows (`$select=*`), whatever case the property is written in,
/// for an administrator and for a user with rows hidden: each value of
/// each property matches exactly the cells that show it, read on a new
/// cellset (where what the query left out is worked out by the filter
/// itself); an order by each property lists the cells as their shown
/// values sort, ties in the order of the cells, paged too.
#[test]
fn a_filter_reads_every_cell_property_as_the_cell_shows_it() {
    let s = model();
    for who in ["Admin", "viewer"] {
        let id = cellset(&s, who);
        let r = by(&s, who, "GET", &format!("Cellsets('{id}')/Cells?$select=*"), Value::Null);
        assert_eq!(r.status, 200, "{}", r.text);
        let shown = r.body["value"].as_array().unwrap().clone();
        // (The viewer does not see r5's row.)
        assert_eq!(shown.len(), if who == "Admin" { 35 } else { 30 }, "{who}: {}", r.text);
        let props: Vec<String> =
            shown[0].as_object().unwrap().keys().filter(|k| !k.starts_with('@')).cloned().collect();
        assert_eq!(props.len(), 14, "{props:?}");
        // The shapes the fixture is for are there.
        let count = |p: &str, v: Value| shown.iter().filter(|c| c[p] == v).count();
        // (The viewer may write no cell: no cell shows them a picklist.)
        let listed = if who == "Admin" {
            count("HasPicklist", json!(true)) >= 3
        } else {
            count("HasPicklist", json!(true)) == 0
        };
        assert!(count("HasDrillthrough", json!(true)) > 0 && listed, "{who}");
        assert!(count("RuleDerived", json!(true)) > 0 && count("Annotated", json!(true)) == 1, "{who}");
        assert!(count("Consolidated", json!(true)) > 0 && count("Status", json!("Null")) > 0, "{who}");
        // A leaf row's cells have a drill in v and w (x names a drill with
        // no process; the calculated member's cells have none).
        for c in shown.iter().filter(|c| c["Ordinal"].as_u64().unwrap() >= 5) {
            let column = c["Ordinal"].as_u64().unwrap() % 5;
            assert_eq!(c["HasDrillthrough"], json!(column <= 1), "{who} {c}");
        }
        for (k, p) in props.iter().enumerate() {
            if p == "PicklistValues" || p == "Ordinal" {
                continue;
            }
            let mut values: Vec<&Value> = Vec::new();
            for c in &shown {
                if !values.contains(&&c[p]) {
                    values.push(&c[p]);
                }
            }
            for v in values {
                let want: Vec<u64> =
                    shown.iter().filter(|c| &c[p] == v).map(|c| c["Ordinal"].as_u64().unwrap()).collect();
                let q = format!("$filter={} eq {}", cased(p, k), literal(v));
                assert_eq!(ordinals(&s, who, &cellset(&s, who), &q), want, "{who} {q}");
            }
            if let Value::Bool(_) = shown[0][p] {
                let want: Vec<u64> =
                    shown.iter().filter(|c| c[p] == json!(true)).map(|c| c["Ordinal"].as_u64().unwrap()).collect();
                let q = format!("$filter={}", cased(p, k + 1));
                assert_eq!(ordinals(&s, who, &cellset(&s, who), &q), want, "{who} {q}");
            }
        }
        // Orders: by each property whose values are numbers or truths.
        let key = |c: &Value, p: &str| match &c[p] {
            Value::Bool(b) => *b as i64 as f64,
            v => v.as_f64().unwrap_or(f64::NAN),
        };
        for (k, p) in props.iter().enumerate() {
            if !shown.iter().all(|c| c[p].is_boolean() || c[p].is_number()) {
                continue;
            }
            let mut want: Vec<&Value> = shown.iter().collect();
            want.sort_by(|a, b| key(b, p).partial_cmp(&key(a, p)).unwrap());
            let want: Vec<u64> = want.iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
            let q = format!("$orderby={} desc", cased(p, k));
            assert_eq!(ordinals(&s, who, &cellset(&s, who), &q), want, "{who} {q}");
            let q = format!("$orderby={} desc&$top=3&$skip=1", cased(p, k + 2));
            assert_eq!(ordinals(&s, who, &cellset(&s, who), &q), want[1..4], "{who} {q}");
        }
        // Values: the numbers among them, highest first.
        let mut want: Vec<&Value> = shown.iter().filter(|c| c["Value"].is_number()).collect();
        want.sort_by(|a, b| key(b, "Value").partial_cmp(&key(a, "Value")).unwrap());
        let want: Vec<u64> = want.iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
        let q = "$filter=Value ge -1000000&$orderby=vALUE desc";
        assert_eq!(ordinals(&s, who, &cellset(&s, who), q), want, "{who} {q}");
        // Conditions together read each property as it is shown.
        let want: Vec<u64> = shown
            .iter()
            .filter(|c| {
                c["HasDrillthrough"] == json!(true) && c["RuleDerived"] == json!(false) && c["Value"] == json!(5)
            })
            .map(|c| c["Ordinal"].as_u64().unwrap())
            .collect();
        assert!(!want.is_empty());
        let q = "$filter=HASDRILLTHROUGH and RuleDerived eq false and value eq 5";
        assert_eq!(ordinals(&s, who, &cellset(&s, who), q), want, "{who} {q}");
    }
}

/// What a cellset's query left out of its cells (whether a rule gives
/// each) is worked out where a filter or an order first reads it, with
/// the rules as they are then, once: a filter by value alone works out
/// nothing, so a rule added after it still counts.
#[test]
fn a_cells_rule_flag_is_worked_out_where_a_filter_first_reads_it() {
    let s = model();
    let one_rule = "['x'] = N: ['v'] * 2;";
    let two_rules = "['x'] = N: ['v'] * 2;\n['w'] = N: 1;";
    // The cells a rule gives, as a cellset made under the rules shows them.
    let ruled = || {
        let id = cellset(&s, "Admin");
        let r = by(&s, "Admin", "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal,RuleDerived"), Value::Null);
        let cells = r.body["value"].as_array().unwrap().clone();
        cells
            .iter()
            .filter(|c| c["RuleDerived"] == json!(true))
            .map(|c| c["Ordinal"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    let before = ruled();
    let first = cellset(&s, "Admin");
    let second = cellset(&s, "Admin");
    assert!(!ordinals(&s, "Admin", &first, "$filter=Value gt 0").is_empty());
    assert_eq!(ordinals(&s, "Admin", &second, "$filter=RuleDerived"), before);
    admin(&s, "PATCH", "Cubes('Q')", json!({ "Rules": two_rules }));
    let after = ruled();
    assert!(after.len() > before.len(), "{before:?} {after:?}");
    // The first is read after the rule came; the second was before.
    assert_eq!(ordinals(&s, "Admin", &first, "$filter=RuleDerived"), after);
    assert_eq!(ordinals(&s, "Admin", &second, "$filter=RuleDerived"), before);
    // An order by value works nothing out either.
    let third = cellset(&s, "Admin");
    assert_eq!(ordinals(&s, "Admin", &third, "$orderby=Value desc&$top=1").len(), 1);
    admin(&s, "PATCH", "Cubes('Q')", json!({ "Rules": one_rule }));
    assert_eq!(ordinals(&s, "Admin", &third, "$orderby=RuleDerived desc&$filter=RuleDerived"), before);
    // Once worked out, it stays as it was then.
    admin(&s, "PATCH", "Cubes('Q')", json!({ "Rules": two_rules }));
    assert_eq!(ordinals(&s, "Admin", &third, "$filter=ruleDerived"), before);
}

/// An element's attribute read by a filter or an order is the attribute
/// its listing shows, for every attribute (an alias not set is the
/// element's name, a number or a string not set is null, the caption is
/// the name where none is set, a string a rule gives), for an
/// administrator and for a user with an element hidden; attribute names
/// compare as the listing writes them.
#[test]
fn a_filter_reads_every_element_attribute_as_the_listing_shows_it() {
    let s = model();
    let elements = "Dimensions('R')/Hierarchies('R')/Elements";
    let names = |who: &str, q: &str| -> Vec<String> {
        let r = by(&s, who, "GET", &format!("{elements}?{q}&$select=Name"), Value::Null);
        assert_eq!(r.status, 200, "{q}: {}", r.text);
        r.body["value"].as_array().unwrap().iter().map(|e| e["Name"].as_str().unwrap().to_string()).collect()
    };
    for who in ["Admin", "viewer"] {
        let r = by(&s, who, "GET", &format!("{elements}?$select=Name,Attributes"), Value::Null);
        assert_eq!(r.status, 200, "{}", r.text);
        let shown = r.body["value"].as_array().unwrap().clone();
        assert_eq!(shown.len(), if who == "Admin" { 7 } else { 6 }, "{who}");
        assert_eq!(shown[2]["Attributes"]["Caption"], json!("Row one"));
        assert_eq!(shown[1]["Attributes"]["Tag"], json!("ruled"));
        assert_eq!(shown[3]["Attributes"]["Code"], json!("r2"));
        for a in ["Caption", "Picklist", "Code", "Size", "Tag", "Nothing"] {
            let mut values: Vec<Value> = Vec::new();
            for e in &shown {
                let v = e["Attributes"].get(a).cloned().unwrap_or(Value::Null);
                if !values.contains(&v) {
                    values.push(v);
                }
            }
            for v in values {
                let want: Vec<String> = shown
                    .iter()
                    .filter(|e| e["Attributes"].get(a).unwrap_or(&Value::Null) == &v)
                    .map(|e| e["Name"].as_str().unwrap().to_string())
                    .collect();
                let q = format!("$filter=attributes/{a} eq {}", literal(&v));
                assert_eq!(names(who, &q), want, "{who} {q}");
            }
        }
        // An order by a number (ties in the order of the listing), and by
        // a text.
        let mut want: Vec<&Value> = shown.iter().filter(|e| e["Attributes"]["Size"].is_number()).collect();
        let size = |e: &Value| e["Attributes"]["Size"].as_f64().unwrap();
        want.sort_by(|a, b| size(b).partial_cmp(&size(a)).unwrap());
        let want: Vec<String> = want.iter().map(|e| e["Name"].as_str().unwrap().to_string()).collect();
        assert_eq!(want.len(), 3);
        assert_eq!(names(who, "$filter=Attributes/Size ne null&$orderby=ATTRIBUTES/Size desc"), want, "{who}");
        let mut want: Vec<&Value> = shown.iter().collect();
        let code = |e: &Value| e["Attributes"]["Code"].as_str().unwrap().to_string();
        want.sort_by_key(|e| code(e));
        let want: Vec<String> = want.iter().map(|e| e["Name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names(who, "$orderby=Attributes/Code&$top=100"), want, "{who}");
        // (Names compare as the listing writes them: no attribute is
        // called `size`.)
        assert_eq!(names(who, "$filter=Attributes/size eq 3"), Vec::<String>::new());
        assert_eq!(names(who, "$filter=Attributes/size eq null").len(), shown.len());
    }
}

/// A reader of whether a rule gives a cell (a filter by `RuleDerived`, a
/// write through the cellset) works out no picklist: a picklist given
/// after it is the one the cellset shows, while a cell a rule gives is
/// still refused a value. A listing of `Updateable`, which says whether a
/// cell has a picklist, works them out where it reads them.
#[test]
fn a_reader_of_the_rules_works_out_no_picklist() {
    let s = model();
    let picklists = |id: &str| ordinals(&s, "Admin", id, "$filter=HasPicklist");
    let before = picklists(&cellset(&s, "Admin"));
    let listed = cellset(&s, "Admin");
    let r = by(&s, "Admin", "GET", &format!("Cellsets('{listed}')/Cells?$select=Ordinal,Updateable"), Value::Null);
    assert_eq!(r.status, 200, "{}", r.text);
    let filtered = cellset(&s, "Admin");
    assert!(!ordinals(&s, "Admin", &filtered, "$filter=RuleDerived").is_empty());
    let written = cellset(&s, "Admin");
    let update = |ordinal: u64| {
        by(
            &s,
            "Admin",
            "POST",
            &format!("Cellsets('{written}')/{SCHEMA_ALIAS}.UpdateCells"),
            json!({ "Updates": [{ "Ordinal": ordinal, "Value": 4 }] }),
        )
    };
    // (r0, x) is given by a rule; (r5, v) is not.
    let refused = update(7);
    assert_eq!((refused.status, refused.code()), (400, "278"), "{}", refused.text);
    assert!(refused.text.contains("A rule calculates this cell"), "{}", refused.text);
    assert_eq!(update(30).status, 204);
    // Row r5 is given a picklist.
    admin(
        &s,
        "POST",
        &format!("Cubes('}}ElementAttributes_R')/{SCHEMA_ALIAS}.Update"),
        json!({ "Cells": [{ "Tuple": ["r5", "Picklist"] }], "Value": "static:New:Old" }),
    );
    let after = picklists(&cellset(&s, "Admin"));
    // (Not (r5, x): a rule gives it.)
    assert_eq!(after.iter().filter(|o| !before.contains(o)).copied().collect::<Vec<_>>(), [30, 31, 33]);
    for id in [&filtered, &written] {
        assert_eq!(picklists(id), after, "{id}");
    }
    assert_eq!(picklists(&listed), before);
}

/// The picklists of the cells, as their definitions give them, for an
/// administrator and for a user with a row hidden, worked out by the
/// listing and by a filter: a row's attribute (a static list, a
/// dimension's elements), the control cube (a static list), none. A rule's
/// cell (x) and a cell the reader may not write (every cell of the
/// viewer's) show none, as on the reference server.
#[test]
fn picklists_are_the_lists_their_definitions_give() {
    let s = model();
    let lists = |who: &str, id: &str| -> Vec<(u64, Value)> {
        let r = by(&s, who, "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal,PicklistValues"), Value::Null);
        assert_eq!(r.status, 200, "{}", r.text);
        let cells = r.body["value"].as_array().unwrap().clone();
        cells.iter().map(|c| (c["Ordinal"].as_u64().unwrap(), c["PicklistValues"].clone())).collect()
    };
    for who in ["Admin", "viewer"] {
        let want: Vec<(u64, Value)> = (0..if who == "Admin" { 35 } else { 30 })
            .map(|o| {
                let (row, column) = (o / 5, o % 5);
                let list = match (row, column) {
                    _ if who == "viewer" => json!([]),
                    // (The calculated member's cells have none, nor x's.)
                    (_, 4) | (_, 2) => json!([]),
                    (2, _) => json!(["Yes", "No"]),
                    (3, _) => json!(["v", "w", "x", "s"]),
                    (5, 1) => json!(["P", "Q"]),
                    _ => json!([]),
                };
                (o, list)
            })
            .collect();
        assert_eq!(lists(who, &cellset(&s, who)), want, "{who}");
        // Worked out by a filter first: the same.
        let id = cellset(&s, who);
        let listed: Vec<u64> = want.iter().filter(|(_, l)| l != &json!([])).map(|(o, _)| *o).collect();
        assert_eq!(ordinals(&s, who, &id, "$filter=HasPicklist"), listed, "{who}");
        assert_eq!(lists(who, &id), want, "{who}");
    }
}

/// A filter by `HasDrillthrough` asks the user's rights as the cell's
/// drill scripts do, when the filter runs: a cell whose cell security was
/// taken from the user after the cellset was made, and every cell once the
/// user may no longer run the drill's process, has no drill (the filter
/// stops early only where a cell has no drill with a process at all).
#[test]
fn a_filter_by_drill_asks_the_users_rights_when_it_runs() {
    let s = model();
    let id = cellset(&s, "viewer");
    let before = ordinals(&s, "viewer", &id, "$filter=HasDrillthrough");
    // (Rows Tot, r0, r1, ...; columns v, w, x, s, calc: r0's v is 5.)
    assert!(before.contains(&5) && before.contains(&6), "{before:?}");
    admin(&s, "POST", "Cubes", cube("}CellSecurity_Q", &["R", "M", "}Groups"]));
    admin(
        &s,
        "POST",
        &format!("Cubes('}}CellSecurity_Q')/{SCHEMA_ALIAS}.Update"),
        json!({ "Cells": [{ "Tuple": ["r0", "v", "G"] }], "Value": "NONE" }),
    );
    let want: Vec<u64> = before.iter().copied().filter(|&o| o != 5).collect();
    assert_eq!(ordinals(&s, "viewer", &id, "$filter=HasDrillthrough"), want);
    assert_eq!(ordinals(&s, "Admin", &cellset(&s, "Admin"), "$filter=HasDrillthrough").len(), before.len() + 2);
    right(&s, "}ProcessSecurity", "}Drill_Detail", "G", "NONE");
    assert_eq!(ordinals(&s, "viewer", &id, "$filter=HasDrillthrough"), Vec::<u64>::new());
}
