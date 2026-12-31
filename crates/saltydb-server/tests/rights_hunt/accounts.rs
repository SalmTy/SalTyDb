//! Users, groups and the security cubes: who may change them, by whichever
//! road, and that a request refused changes nothing.

use super::kit::*;
use serde_json::{json, Value};

fn groups_of(s: &Server, user: &str) -> Vec<String> {
    let mut g = s.names(ADMIN, &format!("Users('{user}')/Groups"));
    g.sort();
    g
}

fn enabled(s: &Server, user: &str) -> Value {
    s.get(ADMIN, &format!("Users('{user}')")).body["Enabled"].clone()
}

#[test]
fn a_security_administrator_disables_no_administrator_by_the_cell() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    s.user("sa", &["SecurityAdmin"]);
    let disable = |user: &str| s.write("sa", "}ClientProperties", &[user, "IsDisabled"], 1);
    for (administrator, code) in [("boss2", "63"), (ADMIN, "67")] {
        disable(administrator).refused(400, code);
        assert_eq!(enabled(&s, administrator), true);
        assert_eq!(s.sign_in(administrator, "pw").status, 200);
    }
    // Anyone else it disables, whose open session ends with it.
    assert_eq!(s.get("u1", "Cubes").status, 200);
    disable("u1").ok();
    assert_eq!(enabled(&s, "u1"), false);
    assert_eq!(s.get("u1", "Cubes").status, 401);
    assert_eq!(s.sign_in("u1", "pw").status, 401);
}

#[test]
fn a_disabled_administrator_is_enabled_again_by_administrators_alone() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    s.user("u2", &["G1"]);
    s.rights("}CubeSecurity", "G1", "}ClientProperties:WRITE");
    // (Of the others too: by itself the right is for their own row.)
    let enables = |user: &str| s.write("u1", "}ClientProperties", &[user, "IsDisabled"], 0).status;
    assert_eq!((enables("u2"), enables("boss2")), (404, 404));
    s.users_open_to("G1");
    for user in ["boss2", "u2"] {
        s.admin("PATCH", &format!("Users('{user}')"), json!({ "Enabled": false }));
    }
    let enable = |user: &str| s.write("u1", "}ClientProperties", &[user, "IsDisabled"], 0);
    enable("boss2").refused(400, "63");
    assert_eq!(enabled(&s, "boss2"), false);
    // (A writer of the cube, as }CubeSecurity gives, enables a user.)
    enable("u2").ok();
    assert_eq!(enabled(&s, "u2"), true);
}

#[test]
fn the_configured_administrator_is_not_disabled_by_the_cell_either() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    let disable = |user: &str| s.write("boss2", "}ClientProperties", &[user, "IsDisabled"], 1);
    disable(ADMIN).refused(400, "67");
    assert_eq!(s.sign_in(ADMIN, "pw").status, 200);
    disable("u1").ok();
    assert_eq!(s.sign_in("u1", "pw").status, 401);
}

/// [`started`], and a data administrator `da`.
fn with_data_admin() -> Server {
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.user("boss2", &["ADMIN"]);
    s
}

#[test]
fn a_data_administrator_deletes_no_user_and_no_group_as_an_element() {
    let s = with_data_admin();
    let element = |d: &str, e: &str| format!("{}/Elements('{e}')", hier(d));
    for (d, e) in [("}Clients", "boss2"), ("}Clients", "u1"), ("}Groups", "G1")] {
        s.by("da", "DELETE", &element(d, e), Value::Null).refused(400, "63");
    }
    assert_eq!(s.sign_in("boss2", "pw").status, 200);
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
    s.by("da", "DELETE", &element("A", "b"), Value::Null).ok();
    assert_eq!(s.names(ADMIN, &format!("{}/Elements", hier("A"))), ["Tot", "a", "c"]);
}

#[test]
fn a_data_administrator_makes_no_user_and_no_group_as_an_element() {
    let s = with_data_admin();
    let new = json!({ "Name": "new", "Type": "Numeric" });
    for d in ["}Clients", "}Groups"] {
        let list = format!("{}/Elements", hier(d));
        s.by("da", "POST", &list, new.clone()).refused(400, "63");
        s.by("da", "PATCH", &hier(d), json!({ "Elements": [new] })).refused(400, "63");
        assert!(!s.names(ADMIN, &list).contains(&"new".to_string()));
    }
    assert_eq!(groups_of(&s, "u1"), ["G1"], "nor is anyone taken out");
    s.by("da", "POST", &format!("{}/Elements", hier("A")), json!({ "Name": "new", "Type": "Numeric" })).ok();
}

#[test]
fn a_data_administrator_gives_no_right_by_a_rule_of_a_security_cube() {
    let s = with_data_admin();
    s.rights("}CubeSecurity", "G1", "C:NONE");
    s.elements("A", "G1", "a:READ");
    s.cells("G1", &[("a", "v", "NONE")]);
    for cube in ["}CubeSecurity", "}ElementSecurity_A", "}CellSecurity_C", "}Capabilities", "}ClientGroups"] {
        s.by("da", "PATCH", &at_cube(cube), json!({ "Rules": "['G1'] = S: 'WRITE';" })).refused(400, "63");
    }
    s.get("u1", "Cubes('C')").refused(404, "278");
    s.by("da", "PATCH", "Cubes('C')", json!({ "Rules": "['w'] = N: 1;" })).ok();
    assert_eq!(s.cell("a", "w"), 1);
}

#[test]
fn a_data_administrator_deletes_no_security_cube() {
    let s = with_data_admin();
    s.cube("Other", &["A", "M"]);
    s.rights("}CubeSecurity", "G1", "C:READ");
    s.cells("G1", &[("a", "v", "NONE")]);
    for cube in ["}CellSecurity_C", "}CubeSecurity", "}ClientGroups", "}ClientProperties"] {
        s.by("da", "DELETE", &at_cube(cube), Value::Null).refused(400, "63");
    }
    assert_eq!(s.cell_of("u1", "C", &[("A", "a"), ("M", "v")]), Value::Null, "the cell is still hidden");
    s.by("da", "DELETE", "Cubes('Other')", Value::Null).ok();
    assert_eq!(s.get(ADMIN, "Cubes('Other')").status, 404);
}

/// Everything a user has of their own, and the token they made.
fn belongings(s: &Server) -> String {
    let made = s.by("u1", "POST", "ActiveUser/saltydb.CreateApiToken", json!({ "Name": "t" }));
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    s.by("u1", "POST", &format!("{}/PrivateSubsets", hier("A")), json!({ "Name": "own", "Elements@odata.bind": [] }))
        .ok();
    made.ok().body["Token"].as_str().unwrap().to_string()
}

#[test]
fn a_user_deleted_as_an_element_is_deleted() {
    let by_rest = |s: &Server| {
        s.admin("DELETE", &format!("{}/Elements('u1')", hier("}Clients")), Value::Null);
    };
    let by_process = |s: &Server| s.run("DimensionElementDelete('}Clients', 'u1');");
    for delete in [&by_rest as &dyn Fn(&Server), &by_process] {
        let s = started();
        let token = belongings(&s);
        delete(&s);
        assert_eq!(s.get(ADMIN, "Users('u1')").status, 404);
        // A user made later under the name is another, with nothing of the
        // first one's: not its password, its token, its groups, its objects.
        s.admin("POST", "Users", json!({ "Name": "u1", "Password": "another" }));
        assert_eq!(s.sign_in("u1", "pw").status, 401);
        let bearer = format!("Bearer {token}");
        assert_eq!(s.plain("db", &[("Authorization", &bearer)], "GET", "Cubes", b"").status, 401);
        assert_eq!(groups_of(&s, "u1"), Vec::<String>::new());
        let auth = basic("u1", "another");
        let get = |path: &str| s.plain("db", &[("Authorization", &auth)], "GET", path, b"");
        assert_eq!(names(&get("Sandboxes").body["value"]), Vec::<String>::new());
        assert_eq!(names(&get(&format!("{}/PrivateSubsets", hier("A"))).body["value"]), Vec::<String>::new());
    }
}

#[test]
fn a_user_whose_groups_are_refused_is_not_made() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    let make = |who: &str, group: &str| {
        let groups = [format!("Groups('{group}')")];
        s.by(who, "POST", "Users", json!({ "Name": "new", "Password": "pw", "Groups@odata.bind": groups }))
    };
    make("sa", "ADMIN").refused(400, "63");
    make(ADMIN, "Nowhere").refused(404, "278");
    assert_eq!(s.get(ADMIN, "Users('new')").status, 404);
    assert_eq!(s.sign_in("new", "pw").status, 401);
    make("sa", "G1").ok();
    assert_eq!(groups_of(&s, "new"), ["G1"]);
}

#[test]
fn a_security_administrator_takes_nobody_out_of_admin() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.user("boss2", &["ADMIN", "G1"]);
    let leave = |user: &str, group: &str| {
        s.by("sa", "DELETE", &format!("Users('{user}')/Groups?$id=Groups('{group}')"), Value::Null)
    };
    leave("boss2", "ADMIN").refused(400, "63");
    s.by("sa", "DELETE", "Users('boss2')", Value::Null).refused(400, "63");
    assert_eq!(groups_of(&s, "boss2"), ["ADMIN", "G1"]);
    leave("u1", "G1").ok();
    assert_eq!(groups_of(&s, "u1"), Vec::<String>::new());
}

#[test]
fn a_users_own_change_refused_in_part_is_refused_whole() {
    let s = started();
    s.group("G2");
    let own = |body: Value| s.by("u1", "PATCH", "Users('u1')", body);
    own(json!({ "FriendlyName": "Boss", "Enabled": true })).refused(400, "63");
    own(json!({ "Password": "stolen", "Groups@odata.bind": ["Groups('G2')"] })).refused(400, "63");
    assert_eq!(s.get(ADMIN, "Users('u1')").body["FriendlyName"], "u1");
    assert_eq!((s.sign_in("u1", "stolen").status, s.sign_in("u1", "pw").status), (401, 200));
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
    own(json!({ "FriendlyName": "Uno", "Password": "mine" })).ok();
    assert_eq!(s.get(ADMIN, "Users('u1')").body["FriendlyName"], "Uno");
    assert_eq!(s.sign_in("u1", "mine").status, 200);
}

#[test]
fn memberships_loaded_at_once_follow_the_rights_of_each() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    // One text a cell: (user, group) = group.
    let load = |who: &str, group: &str| {
        let mut b = b"SDLC\x01".to_vec();
        let text = |b: &mut Vec<u8>, t: &str| {
            b.extend((t.len() as u32).to_le_bytes());
            b.extend(t.as_bytes());
        };
        b.extend(2u32.to_le_bytes());
        for name in ["u1", group] {
            b.extend(1u32.to_le_bytes());
            text(&mut b, name);
        }
        b.extend([1u32, 0, 0].iter().flat_map(|n| n.to_le_bytes()));
        b.push(1);
        text(&mut b, group);
        let octets = [("Content-Type", "application/octet-stream")];
        s.raw(who, &octets, "POST", &format!("{}/saltydb.LoadCells", at_cube("}ClientGroups")), &b)
    };
    load("sa", "ADMIN").refused(400, "285");
    load("u1", "ADMIN").refused(404, "278");
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
    load("sa", "DataAdmin").refused(400, "285");
    load("sa", "OperationsAdmin").ok();
    assert_eq!(groups_of(&s, "u1"), ["G1", "OperationsAdmin"]);
}

/// Of the attribute cubes, those of the users and of the groups are kept
/// from a session signed in long ago, their definitions too.
#[test]
fn attributes_of_users_need_the_credentials_given_lately() {
    let s = started_with(|d| d.security.reauth_minutes = 5);
    s.attribute("A", "Colour", "String");
    s.attribute("}Clients", "Desk", "String");
    let desks = "}ElementAttributes_}Clients";
    s.put(desks, &["u1", "Desk"], "4");
    s.registry.age_sign_ins(std::time::Duration::from_secs(600));
    let late = |r: Answer| assert!(r.status == 401 && r.text.contains("ReauthMinutes"), "{} {}", r.status, r.text);
    late(s.write(ADMIN, desks, &["u1", "Desk"], "5"));
    late(s.by(ADMIN, "PATCH", &at_cube(desks), json!({ "Rules": "" })));
    let more = json!({ "Name": "More", "Type": "String" });
    late(s.by(ADMIN, "POST", &format!("{}/ElementAttributes", hier("}Groups")), more));
    s.put("}ElementAttributes_A", &["a", "Colour"], "red");
}

// ----- the same inside a change set of a `$batch` -----

#[test]
fn a_change_set_needs_the_credentials_given_lately() {
    let s = started_with(|d| d.security.reauth_minutes = 5);
    let user = |name: &str| s.in_change_set(ADMIN, "POST", "Users", json!({ "Name": name, "Password": "pw" }));
    user("before").ok();
    s.registry.age_sign_ins(std::time::Duration::from_secs(600));
    let late = user("after");
    assert_eq!(late.status, 401, "{}", late.text);
    assert!(late.text.contains("ReauthMinutes"), "{}", late.text);
    // What is not guarded goes on.
    s.in_change_set(ADMIN, "POST", "Dimensions", json!({ "Name": "D1" })).ok();
    assert_eq!(s.get(ADMIN, "Users('after')").status, 404);
}

#[test]
fn a_change_set_sets_no_password_the_policy_refuses() {
    let s = started_with(|d| {
        d.security.password_minimum_length = 2;
        d.security.password_deny_common = true;
        d.security.password_history = 3;
    });
    let set = |pw: &str| s.in_change_set("u1", "PATCH", "Users('u1')", json!({ "Password": pw }));
    for (pw, why) in [("x", "short"), ("letmein", "common"), ("pw", "its last one")] {
        let r = set(pw);
        assert_eq!((r.status, r.code()), (400, "278"), "{why}: {}", r.text);
    }
    let make = |pw: &str| s.in_change_set(ADMIN, "POST", "Users", json!({ "Name": "new", "Password": pw }));
    make("x").refused(400, "278");
    assert_eq!(s.sign_in("u1", "pw").status, 200);
    set("second one").ok();
    assert_eq!(s.sign_in("u1", "second one").status, 200);
    make("long enough").ok();
}

#[test]
fn a_password_set_in_a_change_set_is_remembered() {
    let s = started_with(|d| d.security.password_history = 3);
    let set = |s: &Server, pw: &str| s.by(ADMIN, "PATCH", "Users('u1')", json!({ "Password": pw }));
    set(&s, "one").ok();
    s.in_change_set(ADMIN, "PATCH", "Users('u1')", json!({ "Password": "two" })).ok();
    // The last three are two, one and the first.
    for last in ["two", "one", "pw"] {
        set(&s, last).refused(400, "278");
    }
    set(&s, "three").ok();
    set(&s, "pw").ok();
}

#[test]
fn a_change_set_changes_a_password_only_with_the_current_one() {
    let s = started_with(|d| d.security.password_change_needs_current = true);
    let set = |body: Value| s.in_change_set("u1", "PATCH", "Users('u1')", body);
    set(json!({ "Password": "stolen" })).refused(403, "278");
    set(json!({ "Password": "stolen", "CurrentPassword": "wrong" })).refused(403, "278");
    assert_eq!(s.sign_in("u1", "pw").status, 200);
    set(json!({ "Password": "mine", "CurrentPassword": "pw" })).ok();
    assert_eq!(s.sign_in("u1", "mine").status, 200);
}

#[test]
fn a_refusal_inside_a_change_set_is_in_the_audit_log() {
    let s = started();
    s.in_change_set("u1", "POST", "Groups", json!({ "Name": "Mine" })).refused(400, "63");
    let log = || {
        let r = s.get(ADMIN, "AuditLogEntries");
        assert_eq!(r.status, 200, "{}", r.text);
        r.text
    };
    assert!(log().contains("Refused: POST Groups"), "{}", log());
    s.in_change_set("u1", "POST", "Sandboxes", json!({ "Name": "allowed" })).ok();
    assert!(!log().contains("Refused: POST Sandboxes"));
}

#[test]
fn an_impersonated_users_password_needs_their_current_one() {
    let s = started_with(|d| d.security.password_change_needs_current = true);
    let as_u1 = |body: Value| s.acting(ADMIN, "u1", "PATCH", "Users('u1')", body);
    as_u1(json!({ "Password": "taken" })).refused(403, "278");
    assert_eq!((s.sign_in("u1", "pw").status, s.sign_in("u1", "taken").status), (200, 401));
    as_u1(json!({ "FriendlyName": "Uno" })).ok();
}

// ----- security cubes, and what users and groups are called -----

#[test]
fn a_data_administrator_makes_no_security_cube() {
    let s = with_data_admin();
    s.user("both", &["DataAdmin", "SecurityAdmin"]);
    let make = |who: &str, name: &str, dims: &[&str]| {
        let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
        let body = json!({ "Name": name, "Dimensions@odata.bind": binds });
        (s.by(who, "POST", "Cubes", body.clone()), body)
    };
    let cubes: [(&str, &[&str]); 5] = [
        ("}CubeSecurity", &["}Cubes", "}Groups"]),
        ("}DimensionSecurity", &["}Dimensions", "}Groups"]),
        ("}ElementSecurity_A", &["A", "}Groups"]),
        ("} element security_M", &["M", "}Groups"]),
        ("}CellSecurity_C", &["A", "M", "}Groups"]),
    ];
    for (name, dims) in cubes {
        let (r, body) = make("da", name, dims);
        r.refused(400, "63");
        s.in_change_set("da", "POST", "Cubes", body).refused(400, "63");
        assert_eq!(s.get(ADMIN, &at_cube(name)).status, 404, "{name}");
    }
    assert_eq!(s.cell_of("u1", "C", &[("A", "a"), ("M", "v")]), 10, "an empty one hides everything");
    make("da", "Mine", &["A", "M"]).0.ok();
    make("both", "}ElementSecurity_A", &["A", "}Groups"]).0.ok();
    make(ADMIN, "}CellSecurity_C", &["A", "M", "}Groups"]).0.ok();
}

#[test]
fn a_data_administrator_gives_no_user_and_no_group_an_attribute() {
    let s = with_data_admin();
    for (d, element) in [("}Clients", "u1"), ("}Groups", "G1")] {
        s.attribute(d, "Known as", "Alias");
        let list = format!("{}/ElementAttributes", hier(d));
        let cube = format!("}}ElementAttributes_{d}");
        let new = json!({ "Name": "Mine", "Type": "Alias" });
        s.by("da", "POST", &list, new.clone()).refused(400, "63");
        s.in_change_set("da", "POST", &list, new).refused(400, "63");
        s.by("da", "DELETE", &format!("{list}('Known%20as')"), Value::Null).refused(400, "63");
        assert_eq!(s.names(ADMIN, &list), ["Known as"], "{d}");
        s.by("da", "PATCH", &at_cube(&cube), json!({ "Rules": "['Known as'] = S: 'boss2';" })).refused(400, "63");
        // Its cells it reads, and writes by no road.
        s.put(&cube, &[element, "Known as"], "name");
        s.write("da", &cube, &[element, "Known as"], "mine").refused(400, "285");
        let body = json!({ "Cells": [{ "Tuple": [element, "Known as"] }], "Value": "mine" });
        s.in_change_set("da", "POST", &act(&at_cube(&cube), "Update"), body).refused(400, "285");
        let q = format!("SELECT {{[{d}].[{d}].[{element}]}} ON 0 FROM [{cube}] WHERE ([{cube}].[{cube}].[Known as])");
        assert_eq!(s.grid("da", &q), ["name"]);
        let id = s.cellset("da", &q);
        s.by("da", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": "mine" }]))
            .refused(400, "188");
        assert_eq!(s.grid(ADMIN, &q), ["name"]);
        s.write(ADMIN, &cube, &[element, "Known as"], "mine").ok();
        assert_eq!(s.grid(ADMIN, &q), ["mine"]);
    }
    // Any other dimension's are its own.
    s.by("da", "POST", &format!("{}/ElementAttributes", hier("A")), json!({ "Name": "Label", "Type": "String" })).ok();
    s.write("da", "}ElementAttributes_A", &["a", "Label"], "text").ok();
}

#[test]
fn a_data_administrator_acting_as_a_writer_of_users_attributes_writes_none() {
    let s = with_data_admin();
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    s.attribute("}Clients", "Known as", "Alias");
    let cube = "}ElementAttributes_}Clients";
    s.put("}CubeSecurity", &[cube, "G1"], "WRITE");
    s.users_open_to("G1");
    let body = json!({ "Cells": [{ "Tuple": ["boss2", "Known as"] }], "Value": "mine" });
    let at = act(&at_cube(cube), "Update");
    s.acting("da", "u1", "POST", &at, body.clone()).refused(400, "63");
    let number = json!({ "Cells": [{ "Tuple": ["a", "v"] }], "Value": 3 });
    s.acting("da", "u1", "POST", &act("Cubes('C')", "Update"), number).ok();
    // (The user themselves has the right by }CubeSecurity.)
    s.by("u1", "POST", &at, body).ok();
}

#[test]
fn the_first_attribute_of_users_or_groups_gives_no_group_a_right() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    for (d, element, by) in [("}Clients", "u1", "a request"), ("}Groups", "G1", "a process")] {
        match by {
            "a request" => s.attribute(d, "Desk", "String"),
            _ => s.run(&format!("AttrInsert('{d}', '', 'Desk', 'S');")),
        }
        let cube = format!("}}ElementAttributes_{d}");
        assert_eq!(s.cell_of(ADMIN, "}CubeSecurity", &[("}Cubes", &cube), ("}Groups", "G1")]), "", "{d}");
        s.put(&cube, &[element, "Desk"], "first floor");
        let at = format!("[{d}].[{d}].[{element}]");
        let q = format!("SELECT {{{at}}} ON 0 FROM [{cube}] WHERE ([{cube}].[{cube}].[Desk])");
        assert_eq!(s.get("u1", &at_cube(&cube)).status, 404);
        s.mdx("u1", "", &q).refused(400, "65");
        assert_eq!(s.write("u1", &cube, &[element, "Desk"], "mine").status, 404, "{d}");
        assert_eq!(s.grid(ADMIN, &q), ["first floor"]);
        // What an administrator writes there holds, another attribute made
        // since or not.
        s.put("}CubeSecurity", &[&cube, "G1"], "READ");
        s.write("u1", &cube, &[element, "Desk"], "mine").refused(400, "285");
        s.put("}CubeSecurity", &[&cube, "G1"], "WRITE");
        s.attribute(d, "Floor", "String");
        s.write("u1", &cube, &[element, "Desk"], "mine").ok();
        assert_eq!(s.grid("u1", &q), ["mine"]);
    }
    // Any other dimension's are the groups' to write, as before.
    s.attribute("A", "Desk", "String");
    s.write("u1", "}ElementAttributes_A", &["a", "Desk"], "mine").ok();
}

#[test]
fn a_process_without_security_access_makes_no_security_cube_and_no_users_attribute() {
    let s = with_data_admin();
    s.user("da2", &["DataAdmin", "G1"]);
    s.attribute("}Clients", "Known as", "Alias");
    let run = |code: &str, access: bool| {
        s.by(ADMIN, "DELETE", "Processes('Do')", Value::Null);
        s.admin("POST", "Processes", json!({ "Name": "Do", "PrologProcedure": code, "HasSecurityAccess": access }));
        s.rights("}ProcessSecurity", "G1", "Do:READ");
        let r = s.by("da2", "POST", &act("Processes('Do')", "ExecuteWithReturn"), Value::Null);
        r.ok().body["ProcessExecuteStatusCode"] == "CompletedSuccessfully"
    };
    let steps = [
        "CubeCreate('}ElementSecurity_A', 'A', '}Groups');",
        "AttrInsert('}Groups', '', 'Mine', 'S');",
        "AttrPutS('mine', '}Clients', 'boss2', 'Known as');",
        "CellPutS('mine two', '}ElementAttributes_}Clients', 'boss2', 'Known as');",
        "AttrDelete('}Clients', 'Known as');",
    ];
    for step in steps {
        assert!(!run(step, false), "{step}");
    }
    assert_eq!(s.names(ADMIN, &format!("{}/ElementAttributes", hier("}Clients"))), ["Known as"]);
    for step in steps {
        assert!(run(step, true), "{step}");
    }
}

// ----- clearing the users' properties -----

/// `u1` disabled, `u2` read-only and with other properties, `u3` neither.
fn with_properties() -> Server {
    let s = started();
    for user in ["u2", "u3"] {
        s.user(user, &["G1"]);
    }
    s.admin("PATCH", "Users('u1')", json!({ "Enabled": false }));
    s.put("}ClientProperties", &["u2", "ReadOnlyUser"], 1);
    s.put("}ClientProperties", &["u2", "MaximumPorts"], 7);
    s.put("}ClientProperties", &["u2", "STATUS"], "away");
    s
}

fn property(s: &Server, user: &str, name: &str) -> Value {
    s.cell_of(ADMIN, "}ClientProperties", &[("}Clients", user), ("}ClientProperties", name)])
}

/// The accounts are as they were.
#[track_caller]
fn kept(s: &Server, road: &str) {
    for (user, on) in [("u1", false), ("u2", true), ("u3", true)] {
        assert_eq!(enabled(s, user), on, "{road}: {user}");
        assert_eq!(property(s, user, "IsDisabled") == 1, !on, "{road}: {user}");
        assert_eq!(s.sign_in(user, "pw").status, if on { 200 } else { 401 }, "{road}: {user}");
        assert_ne!(property(s, user, "PasswordLastTimeUpdated"), "", "{road}: {user}");
    }
    assert_eq!(property(s, "u2", "ReadOnlyUser"), 1, "{road}");
    s.write("u2", "C", &["a", "w"], 1).refused(400, "179");
    s.write("u3", "C", &["a", "w"], 1).ok();
}

#[test]
fn a_clear_of_the_users_properties_enables_nobody() {
    let some = "SubsetCreate('}ClientProperties', 'p'); SubsetElementInsert('}ClientProperties', 'p', 'IsDisabled', 1);
        SubsetElementInsert('}ClientProperties', 'p', 'MaximumPorts', 2);
        SubsetElementInsert('}ClientProperties', 'p', 'STATUS', 3);
        SubsetElementInsert('}ClientProperties', 'p', 'ReadOnlyUser', 4);
        ViewCreate('}ClientProperties', 'w'); ViewSubsetAssign('}ClientProperties', 'w', '}ClientProperties', 'p');
        ViewZeroOut('}ClientProperties', 'w');";
    let roads = [
        ("the cube", "CubeClearData('}ClientProperties');"),
        ("the cube, spelled otherwise", "CubeClearData('} client properties');"),
        ("a view of all of it", "ViewCreate('}ClientProperties', 'v'); ViewZeroOut('}ClientProperties', 'v');"),
        ("a view of some of it", some),
    ];
    for (road, code) in roads {
        let s = with_properties();
        s.run(code);
        kept(&s, road);
        assert_eq!(property(&s, "u2", "MaximumPorts"), Value::Null, "{road}");
        assert_ne!(property(&s, "u2", "STATUS"), "away", "{road}");
        // So it is in the log; and the cell written enables a user.
        let s = s.restarted();
        kept(&s, road);
        s.put("}ClientProperties", &["u1", "IsDisabled"], 0);
        assert_eq!(enabled(&s, "u1"), true);
    }
}

#[test]
fn users_under_a_total_are_kept_by_a_clear() {
    for clear in [
        "CubeClearData('}ClientProperties');",
        "ViewCreate('}ClientProperties', 'v'); ViewZeroOut('}ClientProperties', 'v');",
    ] {
        let s = with_properties();
        everyone(&s);
        assert_eq!(property(&s, "Everyone", "MaximumPorts"), 7);
        s.run(clear);
        kept(&s, clear);
        assert_eq!(property(&s, "Everyone", "MaximumPorts"), Value::Null, "{clear}");
        assert_eq!(property(&s, "Everyone", "IsDisabled"), 1, "{clear}");
    }
}

/// The users beneath one total.
fn everyone(s: &Server) {
    let everyone = json!({ "Name": "Everyone", "Type": "Consolidated" });
    s.admin("POST", &format!("{}/Elements", hier("}Clients")), everyone);
    for u in ["u1", "u2", "u3"] {
        let edge = json!({ "ParentName": "Everyone", "ComponentName": u, "Weight": 1 });
        s.admin("POST", &format!("{}/Edges", hier("}Clients")), edge);
    }
}

#[test]
fn a_clear_in_a_run_leaves_accounts_as_the_run_had_them() {
    let s = with_properties();
    s.run(
        "CellPutN(1, '}ClientProperties', 'u3', 'IsDisabled'); CellPutN(0, '}ClientProperties', 'u1', 'IsDisabled');
         CellPutN(0, '}ClientProperties', 'u2', 'ReadOnlyUser'); CubeClearData('}ClientProperties');",
    );
    assert_eq!([enabled(&s, "u1"), enabled(&s, "u2"), enabled(&s, "u3")], [json!(true), json!(true), json!(false)]);
    assert_eq!(property(&s, "u3", "IsDisabled"), 1);
    s.write("u2", "C", &["a", "w"], 1).ok();
}

#[test]
fn a_spread_that_clears_enables_nobody() {
    let s = with_properties();
    everyone(&s);
    let clear = |at: &str, property: &str| {
        s.write(ADMIN, "}ClientProperties", &[at, property], "C").ok();
    };
    for (at, property) in [("Everyone", "IsDisabled"), ("Everyone", "ReadOnlyUser"), ("u1", "IsDisabled")] {
        clear(at, property);
        kept(&s, at);
    }
    clear("Everyone", "MaximumPorts");
    assert_eq!(property(&s, "u2", "MaximumPorts"), Value::Null);
    // Along a row of cells.
    s.put("}ClientProperties", &["u1", "MaximumPorts"], 4);
    let of = |p: &str| format!("[}}ClientProperties].[}}ClientProperties].[{p}]");
    let q = format!(
        "SELECT {{{}, {}}} ON 0, {{[}}Clients].[}}Clients].[u1]}} ON 1 FROM [}}ClientProperties]",
        of("MaximumPorts"),
        of("IsDisabled")
    );
    let id = s.cellset(ADMIN, &q);
    s.admin("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": "C>" }]));
    kept(&s, "a range");
    assert_eq!(property(&s, "u1", "MaximumPorts"), Value::Null);
}

#[test]
fn a_slice_cleared_to_be_copied_into_enables_nobody() {
    let s = with_properties();
    s.run("CubeSliceCopy('}ClientProperties', '}ClientProperties', 'Clear', '}Clients', 'u3', 'u1');");
    kept(&s, "a slice");
}
