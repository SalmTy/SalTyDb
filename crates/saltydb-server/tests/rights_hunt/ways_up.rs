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

/// Whether a user comes to be an administrator by a right on the memberships
/// that nobody gave them.
#[track_caller]
fn writes_no_membership(s: &Server, who: &str) {
    let r = s.write(who, MEMBERS, &[who, "ADMIN"], "x");
    assert!(r.status >= 400 && !groups_of(s, who).contains(&"ADMIN".to_string()), "{who}: {} {}", r.status, r.text);
}

/// The names an alias of the lists of objects stands for.
fn aliased(s: &Server, who: &str, list: &str, object: &str, alias: &str) -> Answer {
    let at = format!("{}/ElementAttributes", hier(list));
    s.by(who, "POST", &at, json!({ "Name": "Caption", "Type": "Alias" }));
    s.write(who, &format!("}}ElementAttributes_{list}"), &[object, "Caption"], alias)
}

fn take_out(s: &Server, who: &str, list: &str, object: &str) -> Answer {
    s.by(who, "DELETE", &format!("{}/Elements('{}')", hier(list), in_address(object)), Value::Null)
}

/// A data administrator, `da`; `eve`, who has `WRITE` on the cube `C` and
/// `READ` on the process `plain` and on its chore.
fn with_lists() -> Server {
    let s = staffed();
    with_processes(&s);
    s.user("da", &["DataAdmin"]);
    s.user("eve", &["Runs"]);
    s.rights(RIGHTS, "Runs", "C:WRITE");
    s.rights(PROCESSES, "Runs", "plain:READ");
    s.rights(CHORES, "Runs", "c_plain:READ");
    s
}

/// The rights on an object are those of its own element in the list of the
/// cubes, the processes or the chores: not of one that has its name for an
/// alias, whoever took its own element out.
#[test]
fn an_alias_gives_no_right_on_what_it_names() {
    for by in ["da", ADMIN] {
        let s = with_lists();
        for (list, object, alias) in
            [("}Cubes", "C", MEMBERS), ("}Processes", "plain", "grants"), ("}Chores", "c_plain", "c_grants")]
        {
            take_out(&s, by, list, alias);
            let r = aliased(&s, "da", list, object, alias);
            assert_eq!(r.status < 300, by == ADMIN, "{by} {list}: {} {}", r.status, r.text);
        }
        writes_no_membership(&s, "eve");
        s.by("eve", "POST", &act("Processes('grants')", "Execute"), json!({})).refused(404, "278");
        s.by("eve", "POST", &act("Chores('c_grants')", "Execute"), json!({})).refused(404, "278");
        assert_eq!(groups_of(&s, "wr"), ["Writers"], "{by}");
        // (Nor are the rights on the one that has the alias held.)
        s.write("sa", RIGHTS, &["C", "Runs"], "LOCK").ok();
        s.by("eve", "POST", &act("Processes('plain')", "Execute"), json!({})).ok();
        s.write("eve", "C", &["a", "v"], 1).ok();
    }
}

/// So of a dimension, whose elements who may not read it does not see.
#[test]
fn an_alias_opens_no_dimension() {
    let s = with_lists();
    s.rights("}DimensionSecurity", "Runs", "M:READ");
    s.get("eve", "Dimensions('A')").refused(404, "278");
    s.admin("DELETE", &format!("{}/Elements('A')", hier("}Dimensions")), Value::Null);
    aliased(&s, ADMIN, "}Dimensions", "M", "A").ok();
    s.get("eve", "Dimensions('A')").refused(404, "278");
    s.get("eve", "Dimensions('M')").ok();
}

/// The memberships out of the list's own hierarchy, and still in another: a
/// right on them would hold once they are put back.
#[test]
fn the_memberships_are_known_in_another_hierarchy_of_the_list() {
    let s = with_lists();
    let more = json!({ "Name": "More", "Elements": [{ "Name": MEMBERS, "Type": "Numeric" }] });
    s.admin("POST", "Dimensions('%7DCubes')/Hierarchies", more);
    take_out(&s, ADMIN, "}Cubes", MEMBERS).ok();
    s.write("both", RIGHTS, &[MEMBERS, "Runs"], "WRITE").refused(400, "285");
    s.write("both", RIGHTS, &[MEMBERS, "Runs"], "READ").ok();
    let back = json!({ "Name": MEMBERS, "Type": "Numeric" });
    s.by("both", "POST", &format!("{}/Elements", hier("}Cubes")), back).ok();
    assert_eq!(s.cell_of(ADMIN, RIGHTS, &[("}Cubes", MEMBERS), ("}Groups", "Runs")]), "READ");
    writes_no_membership(&s, "eve");
}

/// The right written when a cube of attributes is made is written on that
/// cube, not on one that has its name for an alias.
#[test]
fn a_right_written_as_a_cube_is_made_goes_to_no_other() {
    let s = with_lists();
    let right = |cube: &str| s.cell_of(ADMIN, RIGHTS, &[("}Cubes", cube), ("}Groups", "Runs")]);
    let unit = |who: &str| {
        let unit = json!({ "Name": "Unit", "Type": "String" });
        s.by(who, "POST", &format!("{}/ElementAttributes", hier("M")), unit)
    };
    aliased(&s, "da", "}Cubes", MEMBERS, "}ElementAttributes_M").ok();
    for who in ["da", ADMIN] {
        unit(who).refused(400, "278");
    }
    assert_eq!(right(MEMBERS), "");
    writes_no_membership(&s, "eve");
    // The alias taken away, the cube is made, and the right is its own.
    aliased(&s, "da", "}Cubes", MEMBERS, "").ok();
    unit("da").ok();
    assert_eq!((right(MEMBERS), right("}ElementAttributes_M")), (json!(""), json!("WRITE")));
}

/// Nothing is made under a name that is an alias in the list of its kind: a
/// right an administrator then wrote under the name was the other's.
#[test]
fn nothing_is_made_under_the_alias_of_another() {
    let s = with_lists();
    let at = |list: &str| match list {
        "}Processes" => ("Processes", json!({ "Name": "later", "PrologProcedure": "nX = 1;" })),
        "}Chores" => {
            let task = json!([{ "Step": 0, "Process@odata.bind": "Processes('plain')" }]);
            let chore = json!({ "Name": "later", "StartTime": "2030-01-01T00:00:00Z", "Active": false,
                "Frequency": "P01DT00H00M00S", "Tasks": task });
            ("Chores", chore)
        }
        "}Dimensions" => ("Dimensions", json!({ "Name": "later" })),
        _ => (
            "Cubes",
            json!({ "Name": "later",
            "Dimensions@odata.bind": ["Dimensions('A')", "Dimensions('M')"] }),
        ),
    };
    for (list, object) in [("}Cubes", MEMBERS), ("}Processes", "grants"), ("}Chores", "c_grants"), ("}Dimensions", "A")]
    {
        aliased(&s, "da", list, object, "later").ok();
        let (path, body) = at(list);
        let r = s.by(ADMIN, "POST", path, body.clone());
        assert!(r.refused(400, "278").text.contains(&format!("alias of '{object}'")), "{list}: {}", r.text);
        assert_eq!(s.get(ADMIN, &format!("{path}('later')")).status, 404, "{list}");
        aliased(&s, "da", list, object, "").ok();
        s.admin("POST", path, body);
        assert!(s.names(ADMIN, &format!("{}/Elements", hier(list))).contains(&"later".to_string()), "{list}");
    }
}

/// What is there is taken out of the lists of the objects by nobody but an
/// administrator, whatever the request, nor by a process without security
/// access.
#[test]
fn the_lists_of_objects_lose_nothing_but_by_an_administrator() {
    let s = with_lists();
    s.group("Calls");
    s.user("ann", &["Calls"]);
    let lists = [("}Cubes", MEMBERS), ("}Dimensions", "A"), ("}Processes", "grants"), ("}Chores", "c_grants")];
    for (i, (list, object)) in lists.into_iter().enumerate() {
        let one = format!("{}/Elements('{}')", hier(list), in_address(object));
        let has = || s.names(ADMIN, &format!("{}/Elements", hier(list))).contains(&object.to_string());
        for who in ["da", "both", "sa", "eve"] {
            for r in [s.by(who, "DELETE", &one, Value::Null), s.in_change_set(who, "DELETE", &one, Value::Null)] {
                assert!(r.status >= 400 && has(), "{who} {list}: {} {}", r.status, r.text);
            }
        }
        for who in ["da", "both"] {
            s.by(who, "DELETE", &one, Value::Null).refused(400, "63");
            let whole = json!({ "Elements": [{ "Name": "alone", "Type": "Numeric" }] });
            let r = s.by(who, "PATCH", &hier(list), whole);
            assert!(r.status >= 400 && has(), "{who} {list}: {} {}", r.status, r.text);
        }
        let process = format!("takes{i}");
        let code = format!("DimensionElementDelete('{list}', '{object}');");
        s.admin("POST", "Processes", json!({ "Name": process, "PrologProcedure": code }));
        s.rights(PROCESSES, "Calls", &format!("{process}:READ"));
        let run = act(&format!("Processes('{process}')"), "Execute");
        let r = s.by("ann", "POST", &run, json!({}));
        assert!(r.status >= 400 && has(), "{list}: {} {}", r.status, r.text);
        // To put one in is a data administrator's, and gives no right.
        let more = json!({ "Name": "alone", "Type": "Numeric" });
        s.by("da", "POST", &format!("{}/Elements", hier(list)), more).ok();
        s.admin("DELETE", &one, Value::Null);
        assert!(!has());
    }
}

/// A right on a name that no process or chore has yet would hold for the one
/// an administrator makes of that name.
#[test]
fn a_right_to_run_is_not_given_ahead_of_the_process() {
    let s = with_lists();
    for (cube, list) in [(PROCESSES, "}Processes"), (CHORES, "}Chores")] {
        let at = format!("{}/Elements", hier(list));
        s.by("da", "POST", &at, json!({ "Name": "later", "Type": "Numeric" })).ok();
        for who in ["sa", "both", "wr"] {
            refused_by_every_road(&s, who, cube, ["later", "Runs"], "READ");
            s.write(who, cube, &["later", "Runs"], "NONE").ok();
            s.write(who, cube, &["later", "Runs"], "").ok();
        }
        s.put(cube, &["later", "Runs"], "READ");
        s.write("sa", cube, &["later", "Runs"], "READ").ok();
    }
}

/// What a load is made of (cells, elements, edges, attributes) is let in
/// unasked, whatever comes with it is asked about: a run and a change set that
/// write much and give an alias, or a right, on the way.
#[test]
fn a_load_takes_nothing_else_in_with_it() {
    let s = with_lists();
    s.group("Calls");
    s.user("ann", &["Calls"]);
    let load = |end: &str| {
        format!(
            "n = 1; WHILE(n <= 300); sE = 'e' | NumberToString(n); DimensionElementInsertDirect('A', '', sE, 'N');
             CellPutN(n, 'C', sE, 'v'); CellIncrementN(1, 'C', sE, 'v'); n = n + 1; END; {end}"
        )
    };
    // Nothing is made under a name that became an alias in the same run or
    // change set, by a write that is let in unasked.
    aliased(&s, ADMIN, "}Cubes", "C", "").ok();
    aliased(&s, ADMIN, "}Dimensions", "A", "").ok();
    for (list, object, made) in
        [("}Cubes", MEMBERS, "CubeCreate('later', 'A', 'M');"), ("}Dimensions", "A", "DimensionCreate('later');")]
    {
        let (path, kind) =
            if list == "}Cubes" { ("Cubes", "Cubes('later')") } else { ("Dimensions", "Dimensions('later')") };
        let run = s.unsaved(ADMIN, &load(&format!("AttrPutS('later', '{list}', '{object}', 'Caption'); {made}")));
        assert_ne!(run.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{list}: {}", run.text);
        assert_eq!(s.get(ADMIN, kind).status, 404, "{list}, by a process");
        s.write(ADMIN, &format!("}}ElementAttributes_{list}"), &[object, "Caption"], "").ok();
        let alias = json!({ "Cells": [{ "Tuple": [object, "Caption"] }], "Value": "later" });
        let new = match path {
            "Cubes" => json!({ "Name": "later", "Dimensions@odata.bind": ["Dimensions('A')", "Dimensions('M')"] }),
            _ => json!({ "Name": "later" }),
        };
        let cell = json!({ "Cells": [{ "Tuple": ["a", "v"] }], "Value": 77 });
        let set = s.batch(
            &s.session(ADMIN, "pw"),
            &[
                ("g", "POST", &act("Cubes('C')", "Update"), cell),
                ("g", "POST", &act(&at_cube(&format!("}}ElementAttributes_{list}")), "Update"), alias),
                ("g", "POST", path, new),
            ],
        );
        assert!(set.iter().any(|(status, _)| *status == 400), "{list}: {set:?}");
        assert_eq!(s.get(ADMIN, kind).status, 404, "{list}, by a change set");
        assert_ne!(s.cell("a", "v"), json!(77), "{list}: the change set is made in part");
    }
    // Nor is security of a control cube, which would hold nothing.
    let guard = "}CellSecurity_}ClientGroups";
    s.unsaved(ADMIN, &load(&format!("CubeCreate('{guard}', '}}Clients', '}}Groups');")));
    let binds = json!(["Dimensions('%7DClients')", "Dimensions('%7DGroups')"]);
    s.in_change_set(ADMIN, "POST", "Cubes", json!({ "Name": guard, "Dimensions@odata.bind": binds }))
        .refused(400, "278");
    assert_eq!(s.get(ADMIN, &at_cube(guard)).status, 404);
    // A run without security access changes no right on the way, by whichever
    // of the operations a load is made of.
    s.attribute("}Clients", "Caption", "Alias");
    let right = || s.cell_of(ADMIN, RIGHTS, &[("}Cubes", MEMBERS), ("}Groups", "Calls")]);
    for (n, end) in [
        "CellPutS('WRITE', '}CubeSecurity', '}ClientGroups', 'Calls');",
        "CellPutS('ADMIN', '}ClientGroups', 'ann', 'ADMIN');",
        "CellIncrementN(1, '}ClientProperties', 'ann', 'IsDisabled');",
        "DimensionElementInsertDirect('}Clients', '', 'zoe', 'N');",
        "DimensionElementInsertDirect('}Clients', '', 'All', 'C'); DimensionElementComponentAddDirect('}Clients', '', 'All', 'ann', 1);",
        "AttrPutS('boss', '}Clients', 'ann', 'Caption');",
        "DimensionElementDeleteDirect('}Cubes', '', '}ClientGroups');",
    ]
    .into_iter()
    .enumerate()
    {
        let before = (right(), s.names(ADMIN, "Users"), groups_of(&s, "ann"));
        let process = format!("loads{n}");
        s.admin("POST", "Processes", json!({ "Name": process, "PrologProcedure": load(end) }));
        s.rights(PROCESSES, "Calls", &format!("{process}:READ"));
        let r = s.by("ann", "POST", &act(&format!("Processes('{process}')"), "Execute"), json!({}));
        assert!(r.status >= 400, "{end}: {} {}", r.status, r.text);
        assert_eq!((right(), s.names(ADMIN, "Users"), groups_of(&s, "ann")), before, "{end}");
        assert!(s.names(ADMIN, "Cubes").contains(&MEMBERS.to_string()), "{end}");
        s.get("ann", "ActiveUser").ok();
    }
}
