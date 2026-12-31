//! Only an administrator makes a data administrator: what a security
//! administrator does to `DataAdmin` and to who is in it, by every road;
//! and the log of the cells written, an administrator's alone.

use super::kit::*;
use serde_json::{json, Value};

const MEMBERS: &str = "}ClientGroups";
const PROPERTIES: &str = "}ClientProperties";
const MAKE_TOKEN: &str = "saltydb.CreateApiToken";

fn groups_of(s: &Server, user: &str) -> Vec<String> {
    let mut g = s.names(ADMIN, &format!("Users('{user}')/Groups"));
    g.sort();
    g
}

fn in_groups(groups: &[&str]) -> Value {
    let binds: Vec<String> = groups.iter().map(|g| format!("Groups('{g}')")).collect();
    json!({ "Groups@odata.bind": binds })
}

/// [`started`]; `sa` a security administrator, `both` a data administrator
/// too, `da` a data administrator, `off` one who is disabled, `boss` an
/// administrator besides the configured one.
fn staffed() -> Server {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.user("both", &["DataAdmin", "SecurityAdmin"]);
    s.user("da", &["DataAdmin", "G1"]);
    s.user("off", &["DataAdmin"]);
    s.admin("PATCH", "Users('off')", json!({ "Enabled": false }));
    s.user("boss", &["ADMIN"]);
    s
}

/// One text a cell of the memberships, as `LoadCells` takes them.
fn load(s: &Server, who: &str, user: &str, group: &str, value: &str) -> Answer {
    let mut b = b"SDLC\x01".to_vec();
    let text = |b: &mut Vec<u8>, t: &str| {
        b.extend((t.len() as u32).to_le_bytes());
        b.extend(t.as_bytes());
    };
    b.extend(2u32.to_le_bytes());
    for name in [user, group] {
        b.extend(1u32.to_le_bytes());
        text(&mut b, name);
    }
    b.extend([1u32, 0, 0].iter().flat_map(|n| n.to_le_bytes()));
    b.push(1);
    text(&mut b, value);
    let octets = [("Content-Type", "application/octet-stream")];
    s.raw(who, &octets, "POST", &format!("{}/saltydb.LoadCells", at_cube(MEMBERS)), &b)
}

/// The roads by which a membership of `DataAdmin` is given to `user`: what
/// each is called, and its answer.
fn given(s: &Server, who: &str, user: &str) -> Vec<(String, Answer)> {
    let mut out = Vec::new();
    let mut of = |road: &str, r: Answer| out.push((road.to_string(), r));
    let at = format!("Users('{user}')");
    for spelled in ["DataAdmin", "dataadmin", "DATA ADMIN", "Keepers"] {
        of(&format!("PATCH, {spelled}"), s.by(who, "PATCH", &at, in_groups(&["G1", spelled])));
        of(&format!("cell, {spelled}"), s.write(who, MEMBERS, &[user, spelled], "x"));
        of(&format!("load, {spelled}"), load(s, who, user, spelled, "DataAdmin"));
        let made = json!({ "Name": "fresh", "Password": "pw", "Groups@odata.bind": [format!("Groups('{spelled}')")] });
        of(&format!("POST Users, {spelled}"), s.by(who, "POST", "Users", made));
    }
    of("cube by another spelling", s.write(who, "} client groups", &[user, "DataAdmin"], "x"));
    of("change set, PATCH", s.in_change_set(who, "PATCH", &at, in_groups(&["DataAdmin"])));
    let update = act(&at_cube(MEMBERS), "Update");
    let body = json!({ "Cells": [{ "Tuple": [user, "DataAdmin"] }], "Value": "DataAdmin" });
    of("change set, cell", s.in_change_set(who, "POST", &update, body));
    let q = format!(
        "SELECT {{[}}Groups].[}}Groups].[DataAdmin]}} ON 0, {{[}}Clients].[}}Clients].[{user}]}} ON 1 FROM [{MEMBERS}]"
    );
    let r = s.mdx(who, "$expand=Cells($select=Updateable)", &q);
    let id = r.ok().body["ID"].as_str().unwrap().to_string();
    let patch = json!([{ "Ordinal": 0, "Value": "DataAdmin" }]);
    of("cellset", s.by(who, "PATCH", &format!("Cellsets('{id}')/Cells"), patch));
    out
}

#[test]
fn a_security_administrator_makes_no_data_administrator_by_any_road() {
    let s = staffed();
    s.attribute("}Groups", "Known as", "Alias");
    s.put("}ElementAttributes_}Groups", &["DataAdmin", "Known as"], "Keepers");
    // (A user of G1 alone, who gives no right to the cube of memberships.)
    s.user("kim", &["G1"]);
    for who in ["sa", "both"] {
        let mut users = vec!["kim"];
        // (Themselves too, where they are not.)
        users.extend((who == "sa").then_some("sa"));
        for user in users {
            let before = groups_of(&s, user);
            for (road, r) in given(&s, who, user) {
                let code = match road.as_str() {
                    r if r.contains("cellset") => "149",
                    r if r.contains("PATCH") || r.contains("POST") => "63",
                    _ => "285",
                };
                assert_eq!((r.status, r.code()), (400, code), "{who} to {user}, {road}: {}", r.text);
                assert_eq!(groups_of(&s, user), before, "{who} to {user}, {road}");
            }
        }
        assert_eq!(s.get(ADMIN, "Users('fresh')").status, 404);
    }
    // Every other group is theirs to give, and an administrator gives this one.
    s.by("sa", "PATCH", "Users('kim')", in_groups(&["G1", "OperationsAdmin", "SecurityAdmin"])).ok();
    s.by("sa", "PATCH", "Users('kim')", in_groups(&["G1"])).ok();
    s.by("boss", "PATCH", "Users('kim')", in_groups(&["DataAdmin"])).ok();
    assert_eq!(groups_of(&s, "kim"), ["DataAdmin"]);
    s.write("boss", MEMBERS, &["u1", "DataAdmin"], "x").ok();
    assert_eq!(groups_of(&s, "u1"), ["DataAdmin", "G1"]);
}

/// The message says what is refused and whose it is.
#[test]
fn what_is_refused_a_security_administrator_says_whose_it_is() {
    let s = staffed();
    let says = |r: Answer| r.body["error"]["message"].as_str().unwrap_or_default().to_string();
    let told = [
        s.by("sa", "PATCH", "Users('u1')", in_groups(&["DataAdmin"])),
        s.by("sa", "PATCH", "Users('off')", json!({ "Enabled": true })),
        s.by("sa", "PATCH", "Users('da')", json!({ "Password": "known" })),
        s.by("sa", "POST", &format!("Users('da')/{MAKE_TOKEN}"), json!({ "Name": "t" })),
        s.write("sa", MEMBERS, &["u1", "DataAdmin"], "x"),
    ];
    for r in told {
        let text = says(r);
        assert!(text.contains("ADMIN") && text.contains("DataAdmin"), "{text}");
    }
}

/// Neither the password, nor a token, nor the account of who is in
/// `DataAdmin`, a disabled one's either; by a request, in a change set or by
/// the cell.
#[test]
fn a_security_administrator_leaves_the_credentials_of_a_data_administrator_alone() {
    let s = staffed();
    let password = json!({ "Password": "known" });
    let enable = json!({ "Enabled": true });
    let token = json!({ "Name": "t" });
    for who in ["sa", "both"] {
        for user in
            ["da", "off", "DA", "d a"].into_iter().filter(|u| s.get(ADMIN, &format!("Users('{u}')")).status == 200)
        {
            let at = format!("Users('{user}')");
            s.by(who, "PATCH", &at, password.clone()).refused(400, "67");
            s.in_change_set(who, "PATCH", &at, password.clone()).refused(400, "67");
            // (Not with the group taken away in the same request either.)
            let both = json!({ "Password": "known", "Groups@odata.bind": ["Groups('G1')"] });
            s.by(who, "PATCH", &at, both).refused(400, "67");
            s.by(who, "POST", &format!("{at}/{MAKE_TOKEN}"), token.clone()).refused(400, "63");
        }
        s.by(who, "PATCH", "Users('off')", enable.clone()).refused(400, "63");
        s.in_change_set(who, "PATCH", "Users('off')", enable.clone()).refused(400, "63");
        s.write(who, PROPERTIES, &["off", "IsDisabled"], 0).refused(400, "63");
    }
    for user in ["da", "off"] {
        assert_eq!(s.sign_in(user, "known").status, 401, "{user}");
        assert_eq!(s.get(ADMIN, &format!("Users('{user}')/saltydb.ApiTokens")).body["value"], json!([]), "{user}");
    }
    assert_eq!(s.get(ADMIN, "Users('off')").body["Enabled"], json!(false));
    // One who is no data administrator, as ever; and by an administrator.
    s.by("sa", "PATCH", "Users('u1')", password.clone()).ok();
    s.by("sa", "POST", &format!("Users('u1')/{MAKE_TOKEN}"), token.clone()).ok();
    s.by("boss", "PATCH", "Users('off')", json!({ "Enabled": true, "Password": "known" })).ok();
    s.by("boss", "POST", &format!("Users('off')/{MAKE_TOKEN}"), token).ok();
    s.sign_in("off", "known").ok();
}

/// A data administrator who manages security too goes on with their own
/// password and tokens, and stays what they are when their groups change.
#[test]
fn a_data_administrator_who_manages_security_keeps_their_own() {
    let s = staffed();
    s.group("G2");
    s.by("both", "POST", &format!("ActiveUser/{MAKE_TOKEN}"), json!({ "Name": "t" })).ok();
    s.by("both", "PATCH", "Users('both')", in_groups(&["DataAdmin", "SecurityAdmin", "G2"])).ok();
    assert_eq!(groups_of(&s, "both"), ["DataAdmin", "G2", "SecurityAdmin"]);
    s.by("both", "PATCH", "Users('both')", json!({ "Password": "mine", "Enabled": true })).ok();
    s.sign_in("both", "mine").ok();
}

/// What only takes away is theirs to do: out of the group, disabled, the
/// tokens revoked, deleted. Once out, the user is one as any other, and is
/// not put back.
#[test]
fn a_security_administrator_takes_a_data_administrator_away() {
    let s = staffed();
    let token = s.by("da", "POST", &format!("ActiveUser/{MAKE_TOKEN}"), json!({ "Name": "t" }));
    let id = token.ok().body["ID"].clone();
    s.by("sa", "POST", "Users('da')/saltydb.RevokeApiToken", json!({ "ID": id })).ok();
    // (Whole, as a client that read the user sends them; enabled as they are.)
    let whole = json!({ "Name": "da", "FriendlyName": "Dee", "Enabled": true, "Groups@odata.bind":
        ["Groups('DataAdmin')", "Groups('G1')"] });
    s.by("sa", "PATCH", "Users('da')", whole).ok();
    assert_eq!(groups_of(&s, "da"), ["DataAdmin", "G1"]);
    s.by("sa", "PATCH", "Users('da')", json!({ "Enabled": false })).ok();
    s.by("sa", "PATCH", "Users('da')", json!({ "Enabled": true })).refused(400, "63");
    s.write("sa", PROPERTIES, &["both", "IsDisabled"], 1).ok();
    assert_eq!(s.sign_in("both", "pw").status, 401);
    s.by("sa", "DELETE", "Users('both')", Value::Null).ok();
    // Out by the group, by the cell and by a load; and not in again.
    let outs: [(&str, &dyn Fn(&str) -> Answer); 3] = [
        ("PATCH", &|u| s.by("sa", "PATCH", &format!("Users('{u}')"), in_groups(&["G1"]))),
        ("cell", &|u| s.write("sa", MEMBERS, &[u, "DataAdmin"], "")),
        ("load", &|u| load(&s, "sa", u, "DataAdmin", "")),
    ];
    for (road, out) in outs {
        s.admin("PATCH", "Users('da')", in_groups(&["DataAdmin", "G1"]));
        out("da").ok();
        assert_eq!(groups_of(&s, "da"), ["G1"], "{road}");
        s.write("sa", MEMBERS, &["da", "DataAdmin"], "x").refused(400, "285");
        s.by("sa", "PATCH", "Users('da')", in_groups(&["DataAdmin"])).refused(400, "63");
    }
    s.by("sa", "PATCH", "Users('da')", json!({ "Enabled": true, "Password": "new" })).ok();
    s.sign_in("da", "new").ok();
    // In one change set, out and in again.
    s.admin("PATCH", "Users('da')", in_groups(&["DataAdmin"]));
    let cookie = s.session("sa", "pw");
    let answers = s.batch(
        &cookie,
        &[("g", "PATCH", "Users('da')", in_groups(&["G1"])), ("g", "PATCH", "Users('da')", in_groups(&["DataAdmin"]))],
    );
    assert!(answers.iter().any(|a| a.0 == 400), "{answers:?}");
    assert_eq!(groups_of(&s, "da"), ["DataAdmin"]);
}

/// A user made anew, under the name of a data administrator too, is in no
/// group but those given now.
#[test]
fn a_user_made_again_is_no_data_administrator() {
    let s = staffed();
    s.by("sa", "DELETE", "Users('da')", Value::Null).ok();
    s.by("sa", "POST", "Users", json!({ "Name": "da", "Password": "known" })).ok();
    assert_eq!(groups_of(&s, "da"), Vec::<String>::new());
    let theirs = s.session("da", "known");
    s.with(&theirs, "POST", "Dimensions", json!({ "Name": "Mine" })).refused(400, "63");
    // Nor by an element of the users that is no user yet, and has the group.
    s.unsaved(ADMIN, "DimensionElementInsert('}Clients', '', 'zoe', 'N');").ok();
    s.write(ADMIN, MEMBERS, &["zoe", "DataAdmin"], "x").ok();
    let made = s.by("sa", "POST", "Users", json!({ "Name": "zoe", "Password": "known" }));
    assert!(made.status >= 400, "{} {}", made.status, made.text);
    assert_eq!(s.sign_in("zoe", "known").status, 401);
    // The group itself is neither deleted, nor made a second time.
    for spelled in ["DataAdmin", "data admin"] {
        assert!(s.by("sa", "DELETE", &format!("Groups('{spelled}')"), Value::Null).status >= 400, "{spelled}");
        assert!(s.by("sa", "POST", "Groups", json!({ "Name": spelled })).status >= 400, "{spelled}");
    }
}

/// The cell of a membership tells which of the two it is: read-only where
/// the user is not in the group, to be written where they may be taken out.
#[test]
fn a_membership_of_data_admin_shows_whether_it_may_be_written() {
    let s = staffed();
    const READ_ONLY: u64 = 1;
    let marked = |who: &str, user: &str| {
        let q = format!(
            "SELECT {{[}}Groups].[}}Groups].[DataAdmin]}} ON 0, {{[}}Clients].[}}Clients].[{user}]}} ON 1 FROM [{MEMBERS}]"
        );
        let r = s.mdx(who, "$expand=Cells($select=Updateable)", &q);
        r.ok().body["Cells"][0]["Updateable"].as_u64().unwrap() & READ_ONLY != 0
    };
    assert_eq!((marked("sa", "u1"), marked("sa", "da")), (true, false));
    assert_eq!((marked("boss", "u1"), marked("boss", "da")), (false, false));
}

/// Who manages security and is a data administrator acts as other users:
/// it gives no membership of the administrators' groups with a right of
/// theirs, and sets no data administrator's password.
#[test]
fn acting_as_a_user_makes_no_data_administrator_either() {
    let s = staffed();
    s.user("kim", &["G1"]);
    s.users_open_to("G1");
    s.rights("}CubeSecurity", "G1", "C:WRITE }ClientGroups:WRITE }ClientProperties:WRITE");
    let update = act(&at_cube(MEMBERS), "Update");
    let cell = |user: &str, group: &str| json!({ "Cells": [{ "Tuple": [user, group] }], "Value": group });
    for (user, group) in [("kim", "DataAdmin"), ("u1", "DataAdmin"), ("both", "ADMIN"), ("kim", "ADMIN")] {
        let r = s.acting("both", "kim", "POST", &update, cell(user, group));
        assert!(r.status == 400 && ["63", "285"].contains(&r.code()), "{user} {group}: {} {}", r.status, r.text);
        assert!(!groups_of(&s, user).contains(&group.to_string()), "{user} {group}");
    }
    let own = |body: Value| s.acting("both", "da", "PATCH", "ActiveUser", body);
    own(json!({ "Password": "known" })).refused(400, "67");
    let make = format!("ActiveUser/{MAKE_TOKEN}");
    s.acting("both", "da", "POST", &make, json!({ "Name": "t" })).refused(400, "63");
    let on = json!({ "Cells": [{ "Tuple": ["off", "IsDisabled"] }], "Value": 0 });
    s.acting("both", "kim", "POST", &act(&at_cube(PROPERTIES), "Update"), on).refused(400, "63");
    assert_eq!(s.sign_in("da", "known").status, 401);
    // An ordinary user's, as before; and an administrator does either.
    s.acting("both", "kim", "POST", &make, json!({ "Name": "t" })).ok();
    s.acting("both", "kim", "POST", &update, cell("u1", "OperationsAdmin")).ok();
    s.acting("boss", "da", "POST", &make, json!({ "Name": "t" })).ok();
    s.acting("boss", "kim", "POST", &update, cell("u1", "DataAdmin")).ok();
    assert_eq!(groups_of(&s, "u1"), ["DataAdmin", "G1", "OperationsAdmin"]);
}

/// An ordinary user with `WRITE` on the memberships gives any, as on the
/// reference server: in the rows it writes. In `SecurityAdmin` too, it does
/// not.
#[test]
fn an_ordinary_writer_of_the_memberships_keeps_what_the_reference_server_gives() {
    let s = staffed();
    s.rights("}CubeSecurity", "G1", "}ClientGroups:WRITE");
    s.write("u1", MEMBERS, &["u1", "DataAdmin"], "DataAdmin").ok();
    assert_eq!(groups_of(&s, "u1"), ["DataAdmin", "G1"]);
    s.user("sg", &["G1", "SecurityAdmin"]);
    s.write("sg", MEMBERS, &["sg", "DataAdmin"], "DataAdmin").refused(400, "285");
}

/// By a sandbox: neither as it is written nor as it is published.
#[test]
fn a_sandbox_makes_no_data_administrator() {
    let s = staffed();
    for who in ["sa", "both"] {
        s.by(who, "POST", "Sandboxes", json!({ "Name": "plan" })).ok();
        let update = format!("{}?!sandbox=plan", act(&at_cube(MEMBERS), "Update"));
        let body = json!({ "Cells": [{ "Tuple": ["u1", "DataAdmin"] }], "Value": "DataAdmin" });
        assert!(s.by(who, "POST", &update, body).status >= 400, "{who}");
        s.by(who, "POST", &act("Sandboxes('plan')", "Publish"), json!({}));
        assert_eq!(groups_of(&s, "u1"), ["G1"], "{who}");
    }
}

/// A process changes who is in the group with a security access its author
/// gave it, and not without, whoever runs it; its author is an administrator.
#[test]
fn a_process_a_security_administrator_runs_makes_no_data_administrator() {
    let s = staffed();
    s.rights("}ProcessSecurity", "G1", "");
    let ways = [
        "AssignClientToGroup('u1', 'DataAdmin');",
        "CellPutS('DataAdmin', '}ClientGroups', 'u1', 'DataAdmin');",
        "AssignClientPassword('da', 'known');",
        "CellPutN(0, '}ClientProperties', 'off', 'IsDisabled');",
    ];
    for (i, code) in ways.iter().enumerate() {
        let name = format!("way{i}");
        s.admin("POST", "Processes", json!({ "Name": name, "PrologProcedure": code, "HasSecurityAccess": false }));
        for (who, group) in [("sa", "SecurityAdmin"), ("both", "DataAdmin")] {
            s.write(ADMIN, "}ProcessSecurity", &[&name, group], "READ");
            s.group(&format!("runs{i}{who}"));
            s.put(MEMBERS, &[who, &format!("runs{i}{who}")], "x");
            s.put("}ProcessSecurity", &[&name, &format!("runs{i}{who}")], "READ");
            assert_eq!(s.by(who, "POST", &act(&format!("Processes('{name}')"), "Execute"), json!({})).status, 400);
            assert_eq!(groups_of(&s, "u1"), ["G1"], "{who}: {code}");
        }
    }
    assert_eq!(s.sign_in("da", "known").status, 401);
    assert_eq!(s.get(ADMIN, "Users('off')").body["Enabled"], json!(false));
    for who in ["sa", "both"] {
        let mine = json!({ "Name": "mine", "HasSecurityAccess": true, "PrologProcedure": ways[0] });
        assert!(s.by(who, "POST", "Processes", mine).status >= 400, "{who}");
        assert!(s.by(who, "PATCH", "Processes('way0')", json!({ "HasSecurityAccess": true })).status >= 400, "{who}");
        assert!(s.unsaved(who, ways[0]).status >= 400, "{who}");
    }
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
}

/// A rule of the cube of memberships makes nobody a member, and is no
/// security administrator's to write.
#[test]
fn a_rule_of_the_memberships_makes_no_data_administrator() {
    let s = staffed();
    let rule = json!({ "Rules": "['DataAdmin'] = S: 'DataAdmin';" });
    for who in ["sa", "both"] {
        s.by(who, "PATCH", &at_cube(MEMBERS), rule.clone()).refused(400, "63");
    }
    s.admin("PATCH", &at_cube(MEMBERS), rule);
    s.by("u1", "POST", "Dimensions", json!({ "Name": "Mine" })).refused(400, "63");
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
    // (Nor does it open the credentials of one, or the cell of another.)
    s.by("sa", "PATCH", "Users('u1')", in_groups(&["DataAdmin"])).refused(400, "63");
    s.by("sa", "PATCH", "Users('da')", json!({ "Password": "known" })).refused(400, "67");
}

// ----- the log of the cells written -----

/// The log of the cells written is an administrator's alone, by whatever
/// address; what else the operators have stays theirs.
#[test]
fn the_log_of_the_cells_is_for_administrators_alone() {
    let s = staffed();
    s.user("op", &["OperationsAdmin"]);
    s.user("all", &["OperationsAdmin", "DataAdmin", "SecurityAdmin"]);
    s.put("C", &["a", "v"], 770077);
    let roads = [
        "TransactionLogEntries",
        "transactionlogentries",
        "TransactionLogEntries/$count",
        "TransactionLogEntries?$count=true&$top=0",
        "TransactionLogEntries?$filter=NewValue eq 770077",
        "TransactionLogEntries?$orderby=TimeStamp desc&$top=1",
        "TransactionLogEntries?$select=User",
    ];
    for path in roads {
        for who in ["op", "all", "da", "sa", "both", "u1"] {
            let r = s.get(who, path);
            r.refused(403, "63").silent_of("770077");
            let one = s.batch(&s.session(who, "pw"), &[("", "GET", path, Value::Null)]).remove(0);
            assert_eq!((one.0, &one.1["error"]["code"]), (403, &json!("63")), "{who} {path}: {}", one.1);
            // (Refused before anything is looked at: a wrong question too.)
            s.get(who, "TransactionLogEntries?$filter=Nothing eq 1").refused(403, "63");
        }
        s.get("boss", path).ok();
    }
    assert!(s.get("boss", roads[0]).text.contains("770077"));
    for who in ["op", "all"] {
        for path in ["AuditLogEntries", "MessageLogEntries", "Loggers", "Threads", "Sessions", "ActiveConfiguration"] {
            s.get(who, path).ok().silent_of("770077");
        }
    }
}

/// What `docs/security.md` says is not closed is as it says: an ordinary
/// user's password shows a security administrator what that user reads, and
/// a right to write the memberships, which they may give, makes an ordinary
/// user what it likes; not so without `Security.SecurityCubesByRights`.
#[test]
fn what_the_barrier_does_not_close_is_as_documented() {
    for by_rights in [true, false] {
        let s = started_with(|d| d.security.security_cubes_by_rights = by_rights);
        s.user("sa", &["SecurityAdmin"]);
        s.rights("}CubeSecurity", "G1", "C:READ");
        let made = json!({ "Name": "mole", "Password": "known", "Groups@odata.bind": ["Groups('G1')"] });
        s.by("sa", "POST", "Users", made).ok();
        assert_eq!(s.cell_of("sa", "C", &[("A", "a"), ("M", "v")]), Value::Null);
        let mole = s.session("mole", "known");
        let read = json!({ "MDX": "SELECT {[M].[M].[v]} ON 0 FROM [C] WHERE ([A].[A].[a])" });
        let r = s.with(&mole, "POST", "ExecuteMDX?$expand=Cells($select=Value)", read);
        assert_eq!(r.ok().body["Cells"][0]["Value"], 10);
        s.write("sa", "}CubeSecurity", &[MEMBERS, "G1"], "WRITE").ok();
        let body = json!({ "Cells": [{ "Tuple": ["mole", "DataAdmin"] }], "Value": "DataAdmin" });
        let r = s.with(&mole, "POST", &act(&at_cube(MEMBERS), "Update"), body);
        assert_eq!(r.status < 300, by_rights, "{} {}", r.status, r.text);
        assert_eq!(groups_of(&s, "mole").contains(&"DataAdmin".to_string()), by_rights);
        // (The audit log says who gave the right, and who made the user.)
        let log = s.audited("db");
        assert!(log.iter().any(|(user, object, _)| user == "sa" && object == "}CubeSecurity"), "{log:?}");
        assert!(log.iter().any(|(user, object, _)| user == "sa" && object == "mole"), "{log:?}");
    }
}

/// Nor is a process with `HasSecurityAccess`, which does what its author
/// wrote: a security administrator gives a group of theirs the right to run
/// it, or a chore of it, with `Security.SecurityCubesByRights` or without.
#[test]
fn a_process_with_security_access_does_what_its_author_wrote_for_whom_a_security_administrator_lets_run_it() {
    for by_rights in [true, false] {
        let s = started_with(|d| d.security.security_cubes_by_rights = by_rights);
        for (user, groups) in [("sa", "SecurityAdmin"), ("da", "DataAdmin")] {
            s.user(user, &[groups]);
        }
        let adds = json!({ "Name": "adds", "HasSecurityAccess": true,
            "PrologProcedure": "AssignClientToGroup(pUser, pGroup);",
            "Parameters": [{ "Name": "pUser", "Value": "u1" }, { "Name": "pGroup", "Value": "DataAdmin" }] });
        let sets = json!({ "Name": "sets", "HasSecurityAccess": true,
            "PrologProcedure": "AssignClientPassword('da', 'known');" });
        for process in [adds, sets] {
            s.admin("POST", "Processes", process);
        }
        s.admin(
            "POST",
            "Chores",
            json!({ "Name": "nightly", "StartTime": "2030-01-01T00:00:00Z", "Active": false,
            "Frequency": "P01DT00H00M00S", "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('adds')" }] }),
        );
        s.rights("}ProcessSecurity", "G1", "");
        s.rights("}ChoreSecurity", "G1", "");
        let run = |process: &str, user: &str, group: &str| {
            let with =
                json!({ "Parameters": [{ "Name": "pUser", "Value": user }, { "Name": "pGroup", "Value": group }] });
            let with = if process == "adds" { with } else { json!({}) };
            s.by("sa", "POST", &act(&format!("Processes('{process}')"), "Execute"), with)
        };
        assert!(run("adds", "sa", "DataAdmin").status >= 400);
        // The right is the security administrator's own to give.
        s.group("Runs");
        s.by("sa", "PATCH", "Users('sa')", in_groups(&["SecurityAdmin", "Runs"])).ok();
        for process in ["adds", "sets"] {
            s.write("sa", "}ProcessSecurity", &[process, "Runs"], "READ").ok();
        }
        s.write("sa", "}ChoreSecurity", &["nightly", "Runs"], "READ").ok();
        s.by("sa", "POST", &act("Chores('nightly')", "Execute"), json!({})).ok();
        assert_eq!(groups_of(&s, "u1"), ["DataAdmin", "G1"]);
        run("sets", "", "").ok();
        s.sign_in("da", "known").ok();
        run("adds", "sa", "ADMIN").ok();
        assert_eq!(groups_of(&s, "sa"), ["ADMIN", "Runs", "SecurityAdmin"]);
        // (The audit log says who gave the right.)
        let log = s.audited("db");
        assert!(log.iter().any(|(user, object, _)| user == "sa" && object == "}ProcessSecurity"), "{log:?}");
    }
}

/// Nor is a database that takes this one's users: a user a security
/// administrator makes here is the data administrator of the name there.
/// Not so of a database that does not take them.
#[test]
fn a_database_that_takes_these_users_takes_those_a_security_administrator_makes() {
    for trusted in [true, false] {
        let s = Server::start(&["db", "b"], |d| {
            if d.name == "b" && trusted {
                d.security.trust_users_of = vec!["db".into()];
            }
        });
        s.dim_at("Admin@b", "A", "a", "");
        s.dim_at("Admin@b", "M", "v", "");
        s.cube_at("Admin@b", "Pay", &["A", "M"]);
        s.put_at("Admin@b", "Pay", &["a", "v"], 77);
        s.group_at("Admin@b", "G1");
        s.rights_at("Admin@b", "}CubeSecurity", "G1", "Pay:NONE");
        s.user("dora@b", &["DataAdmin"]);
        s.user("boss@b", &["ADMIN"]);
        s.user("sa", &["SecurityAdmin"]);
        for user in ["dora", "boss"] {
            s.by("sa", "POST", "Users", json!({ "Name": user, "Password": "known" })).ok();
        }
        let (dora, boss) = (s.session("dora", "known"), s.session("boss", "known"));
        let q = "SELECT {[M].[M].[v]} ON 0 FROM [b].[Pay] WHERE ([A].[A].[a])";
        let ask = |who: &str| s.with(who, "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
        let r = ask(&dora);
        if !trusted {
            r.refused(400, "65").silent_of("77");
            ask(&boss).refused(400, "65").silent_of("77");
            continue;
        }
        assert_eq!(ask(&boss).ok().body["Cells"][0]["Value"], 77);
        assert_eq!(r.ok().body["Cells"][0]["Value"], 77);
        let at = format!("Cellsets('{}')/Cells", r.body["ID"].as_str().unwrap());
        s.with(&dora, "PATCH", &at, json!([{ "Ordinal": 0, "Value": 78 }])).ok();
        assert_eq!(s.cell_of("Admin@b", "Pay", &[("A", "a"), ("M", "v")]), 78);
    }
}
