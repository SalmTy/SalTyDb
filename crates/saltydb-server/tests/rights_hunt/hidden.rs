//! A dimension hidden whole (`}DimensionSecurity`): the cubes over it, its
//! attributes, what is counted of it and of hidden elements elsewhere, the
//! private subsets and views that name them, and the picklists made of it.

use super::kit::*;
use serde_json::{json, Value};

const K_BY_V: &str = "SELECT {[H].[H].Members} ON 0, {[M].[M].[v]} ON 1 FROM [K]";

/// [`started`], and cube `K` of `H` (`HT` of h1 and h2, with the text
/// attribute `Note`) and `M`, v at 5 and 7. Nothing is hidden yet: see
/// [`hide_h`].
fn over_h() -> Server {
    let s = started();
    s.dim("H", "HT:C h1 h2", "HT>h1 HT>h2");
    s.attribute("H", "Note", "String");
    s.put("}ElementAttributes_H", &["h1", "Note"], "hush");
    s.cube("K", &["H", "M"]);
    s.put("K", &["h1", "v"], 5);
    s.put("K", &["h2", "v"], 7);
    s
}

/// `H` hidden from `G1`, every other dimension to read.
fn hide_h(s: &Server) {
    s.rights("}DimensionSecurity", "G1", "A:READ M:READ");
}

fn view(name: &str, mdx: &str) -> Value {
    json!({ "@odata.type": format!("#{}.MDXView", saltydb_server::compat::TYPE_NAMESPACE), "Name": name, "MDX": mdx })
}

fn native(name: &str, rows: Value, titles: Value) -> Value {
    let columns =
        json!([{ "Subset": { "Hierarchy@odata.bind": hier("M"), "Elements@odata.bind": bind(&[("M", "v")]) } }]);
    json!({ "@odata.type": format!("#{}.NativeView", saltydb_server::compat::TYPE_NAMESPACE), "Name": name,
        "Columns": columns, "Rows": rows, "Titles": titles })
}

fn listing(d: &str, elements: &[&str]) -> Value {
    let at: Vec<(&str, &str)> = elements.iter().map(|e| (d, *e)).collect();
    json!({ "Subset": { "Hierarchy@odata.bind": hier(d), "Elements@odata.bind": bind(&at) } })
}

// ----- the cubes over a hidden dimension -----

#[test]
fn a_cube_over_a_hidden_dimension_answers_no_query() {
    let s = over_h();
    let all = format!(
        "SELECT {{{}SUBSETALL([H].[H])}} ON 0, {{[M].[M].[v]}} ON 1 FROM [K]",
        saltydb_core::compat::NAME_PREFIX
    );
    let queries = [
        K_BY_V,
        "SELECT {[H].[H].[h1]} ON 0, {[M].[M].[v]} ON 1 FROM [K]",
        "SELECT {[M].[M].[v]} ON 0 FROM [K] WHERE ([H].[H].[h1])",
        "SELECT {[M].[M].[v]} ON 0 FROM [K]",
        &all,
        "WITH MEMBER [M].[M].[f] AS COUNT([H].[H].Members) SELECT {[M].[M].[f]} ON 0 FROM [K]",
        "WITH MEMBER [M].[M].[f] AS [H].[H].[h1].Properties(\"Note\") SELECT {[M].[M].[f]} ON 0 FROM [K]",
        "SELECT {FILTER([M].[M].Members, [K].([H].[H].[h1], [M].[M].[v]) > 4)} ON 0 FROM [K]",
    ];
    for q in queries {
        assert_eq!(s.mdx("u1", "", q).status, 201, "{q}, before");
    }
    hide_h(&s);
    // (One it has not, too: the same answer.)
    for q in queries.iter().copied().chain(["SELECT {[M].[M].[v]} ON 0 FROM [K] WHERE ([H].[H].[nope])"]) {
        s.mdx("u1", "$expand=Cells,Axes", q).refused(400, "65").silent_of("h1").silent_of("hush");
    }
    for q in queries {
        assert_eq!(s.mdx(ADMIN, "", q).status, 201, "{q}, an administrator");
    }
    // The cube is listed by its own right, without the dimension, and a
    // cube of readable ones is read as ever.
    assert!(s.names("u1", "Cubes?$select=Name").contains(&"K".to_string()));
    assert_eq!(s.names("u1", "Cubes('K')/Dimensions?$select=Name"), ["M"]);
    assert_eq!(s.cell_of("u1", "C", &[("A", "a"), ("M", "v")]), 10);
    // To read again, it answers again.
    s.rights("}DimensionSecurity", "G1", "H:READ");
    assert_eq!(s.grid("u1", K_BY_V), [12, 5, 7]);
}

#[test]
fn nor_its_views() {
    let s = over_h();
    let title = {
        let mut t = listing("H", &["h1"]);
        t["Selected@odata.bind"] = bind(&[("H", "h1")])[0].clone();
        t
    };
    s.admin("POST", "Cubes('K')/Views", view("Asked", K_BY_V));
    s.admin("POST", "Cubes('K')/Views", view("Without", "SELECT {[M].[M].[v]} ON 0 FROM [K]"));
    s.admin("POST", "Cubes('K')/Views", native("Rows", json!([listing("H", &["h1"])]), json!([])));
    s.admin("POST", "Cubes('K')/Views", native("Titled", json!([]), json!([title])));
    s.by("u1", "POST", "Cubes('K')/PrivateViews", view("Own", K_BY_V)).ok();
    let run = |who: &str, at: &str| s.by(who, "POST", &format!("{}?$expand=Cells", act(at, "Execute")), json!({}));
    let all = ["Views('Asked')", "Views('Without')", "Views('Rows')", "Views('Titled')", "PrivateViews('Own')"];
    for v in all {
        run("u1", &format!("Cubes('K')/{v}")).ok();
    }
    hide_h(&s);
    for v in all {
        run("u1", &format!("Cubes('K')/{v}")).refused(400, "65").silent_of("h1");
    }
    run(ADMIN, "Cubes('K')/Views('Titled')").ok();
    // None is made of it either: what is wrong with one told its elements.
    for name in ["h1", "nope"] {
        let v = native("New", json!([listing("H", &[name])]), json!([]));
        s.by("u1", "POST", "Cubes('K')/PrivateViews", v).refused(400, "65").silent_of(name);
    }
    s.by("u1", "POST", "Cubes('C')/PrivateViews", view("New", "SELECT {[A].[A].[a]} ON 0 FROM [C]")).ok();
}

#[test]
fn nor_a_query_of_another_cube_that_names_it() {
    let s = over_h();
    let at_v = "([H].[H].[h1], [M].[M].[v])";
    let asked = [format!("[K].{at_v}"), "[K].([M].[M].[v])".to_string(), format!("LOOKUPCUBE(\"K\", \"{at_v}\")")];
    for (f, v) in asked.iter().zip([5, 12, 5]) {
        assert_eq!(s.formula("u1", f), v, "{f}");
    }
    let set = "{FILTER([M].[M].Members, [K].([H].[H].[h1]) > 4)}";
    assert_eq!(s.set("u1", set), ["v"]);
    hide_h(&s);
    for f in &asked {
        let r = s.ask("u1", f);
        assert!(r.status == 400 && r.text.contains("ObjectSecurityNoReadRights"), "{f}: {}", r.text);
        s.ask(ADMIN, f).ok();
    }
    s.set_of("u1", set).refused(400, "65");
    s.set_of("u1", "{[H].[H].Members}").refused(400, "65");
    assert_eq!(s.set("u1", "{FILTER([M].[M].Members, [C].([A].[A].[a]) > 4)}"), ["v"]);
}

#[test]
fn nor_from_another_database() {
    let s = Server::start(&["a", "b"], |d| {
        if d.name == "b" {
            d.security.trust_users_of = vec!["a".into()];
        }
    });
    s.dim("M", "v w", "");
    s.dim("R", "r1", "");
    s.cube("C", &["R", "M"]);
    let there = "Admin@b";
    for (d, of) in [("H", "h1 h2"), ("M", "v w"), ("R", "r1")] {
        s.dim_at(there, d, of, "");
    }
    s.cube_at(there, "K", &["H", "M"]);
    s.cube_at(there, "L", &["R", "M"]);
    s.put_at(there, "K", &["h1", "v"], 5);
    s.put_at(there, "L", &["r1", "v"], 6);
    s.group("G");
    s.group_at(there, "G");
    s.user("u", &["G"]);
    s.user("u@b", &["G"]);
    let ask = |cube: &str| s.mdx("u", "$expand=Cells", &format!("SELECT {{[M].[M].[v]}} ON 0 FROM [b].[{cube}]"));
    let named = |cube: &str| s.ask("u", &format!("[b].[{cube}].([M].[M].[v])"));
    let kept = ask("K").ok().body["ID"].as_str().unwrap().to_string();
    named("K").ok();
    s.rights_at(there, "}DimensionSecurity", "G", "M:READ R:READ");
    for r in [ask("K"), named("K")] {
        r.refused(400, "65").silent_of("h1");
    }
    let patch = json!([{ "Ordinal": 0, "Value": 9 }]);
    let r = s.by("u", "PATCH", &format!("Cellsets('{kept}')/Cells"), patch.clone());
    assert_eq!(r.status, 400, "{}", r.text);
    assert_eq!(s.cell_of(there, "K", &[("H", "h1"), ("M", "v")]), 5);
    let kept = ask("L").ok().body["ID"].as_str().unwrap().to_string();
    named("L").ok();
    s.by("u", "PATCH", &format!("Cellsets('{kept}')/Cells"), patch).ok();
    assert_eq!(s.cell_of(there, "L", &[("R", "r1"), ("M", "v")]), 9);
}

#[test]
fn nor_is_it_written_or_annotated() {
    let s = over_h();
    let kept = s.cellset("u1", K_BY_V);
    hide_h(&s);
    let update = |h: &str, bound: bool| {
        let cell = match bound {
            true => json!({ "Tuple@odata.bind": bind(&[("H", h), ("M", "v")]) }),
            false => json!({ "Tuple": [h, "v"] }),
        };
        s.by("u1", "POST", &act("Cubes('K')", "Update"), json!({ "Cells": [cell], "Value": 9 }))
    };
    for h in ["h1", "nope"] {
        update(h, true).refused(400, "65").silent_of(h);
        update(h, false).refused(400, "65").silent_of(h);
        let cell = json!({ "Tuple": [h, "v"], "Value": 9 });
        s.by("u1", "POST", &act("Cubes('K')", "UpdateCells"), json!({ "Updates": [cell.clone()] })).refused(400, "65");
        s.in_change_set("u1", "POST", &act("Cubes('K')", "UpdateCells"), json!({ "Updates": [cell] }))
            .refused(400, "65");
        let octets = [("Content-Type", "application/octet-stream")];
        let many = super::spreads::load(&[(h, "v", 9.0)]);
        s.raw("u1", &octets, "POST", "Cubes('K')/saltydb.LoadCells", &many).refused(400, "65");
        let trace = json!({ "Tuple@odata.bind": bind(&[("H", h), ("M", "v")]) });
        s.by("u1", "POST", &act("Cubes('K')", "TraceCellCalculation"), trace).refused(400, "65");
        // (A note asks which cube, then which members: neither is told.)
        let mut of_k = note("n", &[("H", h), ("M", "v")]);
        of_k["ApplicationContext"][0]["Value"] = json!("K");
        let r = s.by("u1", "POST", "Annotations", of_k);
        assert!(r.status == 400 && r.text.contains("does not have access to cube K"), "{h}: {}", r.text);
    }
    let cells = |body: Value| s.by("u1", "PATCH", &format!("Cellsets('{kept}')/Cells"), body);
    cells(json!([{ "Ordinal": 1, "Value": 9 }])).refused(400, "188");
    // By the cellset's own action.
    s.by(
        "u1",
        "POST",
        &act(&format!("Cellsets('{kept}')"), "UpdateCells"),
        json!({ "Updates": [{ "Ordinal": 1, "Value": 9 }] }),
    )
    .refused(400, "65");
    let shown = s.get("u1", &format!("Cellsets('{kept}')/Cells?$select=Updateable"));
    assert!(shown.ok().body["value"].as_array().unwrap().iter().all(|c| c["Updateable"].as_i64().unwrap() & 1 == 1));
    assert_eq!(s.cell_of(ADMIN, "K", &[("H", "h1"), ("M", "v")]), 5);
    s.put("K", &["h1", "v"], 9);
    assert_eq!(s.write("u1", "C", &["a", "v"], 11).status, 204);
}

#[test]
fn administrators_of_the_model_and_of_security_query_it_as_ever() {
    let s = over_h();
    s.user("dana", &["DataAdmin"]);
    s.user("sela", &["SecurityAdmin"]);
    s.rights("}CubeSecurity", "G1", "K:READ C:READ");
    hide_h(&s);
    assert_eq!(s.grid("dana", K_BY_V), [12, 5, 7]);
    assert_eq!(s.write("dana", "K", &["h1", "v"], 6).status, 204);
    // (Read with its values masked.)
    assert_eq!(s.grid("sela", K_BY_V), [Value::Null, Value::Null, Value::Null]);
    s.mdx("u1", "", K_BY_V).refused(400, "65");
}

// ----- its attributes -----

#[test]
fn the_attributes_of_a_hidden_dimension_are_hidden_with_it() {
    let s = over_h();
    s.attribute("A", "Note", "String");
    let attributes = "}ElementAttributes_H";
    let query = |d: &str| {
        let a = format!("[}}ElementAttributes_{d}]");
        s.mdx("u1", "$expand=Cells", &format!("SELECT {{{a}.{a}.Members}} ON 0 FROM {a}"))
    };
    let kept = query("H").ok().body["ID"].as_str().unwrap().to_string();
    hide_h(&s);
    query("H").refused(400, "65").silent_of("hush");
    let update = json!({ "Updates": [{ "Ordinal": 0, "Value": "loud" }] });
    s.by("u1", "POST", &act(&format!("Cellsets('{kept}')"), "UpdateCells"), update).refused(400, "65");
    query("A").ok();
    // Its names: the dimension of them is hidden with the one they are of.
    for path in ["Dimensions", "Dimensions('X')", "Dimensions('X')/Hierarchies('X')/Elements"] {
        let of = |d: &str| s.get("u1", &path.replace('X', &in_address(&format!("}}ElementAttributes_{d}"))));
        match path.contains('X') {
            true => {
                of("H").refused(404, "278").silent_of("Note");
                of("A").ok();
            }
            false => assert!(!of("H").ok().text.contains(attributes) && of("A").text.contains("}ElementAttributes_A")),
        }
    }
    s.set_of("u1", &format!("{{[{attributes}].[{attributes}].Members}}")).refused(400, "65");
    assert_eq!(s.write("u1", attributes, &["h1", "Note"], "loud").status, 400);
    assert_eq!(s.names(ADMIN, &format!("{}/Elements", hier(attributes))), ["Note"]);
    // The cube is listed by its own right, as on the reference server.
    s.rights("}CubeSecurity", "G1", "}ElementAttributes_H:READ C:READ");
    assert!(s.names("u1", "Cubes?$select=Name").contains(&attributes.to_string()));
    query("H").refused(400, "65");
    s.rights("}CubeSecurity", "G1", "}ElementAttributes_H:NONE");
    assert!(!s.names("u1", "Cubes?$select=Name").contains(&attributes.to_string()));
}

// ----- counts -----

fn cardinality(s: &Server, who: &str, path: &str) -> Value {
    s.get(who, &format!("{path}?$select=Cardinality")).ok().body["Cardinality"].clone()
}

fn levels(s: &Server, who: &str, path: &str) -> Vec<i64> {
    let r = s.get(who, &format!("{path}/Levels?$select=Cardinality"));
    r.ok().body["value"].as_array().unwrap().iter().map(|l| l["Cardinality"].as_i64().unwrap()).collect()
}

fn count(s: &Server, who: &str, path: &str) -> String {
    s.get(who, &format!("{path}/$count")).ok().text.clone()
}

#[test]
fn hidden_elements_are_counted_nowhere() {
    let s = started();
    // `y` is under both totals, `deep` alone on the last level.
    s.dim("E", "T1:C T2:C mid:C x y z deep", "T1>x T1>y T2>y T2>mid mid>deep T2>z");
    s.elements("E", "G1", "T1:READ mid:READ x:READ y:READ z:READ");
    let e = hier("E");
    // T2 and deep are hidden: `y` is under T1 alone then.
    assert_eq!((cardinality(&s, "u1", &e), cardinality(&s, ADMIN, &e)), (json!(5), json!(8)));
    assert_eq!(
        (count(&s, "u1", &format!("{e}/Members")), count(&s, ADMIN, &format!("{e}/Members"))),
        ("5".into(), "8".into())
    );
    assert_eq!(
        (count(&s, "u1", &format!("{e}/Elements")), count(&s, ADMIN, &format!("{e}/Elements"))),
        ("5".into(), "7".into())
    );
    assert_eq!((levels(&s, "u1", &e), levels(&s, ADMIN, &e)), (vec![1, 4], vec![2, 4, 1]));
    assert_eq!(
        (count(&s, "u1", &format!("{e}/Levels")), count(&s, ADMIN, &format!("{e}/Levels"))),
        ("2".into(), "3".into())
    );
    s.get("u1", &format!("{e}/Levels(2)")).refused(404, "278");
    s.get(ADMIN, &format!("{e}/Levels(2)")).ok();
    // The same to a query, on the hierarchy of an axis and in a filter.
    s.cube("Q", &["E", "M"]);
    let q = "SELECT {[E].[E].Members} ON 0 FROM [Q]";
    let seen = |who: &str| {
        let r = s.mdx(
            who,
            "$expand=Axes($expand=Hierarchies($select=Cardinality),Tuples($expand=Members($select=Name)))",
            q,
        );
        let axis = &r.ok().body["Axes"][0];
        (axis["Hierarchies"][0]["Cardinality"].clone(), axis["Tuples"].as_array().unwrap().len())
    };
    assert_eq!((seen("u1"), seen(ADMIN)), ((json!(5), 5), (json!(8), 8)));
    let filtered = |who: &str, n: i32| s.names(who, &format!("Dimensions('E')/Hierarchies?$filter=Cardinality eq {n}"));
    assert_eq!((filtered("u1", 5).len(), filtered("u1", 8).len(), filtered(ADMIN, 8).len()), (1, 0, 1));
    assert_eq!(
        (s.formula("u1", "[E].[E].Levels.Count"), s.formula(ADMIN, "[E].[E].Levels.Count")),
        (json!(2), json!(3))
    );
    assert!(!s.ask("u1", "[E].[E].Levels(2).Members.Count").text.contains("0 to 2"));
    // A dimension without rights on its elements is counted as it is.
    assert_eq!(cardinality(&s, "u1", &hier("A")), 4);
}

/// (Tests beside this one count too: far fewer than the requests here.)
#[test]
fn a_page_of_elements_counts_nobodys_elements() {
    use std::sync::atomic::Ordering;
    const REQUESTS: u64 = 400;
    let s = c_hidden();
    let id = s.cellset("u1", "SELECT {[A].[A].Members} ON 0, {[M].[M].[v]} ON 1 FROM [C]");
    let a = hier("A");
    let paths = [
        format!("{a}/Elements?$top=2"),
        format!("{a}/Elements('Tot')/Components"),
        format!("{a}?$select=Name"),
        format!("{a}/Name"),
        "Dimensions('A')/Hierarchies?$filter=Name eq 'A'&$select=Name".to_string(),
        format!("Cellsets('{id}')?$expand=Axes($expand=Hierarchies($select=Name))"),
    ];
    let counted = || saltydb_core::security::HIERARCHIES_COUNTED.load(Ordering::Relaxed);
    for path in &paths {
        let before = counted();
        for _ in 0..REQUESTS {
            s.get("u1", path).ok().silent_of("\"c\"");
        }
        let n = counted() - before;
        assert!(n < REQUESTS / 2, "{path}: counted {n} times");
    }
    // One tag, by whatever road, whoever reads it and whatever is shown (of
    // a listing its own comes after it).
    let tag = s.get(ADMIN, &a).header("ETag").to_string();
    assert!(!tag.is_empty());
    for path in [&a, &paths[0], &paths[1], &paths[2]] {
        let of_the_object = s.get("u1", path).header("ETag").split('-').next().unwrap().to_string();
        assert_eq!(of_the_object.trim_end_matches('"'), tag.trim_end_matches('"'), "{path}");
    }
    assert_eq!(s.get("u1", &a).body["@odata.etag"], tag);
    assert_eq!(s.get("u1", &paths[2]).body["@odata.etag"], tag);
    // Shown, it is what the user sees.
    assert_eq!((cardinality(&s, "u1", &a), s.get("u1", &a).body["Cardinality"].clone()), (json!(3), json!(3)));
    assert_eq!(s.get("u1", &format!("{a}/Cardinality")).body["value"], 3);
}

#[test]
fn an_element_under_hidden_parents_alone_is_counted_once() {
    let s = started();
    s.dim("E", "T1:C T2:C T3:C S:C a b", "T1>S T2>S T3>b S>a T1>a");
    s.elements("E", "G1", "S:READ a:READ b:READ");
    let e = hier("E");
    // (To an administrator S and what is under it twice, a once more.)
    assert_eq!(cardinality(&s, ADMIN, &e), 9);
    assert_eq!(cardinality(&s, "u1", &e), 3);
    assert_eq!(s.names("u1", &format!("{e}/Members")), ["S", "a", "b"]);
    assert_eq!(s.set("u1", "{[E].[E].Members}"), ["S", "a", "b"]);
    s.put("}ElementSecurity_E", &["T1", "G1"], "READ");
    s.put("}ElementSecurity_E", &["T2", "G1"], "READ");
    // T1 of S (of a) and a, T2 of S (of a), then b.
    assert_eq!(cardinality(&s, "u1", &e), 8);
    for listed in [s.names("u1", &format!("{e}/Members")), s.set("u1", "{[E].[E].Members}")] {
        assert_eq!(listed, ["T1", "S", "a", "a", "T2", "S", "a", "b"]);
    }
}

#[test]
fn a_hidden_dimension_in_a_kept_cellset_counts_nothing() {
    let s = over_h();
    let id = s.cellset("u1", K_BY_V);
    let h = format!("Cellsets('{id}')/Axes(0)/Hierarchies('H')");
    let counted = |who: &str| {
        let expand =
            "$expand=Hierarchies($select=Cardinality;$expand=Levels($select=Cardinality),Elements($select=Name))";
        s.get(who, &format!("Cellsets('{id}')/Axes(0)?{expand}")).ok().body["Hierarchies"][0].clone()
    };
    assert_eq!(counted("u1")["Cardinality"], 3);
    hide_h(&s);
    let c = counted("u1");
    assert_eq!((&c["Cardinality"], &c["Levels"], &c["Elements"]), (&json!(0), &json!([]), &json!([])), "{c}");
    assert_eq!(cardinality(&s, "u1", &h), 0);
    // Its level from a member of it.
    let of_a_member = "$expand=Tuples($expand=Members($select=Name;$expand=Level($select=Cardinality)))";
    let r = s.get("u1", &format!("Cellsets('{id}')/Axes(0)?{of_a_member}"));
    assert_eq!(r.ok().body["Tuples"][1]["Members"][0]["Level"]["Cardinality"], 0, "{}", r.text);
}

#[test]
fn a_kept_cellset_counts_the_elements_by_their_rights_now() {
    // (By name: the dimension's elements are others at their ids since.)
    let s = started();
    s.elements("A", "G1", "Tot:READ a:READ b:READ c:READ");
    let id = s.cellset("u1", "SELECT {[A].[A].Members} ON 0, {[M].[M].[v]} ON 1 FROM [C]");
    let h = format!("Cellsets('{id}')/Axes(0)/Hierarchies('A')");
    assert_eq!(cardinality(&s, "u1", &h), 4);
    s.admin("DELETE", &format!("{}/Elements('a')", hier("A")), Value::Null);
    s.put("}ElementSecurity_A", &["b", "G1"], "NONE");
    assert_eq!(count(&s, "u1", &format!("{h}/Elements")), "2");
    assert_eq!(cardinality(&s, "u1", &h), 2);
}

// ----- subsets and views of one's own -----

/// The answers for a hidden name and for one that is not there: the same,
/// but for the name.
#[track_caller]
fn no_such(r: &Answer, name: &str) {
    r.refused(404, "278");
    assert_eq!(r.body["error"]["message"], format!("Element '{name}' does not exist."), "{}", r.text);
}

#[test]
fn a_private_subset_of_a_hidden_element_is_as_one_of_none() {
    let s = c_hidden();
    s.attribute("A", "Cap", "Alias");
    s.put("}ElementAttributes_A", &["c", "Cap"], "Sea");
    let subsets = format!("{}/PrivateSubsets", hier("A"));
    let made = |name: &str, of: &[&str]| {
        let at: Vec<(&str, &str)> = of.iter().map(|e| ("A", *e)).collect();
        json!({ "Name": name, "Elements@odata.bind": bind(&at) })
    };
    s.by("u1", "POST", &subsets, made("Own", &["a"])).ok();
    let own = format!("{subsets}('Own')");
    let at = |e: &str| bind(&[("A", e)]);
    // (By the alias of the hidden one, its name stays untold.)
    for e in ["c", "nope", "Sea"] {
        no_such(&s.by("u1", "POST", &subsets, made("New", &["a", e])), e);
        no_such(&s.by("u1", "PATCH", &own, json!({ "Elements@odata.bind": at(e) })), e);
        no_such(&s.by("u1", "PUT", &format!("{own}/Elements/$ref"), json!([{ "@odata.id": at(e)[0] }])), e);
        no_such(&s.by("u1", "DELETE", &format!("{own}/Elements('{e}')"), Value::Null), e);
        let session = json!({ "Subset": made("Now", &["b", e]) });
        no_such(&s.by("u1", "POST", &act(&hier("A"), "CreateSessionSubset"), session), e);
        no_such(&s.in_change_set("u1", "POST", &subsets, made("New", &["a", e])), e);
    }
    // Of a hidden one and one that is not there, the first is told of.
    no_such(&s.by("u1", "POST", &subsets, made("New", &["nope", "c"])), "nope");
    no_such(&s.by("u1", "POST", &subsets, made("New", &["c", "nope"])), "c");
    assert_eq!(s.names("u1", &subsets), ["Own"]);
    s.by("u1", "PATCH", &own, json!({ "Elements@odata.bind": at("b") })).ok();
    assert_eq!(s.names("u1", &format!("{own}/Elements")), ["a", "b"]);
    s.by("u1", "POST", &act(&hier("A"), "CreateSessionSubset"), json!({ "Subset": made("Now", &["b"]) })).ok();
    s.by(ADMIN, "POST", &subsets, made("New", &["c"])).ok();
}

#[test]
fn a_private_subset_whose_element_was_hidden_since_is_kept_without_it() {
    let s = started();
    let subsets = format!("{}/PrivateSubsets", hier("A"));
    s.by("u1", "POST", &subsets, json!({ "Name": "Own", "Elements@odata.bind": bind(&[("A", "a"), ("A", "c")]) })).ok();
    s.admin(
        "POST",
        &format!("{}/Subsets", hier("A")),
        json!({ "Name": "All", "Elements@odata.bind": bind(&[("A", "b"), ("A", "c")]) }),
    );
    s.elements("A", "G1", "Tot:READ a:READ b:READ c:NONE");
    let s = s.restarted();
    let of = |name: &str| s.names("u1", &format!("{subsets}('{name}')/Elements"));
    assert_eq!(of("Own"), ["a"]);
    // Changed, added to, and saved under another name (a public one too).
    s.by("u1", "PATCH", &format!("{subsets}('Own')"), json!({ "Expression": null })).ok();
    s.by("u1", "PATCH", &format!("{subsets}('Own')"), json!({ "Elements@odata.bind": bind(&[("A", "b")]) })).ok();
    assert_eq!(of("Own"), ["a", "b"]);
    let save = |from: String| {
        s.by("u1", "POST", &act(&from, "SaveAs"), json!({ "Name": "Copy", "MakePrivate": true })).ok().silent_of("'c'");
    };
    save(format!("{subsets}('Own')"));
    assert_eq!(of("Copy"), ["a", "b"]);
    save(format!("{}/Subsets('All')", hier("A")));
    assert_eq!(of("Copy"), ["b"]);
    s.put("}ElementSecurity_A", &["c", "G1"], "READ");
    assert_eq!((of("Own"), of("Copy")), (vec!["a".to_string(), "b".into()], vec!["b".to_string()]));
}

#[test]
fn a_private_view_of_a_hidden_element_is_as_one_of_none() {
    let s = c_hidden();
    let titled = |e: &str| {
        let mut t = listing("A", &["a"]);
        t["Selected@odata.bind"] = bind(&[("A", e)])[0].clone();
        t
    };
    let post = |v: Value| s.by("u1", "POST", "Cubes('C')/PrivateViews", v);
    for e in ["c", "nope"] {
        no_such(&post(native("New", json!([listing("A", &["a", e])]), json!([]))), e);
        no_such(&post(native("New", json!([]), json!([titled(e)]))), e);
    }
    post(native("New", json!([listing("A", &["a"])]), json!([]))).ok();
    let patch =
        |e: &str| s.by("u1", "PATCH", "Cubes('C')/PrivateViews('New')", json!({ "Rows": [listing("A", &[e])] }));
    for e in ["c", "nope"] {
        no_such(&patch(e), e);
    }
    patch("b").ok();
    // One hidden since stays in the view: another part of it is changed.
    s.elements("A", "G1", "b:NONE");
    s.by("u1", "PATCH", "Cubes('C')/PrivateViews('New')", json!({ "SuppressEmptyRows": true })).ok();
}

#[test]
fn a_view_and_a_subset_tell_no_name_of_a_hidden_dimension() {
    let s = over_h();
    let id = s.cellset("u1", K_BY_V);
    s.attribute("H", "Other", "Alias");
    s.put("}ElementAttributes_H", &["h1", "Other"], "first");
    hide_h(&s);
    // (Of another cube than the view's, and its elements without rights of
    // their own.)
    let of_h = |e: &str| native("Guess", json!([listing("A", &["a"]), listing("H", &[e])]), json!([]));
    let titled = |e: &str| {
        let mut t = listing("H", &[]);
        t["Selected@odata.bind"] = bind(&[("H", e)])[0].clone();
        native("Guess", json!([listing("A", &["a"])]), json!([t]))
    };
    s.by("u1", "POST", "Cubes('C')/PrivateViews", native("Own", json!([listing("A", &["a"])]), json!([]))).ok();
    let answers = |e: &str| {
        let of = |r: Answer| {
            assert!(r.status >= 400, "{}", r.text);
            (r.status, r.text.replace(e, "*"))
        };
        let rows = json!({ "Rows": [listing("H", &[e])] });
        let subset = json!({ "Subset": { "Name": "Guess", "Elements@odata.bind": bind(&[("H", e)]) } });
        let from = format!("Cellsets('{id}')/Axes(0)/Hierarchies('H')");
        [
            of(s.by("u1", "POST", "Cubes('C')/PrivateViews", of_h(e))),
            of(s.by("u1", "POST", "Cubes('C')/PrivateViews", titled(e))),
            of(s.by("u1", "PATCH", "Cubes('C')/PrivateViews('Own')", rows)),
            of(s.by("u1", "POST", &act(&from, "CreateSessionSubset"), subset.clone())),
            of(s.by("u1", "POST", &act(&hier("H"), "CreateSessionSubset"), subset)),
        ]
    };
    let none = answers("nope");
    assert_eq!((none[0].0, none[1].0, none[2].0), (400, 400, 400), "{none:?}");
    assert_eq!(answers("h1"), none);
    assert_eq!(answers("first"), none);
}

/// As the documentation says of them (security.md, object security).
#[test]
fn positions_are_among_all_elements() {
    let s = started();
    s.elements("A", "G1", "Tot:READ b:READ c:READ a:NONE");
    let places = |who: &str, of: &str, place: &str| {
        let r = s.get(who, &format!("{}/{of}?$select=Name,{place}", hier("A")));
        let one = |e: &Value| (e["Name"].as_str().unwrap().to_string(), e[place].as_u64().unwrap());
        r.ok().body["value"].as_array().unwrap().iter().map(one).collect::<Vec<_>>()
    };
    for (of, place) in [("Elements", "Index"), ("Members", "Ordinal")] {
        let mut all = places(ADMIN, of, place);
        all.retain(|(name, _)| name != "a");
        assert_eq!(all.len(), 3);
        assert_eq!(places("u1", of, place), all, "{of}");
    }
}

// ----- picklists -----

#[test]
fn a_picklist_of_a_hidden_dimension_takes_no_value() {
    let s = over_h();
    s.dim("P", "p1 p2", "");
    s.cube("L", &["P", "A", "M"]);
    let subsets = |d: &str| format!("{}/Subsets", hier(d));
    for (d, e) in [("H", "h1"), ("A", "a")] {
        s.admin("POST", &subsets(d), json!({ "Name": "some", "Elements@odata.bind": bind(&[(d, e)]) }));
        s.admin("POST", &subsets(d), json!({ "Name": "every", "Expression": format!("{{[{d}].[{d}].Members}}") }));
    }
    s.attribute("P", "Picklist", "String");
    s.rights("}DimensionSecurity", "G1", "A:READ M:READ P:READ");
    let write = |p: &str, v: &str| s.write("u1", "L", &[p, "a", "s"], v);
    let by_attribute = |def: &str| {
        for d in ["", def] {
            s.put("}ElementAttributes_P", &["p1", "Picklist"], d);
        }
    };
    let held = |def: &str| {
        let refused = [write("p1", "h1"), write("p1", "nope")];
        for r in &refused {
            r.refused(400, "285");
            assert_eq!(r.text, refused[0].text, "{def}");
        }
        assert_eq!(write("p1", "").status, 204, "{def}");
        // By a cellset, in a change set, and of many cells at once.
        let q = "SELECT {[M].[M].[s]} ON 0 FROM [L] WHERE ([P].[P].[p1], [A].[A].[a])";
        let id = s.cellset("u1", q);
        for v in ["h1", "nope"] {
            let one = json!([{ "Ordinal": 0, "Value": v }]);
            s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), one.clone()).refused(400, "243");
            let all = json!({ "Updates": one });
            s.by("u1", "POST", &act(&format!("Cellsets('{id}')"), "UpdateCells"), all).refused(400, "278");
            let cells = json!({ "Updates": [{ "Tuple": ["p2", "a", "s"], "Value": "x" }, { "Tuple": ["p1", "a", "s"], "Value": v }] });
            s.by("u1", "POST", &act("Cubes('L')", "UpdateCells"), cells.clone()).refused(400, "285");
            s.in_change_set("u1", "POST", &act("Cubes('L')", "UpdateCells"), cells).refused(400, "285");
        }
        let shown = s.mdx("u1", "$expand=Cells($select=PicklistValues)", q);
        let shown = &shown.ok().body["Cells"][0]["PicklistValues"];
        assert!(shown.as_array().is_none_or(Vec::is_empty), "{def}: {shown}");
    };
    for def in ["dimension:H", "subset:H:some", "subset:H:every"] {
        by_attribute(def);
        held(def);
        assert_eq!(s.write(ADMIN, "L", &["p1", "a", "s"], "h1").status, 204, "{def}: an administrator's");
        s.put("L", &["p1", "a", "s"], "");
    }
    for def in ["dimension:A", "subset:A:some", "subset:A:every"] {
        by_attribute(def);
        assert_eq!(write("p1", "a").status, 204, "{def}");
        write("p1", "nope").refused(400, "285");
    }
    by_attribute("");
    // From the cube of picklists, stored and by a rule.
    let lists = "}PickList_L";
    s.dim("}PickList", "Value:S", "");
    s.cube(lists, &["P", "A", "M", "}PickList"]);
    s.put(lists, &["p1", "a", "s", "Value"], "dimension:H");
    held("the cell's own");
    s.put(lists, &["p1", "a", "s", "Value"], "");
    s.rules(lists, "['p1','a','s','Value'] = S: 'subset:H:every';");
    held("by a rule");
    assert_eq!(write("p2", "anything").status, 204);
}

#[test]
fn a_picklist_whose_query_reads_what_is_hidden_takes_no_value() {
    let s = over_h();
    s.dim("P", "p1 p2 p3", "");
    s.cube("L", &["P", "A", "M"]);
    s.cube("Brief", &["A", "M"]);
    for a in ["a", "b"] {
        s.put("Brief", &[a, "v"], 1);
    }
    s.attribute("P", "Picklist", "String");
    let filtered = |by: &str| format!("{{FILTER([A].[A].Members, {by} > 0)}}");
    let base = format!("{{{}SUBSETTOSET([A].[A], \"base\")}}", saltydb_core::compat::NAME_PREFIX);
    let subsets = format!("{}/Subsets", hier("A"));
    s.admin("POST", &subsets, json!({ "Name": "base", "Elements@odata.bind": bind(&[("A", "a")]) }));
    for (name, of) in [
        ("cube", filtered("[K].([H].[H].[h1], [M].[M].[v])")),
        ("dimension", filtered("COUNT([H].[H].Members)")),
        ("open", filtered("[C].([M].[M].[v])")),
        ("gone", filtered("[Brief].([M].[M].[v])")),
        ("within", base),
    ] {
        s.admin("POST", &subsets, json!({ "Name": name, "Expression": of }));
    }
    // (The attribute's own cell is held to the list it gives.)
    let list = |def: &str| {
        for d in [String::new(), format!("subset:A:{def}")] {
            s.put("}ElementAttributes_P", &["p1", "Picklist"], d);
        }
    };
    let write = |v: &str| s.write("u1", "L", &["p1", "a", "s"], v);
    let q = "SELECT {[M].[M].[s]} ON 0 FROM [L] WHERE ([P].[P].[p1], [A].[A].[a])";
    let offered = |who: &str| {
        let cells = s.mdx(who, "$expand=Cells($select=PicklistValues)", q);
        cells.ok().body["Cells"][0]["PicklistValues"].as_array().map(Vec::len)
    };
    // (What a value not in the list is answered, by each road.)
    let refusals = |v: &str| {
        let id = s.cellset("u1", q);
        let one = json!([{ "Ordinal": 0, "Value": v }]);
        let many = json!({ "Updates": [{ "Tuple": ["p2", "a", "s"], "Value": "x" }, { "Tuple": ["p1", "a", "s"], "Value": v }] });
        [
            write(v),
            s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), one),
            s.by("u1", "POST", &act("Cubes('L')", "UpdateCells"), many.clone()),
            s.in_change_set("u1", "POST", &act("Cubes('L')", "UpdateCells"), many),
        ]
        .map(|r| (r.status, r.text))
    };
    for def in ["cube", "dimension", "open", "gone"] {
        list(def);
        write("a").ok();
        assert!(offered("u1").is_some_and(|n| n > 0), "{def}");
    }
    list("open");
    let not_in_it = refusals("nope");
    assert_eq!(not_in_it.each_ref().map(|r| r.0), [400; 4], "{not_in_it:?}");

    // The cube hidden by its own right, the dimension by its.
    s.rights("}CubeSecurity", "G1", "C:READ L:WRITE Brief:READ }ElementAttributes_P:READ");
    s.rights("}DimensionSecurity", "G1", "A:READ M:READ P:READ");
    for def in ["cube", "dimension"] {
        list(def);
        for v in ["a", "b", "nope"] {
            assert_eq!(refusals(v), not_in_it, "{def}: {v}");
        }
        write("").ok();
        assert_eq!(offered("u1").unwrap_or(0), 0, "{def}");
        // Its query is an administrator's as before.
        assert!(offered(ADMIN).is_some_and(|n| n > 0), "{def}");
        s.put("L", &["p1", "a", "s"], "a");
        s.write(ADMIN, "L", &["p1", "a", "s"], "nope").refused(400, "285");
    }
    list("open");
    write("a").ok();
    assert_eq!(refusals("nope"), not_in_it);

    // A subset of the user's own that fails is no reason for everybody.
    list("within");
    write("a").ok();
    let own = json!({ "Name": "base", "Expression": filtered("[Brief].([M].[M].[v])") });
    s.by("u1", "POST", &format!("{}/PrivateSubsets", hier("A")), own).ok();
    s.admin("DELETE", "Cubes('Brief')", Value::Null);
    assert_eq!(refusals("nope"), not_in_it);

    // One that fails for everybody lists nothing for anybody: as it was.
    list("gone");
    for who in ["u1", ADMIN] {
        s.write(who, "L", &["p1", "a", "s"], "nope").ok();
        assert_eq!(offered(who).unwrap_or(0), 0);
    }
}
