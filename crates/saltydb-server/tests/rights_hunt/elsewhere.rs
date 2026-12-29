//! Queries of another database of the server: whoever runs them has the
//! rights that database gives its user of the name, in every part of them.

use super::kit::*;
use serde_json::{json, Value};

const THERE: &str = "Admin@b";

/// Databases `a` (cube `C` of `A` and `M`) and `b`, which takes `a`'s
/// users: cube `Open` of `R` (r1, r2, r3) and `M`, v at 1, 2 and 3, and
/// cube `Pay` of the same. `u` is a user of both, in `G` of each; in `a`
/// `R` has r1, r2, r3 and one more, x9.
fn both() -> Server {
    let s = Server::start(&["a", "b"], |d| {
        if d.name == "b" {
            d.security.trust_users_of = vec!["a".into()];
        }
    });
    s.dim("M", "v p", "");
    s.dim("R", "r1 r2 r3 x9", "");
    s.cube("C", &["R", "M"]);
    s.dim_at(THERE, "R", "r1 r2 r3", "");
    s.dim_at(THERE, "M", "v p", "");
    for cube in ["Open", "Pay"] {
        s.cube_at(THERE, cube, &["R", "M"]);
    }
    for (i, r) in ["r1", "r2", "r3"].iter().enumerate() {
        s.put_at(THERE, "Open", &[r, "v"], i as i32 + 1);
        s.put_at(THERE, "Open", &[r, "p"], (i as i32 + 1) * 100);
    }
    s.group_at(ADMIN, "G");
    s.group_at(THERE, "G");
    s.user("u", &["G"]);
    s.user("u@b", &["G"]);
    s
}

/// The rows r1, r2, r3 and x9 of a formula at `a`.
fn column(s: &Server, who: &str, formula: &str) -> Vec<Value> {
    s.grid(who, &format!("WITH MEMBER [M].[M].[f] AS {formula} SELECT {{[M].[M].[f]}} ON 0, {{[R].[R].[r1],[R].[R].[r2],[R].[R].[r3],[R].[R].[x9]}} ON 1 FROM [C]"))
}

#[test]
fn a_member_hidden_there_is_a_cell_without_a_value() {
    // A dimension the tuple leaves out takes the query's member where that
    // database has it; x9 it has for nobody: the default member's cell, for
    // everybody. r2 is hidden from u there: no value, not another cell's.
    let s = both();
    s.elements_at(THERE, "R", "G", "r1:READ r3:READ");
    let left_out = "[b].[Open].([M].[M].[v])";
    assert_eq!(column(&s, ADMIN, left_out), [1, 2, 3, 1]);
    assert_eq!(column(&s, "u", left_out), [json!(1), Value::Null, json!(3), json!(1)]);
    // The default member there hidden: no value at x9 either.
    s.put_at(THERE, "}ElementSecurity_R", &["r1", "G"], "NONE");
    assert_eq!(column(&s, "u", left_out), [Value::Null, Value::Null, json!(3), Value::Null]);
    // Named, it is no member: no cell.
    assert_eq!(column(&s, "u", "[b].[Open].([R].[R].[r2], [M].[M].[v])")[0], Value::Null);
    assert_eq!(column(&s, "u", "[b].[Open].([R].[R].[r3], [M].[M].[v])")[0], 3);
}

/// A formula that reads `Open` at p of one row or of another by a
/// condition on `cube` there.
fn by_condition(cube: &str) -> String {
    format!("[b].[Open].(IIF([{cube}].([R].[R].[r1], [M].[M].[v]) > 5, [R].[R].[r1], [R].[R].[r3]), [M].[M].[p])")
}

#[test]
fn a_cube_hidden_there_is_not_read_inside_a_tuple() {
    let s = both();
    s.rights_at(THERE, "}CubeSecurity", "G", "Open:READ");
    for v in [1, 9] {
        s.put_at(THERE, "Pay", &["r1", "v"], v);
        let q = format!("WITH MEMBER [M].[M].[f] AS {} SELECT {{[M].[M].[f]}} ON 0 FROM [C]", by_condition("Pay"));
        s.mdx("u", "$expand=Cells($select=Value)", &q).refused(400, "65");
        assert_eq!(column(&s, ADMIN, &by_condition("Pay"))[0], if v > 5 { 100 } else { 300 });
    }
    s.rights_at(THERE, "}CubeSecurity", "G", "Pay:READ");
    assert_eq!(column(&s, "u", &by_condition("Pay"))[0], 100);
}

#[test]
fn a_cell_hidden_there_leaves_a_tuple_no_value() {
    let s = both();
    s.cube_at(THERE, "}CellSecurity_Pay", &["R", "M", "}Groups"]);
    s.put_at(THERE, "}CellSecurity_Pay", &["r1", "v", "G"], "NONE");
    let filtered = "[b].[Open].(FILTER({[R].[R].Members}, [Pay].([M].[M].[v]) > 5).Item(0), [M].[M].[p])";
    s.put_at(THERE, "Pay", &["r2", "v"], 8);
    for v in [1, 9] {
        s.put_at(THERE, "Pay", &["r1", "v"], v);
        // (Neither of the two cells it may choose, whatever the hidden one
        // holds: which it is would tell of it.)
        assert_eq!(column(&s, "u", &by_condition("Pay"))[0], Value::Null, "{v}");
        assert_eq!(column(&s, "u", filtered)[0], Value::Null, "{v}");
        assert_eq!(column(&s, ADMIN, filtered)[0], if v > 5 { 100 } else { 200 });
    }
    s.put_at(THERE, "}CellSecurity_Pay", &["r1", "v", "G"], "READ");
    assert_eq!((&column(&s, "u", &by_condition("Pay"))[0], &column(&s, "u", filtered)[0]), (&json!(100), &json!(100)));
}

#[test]
fn a_cube_masked_there_is_empty_inside_a_tuple() {
    let s = both();
    s.rights_at(THERE, "}CubeSecurity", "G", "Open:READ Pay:READ");
    s.put_at(THERE, "Pay", &["r1", "v"], 9);
    let count =
        "[b].[Open].([R].[R].Members.Item(Count(FILTER({[R].[R].Members}, [Pay].([M].[M].[v]) > 5))), [M].[M].[p])";
    assert_eq!(column(&s, "u", count)[0], 200, "one cell of Pay is over 5: the second row");
    // A security administrator there reads every cube with its values
    // masked: `Open` too, so no value comes of it at all.
    s.user("sa", &["ADMIN"]);
    s.user("sa@b", &["SecurityAdmin"]);
    assert_eq!(column(&s, "sa", count)[0], Value::Null);
}

#[test]
fn a_dimension_hidden_there_is_not_named_inside_a_tuple() {
    let s = both();
    s.dim_at(THERE, "Vault", "g1 g2", "");
    s.rights_at(THERE, "}DimensionSecurity", "G", "R:READ M:READ");
    let by = "[b].[Open].(IIF(Count([Vault].[Vault].Members) > 1, [R].[R].[r1], [R].[R].[r3]), [M].[M].[p])";
    let q = format!("WITH MEMBER [M].[M].[f] AS {by} SELECT {{[M].[M].[f]}} ON 0 FROM [C]");
    s.mdx("u", "$expand=Cells($select=Value)", &q).refused(400, "65");
    s.rights_at(THERE, "}DimensionSecurity", "G", "Vault:READ");
    assert_eq!(column(&s, "u", by)[0], 100);
}

#[test]
fn a_cube_over_a_dimension_hidden_there_is_read_by_no_tuple() {
    // As a query run there is refused, whether or not it names the
    // dimension: by the cube the tuple is of, and by one named inside it.
    let s = both();
    s.dim_at(THERE, "Vault", "g1 g2", "");
    s.cube_at(THERE, "Kept", &["R", "Vault"]);
    s.put_at(THERE, "Kept", &["r1", "g1"], 9);
    s.rights_at(THERE, "}DimensionSecurity", "G", "R:READ M:READ");
    let one = |f: &str| format!("WITH MEMBER [M].[M].[f] AS {f} SELECT {{[M].[M].[f]}} ON 0 FROM [C]");
    let inside = "[b].[Open].(IIF([Kept].([R].[R].[r1]) > 5, [R].[R].[r1], [R].[R].[r3]), [M].[M].[p])";
    let asked = ["[b].[Kept].([R].[R].[r1])", "[b].[Kept].([R].[R].[r1], [Vault].[Vault].[g1])", inside];
    for f in asked {
        s.mdx("u", "$expand=Cells($select=Value)", &one(f)).refused(400, "65");
        s.mdx("u", "$expand=Cells($select=Value)", &one(&format!("1 + {f}"))).refused(400, "65");
    }
    s.mdx("u", "", "SELECT {[R].[R].[r1]} ON 0 FROM [b].[Kept]").refused(400, "65");
    assert_eq!(asked.map(|f| s.grid(ADMIN, &one(f)).remove(0)), [json!(9), json!(9), json!(100)]);
    s.rights_at(THERE, "}DimensionSecurity", "G", "Vault:READ");
    assert_eq!(asked.map(|f| s.grid("u", &one(f)).remove(0)), [json!(9), json!(9), json!(100)]);
}

#[test]
fn an_administrator_here_is_who_they_are_there() {
    let s = both();
    s.user("boss", &["ADMIN"]);
    s.user("boss@b", &["G"]);
    s.elements_at(THERE, "R", "G", "r1:READ");
    s.rights_at(THERE, "}CubeSecurity", "G", "Open:READ");
    let rows = |who: &str| s.grid(who, "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [b].[Open]");
    assert_eq!((rows(ADMIN), rows("boss")), (vec![json!(1), json!(2), json!(3)], vec![json!(1)]));
    s.mdx("boss", "", "SELECT {[M].[M].[v]} ON 0 FROM [b].[Pay]").refused(400, "65");
    // Nor do they change anything there, as they do here.
    let id = s.cellset("boss", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [b].[Open]");
    let write = json!({ "Updates": [{ "Ordinal": 0, "Value": 5 }] });
    s.by("boss", "POST", &act(&format!("Cellsets('{id}')"), "UpdateCells"), write).refused(400, "144");
    s.write("boss", "C", &["r1", "v"], 5).ok();
}

#[test]
fn a_user_disabled_there_has_no_access_from_here() {
    let s = both();
    let from = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [b].[Open]";
    let inside = "WITH MEMBER [M].[M].[f] AS [b].[Open].([M].[M].[v]) SELECT {[M].[M].[f]} ON 0 FROM [C]";
    let id = s.cellset("u", from);
    let write = || {
        let one = json!({ "Updates": [{ "Ordinal": 0, "Value": 5 }] });
        s.by("u", "POST", &act(&format!("Cellsets('{id}')"), "UpdateCells"), one)
    };
    let enable = |on: bool| s.by(THERE, "PATCH", "Users('u')", json!({ "Enabled": on }));
    enable(false).ok();
    assert_eq!(s.sign_in("u@b", "pw").status, 401);
    for q in [from, inside] {
        s.mdx("u", "$expand=Cells($select=Value)", q).refused(400, "65");
    }
    assert!(write().status >= 400);
    let stored = || s.cell_of(THERE, "Open", &[("R", "r1"), ("M", "v")]);
    assert_eq!(stored(), 1);
    enable(true).ok();
    assert_eq!((s.grid("u", from), s.grid("u", inside)), (vec![json!(1)], vec![json!(1)]));
    write().ok();
    assert_eq!(stored(), 5);
}

#[test]
fn a_membership_there_is_written_with_credentials_given_lately() {
    // By a cellset of the other database, as by a request sent to it.
    let s = Server::start(&["a", "b"], |d| {
        d.security.reauth_minutes = 5;
        if d.name == "b" {
            d.security.trust_users_of = vec!["a".into()];
        }
    });
    s.group_at(THERE, "G");
    s.user("u@b", &["G"]);
    let id = s.cellset(
        ADMIN,
        "SELECT {[}Groups].[}Groups].[DataAdmin]} ON 0, {[}Clients].[}Clients].[u]} ON 1 FROM [b].[}ClientGroups]",
    );
    let give =
        |v: &str| s.by(ADMIN, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": v }]));
    let groups = || s.names(THERE, "Users('u')/Groups");
    s.registry.age_sign_ins(std::time::Duration::from_secs(600));
    let late = give("DataAdmin");
    assert!(late.status == 401 && late.text.contains("ReauthMinutes"), "{} {}", late.status, late.text);
    assert_eq!(groups(), ["G"]);
    // Signed in again, it is made.
    let auth = basic(ADMIN, "pw");
    let body = json!([{ "Ordinal": 0, "Value": "DataAdmin" }]).to_string();
    s.raw(ADMIN, &[("Authorization", &auth)], "PATCH", &format!("Cellsets('{id}')/Cells"), body.as_bytes()).ok();
    assert_eq!(groups().len(), 2);
}

#[test]
fn a_spread_there_needs_the_capability_there() {
    let s = both();
    let id = s.cellset("u", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [b].[Open]");
    let write = |v: Value| {
        let one = json!({ "Updates": [{ "Ordinal": 0, "Value": v }] });
        s.by("u", "POST", &act(&format!("Cellsets('{id}')"), "UpdateCells"), one)
    };
    // (What is denied here is of no matter there.)
    s.put("}Capabilities", &["Allow Spreading", "EXECUTE", "G"], "DENY");
    write("P4".into()).ok();
    s.put_at(THERE, "}Capabilities", &["Allow Spreading", "EXECUTE", "G"], "DENY");
    write("P5".into()).refused(403, "63");
    write(6.into()).ok();
    assert_eq!(s.cell_of(THERE, "Open", &[("R", "r1"), ("M", "v")]), 6);
}
