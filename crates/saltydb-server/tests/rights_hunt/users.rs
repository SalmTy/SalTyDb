//! What an ordinary user sees of the other users, and of the groups:
//! themselves alone until element security of `}Clients` says otherwise.

use super::kit::*;
use saltydb_core::compat::NAME_PREFIX;
use serde_json::{json, Value};

const DESK: &str = "}ElementAttributes_}Clients";

/// Users `u1`, `u2` and `u3` in `G1`, a `Desk` each, in the total
/// `Everyone`; a cube of settings of each user, 1, 2 and 3 at `v`; and the
/// administrators of parts, `sa`, `da` and `oa`.
fn with_users() -> Server {
    let s = started();
    for (user, group) in [("u2", "G1"), ("u3", "G1"), ("sa", "SecurityAdmin"), ("da", "DataAdmin")] {
        s.user(user, &[group]);
    }
    s.user("oa", &["OperationsAdmin"]);
    s.attribute("}Clients", "Desk", "String");
    let everyone = json!({ "Name": "Everyone", "Type": "Consolidated" });
    s.admin("POST", &format!("{}/Elements", hier("}Clients")), everyone);
    s.cube("Settings", &["}Clients", "M"]);
    for (n, user) in ["u1", "u2", "u3"].into_iter().enumerate() {
        s.put(DESK, &[user, "Desk"], format!("floor of {user}"));
        s.put("Settings", &[user, "v"], n + 1);
        let edge = json!({ "ParentName": "Everyone", "ComponentName": user, "Weight": 1 });
        s.admin("POST", &format!("{}/Edges", hier("}Clients")), edge);
    }
    s
}

const ALL: &str = "{[}Clients].[}Clients].Members}";

/// What `who` lists of the users, by every road that lists a dimension's
/// elements.
#[track_caller]
fn listed(s: &Server, who: &str) -> Vec<String> {
    let mut of = s.names(who, &format!("{}/Elements", hier("}Clients")));
    of.sort();
    let sorted = |mut names: Vec<String>| {
        names.sort();
        names.dedup();
        names
    };
    let count = s.get(who, &format!("{}/Elements/$count", hier("}Clients")));
    assert_eq!(count.text, of.len().to_string());
    assert_eq!(sorted(s.names(who, &format!("{}/Members", hier("}Clients")))), of);
    let tree = "Dimensions?$expand=Hierarchies($expand=Elements)";
    let r = s.get(who, tree);
    let users = r.ok().body["value"].as_array().unwrap().iter().find(|d| d["Name"] == "}Clients").unwrap();
    assert_eq!(sorted(names(&users["Hierarchies"][0]["Elements"])), of);
    let every = format!("{{{NAME_PREFIX}SUBSETALL([}}Clients].[}}Clients])}}");
    for set in [ALL, &every, "{DESCENDANTS([}Clients].[}Clients].Members)}"] {
        assert_eq!(sorted(s.set(who, set)), of, "{set}");
    }
    of
}

#[test]
fn an_ordinary_user_sees_of_the_users_themselves_alone() {
    let s = with_users();
    s.rights("}CubeSecurity", "G1", &format!("Settings:WRITE C:WRITE {DESK}:READ }}ClientGroups:READ"));
    for who in ["u1", "oa"] {
        assert_eq!(listed(&s, who), [who]);
        // Another's name is answered as nobody's is.
        for path in ["Elements('?')", "Elements('?')/Parents", "Members('?')", "Elements('?')/Attributes/Desk"] {
            let of = |name: &str| s.get(who, &format!("{}/{}", hier("}Clients"), path.replace('?', name)));
            let (another, nobodys) = (of("u2"), of("u9"));
            assert_eq!((another.status, another.text), (404, nobodys.text.replace("u9", "u2")), "{path}");
        }
        assert_eq!(s.names(who, "Users"), [who]);
        assert_eq!(s.get(who, "Users('u2')").status, 404);
    }
    let own = s.get("u1", &format!("{}?$select=Cardinality", hier("}Clients")));
    assert_eq!(own.body["Cardinality"], 1);
    assert_eq!(s.names("u1", &format!("{}/Elements('u1')/Parents", hier("}Clients"))), Vec::<String>::new());
    // The attributes: one's own, however they are asked for.
    let at = |user: &str| s.get("u1", &format!("{}/Elements('{user}')", hier("}Clients")));
    assert_eq!(at("u1").body["Attributes"]["Desk"], "floor of u1");
    let named = "Elements?$filter=Attributes/Desk%20eq%20'floor%20of%20u2'";
    assert_eq!(s.names("u1", &format!("{}/{named}", hier("}Clients"))), Vec::<String>::new());
    let by_desk = |desk: &str| {
        s.set(
            "u1",
            &format!("{{FILTER({ALL}, [}}Clients].[}}Clients].CurrentMember.Properties(\"Desk\") = \"{desk}\")}}"),
        )
    };
    assert_eq!((by_desk("floor of u1"), by_desk("floor of u2")), (vec!["u1".into()], vec![]));
    let desk = |user: &str| {
        let q =
            format!("SELECT {{[}}Clients].[}}Clients].[{user}]}} ON 0 FROM [{DESK}] WHERE ([{DESK}].[{DESK}].[Desk])");
        s.mdx("u1", "$expand=Cells($select=Value)", &q)
    };
    assert_eq!(desk("u1").ok().body["Cells"][0]["Value"], "floor of u1");
    desk("u2").silent_of("floor of u2");
    for f in [
        "[}Clients].[}Clients].[u2].Properties(\"Desk\")",
        "StrToMember(\"[}Clients].[}Clients].[u2]\").Properties(\"Desk\")",
        &format!("[{DESK}].([}}Clients].[}}Clients].[u2], [{DESK}].[{DESK}].[Desk])"),
    ] {
        s.ask("u1", f).silent_of("floor of u2");
    }
    // Who is in which group, where that is theirs to read.
    let q = "SELECT {[}Clients].[}Clients].Members} ON 0, {[}Groups].[}Groups].[G1]} ON 1 FROM [}ClientGroups]";
    assert_eq!(s.grid("u1", q), ["G1"]);
    assert_eq!(s.grid(ADMIN, q).iter().filter(|v| **v == "G1").count(), 3);
    // The administrators of security and of the model see all of them.
    for who in [ADMIN, "sa", "da"] {
        let of = listed(&s, who);
        assert!(["u1", "u2", "u3", "Everyone"].iter().all(|u| of.iter().any(|x| x == u)), "{who}: {of:?}");
        assert_eq!(
            s.get(who, &format!("{}/Elements('u2')", hier("}Clients"))).body["Attributes"]["Desk"],
            "floor of u2"
        );
    }
}

#[test]
fn subsets_views_and_picklists_of_users_show_a_user_themselves_alone() {
    let s = with_users();
    let subsets = format!("{}/Subsets", hier("}Clients"));
    let elements = |of: &[&str]| -> Vec<String> {
        of.iter().map(|e| format!("Dimensions('}}Clients')/Hierarchies('}}Clients')/Elements('{e}')")).collect()
    };
    s.admin("POST", &subsets, json!({ "Name": "some", "Elements@odata.bind": elements(&["u1", "u2"]) }));
    s.admin("POST", &subsets, json!({ "Name": "every", "Expression": ALL }));
    for subset in ["some", "every"] {
        assert_eq!(s.names("u1", &format!("{subsets}('{subset}')/Elements")), ["u1"], "{subset}");
        assert_eq!(
            s.set("u1", &format!("{{{NAME_PREFIX}SUBSETTOSET([}}Clients].[}}Clients], \"{subset}\")}}")),
            ["u1"],
            "{subset}"
        );
    }
    // One's own subset names another as it names nobody.
    let private = format!("{}/PrivateSubsets", hier("}Clients"));
    let make = |e: &str| s.by("u1", "POST", &private, json!({ "Name": "p", "Elements@odata.bind": elements(&[e]) }));
    let (another, nobodys) = (make("u2"), make("u9"));
    assert_eq!((another.status, another.text), (404, nobodys.text.replace("u9", "u2")));
    make("u1").ok();
    let view = json!({ "@odata.type": format!("#{}.MDXView", saltydb_server::compat::TYPE_NAMESPACE), "Name": "all",
        "MDX": format!("SELECT {{[M].[M].[v]}} ON 0, {ALL} ON 1 FROM [Settings]") });
    s.admin("POST", "Cubes('Settings')/Views", view);
    let shown = |who: &str| {
        let path = format!("{}?$expand=Cells($select=Value)", act("Cubes('Settings')/Views('all')", "Execute"));
        let r = s.by(who, "POST", &path, Value::Null);
        r.ok().body["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(shown("u1"), [1]);
    assert_eq!(shown(ADMIN).iter().filter(|v| **v == 6).count(), 1, "the total of all");
    // A picklist of the users offers, and takes, oneself.
    s.attribute("M", "Picklist", "String");
    s.put("}ElementAttributes_M", &["s", "Picklist"], "dimension:}Clients");
    let q = "SELECT {[M].[M].[s]} ON 0 FROM [C] WHERE ([A].[A].[a])";
    let offered = |who: &str| s.mdx(who, "$expand=Cells($select=PicklistValues)", q).ok().text.clone();
    assert!(offered("u1").contains("u1") && offered(ADMIN).contains("u2"));
    assert!(!offered("u1").contains("u2"));
    let (another, nobodys) = (s.write("u1", "C", &["a", "s"], "u2"), s.write("u1", "C", &["a", "s"], "u9"));
    assert_eq!((another.status, another.text), (nobodys.status, nobodys.text));
    assert!(another.status >= 400);
    s.write("u1", "C", &["a", "s"], "u1").ok();
}

#[test]
fn a_cube_of_each_users_settings_is_theirs_at_their_own_element() {
    let s = with_users();
    let row = |user: &str, m: &str| {
        format!("SELECT {{[M].[M].[{m}]}} ON 0 FROM [Settings] WHERE ([}}Clients].[}}Clients].[{user}])")
    };
    assert_eq!(s.grid("u1", &row("u1", "v")), [1]);
    s.write("u1", "Settings", &["u1", "v"], 11).ok();
    let id = s.cellset("u1", &row("u1", "w"));
    s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 12 }])).ok();
    assert_eq!((s.grid("u1", &row("u1", "v")), s.grid("u1", &row("u1", "w"))), (vec![json!(11)], vec![json!(12)]));
    // A query that names nobody reads their own, which it may write.
    let nobody = "SELECT {[M].[M].[v]} ON 0 FROM [Settings]";
    assert_eq!((s.grid("u1", nobody), s.grid("u3", nobody)), (vec![json!(11)], vec![json!(3)]));
    // A formula names the user: without one it reads everybody's default
    // member, and shows whoever that is not nothing.
    let mine = "[Settings].(StrToMember(\"[}Clients].[}Clients].[\" + USERNAME + \"]\"), [M].[M].[v])";
    assert_eq!((s.formula("u1", mine), s.formula("u3", mine)), (json!(11), json!(3)));
    assert_eq!(s.formula("u3", "[Settings].([M].[M].[v])"), Value::Null);
    let r = s.mdx("u1", "$expand=Cells($select=Updateable)", nobody);
    let open =
        s.mdx("u1", "$expand=Cells($select=Updateable)", "SELECT {[M].[M].[v]} ON 0 FROM [C] WHERE ([A].[A].[a])");
    assert_eq!(r.body["Cells"][0]["Updateable"], open.body["Cells"][0]["Updateable"]);
    // At another user, and at a total of them, there is nothing for them.
    for other in ["u2", "Everyone"] {
        let r = s.write("u1", "Settings", &[other, "v"], 5);
        assert_eq!((r.status, r.text), (404, s.write("u1", "Settings", &["u9", "v"], 5).text.replace("u9", other)));
        assert_ne!(s.mdx("u1", "$expand=Cells($select=Value)", &row(other, "v")).body["Cells"][0]["Value"], 2);
    }
    assert_eq!(s.grid(ADMIN, &row("u2", "v")), [2]);
    assert_eq!(s.grid(ADMIN, &row("Everyone", "v")), [16]);
    // Whoever sees them all writes them all.
    s.write("da", "Settings", &["u2", "v"], 7).ok();
    // A user acted as is that user.
    let r = s.acting(ADMIN, "u1", "GET", &format!("{}/Elements", hier("}Clients")), Value::Null);
    assert_eq!(names(&r.body["value"]), ["u1"]);
}

#[test]
fn rules_and_processes_that_read_the_users_have_one_value_for_everybody() {
    let s = with_users();
    s.rules(
        "C",
        "['s'] = S: ATTRS('}Clients', 'u2', 'Desk') | '/' | STR(DB('Settings', 'u2', 'v'), 2, 0) | '/' |
            STR(DIMSIZ('}Clients'), 3, 0);
         ['w'] = N: DB('Settings', 'Everyone', 'v');",
    );
    let values =
        |who: &str| (s.cell_of(who, "C", &[("A", "a"), ("M", "s")]), s.cell_of(who, "C", &[("A", "a"), ("M", "w")]));
    let everybodys = values(ADMIN);
    assert!(everybodys.0.as_str().unwrap().starts_with("floor of u2/ 2/"), "{everybodys:?}");
    assert_eq!(everybodys.1, 6);
    assert_eq!(values("u1"), everybodys);
    // A process an ordinary user runs reads all of them.
    let code = format!(
        "CellPutN(DIMSIZ('}}Clients'), 'C', 'a', 'x');
        IF(ATTRS('}}Clients', 'u2', 'Desk') @<> 'floor of u2'); ProcessError; ENDIF;
        SubsetCreatebyMDX('all', '{{{NAME_PREFIX}SUBSETALL([}}Clients])}}', 1);
        CellPutN(SubsetGetSize('}}Clients', 'all'), 'C', 'b', 'x');"
    );
    s.admin("POST", "Processes", json!({ "Name": "Count", "PrologProcedure": code }));
    s.rights("}ProcessSecurity", "G1", "Count:READ");
    let run = s.by("u1", "POST", &act("Processes('Count')", "ExecuteWithReturn"), Value::Null);
    assert_eq!(run.ok().body["ProcessExecuteStatusCode"], "CompletedSuccessfully");
    let users = s.get(ADMIN, &format!("{}/Elements/$count", hier("}Clients"))).text.parse::<u64>().unwrap();
    assert!(users > 6);
    assert_eq!((s.cell("a", "x"), s.cell("b", "x")), (json!(users), json!(users)));
}

#[test]
fn element_security_of_the_users_says_who_sees_whom_once_it_is_made() {
    let s = with_users();
    s.user("other", &[]);
    // Made and empty, it gives nobody anything, as any dimension's.
    s.cube("}ElementSecurity_}Clients", &["}Clients", "}Groups"]);
    assert_eq!(listed(&s, "u1"), Vec::<String>::new());
    // What an administrator gives is seen, by those it is given.
    s.elements("}Clients", "G1", "u1:WRITE u2:READ");
    let s = s.restarted();
    assert_eq!(listed(&s, "u1"), ["u1", "u2"]);
    assert_eq!(s.get("u1", &format!("{}/Elements('u2')", hier("}Clients"))).body["Attributes"]["Desk"], "floor of u2");
    assert_eq!(listed(&s, "other"), Vec::<String>::new());
    s.write("u1", "Settings", &["u1", "v"], 5).ok();
    s.write("u1", "Settings", &["u2", "v"], 5).refused(400, "149");
    assert_eq!(s.write("u1", "Settings", &["u3", "v"], 5).status, 404);
    // A rule shows a group everybody, as the documentation has it.
    s.rules("}ElementSecurity_}Clients", "['G1'] = S: 'READ';");
    assert_eq!(listed(&s, "u1"), listed(&s, ADMIN));
    assert_eq!(listed(&s, "other"), Vec::<String>::new());
    // Gone again, each is alone with themselves.
    s.admin("DELETE", &at_cube("}ElementSecurity_}Clients"), Value::Null);
    assert_eq!((listed(&s, "u1"), listed(&s, "other")), (vec!["u1".to_string()], vec!["other".to_string()]));
}

#[test]
fn the_groups_are_named_to_everybody_in_queries_alone() {
    let s = with_users();
    s.group("G2");
    s.attribute("}Groups", "Kind", "String");
    s.put("}ElementAttributes_}Groups", &["G2", "Kind"], "second");
    s.rights("}CubeSecurity", "G1", "C:WRITE }ClientGroups:READ");
    let groups = "{[}Groups].[}Groups].Members}";
    for who in ["u1", "oa"] {
        for path in ["", "/Hierarchies", "/Hierarchies('%7DGroups')/Elements", "/Hierarchies('%7DGroups')/Subsets"] {
            let r = s.get(who, &format!("Dimensions('%7DGroups'){path}"));
            assert_eq!(r.status, 404, "{who} {path}");
        }
        for list in ["Dimensions", "ControlDimensions()"] {
            let found = s.names(who, list);
            assert!(
                !found.iter().any(|d| d.ends_with("}Groups")) && found.iter().any(|d| d == "}Clients"),
                "{found:?}"
            );
        }
        assert!(s.set(who, groups).contains(&"G2".to_string()), "{who}");
    }
    assert_eq!(s.names("u1", "Cubes('%7DClientGroups')/Dimensions"), ["}Clients"]);
    // As a collection, one's own.
    assert_eq!((s.names("u1", "Groups"), s.names("oa", "Groups")), (vec!["G1".into()], vec!["OperationsAdmin".into()]));
    assert_eq!(s.get("u1", "Groups/$count").text, "1");
    assert_eq!(s.get("u1", "Groups('G1')").status, 200);
    let of = |name: &str| s.get("u1", &format!("Groups('{name}')"));
    assert_eq!((of("G2").status, of("G2").text), (404, of("G9").text.replace("G9", "G2")));
    assert_eq!(s.names("u1", "ActiveUser/Groups"), ["G1"]);
    assert_eq!(s.names("u1", "Groups('G1')/Users"), ["u1"]);
    for who in [ADMIN, "sa"] {
        assert!(s.names(who, "Groups").contains(&"G2".to_string()));
    }
    // (So it is for a data administrator, who reads the dimension.)
    assert_eq!((s.names("da", "Groups"), s.get("da", "Groups('G2')").status), (vec!["DataAdmin".into()], 404));
    for who in [ADMIN, "sa", "da"] {
        assert!(s.names(who, &format!("{}/Elements", hier("}Groups"))).contains(&"G2".to_string()), "{who}");
    }
    // They have no element security, whose cube would be over them twice.
    let body = json!({ "Name": "}ElementSecurity_}Groups",
        "Dimensions@odata.bind": ["Dimensions('%7DGroups')", "Dimensions('%7DGroups')"] });
    s.by(ADMIN, "POST", "Cubes", body).refused(400, "11");
}

/// Where a user's name stands in what others may read, or is asked for by
/// name, it shows: see "Where users' names still show" in
/// `docs/security.md`.
#[test]
fn the_names_that_still_show_are_those_documented() {
    let s = with_users();
    // Who wrote an annotation, to whoever reads its cell.
    let id = s.by("u2", "POST", "Annotations", note("mine", &[("A", "a"), ("M", "v")])).ok().body["ID"].clone();
    let seen = s.get("u1", &format!("Annotations('{}')", id.as_str().unwrap()));
    assert_eq!(seen.ok().body["Creator"], "u2");
    s.by("u2", "POST", "Annotations", note("hidden", &[("A", "b"), ("M", "v")])).ok();
    s.elements("A", "G1", "a:WRITE");
    s.get("u1", "Annotations").silent_of("hidden");
    s.cube("K", &["A", "M"]);
    // Who holds the lock of a cube or a dimension, to whoever reads the
    // cube of properties.
    s.group("Lockers");
    s.user("locker", &["Lockers", "G1"]);
    s.rights("}CubeSecurity", "Lockers", "K:LOCK");
    s.rights("}CubeSecurity", "G1", "C:WRITE K:READ }CubeProperties:READ");
    s.by("locker", "POST", &act("Cubes('K')", "Lock"), Value::Null).ok();
    let holder = "SELECT {[}CubeProperties].[LOCK]} ON 0, {[}Cubes].[K]} ON 1 FROM [}CubeProperties]";
    assert_eq!(s.grid("u1", holder), [json!("locker")]);
    s.rights("}CubeSecurity", "G1", "C:WRITE K:READ }CubeProperties:NONE");
    assert_eq!(s.mdx("u1", "Cells", holder).status, 400);
    // Whose a shared sandbox is, to who it is shared with; and whether a
    // name is a user's, or an administrator's, to who has a sandbox.
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "plan" })).ok();
    let share = |with: &str| s.by("u1", "POST", "Sandboxes('plan')/saltydb.Share", json!({ "Users": [with] })).status;
    assert_eq!((share("nobody"), share("u2")), (404, 204));
    let whose = s.get("u2", "Sandboxes('plan')?$select=Owner,SharedWith").ok().body.clone();
    assert_eq!((&whose["Owner"], &whose["SharedWith"]), (&json!("u1"), &json!(["u2"])));
    let copy = |to: &str| s.by("u1", "POST", "Sandboxes('plan')/saltydb.CopyTo", json!({ "User": to, "Name": "p" }));
    assert_eq!(copy("nobody").status, 404);
    copy(ADMIN).refused(400, "63");
    copy("u3").ok();
    // Who is signed in, and who did what, to who runs the server's work.
    s.sign_in("u2", "pw").ok();
    let tells = |who: &str, path: &str| s.get(who, path).text.contains("u2");
    assert!(tells("oa", "Sessions?$expand=User") && tells("oa", "AuditLogEntries"));
    assert!(!tells("oa", "TransactionLogEntries") && !tells("u1", "Sessions?$expand=User"));
    assert_eq!(s.names("oa", "Users"), ["oa"]);
}

/// Who writes the memberships does so in their own row alone: they make
/// themselves an administrator, and nobody else.
#[test]
fn a_writer_of_the_memberships_reaches_their_own_row() {
    let s = with_users();
    s.rights("}CubeSecurity", "G1", "}ClientGroups:WRITE");
    for (user, group, value) in [("u2", "ADMIN", "ADMIN"), (ADMIN, "ADMIN", ""), ("u2", "G1", "")] {
        assert_eq!(s.write("u1", "}ClientGroups", &[user, group], value).status, 404, "{user} {group}");
    }
    let of = |who: &str, user: &str| s.names(who, &format!("Users('{user}')/Groups"));
    assert_eq!((of(ADMIN, "u2"), of(ADMIN, ADMIN)), (vec!["G1".to_string()], vec!["ADMIN".to_string()]));
    s.write("u1", "}ClientGroups", &["u1", "ADMIN"], "ADMIN").ok();
    assert_eq!(of(ADMIN, "u1"), ["ADMIN", "G1"]);
    // (An administrator now.)
    s.write("u1", "}ClientGroups", &["u2", "ADMIN"], "ADMIN").ok();
}
