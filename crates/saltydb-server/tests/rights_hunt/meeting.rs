//! Where several rules of rights meet: the users hidden from each other
//! with formulas, sets and rights that groups share; sessions acting as a
//! user while memberships change; a group of their own for each user.

use super::kit::*;
use serde_json::{json, Value};

/// Users `u1`, `u2` and `u3` in `G1`; a cube of settings of each, 1, 2 and
/// 3 at `v`. No element security of anything.
fn settings() -> Server {
    let s = started();
    s.user("u2", &["G1"]);
    s.user("u3", &["G1"]);
    s.cube("Settings", &["}Clients", "M"]);
    for (n, user) in ["u1", "u2", "u3"].into_iter().enumerate() {
        s.put("Settings", &[user, "v"], n + 1);
    }
    s
}

const USERS: &str = "[}Clients].[}Clients]";

#[test]
fn a_formula_over_the_users_has_everybodys_value_or_the_users_own_set() {
    let s = settings();
    // (Of a member hidden from who asks: nothing, and not another branch.)
    let of_another = [
        format!("{USERS}.[u2].Name"),
        format!("IIF({USERS}.[u2] IS {USERS}.[u2], 1, 2)"),
        format!("IIF(IsLeaf({USERS}.[u2]), 1, 2)"),
        format!("[Settings].({USERS}.[u2], [M].[M].[v])"),
        format!("[Settings].({USERS}.[u2], [M].[M].[v]) + 1"),
        format!("IIF([Settings].({USERS}.[u2], [M].[M].[v]) > 1, 1, 0)"),
        format!("LookupCube(\"Settings\", \"({USERS}.[u2], [M].[M].[v])\")"),
    ];
    for f in &of_another {
        assert_eq!(s.formula("u3", f), Value::Null, "{f}");
        assert_eq!(s.formula("u2", f), s.formula(ADMIN, f), "{f}");
        assert_ne!(s.formula("u2", f), Value::Null, "{f}");
    }
    // A set holds the users who asks may see: themselves.
    let sum = format!("Sum({{{USERS}.Members}}, [Settings].([M].[M].[v]))");
    assert_eq!((s.formula("u1", &sum), s.formula("u3", &sum)), (json!(1), json!(3)));
    assert_eq!(s.formula(ADMIN, &sum), 6);
    let named = format!("Sum({{{USERS}.[u1], {USERS}.[u2], {USERS}.[u3]}}, [Settings].([M].[M].[v]))");
    assert_eq!((s.formula("u3", &named), s.formula(ADMIN, &named)), (json!(3), json!(6)));
}

/// In a model without element security a query is not taken to hide
/// anything until it comes to the users: how much of a set it had asked
/// for by then may not leave the one who asks out of it.
#[test]
fn the_first_of_the_users_is_oneself_however_many_come_before() {
    let s = settings();
    let cut = [
        format!("HEAD({USERS}.Members, 1)"),
        format!("HEAD({{{USERS}.[u1], {USERS}.[u2], {USERS}.[u3]}}, 1)"),
        format!("TOPCOUNT({USERS}.Members, 1)"),
        format!("TOPCOUNT({{{USERS}.[u1], {USERS}.[u2], {USERS}.[u3]}}, 1)"),
        format!("TOPCOUNT({USERS}.Members, 1, [Settings].([M].[M].[v]))"),
        format!("HEAD(FILTER({USERS}.Members, [Settings].([M].[M].[v]) > 0), 1)"),
        format!("SUBSET({{{USERS}.[u1]}} + {{{USERS}.[u2]}} + {{{USERS}.[u3]}}, 0, 1)"),
        format!("HEAD({USERS}.Members - {{{USERS}.[u1]}}, 1)"),
        format!("{{{USERS}.Members.Item(0)}}"),
    ];
    for set in &cut {
        assert_eq!(s.set("u3", set), ["u3"], "{set}");
    }
    // On the axes of a cube of the users, and of one without them.
    let q = |set: &str| format!("SELECT {{[M].[M].[v]}} ON 0, {{{set}}} ON 1 FROM [Settings]");
    for set in &cut {
        assert_eq!(s.grid("u3", &q(set)), [3], "{set}");
    }
    let count = format!("Count(HEAD({USERS}.Members, 2))");
    assert_eq!((s.formula("u3", &count), s.formula(ADMIN, &count)), (json!(1), json!(2)));
}

#[test]
fn a_picklist_of_the_users_offers_oneself_without_any_element_security() {
    let s = settings();
    s.attribute("M", "Picklist", "String");
    s.put("}ElementAttributes_M", &["s", "Picklist"], "dimension:}Clients");
    let write = |who: &str, value: &str| s.write(who, "C", &["a", "s"], value);
    write("u3", "u3").ok();
    let (another, nobody) = (write("u3", "u2"), write("u3", "u9"));
    assert!(another.status >= 400);
    assert_eq!((another.status, another.text), (nobody.status, nobody.text));
    write(ADMIN, "u2").ok();
    let q = "SELECT {[M].[M].[s]} ON 0, {[A].[A].[a]} ON 1 FROM [C]";
    let offered = |who: &str| {
        let r = s.mdx(who, "$expand=Cells($select=PicklistValues)", q);
        names_in(&r.ok().body["Cells"][0]["PicklistValues"])
    };
    assert_eq!(offered("u3"), ["u3"]);
    assert!(offered(ADMIN).len() > 3);
}

fn names_in(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().map(|v| v.as_str().unwrap().to_string()).collect()
}

#[test]
fn being_alone_among_the_users_hides_nothing_of_other_dimensions() {
    let s = settings();
    assert_eq!(s.set("u1", "[A].[A].Members"), ["Tot", "a", "b", "c"]);
    assert_eq!(s.formula("u1", "Count([A].[A].Members)"), 4);
    // Nor is a name that is none concealed there, as it is among the users.
    let s = started_with(|d| d.security.hide_unknown_members = true);
    s.user("u2", &["G1"]);
    let one = |of: &str| format!("SELECT {{{of}}} ON 0 FROM [C]");
    s.mdx("u1", "", &one("[A].[A].[nobody]")).refused(400, "501");
    let told = |name: &str| {
        let r = s.set_of("u1", &format!("{{{USERS}.[{name}], {USERS}.[u1]}}"));
        (r.status, r.text.replace(name, "?"))
    };
    assert_eq!(told("u2"), told("nobody"));
}

/// Rights on the users given by a rule, as those of any dimension: one that
/// cannot be told is none, to oneself too, and nobody is anybody's by it.
#[test]
fn a_rule_that_gives_the_rights_on_the_users_shows_whom_it_says() {
    let s = settings();
    s.cube("}ElementSecurity_}Clients", &["}Clients", "}Groups"]);
    let seen = |who: &str| s.set(who, &format!("{USERS}.Members"));
    assert_eq!(seen("u1"), Vec::<String>::new());
    let sum = format!("Sum({{{USERS}.Members}}, [Settings].([M].[M].[v]))");
    let by = |text: &str| s.rules("}ElementSecurity_}Clients", text);
    by("['G1'] = S: IF(DB('Settings', !}Clients, 'v') > 1, 'READ', 'NONE');");
    for who in ["u1", "u3"] {
        assert_eq!((seen(who), s.formula(who, &sum)), (vec!["u2".to_string(), "u3".into()], json!(5)), "{who}");
    }
    s.rules("Settings", "['u1', 'w'] = N: ['u1', 'w'] + 1;");
    by("['G1'] = S: IF(DB('Settings', !}Clients, 'w') > 0, 'READ', 'READ');");
    let told = seen("u1");
    assert!(!told.contains(&"u1".to_string()) && told.contains(&"u2".to_string()), "{told:?}");
    s.admin("DELETE", &at_cube("}ElementSecurity_}Clients"), Value::Null);
    assert_eq!((seen("u1"), seen("u3")), (vec!["u1".to_string()], vec!["u3".to_string()]));
}

#[test]
fn a_session_acting_as_a_user_has_the_groups_they_have_now() {
    let s = started();
    s.group("G2");
    s.elements("A", "G1", "a:READ");
    s.elements("A", "G2", "b:READ");
    s.user("sub", &["ADMIN"]);
    let cookie = cookie_of(s.acting("sub", "u1", "GET", "ActiveUser", Value::Null).ok());
    let seen = || {
        let r = s.with(&cookie, "GET", &format!("{}/Elements", hier("A")), Value::Null);
        names(&r.ok().body["value"])
    };
    assert_eq!(seen(), ["a"]);
    s.admin("PATCH", "Users('u1')", json!({ "Groups@odata.bind": ["Groups('G2')"] }));
    assert_eq!(seen(), ["b"]);
    s.admin("PATCH", "Users('u1')", json!({ "Groups@odata.bind": ["Groups('G1')", "Groups('G2')"] }));
    assert_eq!(seen(), ["a", "b"]);
    // The cube of memberships made again: nobody is in a group, who acts
    // neither, whose right to act ends with it.
    s.admin("DELETE", &at_cube("}ClientGroups"), Value::Null);
    s.cube("}ClientGroups", &["}Clients", "}Groups"]);
    assert_eq!(s.with(&cookie, "GET", "ActiveUser", Value::Null).status, 401);
    // The configured administrator is one all the same, and acts as the
    // user of now.
    let cookie = cookie_of(s.acting(ADMIN, "u1", "GET", "ActiveUser", Value::Null).ok());
    let seen = || s.with(&cookie, "GET", &format!("{}/Elements/$count", hier("A")), Value::Null).ok().text.clone();
    assert_eq!(seen(), "0");
    s.put("}ClientGroups", &["u1", "G2"], "G2");
    assert_eq!(seen(), "1");
}

/// Users with a group each and nothing shared: every one sees their own
/// element, cell and account, and the total everybody sees.
#[test]
fn users_with_a_group_each_see_their_own_and_everybodys_total() {
    const USERS_OF: usize = 40;
    let s = started();
    let leaves: Vec<String> = (0..USERS_OF).map(|n| format!("p{n}")).collect();
    let edges: Vec<String> = leaves.iter().map(|p| format!("All>{p}")).collect();
    s.dim("P", &format!("All:C {}", leaves.join(" ")), &edges.join(" "));
    s.cube("D", &["P", "M"]);
    s.cube("}ElementSecurity_P", &["P", "}Groups"]);
    s.cube("}CellSecurity_D", &["P", "M", "}Groups"]);
    for (n, leaf) in leaves.iter().enumerate() {
        let group = format!("own{n}");
        s.group(&group);
        s.user(&format!("kim{n}"), &[&group]);
        s.put("D", &[leaf, "v"], n + 1);
        s.put("D", &[leaf, "w"], 1);
        for at in [leaf, "All"] {
            s.put("}ElementSecurity_P", &[at, &group], "READ");
        }
        s.put("}CellSecurity_D", &[leaf, "w", &group], "NONE");
    }
    let total: usize = (1..=USERS_OF).sum();
    let q = "WITH MEMBER [M].[M].[f] AS [M].[M].[v] + [M].[M].[w] MEMBER [M].[M].[n] AS Count({[P].[P].Members}) \
             MEMBER [M].[M].[t] AS Sum({[P].[P].Members}, [M].[M].[v]) \
             SELECT {[M].[M].[v], [M].[M].[w], [M].[M].[f], [M].[M].[n], [M].[M].[t]} ON 0, {[P].[P].Members} ON 1 FROM [D]";
    // (Twice around: what the rights of one were read to does not serve
    // the next.)
    for n in (0..USERS_OF).chain(0..USERS_OF) {
        let who = format!("kim{n}");
        let sum = json!(total + n + 1);
        let expected = [
            json!(total),
            json!(USERS_OF),
            json!(total + USERS_OF),
            json!(2),
            sum.clone(),
            json!(n + 1),
            Value::Null,
            Value::Null,
            json!(2),
            sum,
        ];
        assert_eq!(s.grid(&who, q), expected, "{who}");
        if n % 10 == 0 {
            assert_eq!(s.set(&who, &format!("{USERS}.Members")), [who.as_str()]);
        }
    }
    let r = s.grid(ADMIN, q);
    assert_eq!((r.len(), &r[2], &r[7]), (5 * (USERS_OF + 1), &json!(total + USERS_OF), &json!(2)));
}
