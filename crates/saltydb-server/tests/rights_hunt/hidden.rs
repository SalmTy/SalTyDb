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
    let queries = [
        K_BY_V,
        "SELECT {[H].[H].[h1]} ON 0, {[M].[M].[v]} ON 1 FROM [K]",
        "SELECT {[M].[M].[v]} ON 0 FROM [K] WHERE ([H].[H].[h1])",
        "SELECT {[M].[M].[v]} ON 0 FROM [K]",
        "SELECT {TM1SUBSETALL([H].[H])} ON 0, {[M].[M].[v]} ON 1 FROM [K]",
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
