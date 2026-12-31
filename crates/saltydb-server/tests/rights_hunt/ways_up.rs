//! What leads to the administrators is given by an administrator alone: a
//! right to write the memberships, a place in a group that has it, a right on
//! what changes security for whoever runs it. By whom and by which road.

use super::kit::*;
use serde_json::{json, Value};

const MEMBERS: &str = "}ClientGroups";
const RIGHTS: &str = "}CubeSecurity";
const PROCESSES: &str = "}ProcessSecurity";
const CHORES: &str = "}ChoreSecurity";
const USERS: &str = "}ElementSecurity_}Clients";
const ACCOUNTS: &str = "}ClientProperties";

/// One text in one cell, as `LoadCells` takes them.
pub fn load_text(s: &Server, who: &str, cube: &str, at: [&str; 2], value: &str) -> Answer {
    let mut b = b"SDLC\x01".to_vec();
    let text = |b: &mut Vec<u8>, t: &str| {
        b.extend((t.len() as u32).to_le_bytes());
        b.extend(t.as_bytes());
    };
    b.extend(2u32.to_le_bytes());
    for name in at {
        b.extend(1u32.to_le_bytes());
        text(&mut b, name);
    }
    b.extend([1u32, 0, 0].iter().flat_map(|n| n.to_le_bytes()));
    b.push(1);
    text(&mut b, value);
    let octets = [("Content-Type", "application/octet-stream")];
    s.raw(who, &octets, "POST", &format!("{}/saltydb.LoadCells", at_cube(cube)), &b)
}

/// A cell of a cube of rights over `list` and the groups, as a cellset.
fn cellset(s: &Server, who: &str, cube: &str, list: &str, [object, group]: [&str; 2]) -> Answer {
    let q =
        format!("SELECT {{[}}Groups].[}}Groups].[{group}]}} ON 0, {{[{list}].[{list}].[{object}]}} ON 1 FROM [{cube}]");
    s.mdx(who, "$expand=Cells($select=Updateable)", &q)
}

fn list_of(cube: &str) -> &'static str {
    match cube {
        RIGHTS => "}Cubes",
        PROCESSES => "}Processes",
        CHORES => "}Chores",
        _ => "}Clients",
    }
}

/// Whether the cell is shown to be read-only.
fn marked(s: &Server, who: &str, cube: &str, at: [&str; 2]) -> bool {
    cellset(s, who, cube, list_of(cube), at).ok().body["Cells"][0]["Updateable"].as_u64().unwrap() & 1 != 0
}

/// Writes one cell by every road there is: what each is called, and its
/// answer. (The cube, its object and the group by other spellings too.)
fn roads(s: &Server, who: &str, cube: &str, at: [&str; 2], value: &str) -> Vec<(String, Answer)> {
    let mut out = Vec::new();
    let update = act(&at_cube(cube), "Update");
    let body = json!({ "Cells": [{ "Tuple": at }], "Value": value });
    out.push(("cell".to_string(), s.write(who, cube, &at, value)));
    let spaced = cube.replace('}', "} ").to_uppercase();
    let (object, group) = (at[0].to_uppercase(), at[1].to_lowercase());
    out.push(("another spelling".into(), s.write(who, &spaced, &[&object, &group], value)));
    out.push(("load".into(), load_text(s, who, cube, at, value)));
    out.push(("change set".into(), s.in_change_set(who, "POST", &update, body.clone())));
    let r = cellset(s, who, cube, list_of(cube), at);
    let id = r.ok().body["ID"].as_str().unwrap().to_string();
    let patch = json!([{ "Ordinal": 0, "Value": value }]);
    out.push(("cellset".into(), s.by(who, "PATCH", &format!("Cellsets('{id}')/Cells"), patch)));
    let one = json!({ "Updates": [{ "Ordinal": 0, "Value": value }] });
    out.push(("cellset, action".into(), s.by(who, "POST", &act(&format!("Cellsets('{id}')"), "UpdateCells"), one)));
    s.by(who, "POST", "Sandboxes", json!({ "Name": "plan" }));
    out.push(("sandbox".into(), s.by(who, "POST", &format!("{update}?!sandbox=plan"), body)));
    s.by(who, "POST", &act("Sandboxes('plan')", "Publish"), json!({}));
    s.by(who, "DELETE", "Sandboxes('plan')", Value::Null);
    out
}

/// Refused by every road, with nothing written, and the text says whose it is.
#[track_caller]
fn refused_by_every_road(s: &Server, who: &str, cube: &str, at: [&str; 2], value: &str) {
    let read = || s.cell_of(ADMIN, cube, &[(list_of(cube), at[0]), ("}Groups", at[1])]);
    let before = read();
    for (road, r) in roads(s, who, cube, at, value) {
        let said = format!("{who}, {cube} {at:?} {value}, {road}: {} {}", r.status, r.text);
        assert!(r.status == 400 && ["285", "149"].contains(&r.code()), "{said}");
        // (A cell shown read-only is refused as such in a cellset.)
        assert!(r.code() == "149" || r.text.contains("Only an administrator (ADMIN)"), "{said}");
        assert_eq!(read(), before, "{said}");
    }
}

fn in_groups(groups: &[&str]) -> Value {
    let binds: Vec<String> = groups.iter().map(|g| format!("Groups('{g}')")).collect();
    json!({ "Groups@odata.bind": binds })
}

fn groups_of(s: &Server, user: &str) -> Vec<String> {
    let mut g = s.names(ADMIN, &format!("Users('{user}')/Groups"));
    g.sort();
    g
}

/// [`started`]; `sa` a security administrator, `both` a data administrator
/// too, `wr` an ordinary user of `Writers`, who write every cube of rights.
fn staffed_with(by_rights: bool) -> Server {
    let s = started_with(|d| d.security.security_cubes_by_rights = by_rights);
    s.user("sa", &["SecurityAdmin"]);
    s.user("both", &["DataAdmin", "SecurityAdmin"]);
    s.group("Writers");
    s.group("Runs");
    s.user("wr", &["Writers"]);
    // (The processes and the chores are listed once there is one.)
    s.admin("POST", "Processes", json!({ "Name": "idle", "PrologProcedure": "nX = 1;" }));
    let chore = json!({ "Name": "c_idle", "StartTime": "2030-01-01T00:00:00Z", "Active": false,
        "Frequency": "P01DT00H00M00S", "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('idle')" }] });
    s.admin("POST", "Chores", chore);
    s.rights(PROCESSES, "Writers", "");
    s.rights(CHORES, "Writers", "");
    s.rights(RIGHTS, "Writers", "}CubeSecurity:WRITE }ProcessSecurity:WRITE }ChoreSecurity:WRITE");
    s
}

fn staffed() -> Server {
    staffed_with(true)
}

#[test]
fn a_right_to_write_the_memberships_is_given_by_an_administrator_alone() {
    let s = staffed();
    for who in ["sa", "both", "wr"] {
        for value in ["WRITE", "RESERVE", "LOCK", "ADMIN"] {
            refused_by_every_road(&s, who, RIGHTS, [MEMBERS, "Runs"], value);
        }
        s.write(who, RIGHTS, &[MEMBERS, "Runs"], " write ").refused(400, "285");
        // To read them, or not to, is theirs to give; so is every other cube.
        for value in ["READ", "NONE", ""] {
            s.write(who, RIGHTS, &[MEMBERS, "Runs"], value).ok();
        }
        assert!(!marked(&s, who, RIGHTS, [MEMBERS, "Runs"]), "{who}");
        for cube in ["C", RIGHTS, ACCOUNTS] {
            s.write(who, RIGHTS, &[cube, "Runs"], "WRITE").ok();
            s.write(who, RIGHTS, &[cube, "Runs"], "").ok();
        }
        // What an administrator gave holds as it is, and may be taken away;
        // but not given again, nor made more of.
        for (road, _) in
            roads(&s, ADMIN, RIGHTS, [MEMBERS, "Runs"], "WRITE").into_iter().filter(|(_, r)| r.status >= 300)
        {
            assert_eq!(road, "sandbox", "an administrator, {road}");
        }
        s.write(who, RIGHTS, &[MEMBERS, "Runs"], "WRITE").ok();
        load_text(&s, who, RIGHTS, [MEMBERS, "Runs"], "WRITE").ok();
        s.write(who, RIGHTS, &[MEMBERS, "Runs"], "LOCK").refused(400, "285");
        s.write(who, RIGHTS, &[MEMBERS, "Runs"], "READ").ok();
        s.write(who, RIGHTS, &[MEMBERS, "Runs"], "WRITE").refused(400, "285");
        s.put(RIGHTS, &[MEMBERS, "Runs"], "");
    }
}

/// In one change set with what else is asked for, nothing of it is made.
#[test]
fn a_change_set_that_gives_such_a_right_is_refused_whole() {
    let s = staffed();
    let cookie = s.session("sa", "pw");
    let update = act(&at_cube(RIGHTS), "Update");
    let right = |cube: &str, value: &str| json!({ "Cells": [{ "Tuple": [cube, "Runs"] }], "Value": value });
    let answers = s.batch(
        &cookie,
        &[("g", "POST", &update, right("C", "WRITE")), ("g", "POST", &update, right(MEMBERS, "WRITE"))],
    );
    assert!(answers.iter().any(|a| a.0 == 400), "{answers:?}");
    for cube in ["C", MEMBERS] {
        assert_eq!(s.cell_of(ADMIN, RIGHTS, &[("}Cubes", cube), ("}Groups", "Runs")]), "", "{cube}");
    }
}

/// Neither who acts as a user that writes the rights, nor a process without
/// security access, nor the rules of the cubes of rights go round it.
#[test]
fn neither_acting_nor_processes_nor_rules_give_such_a_right() {
    let s = staffed();
    let body = json!({ "Cells": [{ "Tuple": [MEMBERS, "Runs"] }], "Value": "WRITE" });
    let update = act(&at_cube(RIGHTS), "Update");
    let r = s.acting("both", "wr", "POST", &update, body.clone());
    r.refused(400, "285");
    s.acting("both", "wr", "POST", &update, json!({ "Cells": [{ "Tuple": ["C", "Runs"] }], "Value": "WRITE" })).ok();
    let code = "CellPutS('WRITE', '}CubeSecurity', '}ClientGroups', 'Runs');";
    s.admin("POST", "Processes", json!({ "Name": "gives", "PrologProcedure": code, "HasSecurityAccess": false }));
    s.put(PROCESSES, &["gives", "Writers"], "READ");
    s.by("wr", "POST", &act("Processes('gives')", "Execute"), json!({})).refused(400, "278");
    assert_eq!(s.cell_of(ADMIN, RIGHTS, &[("}Cubes", MEMBERS), ("}Groups", "Runs")]), "");
    // The rules of the three cubes are an administrator's, to take away too.
    for cube in [RIGHTS, PROCESSES, CHORES] {
        s.rules(cube, "['Runs'] = S: 'NONE';");
        for rules in [json!("['Runs'] = S: 'WRITE';"), json!("['Runs'] = S: STET;"), json!(""), Value::Null] {
            for who in ["both", "sa", "wr"] {
                let r = s.by(who, "PATCH", &at_cube(cube), json!({ "Rules": rules }));
                assert!(r.status == 400 && r.code() == "63", "{who} {cube} {rules}: {} {}", r.status, r.text);
            }
        }
    }
    // Those of the others, as before, of who is in both groups.
    s.rights("}DimensionSecurity", "Runs", "A:READ");
    s.by("both", "PATCH", &at_cube("}DimensionSecurity"), json!({ "Rules": "['Runs'] = S: 'READ';" })).ok();
}

/// Who is in a group that writes the memberships makes themselves what they
/// like: so nobody but an administrator puts a user into one, or signs in as
/// one who is in it. By the entry of the group, or by a rule that gives it.
#[test]
fn who_comes_into_a_group_that_writes_the_memberships_is_an_administrators_to_say() {
    for by_rule in [false, true] {
        let s = staffed();
        s.user("kim", &["G1"]);
        s.user("ann", &["Runs"]);
        s.user("off", &["Runs"]);
        s.admin("PATCH", "Users('off')", json!({ "Enabled": false }));
        s.user("sec", &["Runs", "SecurityAdmin"]);
        // Nothing is held while the group is one as any other.
        s.by("sa", "PATCH", "Users('kim')", in_groups(&["Runs"])).ok();
        s.by("sa", "PATCH", "Users('kim')", in_groups(&["G1"])).ok();
        s.by("sa", "PATCH", "Users('ann')", json!({ "Password": "known" })).ok();
        match by_rule {
            true => s.rules(RIGHTS, "['}ClientGroups', 'Runs'] = S: 'WRITE';"),
            false => s.put(RIGHTS, &[MEMBERS, "Runs"], "WRITE"),
        }
        for who in ["sa", "both"] {
            s.by(who, "PATCH", "Users('kim')", in_groups(&["G1", "Runs"])).refused(400, "63");
            s.by(who, "PATCH", &format!("Users('{who}')"), in_groups(&["SecurityAdmin", "runs"])).refused(400, "63");
            let made = json!({ "Name": "new", "Password": "known", "Groups@odata.bind": ["Groups('Runs')"] });
            s.by(who, "POST", "Users", made).refused(400, "63");
            refused_by_every_road(&s, who, MEMBERS, ["kim", "Runs"], "x");
            assert!(marked(&s, who, MEMBERS, ["kim", "Runs"]) && !marked(&s, who, MEMBERS, ["ann", "Runs"]));
            for user in ["ann", "off", "sec"] {
                let at = format!("Users('{user}')");
                s.by(who, "PATCH", &at, json!({ "Password": "mine" })).refused(400, "67");
                s.by(who, "POST", &format!("{at}/saltydb.CreateApiToken"), json!({ "Name": "t" })).refused(400, "63");
            }
            s.by(who, "PATCH", "Users('off')", json!({ "Enabled": true })).refused(400, "63");
            s.write(who, ACCOUNTS, &["off", "IsDisabled"], 0).refused(400, "63");
        }
        assert_eq!(s.get(ADMIN, "Users('new')").status, 404);
        // An administrator does it all; and out of the group is anybody's to
        // take them who manages security, and the user one as any other then.
        s.admin("PATCH", "Users('kim')", in_groups(&["G1", "Runs"]));
        s.by("sa", "PATCH", "Users('kim')", json!({ "Name": "kim", "Groups@odata.bind": ["Groups('Runs')"] })).ok();
        s.by("sa", "PATCH", "Users('ann')", in_groups(&[])).ok();
        s.by("sa", "PATCH", "Users('ann')", json!({ "Password": "mine" })).ok();
        s.write("sa", MEMBERS, &["kim", "Runs"], "").ok();
        assert_eq!((groups_of(&s, "kim").len(), groups_of(&s, "ann").len()), (0, 0));
        // The right gone, the group is one as any other again.
        match by_rule {
            true => s.rules(RIGHTS, ""),
            false => s.put_at("sa", RIGHTS, &[MEMBERS, "Runs"], "READ"),
        }
        s.by("sa", "PATCH", "Users('kim')", in_groups(&["Runs"])).ok();
    }
}

/// What an administrator opened is as on the reference server: whoever is in
/// the group makes themselves an administrator.
#[test]
fn what_an_administrator_opened_stays_open() {
    let s = staffed();
    s.user("ann", &["Runs"]);
    s.put(RIGHTS, &[MEMBERS, "Runs"], "WRITE");
    s.write("ann", MEMBERS, &["ann", "Runs"], "x").ok();
    s.write("ann", MEMBERS, &["ann", "Writers"], "x").ok();
    s.write("ann", MEMBERS, &["ann", "DataAdmin"], "x").ok();
    s.write("wr", MEMBERS, &["wr", "DataAdmin"], "x").refused(404, "278");
    assert_eq!(groups_of(&s, "ann"), ["DataAdmin", "Runs", "Writers"]);
}

/// At which users a group that writes the memberships writes them, themselves
/// among them, is an administrator's to say too, while there is such a group.
#[test]
fn the_rights_on_users_are_an_administrators_while_a_group_writes_the_memberships() {
    let s = staffed();
    s.user("ann", &["Runs"]);
    s.elements("}Clients", "Runs", "ann:READ");
    let rule = json!({ "Rules": "['Runs'] = S: 'WRITE';" });
    // (No group writes them: the rights on users are as any others.)
    s.write("sa", USERS, &["ann", "Runs"], "WRITE").ok();
    s.write("sa", USERS, &["ann", "Runs"], "READ").ok();
    s.by("both", "PATCH", &at_cube(USERS), json!({ "Rules": "['G1'] = S: 'WRITE';" })).ok();
    s.put(RIGHTS, &[MEMBERS, "Runs"], "WRITE");
    s.write("ann", MEMBERS, &["ann", "ADMIN"], "x").refused(400, "285");
    for who in ["sa", "both"] {
        refused_by_every_road(&s, who, USERS, ["ann", "Runs"], "WRITE");
        s.write(who, USERS, &["ann", "Writers"], "WRITE").refused(400, "285");
        s.write(who, USERS, &["ann", "Runs"], "NONE").ok();
        s.write(who, USERS, &["ann", "Runs"], "READ").ok();
        s.by(who, "PATCH", &at_cube(USERS), rule.clone()).refused(400, "63");
        s.by(who, "PATCH", &at_cube(USERS), json!({ "Rules": null })).refused(400, "63");
        s.by(who, "DELETE", &at_cube(USERS), Value::Null).refused(400, "63");
    }
    s.write("ann", MEMBERS, &["ann", "ADMIN"], "x").refused(400, "285");
    s.put(RIGHTS, &[MEMBERS, "Runs"], "READ");
    s.by("both", "PATCH", &at_cube(USERS), rule).ok();
    s.by("both", "DELETE", &at_cube(USERS), Value::Null).ok();
}

/// Processes and chores that change security, and that do not: `grants` has
/// security access, `calls` calls it, `far` calls `calls`, `any` calls what a
/// parameter names; `plain`, and `calm`, which calls `plain`, do not.
fn with_processes(s: &Server) {
    let make = |name: &str, access: bool, code: &str| {
        let parameters = json!([{ "Name": "pName", "Value": "plain" }]);
        s.admin(
            "POST",
            "Processes",
            json!({ "Name": name, "HasSecurityAccess": access, "PrologProcedure": code, "Parameters": parameters }),
        );
    };
    make("grants", true, "AssignClientToGroup('wr', 'DataAdmin');");
    make("calls", false, "ExecuteProcess('Grants');");
    make("far", false, "sName = 'calls'; IF(1 = 1); ExecuteProcess(sName); ENDIF;");
    make("any", false, "ExecuteProcess(pName);");
    make("plain", false, "nX = 1;");
    make("calm", false, "ExecuteProcess('plain');");
    for process in ["grants", "calls", "far", "any", "plain", "calm"] {
        let tasks: Vec<Value> = ["plain", process]
            .iter()
            .enumerate()
            .map(|(step, p)| json!({ "Step": step, "Process@odata.bind": format!("Processes('{p}')") }))
            .collect();
        let chore = json!({ "Name": format!("c_{process}"), "StartTime": "2030-01-01T00:00:00Z", "Active": false,
            "Frequency": "P01DT00H00M00S", "Tasks": tasks });
        s.admin("POST", "Chores", chore);
    }
}

#[test]
fn a_right_to_run_what_changes_security_is_given_by_an_administrator_alone() {
    for by_rights in [true, false] {
        let s = staffed_with(by_rights);
        with_processes(&s);
        let writers = if by_rights { vec!["sa", "both", "wr"] } else { vec!["sa", "both"] };
        for who in writers {
            for (cube, prefix) in [(PROCESSES, ""), (CHORES, "c_")] {
                for name in ["grants", "calls", "far", "any"] {
                    let (object, group) = (format!("{prefix}{name}"), "Runs");
                    let at = [&*object, group];
                    refused_by_every_road(&s, who, cube, at, "READ");
                    assert!(marked(&s, who, cube, at), "{who} {at:?}");
                    s.write(who, cube, &at, "NONE").ok();
                    s.write(who, cube, &at, "").ok();
                    // Given by an administrator: it holds, and may be taken away.
                    assert!(!marked(&s, ADMIN, cube, at), "{at:?}");
                    s.put(cube, &at, "READ");
                    assert!(!marked(&s, who, cube, at), "{who} {at:?}");
                    s.write(who, cube, &at, "READ").ok();
                    s.write(who, cube, &at, "").ok();
                    s.write(who, cube, &at, "READ").refused(400, "285");
                }
                for name in ["plain", "calm"] {
                    let object = format!("{prefix}{name}");
                    assert!(!marked(&s, who, cube, [&object, "Runs"]), "{who} {object}");
                    s.write(who, cube, &[&object, "Runs"], "READ").ok();
                    s.write(who, cube, &[&object, "Runs"], "").ok();
                }
            }
        }
    }
}

/// A process that is given security access after the right was given: an
/// administrator did that, and those with the right run it. The right is not
/// given to others by anybody else from then on; and once nothing in the
/// database has security access, a call of any name leads nowhere.
#[test]
fn a_process_given_security_access_later_is_the_administrators_doing() {
    let s = staffed();
    with_processes(&s);
    s.user("ann", &["Runs"]);
    s.write("sa", PROCESSES, &["plain", "Runs"], "READ").ok();
    s.admin(
        "PATCH",
        "Processes('plain')",
        json!({ "HasSecurityAccess": true,
        "PrologProcedure": "AssignClientToGroup('ann', 'G1');" }),
    );
    s.by("ann", "POST", &act("Processes('plain')", "Execute"), json!({})).ok();
    assert_eq!(groups_of(&s, "ann"), ["G1", "Runs"]);
    for process in ["plain", "calm"] {
        s.write("sa", PROCESSES, &[process, "G1"], "READ").refused(400, "285");
    }
    for process in ["plain", "grants"] {
        s.admin("PATCH", &format!("Processes('{process}')"), json!({ "HasSecurityAccess": false }));
    }
    for process in ["plain", "calm", "grants", "calls", "far", "any"] {
        s.write("sa", PROCESSES, &[process, "G1"], "READ").ok();
    }
}
