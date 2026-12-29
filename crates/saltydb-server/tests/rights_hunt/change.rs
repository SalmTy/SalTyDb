//! What changes while a user is signed in or holds something: rights and
//! memberships taken away, users, groups and objects deleted and made
//! again under their names, change sets undone, a restart.

use super::kit::*;
use serde_json::{json, Value};
use std::time::Duration;

const LEAVES: &str = "SELECT {[M].[M].[v]} ON 0, {[A].[A].[a],[A].[A].[b],[A].[A].[c]} ON 1 FROM [C]";

fn element(e: &str) -> String {
    format!("{}/Elements('{e}')", hier("A"))
}

/// A view that is the query of [`LEAVES`].
fn view(name: &str) -> Value {
    json!({ "@odata.type": format!("#{}.MDXView", saltydb_server::compat::TYPE_NAMESPACE), "Name": name, "MDX": LEAVES })
}

fn enable(s: &Server, on: bool) {
    s.admin("PATCH", "Users('u1')", json!({ "Enabled": on }));
}

/// Whether a session still lets its user in.
fn open(s: &Server, cookie: &str) -> bool {
    let r = s.with(cookie, "GET", "ActiveUser", Value::Null);
    assert!([200, 401].contains(&r.status), "{} {}", r.status, r.text);
    r.status == 200
}

/// A user without a password (a provider's), in `G1`.
fn passwordless(s: &Server, name: &str) {
    s.admin("POST", "Users", json!({ "Name": name, "Groups@odata.bind": ["Groups('G1')"] }));
}

/// A session of such a user, which an administrator opens acting as them.
fn session_as(s: &Server, name: &str) -> String {
    cookie_of(s.acting(ADMIN, name, "GET", "ActiveUser", Value::Null).ok())
}

// ----- sessions -----

#[test]
fn a_session_does_not_outlive_its_user_disabled_between_two_requests() {
    let s = started();
    s.user("u2", &["G1"]);
    let other = s.session("u2", "pw");
    let set = |v: i32| s.put("}ClientProperties", &["u1", "IsDisabled"], v);
    let mine = s.session("u1", "pw");
    assert!(open(&s, &mine));
    enable(&s, false);
    enable(&s, true);
    assert!(!open(&s, &mine));
    let mine = s.session("u1", "pw");
    set(1);
    set(0);
    assert!(!open(&s, &mine), "nor by the cell");
    // Nor by credentials sent beside the cookie: who else has it does not
    // go on in it. They open another session.
    let mine = s.session("u1", "pw");
    enable(&s, false);
    enable(&s, true);
    let auth = basic("u1", "pw");
    let anew = cookie_of(s.plain("db", &[("Cookie", &mine), ("Authorization", &auth)], "GET", "ActiveUser", b"").ok());
    assert!(anew != mine && !open(&s, &mine) && open(&s, &anew));
    assert!(open(&s, &other));
    s.sign_in("u1", "pw").ok();
}

#[test]
fn a_session_of_a_user_without_a_password_is_not_that_of_one_made_later() {
    let s = started();
    for name in ["kim", "lee"] {
        passwordless(&s, name);
    }
    let (kims, lees) = (session_as(&s, "kim"), session_as(&s, "lee"));
    s.run("DeleteClient('kim');");
    passwordless(&s, "kim");
    assert!(!open(&s, &kims));
    assert!(open(&s, &lees));
    assert!(open(&s, &session_as(&s, "kim")));
}

#[test]
fn a_session_of_a_deleted_user_is_not_that_of_who_has_the_name_as_an_alias() {
    let s = started();
    for name in ["kim", "lee"] {
        passwordless(&s, name);
    }
    s.attribute("}Clients", "Known as", "Alias");
    let (kims, lees) = (session_as(&s, "kim"), session_as(&s, "lee"));
    s.run("DeleteClient('kim');");
    s.put("}ElementAttributes_}Clients", &[ADMIN, "Known as"], "kim");
    assert!(!open(&s, &kims));
    assert_eq!(s.with(&lees, "GET", "ActiveUser", Value::Null).ok().body["Name"], "lee");
}

const FAILS: (&str, &str, &str) = ("g", "DELETE", "Dimensions('Nowhere')");

#[test]
fn a_user_whose_deletion_is_undone_stays_signed_in() {
    let s = started();
    s.user("u2", &["G1"]);
    let (mine, other) = (s.session("u1", "pw"), s.session("u2", "pw"));
    let admin = s.session(ADMIN, "pw");
    let (g, delete, nowhere) = FAILS;
    let undone = s.batch(&admin, &[(g, delete, "Users('u1')", Value::Null), (g, delete, nowhere, Value::Null)]);
    assert_eq!(undone[1].0, 404, "{undone:?}");
    s.get(ADMIN, "Users('u1')").ok();
    assert!(open(&s, &mine));
    // One that is made ends them.
    let made = s.batch(&admin, &[(g, delete, "Users('u1')", Value::Null)]);
    assert_eq!(made[0].0, 204, "{made:?}");
    assert!(!open(&s, &mine) && open(&s, &other));
}

#[test]
fn a_session_whose_change_of_password_is_undone_goes_on() {
    let s = started();
    let (mine, second) = (s.session("u1", "pw"), s.session("u1", "pw"));
    let (g, delete, nowhere) = FAILS;
    let change = |pw: &str| (g, "PATCH", "Users('u1')", json!({ "Password": pw }));
    let undone = s.batch(&mine, &[change("next"), (g, delete, nowhere, Value::Null)]);
    assert!(undone[1].0 >= 400, "{undone:?}");
    assert!(open(&s, &mine) && open(&s, &second));
    s.sign_in("u1", "pw").ok();
    // One that is made closes the others, and it goes on.
    assert_eq!(s.batch(&mine, &[change("next")])[0].0, 200);
    assert!(open(&s, &mine) && !open(&s, &second));
}

#[test]
fn wrong_passwords_for_a_deleted_user_do_not_count_for_the_next_of_the_name() {
    let s = started_with(|d| d.security.maximum_login_attempts = 3);
    s.user("quince", &["G1"]);
    let wrong = || assert_eq!(s.sign_in("quince", "wrong").status, 401);
    wrong();
    wrong();
    s.admin("DELETE", "Users('quince')", Value::Null);
    s.user("quince", &["G1"]);
    wrong();
    s.sign_in("quince", "pw").ok();
    for _ in 0..3 {
        wrong();
    }
    assert_eq!(s.get(ADMIN, "Users('quince')").body["Enabled"], false);
}

#[test]
fn a_member_who_makes_itself_an_administrator_is_one_until_taken_out() {
    // As a writer of }ClientGroups may.
    let s = started();
    s.rights("}CubeSecurity", "G1", "C:READ }ClientGroups:WRITE");
    let make = |name: &str| s.by("u1", "POST", "Groups", json!({ "Name": name }));
    make("One").refused(400, "63");
    s.write("u1", "}ClientGroups", &["u1", "ADMIN"], "ADMIN").ok();
    make("One").ok();
    s.get("u1", "AuditLogEntries").ok();
    s.put("}ClientGroups", &["u1", "ADMIN"], "");
    make("Two").refused(400, "63");
    assert_eq!(s.get("u1", "AuditLogEntries").status, 403);
    s.get("u1", "Cubes('C')").ok();
}

#[test]
fn administrators_of_parts_taken_out_keep_nothing_in_an_open_session() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.user("op", &["OperationsAdmin"]);
    let rename = |to: &str| s.by("sa", "PATCH", "Users('u1')", json!({ "FriendlyName": to }));
    rename("Uno").ok();
    s.get("op", "AuditLogEntries").ok();
    s.put("}ClientGroups", &["sa", "SecurityAdmin"], "");
    s.put("}ClientGroups", &["op", "OperationsAdmin"], "");
    rename("Due").refused(404, "278");
    let token = s.by("sa", "POST", "Users('u1')/saltydb.CreateApiToken", json!({ "Name": "t" }));
    token.refused(404, "278");
    assert!(s.by("sa", "POST", "saltydb.AccessReview", json!({})).status >= 400);
    assert_eq!(s.get("op", "AuditLogEntries").status, 403);
    assert_eq!(s.get(ADMIN, "Users('u1')").body["FriendlyName"], "Uno");
    // They are users still.
    s.get("sa", "Cubes('C')").ok();
}

#[test]
fn a_batch_keeps_the_rights_it_was_let_in_with() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    let boss = s.session("boss2", "pw");
    let make = |name: &str| ("", "POST", "Groups", json!({ "Name": name }));
    let out = act(&at_cube("}ClientGroups"), "Update");
    let leave = json!({ "Cells": [{ "Tuple": ["boss2", "ADMIN"] }], "Value": "" });
    let all = s.batch(&boss, &[("", "POST", &out, leave), make("One")]);
    assert_eq!((all[0].0, all[1].0), (204, 201), "{all:?}");
    // The session's next request does not.
    s.with(&boss, "POST", "Groups", json!({ "Name": "Two" })).refused(400, "63");
    s.with(&boss, "GET", "Cubes('C')", Value::Null).ok();
}

#[test]
fn a_user_deleted_as_an_element_needs_credentials_given_lately() {
    let s = started_with(|d| d.security.reauth_minutes = 5);
    let at = format!("{}/Elements('u1')", hier("}Clients"));
    s.sign_in("u1", "pw").ok();
    s.get(ADMIN, "Users").ok();
    s.registry.age_sign_ins(Duration::from_secs(600));
    assert_eq!(s.by(ADMIN, "DELETE", &at, Value::Null).status, 401);
    let step = "DimensionElementDelete('}Clients', 'u1');";
    for run in [step.to_string(), format!("{step}\nProcessCommit;")] {
        let r = s.unsaved(ADMIN, &run);
        assert_ne!(r.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{}", r.text);
        s.get(ADMIN, "Users('u1')").ok();
    }
    // An element of the model's own goes, and the user with them given.
    s.by(ADMIN, "DELETE", &element("b"), Value::Null).ok();
    s.sign_out(ADMIN);
    s.by(ADMIN, "DELETE", &at, Value::Null).ok();
    assert_eq!(s.sign_in("u1", "pw").status, 401);
}

// ----- kept cellsets -----

#[test]
fn a_kept_cellset_does_not_open_its_cube_to_who_may_no_longer_read_it() {
    let s = started();
    s.user("u2", &["DataAdmin"]);
    s.rules("C", "['w'] = N: 770077;");
    s.admin("POST", "Cubes('C')/Views", view("Closing"));
    let (id, theirs) = (s.cellset("u1", LEAVES), s.cellset("u2", LEAVES));
    let roads = |id: &str| {
        [
            format!("Cellsets('{id}')/Cube"),
            format!("Cellsets('{id}')/Cube?$select=Rules"),
            format!("Cellsets('{id}')/Cube/Views"),
            format!("Cellsets('{id}')/Cube/Views('Closing')"),
            format!("Cellsets('{id}')?$expand=Cube($expand=Views)"),
        ]
    };
    s.get("u1", &roads(&id)[0]).ok();
    s.rights("}CubeSecurity", "G1", "C:NONE");
    for path in roads(&id) {
        let r = s.get("u1", &path);
        r.silent_of("770077").silent_of("Closing");
        assert!(r.status == 404 || r.status == 204 || r.body["Cube"] == Value::Null, "{path}: {} {}", r.status, r.text);
    }
    assert!(s.get("u2", &roads(&theirs)[4]).ok().text.contains("Closing"));
    // What the query read stays its user's.
    assert_eq!(s.get("u1", &format!("Cellsets('{id}')/Cells?$select=Value")).ok().body["value"][0]["Value"], 10);
}

#[test]
fn a_kept_cellsets_member_does_not_open_an_element_hidden_since() {
    let s = started();
    s.dim("K", "k", "");
    s.cube("Notes", &["A", "K"]);
    s.dim("T", "t:S", "");
    s.cube("Says", &["A", "T"]);
    s.attribute("A", "Said", "String");
    s.rules("}ElementAttributes_A", "['Said'] = S: DB('Says', !A, 't');");
    s.put("Says", &["a", "t"], "early");
    let id = s.cellset("u1", LEAVES);
    let of = |a: &str, rest: &str| {
        let i = usize::from(a == "b");
        s.get("u1", &format!("Cellsets('{id}')/Axes(1)/Tuples({i})/Members('{a}')/Element{rest}"))
    };
    assert!(of("a", "?$select=Attributes").ok().text.contains("early"));
    s.elements("A", "G1", "Tot:READ b:READ c:READ");
    for a in ["a", "b"] {
        s.put("Says", &[a, "t"], "late");
    }
    for rest in ["", "?$select=Attributes", "/LocalizedAttributes", "/Attributes"] {
        let r = of("a", rest);
        assert!(r.status == 404 || r.status == 204, "{rest}: {} {}", r.status, r.text);
    }
    assert!(of("b", "?$select=Attributes").ok().text.contains("late"));
    let expanded =
        format!("Cellsets('{id}')/Axes(1)?$expand=Tuples($expand=Members($expand=Element($select=Attributes)))");
    let all = s.get("u1", &expanded);
    let members = |i: usize| all.ok().body["Tuples"][i]["Members"][0].clone();
    assert_eq!(members(0)["Element"], Value::Null, "{}", all.text);
    assert!(members(1)["Element"].to_string().contains("late"), "{}", all.text);
}

#[test]
fn a_cellset_of_a_user_deleted_during_the_request_is_no_ones_made_later() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    let boss = s.session("boss2", "pw");
    let query = |query: &str| ("", "POST", "ExecuteMDX?$select=ID", json!({ "MDX": query }));
    let all = s.batch(
        &boss,
        &[
            ("", "DELETE", "Users('boss2')", Value::Null),
            ("", "POST", "Users", json!({ "Name": "boss2", "Password": "pw" })),
            query(LEAVES),
        ],
    );
    assert_eq!(all.iter().map(|r| r.0).collect::<Vec<_>>(), [204, 201, 201], "{all:?}");
    let left = all[2].1["ID"].as_str().unwrap().to_string();
    assert_eq!(s.get("boss2", "Cellsets").ok().body["value"], json!([]));
    s.get("boss2", &format!("Cellsets('{left}')/Cells")).refused(404, "278");
    let own = s.cellset("boss2", LEAVES);
    assert_eq!(s.get("boss2", "Cellsets").body["value"], json!([{ "ID": own }]));
}

#[test]
fn a_hold_through_a_kept_cellset_needs_the_cube_still() {
    let s = started();
    let id = s.cellset("u1", LEAVES);
    let hold = || s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": "H" }]));
    s.rights("}CubeSecurity", "G1", "C:NONE");
    assert!(hold().status >= 400);
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    // Nothing is held: the spread reaches a as the others.
    let spread = |v: &str| s.write("u1", "C", &["Tot", "v"], v).ok().status;
    spread("P140");
    assert_eq!(s.cell("a", "v"), 20);
    hold().ok();
    spread("P260");
    assert_eq!((s.cell("a", "v"), s.cell("b", "v")), (json!(20), json!(80)));
}

// ----- objects a user keeps -----

#[test]
fn an_open_session_runs_no_view_of_a_cube_hidden_since() {
    let s = started();
    s.admin("POST", "Cubes('C')/Views", view("Ours"));
    s.by("u1", "POST", "Cubes('C')/PrivateViews", view("Mine")).ok();
    let run = |kind: &str, name: &str| {
        s.by("u1", "POST", &act(&format!("Cubes('C')/{kind}('{name}')"), "Execute"), Value::Null)
    };
    run("Views", "Ours").ok();
    s.rights("}CubeSecurity", "G1", "C:NONE");
    run("Views", "Ours").refused(404, "278");
    run("PrivateViews", "Mine").refused(404, "278");
    s.get("u1", "Cubes('C')/PrivateViews").refused(404, "278");
    // Given again, the user's own view is there as it was.
    s.rights("}CubeSecurity", "G1", "C:READ");
    assert_eq!(s.names("u1", "Cubes('C')/PrivateViews"), ["Mine"]);
    run("PrivateViews", "Mine").ok();
}

#[test]
fn a_dynamic_subset_of_values_follows_the_right_on_the_cube() {
    let s = started();
    let expression = "FILTER({[A].[A].[a],[A].[A].[b],[A].[A].[c]}, [C].([M].[M].[v]) > 15)";
    s.admin("POST", &format!("{}/Subsets", hier("A")), json!({ "Name": "Large", "Expression": expression }));
    let read = || s.get("u1", &format!("{}/Subsets('Large')/Elements", hier("A")));
    assert_eq!(names(&read().ok().body["value"]), ["b", "c"]);
    s.rights("}CubeSecurity", "G1", "C:NONE");
    let after = read();
    s.put("C", &["a", "v"], 100);
    let changed = read();
    assert_eq!((after.status, &after.body["value"]), (changed.status, &changed.body["value"]), "a value shapes it");
    s.rights("}CubeSecurity", "G1", "C:READ");
    assert_eq!(names(&read().ok().body["value"]), ["a", "b", "c"]);
}

#[test]
fn a_users_own_subsets_lose_an_element_hidden_since() {
    let s = started();
    let binds: Vec<String> = ["a", "b"].iter().map(|e| element(e)).collect();
    let body = json!({ "Name": "Mine", "Elements@odata.bind": binds });
    s.by("u1", "POST", &format!("{}/PrivateSubsets", hier("A")), body).ok();
    let session = json!({ "Subset": { "Name": "Now", "Expression": "{[A].[A].[a],[A].[A].[b]}" } });
    s.by("u1", "POST", &act(&hier("A"), "CreateSessionSubset"), session).ok();
    let listed = |kind: &str| s.names("u1", &format!("{}/{kind}/Elements", hier("A")));
    let in_a_query = |name: &str| s.rows("u1", &format!("{{[A].[A].[{name}]}}"));
    assert_eq!(listed("PrivateSubsets('Mine')"), ["a", "b"]);
    s.elements("A", "G1", "Tot:READ b:READ c:READ");
    for (kind, name) in [("PrivateSubsets('Mine')", "Mine"), ("SessionSubsets('Now')", "Now")] {
        assert_eq!((listed(kind), in_a_query(name)), (vec!["b".to_string()], vec!["b".to_string()]), "{kind}");
    }
}

// ----- sandboxes -----

fn at_sandbox(s: &Server, who: &str, sandbox: &str, a: &str, v: i32) -> Answer {
    let body = json!({ "Cells": [{ "Tuple": [a, "v"] }], "Value": v });
    s.by(who, "POST", &format!("{}?!sandbox={sandbox}", act("Cubes('C')", "Update")), body)
}

fn read_in(s: &Server, who: &str, sandbox: &str) -> Answer {
    s.by(who, "POST", &format!("ExecuteMDX?!sandbox={sandbox}&$expand=Cells($select=Value)"), json!({ "MDX": LEAVES }))
}

fn values(r: &Answer) -> Vec<Value> {
    r.ok().body["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect()
}

fn publish(s: &Server, who: &str, sandbox: &str) -> Answer {
    s.by(who, "POST", &act(&format!("Sandboxes('{sandbox}')"), "Publish"), Value::Null)
}

#[test]
fn a_sandbox_no_longer_shared_is_closed_to_an_open_session() {
    let s = started();
    s.user("u2", &["G1"]);
    s.by("u2", "POST", "Sandboxes", json!({ "Name": "plan" })).ok();
    at_sandbox(&s, "u2", "plan", "a", 1).ok();
    let share = |with: Value| s.by("u2", "POST", "Sandboxes('plan')/saltydb.Share", json!({ "Users": with }));
    share(json!(["u1"])).ok();
    assert_eq!(values(&read_in(&s, "u1", "plan")), [1, 20, 40]);
    at_sandbox(&s, "u1", "plan", "b", 2).ok();
    share(json!([])).ok();
    for r in [read_in(&s, "u1", "plan"), at_sandbox(&s, "u1", "plan", "c", 3), publish(&s, "u1", "plan")] {
        assert!(r.status >= 400, "{}", r.text);
    }
    assert_eq!(values(&read_in(&s, "u2", "plan")), [1, 2, 40]);
    assert_eq!(s.grid(ADMIN, LEAVES), [10, 20, 40]);
}

#[test]
fn a_sandbox_is_published_by_the_rights_of_the_day() {
    let s = started();
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    at_sandbox(&s, "u1", "mine", "a", 1).ok();
    for level in ["READ", "NONE"] {
        s.elements("A", "G1", &format!("Tot:WRITE a:{level} b:WRITE c:WRITE"));
        publish(&s, "u1", "mine").refused(400, "149");
        assert_eq!(s.cell("a", "v"), 10, "{level}");
    }
    // The sandbox is as it was.
    s.elements("A", "G1", "a:WRITE");
    assert_eq!(values(&read_in(&s, "u1", "mine")), [1, 20, 40]);
    publish(&s, "u1", "mine").ok();
    assert_eq!(s.cell("a", "v"), 1);
}

#[test]
fn a_copy_of_a_sandbox_shows_its_owner_what_they_may_read_now() {
    let s = started();
    s.user("u2", &["G1"]);
    s.by("u2", "POST", "Sandboxes", json!({ "Name": "plan" })).ok();
    for (a, v) in [("a", 1), ("b", 2)] {
        at_sandbox(&s, "u2", "plan", a, v).ok();
    }
    let share =
        |with: Value| s.by("u2", "POST", "Sandboxes('plan')/saltydb.Share", json!({ "Users": with })).ok().status;
    share(json!(["u1"]));
    let copy = json!({ "Name": "copy", "User": "u1" });
    s.by("u1", "POST", "Sandboxes('plan')/saltydb.CopyTo", copy).ok();
    share(json!([]));
    assert_eq!(values(&read_in(&s, "u1", "copy")), [1, 2, 40]);
    s.cells("G1", &[("a", "v", "NONE")]);
    assert_eq!(values(&read_in(&s, "u1", "copy")), [Value::Null, json!(2), json!(40)]);
}

#[test]
fn sandboxes_made_before_the_capability_went_are_used_and_no_more_are_made() {
    let s = started();
    let make = |name: &str| s.by("u1", "POST", "Sandboxes", json!({ "Name": name }));
    make("mine").ok();
    s.put("}Capabilities", &["UseSandbox", "EXECUTE", "G1"], "DENY");
    assert!(make("more").text.contains("CapabilityDenied"));
    let copy = json!({ "Name": "more", "User": "u1" });
    let copied = s.by("u1", "POST", "Sandboxes('mine')/saltydb.CopyTo", copy);
    assert!(copied.text.contains("CapabilityDenied"), "{} {}", copied.status, copied.text);
    assert_eq!(s.names("u1", "Sandboxes"), ["mine"]);
    at_sandbox(&s, "u1", "mine", "a", 1).ok();
    assert_eq!(values(&read_in(&s, "u1", "mine")), [1, 20, 40]);
}

// ----- processes, chores and answers for later -----

/// [`started`], and a process `Slow` that takes a while and then writes 5
/// at (a, w), which `G1` may run.
fn with_slow() -> Server {
    let s = started();
    s.admin(
        "POST",
        "Processes",
        json!({ "Name": "Slow", "PrologProcedure": "Sleep(700);\nCellPutN(5, 'C', 'a', 'w');" }),
    );
    s.rights("}ProcessSecurity", "G1", "Slow:READ");
    s
}

/// A run of `Slow` answered later: where its answer will be.
fn started_later(s: &Server, cookie: &str) -> String {
    let headers = [("Cookie", cookie), ("Prefer", "respond-async")];
    let r = s.plain("db", &headers, "POST", &act("Processes('Slow')", "ExecuteWithReturn"), b"{}");
    assert_eq!(r.status, 202, "{}", r.text);
    let at = r.header("Location").to_string();
    at[at.find("_async(").expect("a place")..].to_string()
}

#[test]
fn a_run_goes_on_with_the_right_it_was_started_with() {
    let s = with_slow();
    let mine = s.session("u1", "pw");
    let id = started_later(&s, &mine);
    s.rights("}ProcessSecurity", "G1", "Slow:NONE");
    let done = s.later(&mine, &id);
    assert!(done.ok().text.contains("CompletedSuccessfully"), "{}", done.text);
    assert_eq!(s.cell("a", "w"), 5);
    let again = s.with(&mine, "POST", &act("Processes('Slow')", "ExecuteWithReturn"), json!({}));
    again.refused(404, "278");
}

#[test]
fn an_answer_for_later_waits_for_its_user_and_not_for_a_disabled_one() {
    let s = with_slow();
    let mine = s.session("u1", "pw");
    let id = started_later(&s, &mine);
    enable(&s, false);
    assert_eq!(s.with(&mine, "GET", &id, Value::Null).status, 401);
    let auth = basic("u1", "pw");
    assert_eq!(s.plain("db", &[("Authorization", &auth)], "GET", &id, b"").status, 401);
    enable(&s, true);
    let again = s.session("u1", "pw");
    s.later(&again, &id).ok();
}

#[test]
fn a_process_and_a_chore_made_again_have_none_of_the_rights_of_the_first() {
    let s = with_slow();
    let chore = json!({ "Name": "Nightly", "StartTime": "2031-01-01T00:00:00Z", "Frequency": "P1DT00H00M00S",
        "Active": false, "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('Other')", "Parameters": [] }] });
    s.admin("POST", "Processes", json!({ "Name": "Other", "PrologProcedure": "x = 1;" }));
    s.admin("POST", "Chores", chore.clone());
    s.rights("}ChoreSecurity", "G1", "Nightly:READ");
    for at in ["Processes('Slow')", "Chores('Nightly')"] {
        s.get("u1", at).ok();
        s.admin("DELETE", at, Value::Null);
    }
    s.admin("POST", "Processes", json!({ "Name": "Slow", "PrologProcedure": "x = 1;" }));
    s.admin("POST", "Chores", chore);
    for at in ["Processes('Slow')", "Chores('Nightly')"] {
        s.get("u1", at).refused(404, "278");
        s.by("u1", "POST", &act(at, "Execute"), Value::Null).refused(404, "278");
    }
    s.rights("}ProcessSecurity", "G1", "Slow:READ");
    s.by("u1", "POST", &act("Processes('Slow')", "Execute"), Value::Null).ok();
}

#[test]
fn a_debugger_taken_out_of_admin_steps_no_further() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    s.admin("POST", "Processes", json!({ "Name": "Do", "PrologProcedure": "x = 1;\nCellPutN(5, 'C', 'a', 'w');" }));
    let started = s.by("boss2", "POST", &act("Processes('Do')", "Debug"), json!({}));
    let at = format!("ProcessDebugContexts('{}')", started.ok().body["ID"].as_str().unwrap());
    let step = |who: &str, what: &str| s.by(who, "POST", &act(&at, what), Value::Null);
    step("boss2", "StepOver").ok();
    s.put("}ClientGroups", &["boss2", "ADMIN"], "");
    for what in ["StepOver", "Continue"] {
        assert!(step("boss2", what).status >= 400, "{what}");
    }
    assert!(s.get("boss2", "ProcessDebugContexts").status >= 400);
    assert_eq!(s.cell("a", "w"), Value::Null);
    // Another administrator lets it go on.
    step(ADMIN, "Continue").ok();
    for _ in 0..200 {
        if s.cell("a", "w") == 5 {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("the run did not go on");
}

#[test]
fn a_chore_on_its_schedule_is_the_configured_administrators() {
    // `Admin` is an ordinary user of a database whose administrator is
    // another.
    let s = started();
    s.user("chief", &["ADMIN"]);
    let s = s.restarted_with(|d| d.security.admin_user = "chief".into());
    let me = saltydb_ti::compat::CLIENT_USER;
    let post = |path: &str, body: Value| s.by("chief", "POST", path, body).ok().status;
    post("Processes", json!({ "Name": "Who", "PrologProcedure": format!("CellPutS({me}(), 'C', 'a', 's');") }));
    s.write("chief", "}ClientGroups", &[ADMIN, "ADMIN"], "").ok();
    s.by(ADMIN, "POST", "Groups", json!({ "Name": "New" })).refused(400, "63");
    post(
        "Chores",
        json!({ "Name": "Every", "StartTime": "2026-01-01T00:00:00Z", "Frequency": "PT1S", "Active": true,
            "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('Who')", "Parameters": [] }] }),
    );
    let cell = || s.cell_of("chief", "C", &[("A", "a"), ("M", "s")]);
    for _ in 0..200 {
        if cell().as_str().is_some_and(|t| !t.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(cell(), "chief");
}

// ----- elements, locks and reservations -----

#[test]
fn a_hidden_leaf_given_children_stays_hidden() {
    let s = c_hidden();
    s.admin("POST", &format!("{}/Elements", hier("A")), json!({ "Name": "c1", "Type": "Numeric" }));
    s.admin("POST", &format!("{}/Edges", hier("A")), json!({ "ParentName": "c", "ComponentName": "c1" }));
    assert_eq!(s.get(ADMIN, &element("c")).body["Type"], "Consolidated");
    // (c1 has no entry: hidden as well.)
    assert_eq!(s.names("u1", &format!("{}/Elements", hier("A"))), ["Tot", "a", "b"]);
    assert_eq!(s.rows("u1", "{[A].[A].Members}"), ["Tot", "a", "b"]);
    s.elements("A", "G1", "c1:READ");
    assert_eq!(s.rows("u1", "{[A].[A].Members}"), ["Tot", "a", "b", "c1"]);
}

#[test]
fn an_element_made_again_has_none_of_the_rights_of_the_first() {
    let s = c_hidden();
    s.get("u1", &element("b")).ok();
    s.admin("DELETE", &element("b"), Value::Null);
    s.admin("POST", &format!("{}/Elements", hier("A")), json!({ "Name": "b", "Type": "Numeric" }));
    s.get("u1", &element("b")).refused(404, "278");
    s.write("u1", "C", &["b", "v"], 1).refused(404, "278");
    s.elements("A", "G1", "b:WRITE");
    s.write("u1", "C", &["b", "v"], 1).ok();
}

#[test]
fn a_lock_goes_with_its_element_however_it_goes() {
    let s = started();
    let lock = |e: &str| s.admin("POST", &act(&element(e), "Lock"), Value::Null).status;
    let write = |a: &str| s.write("u1", "C", &[a, "v"], 1);
    let elements =
        |names: &[&str]| -> Vec<Value> { names.iter().map(|n| json!({ "Name": n, "Type": "Numeric" })).collect() };
    for a in ["a", "b"] {
        lock(a);
        write(a).refused(400, "149");
    }
    // Left out of what replaces the hierarchy, and put back.
    s.admin("PATCH", &hier("A"), json!({ "Elements": elements(&["b", "c"]) }));
    s.admin("PATCH", &hier("A"), json!({ "Elements": elements(&["a", "b", "c"]) }));
    write("a").ok();
    write("b").refused(400, "149");
}

#[test]
fn a_lock_is_let_go_by_its_holder_whose_right_went() {
    let s = started();
    s.rights("}CubeSecurity", "G1", "C:LOCK");
    let act_on = |what: &str| s.by("u1", "POST", &act("Cubes('C')", what), Value::Null);
    act_on("Lock").ok();
    s.rights("}CubeSecurity", "G1", "C:READ");
    s.write(ADMIN, "C", &["a", "v"], 1).refused(400, "146");
    act_on("Unlock").ok();
    s.write(ADMIN, "C", &["a", "v"], 1).ok();
    act_on("Lock").refused(400, "64");
    s.write(ADMIN, "C", &["a", "v"], 2).ok();
}

#[test]
fn a_reservation_is_not_that_of_a_user_made_later() {
    let s = started();
    s.put("}CubeProperties", &["C", "DATARESERVATIONMODE"], "REQUIRED");
    let acquire =
        || s.run("nDone = CubeDataReservationAcquire('C', 'u1', 0, 'a|');\nIF(nDone = 0);\nProcessQuit;\nENDIF;");
    let write = || s.write("u1", "C", &["a", "v"], 1);
    acquire();
    write().ok();
    s.admin("DELETE", "Users('u1')", Value::Null);
    s.user("u1", &["G1"]);
    s.sign_out("u1");
    write().refused(400, "238");
    acquire();
    write().ok();
}

#[test]
fn a_user_made_read_only_writes_by_no_road_from_then_on() {
    let s = started();
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    let id = s.cellset("u1", LEAVES);
    let made = s.by("u1", "POST", "Annotations", note("mine", &[("A", "a"), ("M", "v")]));
    let own = format!("Annotations('{}')", made.ok().body["ID"].as_str().unwrap());
    let set = |v: i32| s.put("}ClientProperties", &["u1", "ReadOnlyUser"], v);
    set(1);
    s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 1 }])).refused(400, "179");
    s.write("u1", "C", &["Tot", "v"], "P140").refused(400, "179");
    at_sandbox(&s, "u1", "mine", "a", 1).refused(400, "179");
    s.by("u1", "POST", "Annotations", note("more", &[("A", "b"), ("M", "v")])).refused(400, "179");
    s.by("u1", "DELETE", &own, Value::Null).refused(400, "179");
    assert_eq!(s.grid("u1", LEAVES), [10, 20, 40]);
    set(0);
    s.write("u1", "C", &["a", "v"], 1).ok();
}

// ----- rights that rules give -----

#[test]
fn a_right_a_rule_reads_from_another_cube_is_that_of_the_moment() {
    let s = started();
    s.dim("T", "t:S", "");
    s.cube("Levels", &["A", "T"]);
    s.cells("G1", &[]);
    s.rules("}CellSecurity_C", "['v','G1'] = S: DB('Levels', !A, 't');");
    let level = |a: &str, v: &str| s.put("Levels", &[a, "t"], v);
    for a in ["a", "b", "c"] {
        level(a, "WRITE");
    }
    s.write("u1", "C", &["a", "v"], 11).ok();
    level("a", "READ");
    s.write("u1", "C", &["a", "v"], 12).refused(400, "149");
    assert_eq!(s.grid("u1", LEAVES), [11, 20, 40]);
    level("a", "NONE");
    assert_eq!(s.grid("u1", LEAVES), [Value::Null, json!(20), json!(40)]);
    s.write("u1", "C", &["b", "v"], 21).ok();
}

#[test]
fn an_element_ruled_by_an_attribute_is_hidden_once_a_process_has_written_it() {
    let s = started();
    s.attribute("A", "Open to", "String");
    s.elements("A", "G1", "");
    s.rules("}ElementSecurity_A", "['G1'] = S: ATTRS('A', !A, 'Open to');");
    let give = |a: &str, v: &str| s.run(&format!("AttrPutS('{v}', 'A', '{a}', 'Open to');"));
    for a in ["a", "b", "c"] {
        give(a, "READ");
    }
    assert_eq!(s.rows("u1", "{[A].[A].Members}"), ["a", "b", "c"]);
    give("b", "NONE");
    assert_eq!(s.rows("u1", "{[A].[A].Members}"), ["a", "c"]);
    s.get("u1", &element("b")).refused(404, "278");
    give("Tot", "READ");
    assert_eq!(s.names("u1", &format!("{}/Elements", hier("A"))), ["Tot", "a", "c"]);
}

// ----- conditional requests, another database, a restart -----

#[test]
fn a_tag_kept_of_a_cube_tells_nothing_once_it_is_hidden() {
    let s = started();
    let tag = s.get("u1", "Cubes('C')").ok().header("ETag").to_string();
    assert!(!tag.is_empty());
    let read = |cube: &str, tag: &str| {
        let r = s.raw("u1", &[("If-None-Match", tag)], "GET", &format!("Cubes('{cube}')"), b"");
        (r.status, r.text.replace(&format!("'{cube}'"), ""))
    };
    assert_eq!(read("C", &tag).0, 304);
    s.rights("}CubeSecurity", "G1", "C:NONE");
    assert_eq!(read("C", &tag).0, 404);
    for t in [tag.as_str(), "*", "W/\"0\""] {
        // Answered, a read and a change, as for a cube that is not there.
        assert_eq!(read("C", t), read("Nowhere", t), "{t}");
        let change = |cube: &str| {
            let r = s.raw("u1", &[("If-Match", t)], "PATCH", &format!("Cubes('{cube}')"), b"{\"Rules\":\"\"}");
            (r.status, r.text.replace(&format!("'{cube}'"), ""))
        };
        assert_eq!(change("C"), change("Nowhere"), "{t}");
    }
}

#[test]
fn a_user_made_again_there_writes_with_the_rights_they_have_now() {
    let s = Server::start(&["a", "b"], |d| {
        if d.name == "b" {
            d.security.trust_users_of = vec!["a".into()];
        }
    });
    let there = "Admin@b";
    s.user("u", &[]);
    s.group_at(there, "G");
    s.user("u@b", &["G"]);
    s.dim_at(there, "R", "r1 r2", "");
    s.dim_at(there, "M", "v", "");
    s.cube_at(there, "Open", &["R", "M"]);
    s.put_at(there, "Open", &["r1", "v"], 1);
    s.rights_at(there, "}CubeSecurity", "G", "Open:WRITE");
    let from = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [b].[Open]";
    let id = s.cellset("u", from);
    let write = |v: i32| s.by("u", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": v }]));
    write(2).ok();
    s.by(there, "DELETE", "Users('u')", Value::Null).ok();
    assert!(write(3).status >= 400);
    s.user("u@b", &[]);
    assert!(write(3).status >= 400);
    s.mdx("u", "$select=ID", from).refused(400, "65");
    let stored = || s.cell_of(there, "Open", &[("R", "r1"), ("M", "v")]);
    assert_eq!(stored(), 2);
    s.put_at(there, "}ClientGroups", &["u", "G"], "G");
    assert_eq!(s.grid("u", from), [2]);
}

#[test]
fn what_was_taken_away_after_a_checkpoint_stays_taken_after_a_restart() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    let make = |name: &str| {
        let r = s.by("boss2", "POST", "ActiveUser/saltydb.CreateApiToken", json!({ "Name": name }));
        let of = |k: &str| r.ok().body[k].as_str().unwrap().to_string();
        (of("ID"), format!("Bearer {}", of("Token")))
    };
    let ((gone, revoked), (_, kept)) = (make("one"), make("two"));
    s.elements("A", "G1", "a:READ b:READ");
    // (A purge takes a checkpoint.)
    s.admin("POST", "saltydb.PurgeDeleted", json!({}));
    s.admin("POST", "Users('boss2')/saltydb.RevokeApiToken", json!({ "ID": gone }));
    s.put("}ClientGroups", &["boss2", "ADMIN"], "");
    s.elements("A", "G1", "a:NONE");
    let old = s.session("u1", "pw");
    let s = s.restarted();
    assert!(!open(&s, &old), "sessions do not outlive the server");
    let by_token = |t: &str, method: &str, path: &str, body: &str| {
        s.plain("db", &[("Authorization", t)], method, path, body.as_bytes())
    };
    assert_eq!(by_token(&revoked, "GET", "ActiveUser", "").status, 401);
    assert_eq!(by_token(&kept, "GET", "ActiveUser", "").ok().body["Type"], "User");
    by_token(&kept, "POST", "Groups", "{\"Name\":\"New\"}").refused(400, "63");
    s.get("u1", &element("a")).refused(404, "278");
    s.get("u1", &element("b")).ok();
}
