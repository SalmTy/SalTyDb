//! Security as the engine gives it: levels, groups, what is left open when
//! nothing is assigned, the strongest group, capabilities, element and cell
//! rights in queries, rights by rules, members of several groups.

use saltydb_core::name_prefix;

use saltydb_core::security::{ElementFilter, Level, Principal, ADMIN, DATA_ADMIN, SECURITY_ADMIN};
use saltydb_core::{AttrValue, AttributeKind, Op};

use crate::*;

/// The small cube with groups G1 and G2, users u1 (G1), u2 (G2), both
/// (G1, G2) and none, and cells a = 1, b = 10, c = 100.
fn guarded() -> Db {
    let db = small();
    put(&db, "C", &["a", "v"], 1.0);
    put(&db, "C", &["b", "v"], 10.0);
    put(&db, "C", &["c", "v"], 100.0);
    let user = |n: &str| Op::CreateUser { name: n.into(), friendly_name: None, password_hash: None, enabled: true };
    let groups =
        |u: &str, g: &[&str]| Op::SetUserGroups { user: u.into(), groups: g.iter().map(|s| (*s).into()).collect() };
    db.execute(vec![
        Op::CreateGroup { name: "G1".into() },
        Op::CreateGroup { name: "G2".into() },
        user("u1"),
        user("u2"),
        user("both"),
        user("none"),
    ])
    .unwrap();
    db.execute(vec![groups("u1", &["G1"]), groups("u2", &["G2"]), groups("both", &["G1", "G2"])]).unwrap();
    db
}

fn who(db: &Database, user: &str) -> Principal {
    Principal::for_user(&db.model(), user).unwrap()
}

fn member(db: &Database, user: &str, groups: &[&str]) {
    db.execute(vec![Op::SetUserGroups { user: user.into(), groups: groups.iter().map(|s| (*s).into()).collect() }])
        .unwrap();
}

/// What a query gives a user: the members of its columns and their values.
fn as_user(db: &Database, user: &str, q: &str) -> (String, String) {
    let model = db.model();
    let p = who(db, user);
    let filter = ElementFilter::new(&model, &p);
    let query = mdx::parse_query(q).unwrap();
    let r = mdx::execute(&model, &query, MdxOptions::default(), &filter).unwrap();
    let mut names = Vec::new();
    for t in r.axes[0].tuples.iter() {
        names.push(t[0].name.to_string());
    }
    let values = r
        .cells
        .iter()
        .map(|c| match &c.value {
            _ if c.is_null => "-".into(),
            CellValue::Number(n) => n.to_string(),
            CellValue::String(s) => s.clone(),
        })
        .collect::<Vec<String>>()
        .join(" ");
    (names.join(" "), values)
}

const ALL: &str = concat!("SELECT {", name_prefix!(), "SUBSETALL([A].[A])} ON 0 FROM [C] WHERE ([M].[M].[v])");

/// The levels in their order, however they are written; anything else is none.
#[test]
fn levels_are_ordered_and_read_whatever_their_case() {
    let l = ["none", " Read ", "WRITE", "reserve", "Lock", "ADMIN"].map(Level::parse);
    assert!(l.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(Level::parse("OWNER"), Level::None);
    assert_eq!(Level::parse(""), Level::None);
    assert!(!Level::None.can_read() && Level::Read.can_read() && !Level::Read.can_write());
    assert!(Level::Reserve.can_write() && !Level::Reserve.can_lock() && Level::Lock.can_lock());
}

/// Without any security cube everyone may write cells and read dimensions;
/// processes and chores are closed.
#[test]
fn what_is_open_when_nothing_is_assigned() {
    let db = guarded();
    let m = db.model();
    let p = who(&db, "none");
    assert_eq!(p.cube_level(&m, "C"), Level::Write);
    assert_eq!(p.dimension_level(&m, "A"), Level::Write);
    assert_eq!(p.process_level(&m, "Any"), Level::None);
    assert_eq!(p.chore_level(&m, "Any"), Level::None);
}

/// With a cube security cube, a cube nothing is assigned for is closed.
#[test]
fn a_security_cube_closes_what_it_does_not_name() {
    let db = guarded();
    cube(&db, "D", &["A", "M"]);
    cube(&db, "}CubeSecurity", &["}Cubes", "}Groups"]);
    put_s(&db, "}CubeSecurity", &["C", "G1"], "READ");
    let m = db.model();
    assert_eq!(who(&db, "u1").cube_level(&m, "C"), Level::Read);
    assert_eq!(who(&db, "u1").cube_level(&m, "D"), Level::None);
    assert_eq!(who(&db, "u2").cube_level(&m, "C"), Level::None);
    assert_eq!(who(&db, "none").cube_level(&m, "C"), Level::None);
}

/// Of several groups the strongest right counts.
#[test]
fn the_strongest_group_counts() {
    let db = guarded();
    cube(&db, "}CubeSecurity", &["}Cubes", "}Groups"]);
    put_s(&db, "}CubeSecurity", &["C", "G1"], "READ");
    put_s(&db, "}CubeSecurity", &["C", "G2"], "WRITE");
    assert_eq!(who(&db, "both").cube_level(&db.model(), "C"), Level::Write);
    put_s(&db, "}CubeSecurity", &["C", "G1"], "ADMIN");
    assert_eq!(who(&db, "both").cube_level(&db.model(), "C"), Level::Admin);
}

/// `NONE` in one group does not take what another gives.
#[test]
fn none_takes_nothing_another_group_gives() {
    let db = guarded();
    cube(&db, "}CubeSecurity", &["}Cubes", "}Groups"]);
    put_s(&db, "}CubeSecurity", &["C", "G1"], "NONE");
    put_s(&db, "}CubeSecurity", &["C", "G2"], "READ");
    assert_eq!(who(&db, "both").cube_level(&db.model(), "C"), Level::Read);
}

/// The administrators' group makes an administrator whatever is assigned;
/// the other built-in groups give their own rights only.
#[test]
fn the_built_in_groups() {
    let db = guarded();
    for (g, model, security) in [(ADMIN, true, true), (DATA_ADMIN, true, false), (SECURITY_ADMIN, false, true)] {
        member(&db, "none", &[g]);
        let p = who(&db, "none");
        assert_eq!((p.can_change_model(), p.can_manage_security()), (model, security), "{g}");
        assert_eq!(p.admin, g == ADMIN);
    }
}

/// A user without groups in the model is no principal; one found by other
/// case is the same.
#[test]
fn a_user_is_found_whatever_the_case() {
    let db = guarded();
    let m = db.model();
    assert!(Principal::for_user(&m, "nobody").is_none());
    assert_eq!(Principal::for_user(&m, "U1").unwrap().user, "u1");
    assert!(who(&db, "none").groups.is_empty());
}

/// Replacing a user's groups takes the old ones; a group that is not there
/// is refused and changes nothing.
#[test]
fn groups_are_replaced_as_a_whole() {
    let db = guarded();
    member(&db, "both", &["G2"]);
    assert_eq!(who(&db, "both").groups, ["G2"]);
    refused(db.execute(vec![Op::SetUserGroups { user: "both".into(), groups: vec!["G1".into(), "Nope".into()] }]));
    assert_eq!(who(&db, "both").groups, ["G2"]);
}

/// A deleted group takes its rights with it; a new one of its name has none.
#[test]
fn a_deleted_group_takes_its_rights() {
    let db = guarded();
    cube(&db, "}CubeSecurity", &["}Cubes", "}Groups"]);
    put_s(&db, "}CubeSecurity", &["C", "G1"], "WRITE");
    db.execute(vec![Op::DeleteGroup { name: "G1".into() }]).unwrap();
    assert!(who(&db, "u1").groups.is_empty());
    db.execute(vec![Op::CreateGroup { name: "G1".into() }]).unwrap();
    member(&db, "u1", &["G1"]);
    assert_eq!(who(&db, "u1").cube_level(&db.model(), "C"), Level::None);
}

/// A cube made again under its name has none of the old one's rights.
#[test]
fn a_cube_made_again_has_no_rights() {
    let db = guarded();
    cube(&db, "}CubeSecurity", &["}Cubes", "}Groups"]);
    put_s(&db, "}CubeSecurity", &["C", "G1"], "WRITE");
    db.execute(vec![Op::DeleteCube { name: "C".into() }]).unwrap();
    cube(&db, "C", &["A", "M"]);
    assert_eq!(who(&db, "u1").cube_level(&db.model(), "C"), Level::None);
}

/// Users and groups that are taken, or are not there, are refused.
#[test]
fn users_and_groups_are_unique_and_must_exist() {
    let db = guarded();
    refused(db.execute(vec![Op::CreateGroup { name: "g1".into() }]));
    refused(db.execute(vec![Op::CreateUser {
        name: "U1".into(),
        friendly_name: None,
        password_hash: None,
        enabled: true,
    }]));
    refused(db.execute(vec![Op::DeleteGroup { name: "Nope".into() }]));
    refused(db.execute(vec![Op::DeleteUser { name: "Nope".into() }]));
}

/// A built-in group named with other spacing or case (`Data Admin` for
/// `DataAdmin`, the same element) is not deleted.
#[test]
fn built_in_groups_are_not_deleted_under_any_spelling() {
    let db = guarded();
    for name in ["Data Admin", "ADMIN", "security admin"] {
        refused(db.execute(vec![Op::DeleteGroup { name: name.into() }]));
    }
    let model = db.model();
    let groups = model.dimension(saltydb_core::security::GROUPS).unwrap();
    for g in saltydb_core::security::DEFAULT_GROUPS {
        assert!(groups.lookup_default(g).is_some(), "{g} was deleted");
    }
}

/// Elements a user may not read are no members for them; totals of them
/// are still the whole totals.
#[test]
fn element_rights_hide_members_not_amounts() {
    let db = guarded();
    cube(&db, "}ElementSecurity_A", &["A", "}Groups"]);
    for e in ["Tot", "a", "c"] {
        put_s(&db, "}ElementSecurity_A", &[e, "G1"], "READ");
    }
    // 1 + 10 - 100
    assert_eq!(as_user(&db, "u1", ALL), ("Tot a c".into(), "-89 1 100".into()));
    // Without any member to stand at, a query has no meaning.
    let model = db.model();
    let p = who(&db, "none");
    let filter = ElementFilter::new(&model, &p);
    let query = mdx::parse_query(ALL).unwrap();
    assert!(mdx::execute(&model, &query, MdxOptions::default(), &filter).is_err());
}

/// Two groups' elements are put together for a member of both.
#[test]
fn a_member_of_two_groups_sees_the_elements_of_both() {
    let db = guarded();
    cube(&db, "}ElementSecurity_A", &["A", "}Groups"]);
    put_s(&db, "}ElementSecurity_A", &["a", "G1"], "READ");
    put_s(&db, "}ElementSecurity_A", &["b", "G2"], "WRITE");
    assert_eq!(as_user(&db, "both", ALL).0, "a b");
    let m = db.model();
    let d = m.dimension("A").unwrap();
    let p = who(&db, "both");
    assert_eq!(p.element_level(&m, "A", d.lookup("A", "a").unwrap()), Level::Read);
    assert!(p.element_allows(&m, "A", d.lookup("A", "b").unwrap(), Level::Write));
    assert!(!p.element_allows(&m, "A", d.lookup("A", "c").unwrap(), Level::Read));
}

/// Element rights given by a rule: every element whose name is b or later.
#[test]
fn element_rights_by_a_rule() {
    let db = guarded();
    cube(&db, "}ElementSecurity_A", &["A", "}Groups"]);
    rules(&db, "}ElementSecurity_A", "['G1'] = S: IF(!A @>= 'b' & !A @<> 'Tot', 'READ', 'NONE');");
    assert_eq!(as_user(&db, "u1", ALL).0, "b c");
    put_s(&db, "}ElementSecurity_A", &["a", "G2"], "READ");
    assert_eq!(as_user(&db, "u2", ALL).0, "a");
    assert_eq!(as_user(&db, "both", ALL).0, "a b c");
}

/// Set functions of a user count and order only what the user may see.
#[test]
fn set_functions_see_visible_members_only() {
    let db = guarded();
    cube(&db, "}ElementSecurity_A", &["A", "}Groups"]);
    for e in ["a", "c", "Tot"] {
        put_s(&db, "}ElementSecurity_A", &[e, "G1"], "READ");
    }
    let q = "WITH MEMBER [M].[M].[n] AS COUNT({[A].[A].[Tot].Children}) SELECT {[M].[M].[n]} ON 0 FROM [C] WHERE ([A].[A].[a])";
    assert_eq!(as_user(&db, "u1", q).1, "2");
    let q = "SELECT {HEAD({[A].[A].[Tot].Children},2)} ON 0 FROM [C] WHERE ([M].[M].[v])";
    assert_eq!(as_user(&db, "u1", q).0, "a c");
}

/// Cell rights over some of the cube's dimensions hold for every element of
/// the others.
#[test]
fn cell_rights_over_one_dimension() {
    let db = guarded();
    cube(&db, "}CellSecurity_C", &["M", "}Groups"]);
    put_s(&db, "}CellSecurity_C", &["w", "G1"], "READ");
    let m = db.model();
    let c = m.cube("C").unwrap();
    for a in ["a", "b", "Tot"] {
        assert_eq!(who(&db, "u1").cell_level(&m, c, &ids(&db, "C", &[a, "w"])), Some(Level::Read));
    }
}

/// Features are granted until a group denies them; a grant in another group
/// opens them again; administrators are never denied.
#[test]
fn capabilities_are_denied_and_granted_by_group() {
    let db = guarded();
    let m = db.model();
    let feature = saltydb_core::security::FEATURE_NAMES[0];
    assert!(who(&db, "u1").capability(&m, feature));
    put_s(&db, "}Capabilities", &[feature, "EXECUTE", "G1"], "DENY");
    let m = db.model();
    assert!(!who(&db, "u1").capability(&m, feature));
    assert!(who(&db, "u2").capability(&m, feature));
    assert!(!who(&db, "both").capability(&m, feature));
    put_s(&db, "}Capabilities", &[feature, "EXECUTE", "G2"], "GRANT");
    assert!(who(&db, "both").capability(&db.model(), feature));
    member(&db, "u1", &["G1", ADMIN]);
    assert!(who(&db, "u1").capability(&db.model(), feature));
}

/// The cubes that hold the security model are closed to users who do not
/// manage security, whatever is assigned for them.
#[test]
fn security_cubes_are_closed_to_users() {
    let db = guarded();
    cube(&db, "}CubeSecurity", &["}Cubes", "}Groups"]);
    let m = db.model();
    for c in ["}CubeSecurity", "}ClientGroups", "}clientgroups"] {
        assert_eq!(who(&db, "u1").cube_level(&m, c), Level::None, "{c}");
    }
    member(&db, "u2", &[SECURITY_ADMIN]);
    assert!(who(&db, "u2").cube_level(&db.model(), "}ClientGroups").can_read());
}

/// Reservations: overlapping ones are refused unless forced, and one within
/// an address is released with it.
#[test]
fn reservations_overlap_and_are_forced() {
    let db = guarded();
    let reserve = |user: &str, at: &[&str], force| {
        db.execute(vec![Op::ReserveData {
            cube: "C".into(),
            user: user.into(),
            address: at.iter().map(|s| (*s).to_string()).collect(),
            force,
            time: 1,
        }])
    };
    reserve("u1", &["Tot", "v"], false).unwrap();
    refused(reserve("u2", &["a", "v"], false));
    reserve("u2", &["a", "w"], false).unwrap();
    reserve("u2", &["a", "v"], true).unwrap();
    let m = db.model();
    let mut held: Vec<_> = m.reservations("C").map(|r| format!("{}:{}", r.user, r.address.join("."))).collect();
    held.sort();
    assert_eq!(held, ["u2:a.v", "u2:a.w"]);
    db.execute(vec![Op::ReleaseData {
        cube: "C".into(),
        user: "u2".into(),
        address: vec![String::new(), String::new()],
        all: true,
    }])
    .unwrap();
    assert_eq!(db.model().reservations("C").count(), 0);
}

/// The cubes `}Cubes` lists, in its order.
fn listed(db: &Database) -> Vec<String> {
    let model = db.model();
    let d = model.dimension("}Cubes").unwrap();
    let h = d.default_hierarchy().unwrap();
    h.members().map(|e| d.element_name(e).to_string()).collect()
}

/// What `}CubeSecurity` holds for a cube and a group.
fn right_of(db: &Database, cube: &str, group: &str) -> String {
    text(db, "}CubeSecurity", &[cube, group])
}

/// Making a control cube writes rights in `}CubeSecurity` once, as on the
/// reference server: an attribute cube `WRITE` for every group then but the
/// built-in ones; a control cube of picklists `READ` for the groups whose
/// right on its cube is `WRITE` or more then. A group made later gets
/// nothing, a later attribute writes nothing, and what the cube's rights
/// become does not reach the picklists' cube; an attribute cube made again
/// after its last attribute went writes again (what was written before
/// went with it). `}Cubes` lists every control cube as it is made and
/// lets it go as it goes.
#[test]
fn making_a_control_cube_writes_the_rights_of_the_reference_server() {
    let db = guarded();
    db.execute(vec![Op::CreateCube {
        name: "}CubeSecurity".into(),
        dimensions: vec!["}Cubes".into(), "}Groups".into()],
    }])
    .unwrap();
    for g in ["GR", "GV", "GL", "GA"] {
        db.execute(vec![Op::CreateGroup { name: g.into() }]).unwrap();
    }
    run_ok(
        &db,
        "CellPutS('WRITE','}CubeSecurity','C','G1'); CellPutS('READ','}CubeSecurity','C','G2'); \
         CellPutS('RESERVE','}CubeSecurity','C','GV'); CellPutS('LOCK','}CubeSecurity','C','GL'); \
         CellPutS('ADMIN','}CubeSecurity','C','GA');",
    );
    run_ok(
        &db,
        "AttrInsert('A','','Cap','S'); DimensionCreate('}PickList'); DimensionElementInsert('}PickList','','Value','S'); \
         CubeCreate('}PickList_C','A','M','}PickList');",
    );
    let built_in = [ADMIN, DATA_ADMIN, SECURITY_ADMIN, "OperationsAdmin"];
    for g in built_in {
        assert_eq!(right_of(&db, "}ElementAttributes_A", g), "", "{g}");
        assert_eq!(right_of(&db, "}PickList_C", g), "", "{g}");
    }
    for g in ["G1", "G2", "GR", "GV", "GL", "GA"] {
        assert_eq!(right_of(&db, "}ElementAttributes_A", g), "WRITE", "{g}");
    }
    for (g, want) in [("G1", "READ"), ("G2", ""), ("GR", ""), ("GV", "READ"), ("GL", "READ"), ("GA", "READ")] {
        assert_eq!(right_of(&db, "}PickList_C", g), want, "{g}");
    }
    let names = listed(&db);
    for c in ["C", "}ClientGroups", "}CubeSecurity", "}CubeProperties", "}ElementAttributes_A", "}PickList_C"] {
        assert!(names.iter().any(|n| n == c), "{c} in {names:?}");
    }
    // Written once: a group made later, a later attribute, a right changed.
    db.execute(vec![Op::CreateGroup { name: "G9".into() }]).unwrap();
    run_ok(&db, "AttrInsert('A','','Cap2','S'); CellPutS('NONE','}CubeSecurity','C','G1');");
    assert_eq!(right_of(&db, "}ElementAttributes_A", "G9"), "");
    assert_eq!(right_of(&db, "}PickList_C", "G1"), "READ");
    // The attribute cube goes with its last attribute, and is made again.
    run_ok(
        &db,
        "CellPutS('NONE','}CubeSecurity','}ElementAttributes_A','G1'); AttrDelete('A','Cap'); AttrDelete('A','Cap2');",
    );
    assert!(!listed(&db).iter().any(|n| n == "}ElementAttributes_A"));
    run_ok(&db, "AttrInsert('A','','Cap','S');");
    for g in ["G1", "G9"] {
        assert_eq!(right_of(&db, "}ElementAttributes_A", g), "WRITE", "{g}");
    }
    run_ok(&db, "CubeDestroy('}PickList_C');");
    assert!(!listed(&db).iter().any(|n| n == "}PickList_C"));
}

/// Without `}CubeSecurity` a control cube is made and listed, and no right
/// is written (there is nowhere to write it).
#[test]
fn a_control_cube_made_without_cube_security_writes_no_right() {
    let db = guarded();
    run_ok(
        &db,
        "AttrInsert('A','','Cap','S'); DimensionCreate('}PickList'); DimensionElementInsert('}PickList','','Value','S'); \
         CubeCreate('}PickList_C','A','M','}PickList');",
    );
    let names = listed(&db);
    assert!(names.iter().any(|n| n == "}ElementAttributes_A") && names.iter().any(|n| n == "}PickList_C"));
    assert!(db.model().cube("}CubeSecurity").is_err());
}

/// A stored model whose `}Cubes` lists no control cube (as one of an
/// earlier version) lists them once it is read; no right is written for
/// them: their `}CubeSecurity` cells stay blank.
#[test]
fn a_stored_model_lists_its_control_cubes_when_read_and_gains_no_right() {
    let db = guarded();
    db.execute(vec![Op::CreateCube {
        name: "}CubeSecurity".into(),
        dimensions: vec!["}Cubes".into(), "}Groups".into()],
    }])
    .unwrap();
    run_ok(&db, "AttrInsert('A','','Cap','S');");
    assert_eq!(right_of(&db, "}ElementAttributes_A", "G1"), "WRITE");
    // (As an earlier version stored it: not listed, so no right either.)
    db.execute(vec![
        Op::DeleteElement { dimension: "}Cubes".into(), hierarchy: String::new(), name: "}ElementAttributes_A".into() },
        Op::DeleteElement { dimension: "}Cubes".into(), hierarchy: String::new(), name: "}ClientGroups".into() },
    ])
    .unwrap();
    assert!(!listed(&db).iter().any(|n| n == "}ElementAttributes_A"));
    db.checkpoint().unwrap();
    let db = db.reopen();
    let names = listed(&db);
    assert!(
        names.iter().any(|n| n == "}ElementAttributes_A") && names.iter().any(|n| n == "}ClientGroups"),
        "{names:?}"
    );
    for g in ["G1", "G2"] {
        assert_eq!(right_of(&db, "}ElementAttributes_A", g), "", "{g}");
        assert_eq!(right_of(&db, "}ClientGroups", g), "", "{g}");
    }
}

/// A user deleted as an element stays deleted when the database is opened
/// with that name for its administrator: what was committed is replayed
/// whatever the configuration names now. (Only an operation that comes in
/// is refused.)
#[test]
fn a_committed_delete_is_replayed_under_another_administrator() {
    let user =
        |name: &str| Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true };
    let db = open();
    db.execute(vec![user("Admin"), user("orla")]).unwrap();
    let e = db.execute(vec![delete("}Clients", "", "Admin")]).unwrap_err().to_string();
    assert!(e.contains("cannot be deleted"), "{e}");
    db.execute(vec![delete("}Clients", "", "orla")]).unwrap();
    let db = db.reopen_with(|c| c.security.admin_user = "orla".into());
    let has = |name: &str| db.model().dimension("}Clients").unwrap().lookup_default(name).is_some();
    assert_eq!((has("Admin"), has("orla")), (true, false));
    // The administrator is another now, and Admin a user as any.
    db.execute(vec![delete("}Clients", "", "Admin")]).unwrap();
    assert!(!has("Admin"));
}

/// Out of another hierarchy of the groups a built-in group is taken as any
/// element: it stays in the dimension's own.
#[test]
fn a_built_in_group_leaves_another_hierarchy() {
    let db = open();
    db.execute(vec![Op::CreateGroup { name: "Crew".into() }]).unwrap();
    hierarchy(&db, "}Groups", "Other", "ADMIN:S Crew:S", "");
    db.execute(vec![delete("}Groups", "Other", "ADMIN")]).unwrap();
    let m = db.model();
    let groups = m.dimension("}Groups").unwrap();
    assert!(groups.lookup("Other", "ADMIN").is_err() && groups.lookup("}Groups", "ADMIN").is_ok());
    drop(m);
    // (Out of the leaves is out of every hierarchy.)
    assert!(db.execute(vec![delete("}Groups", "Leaves", "ADMIN")]).is_err());
}

/// A cube is not made under a name that is another's alias in `}Cubes`, also
/// where the change is proposed to a cluster; and where the alias comes in the
/// same transaction, the rights written as the cube is made are written on no
/// other.
#[test]
fn a_cube_made_under_an_alias_of_another_gives_no_right_on_that() {
    let db = guarded();
    let dimensions = ["}Cubes", "}Groups"].map(String::from).to_vec();
    db.execute(vec![Op::CreateCube { name: "}CubeSecurity".into(), dimensions }]).unwrap();
    let attribute = |d: &str, kind| Op::AddAttribute { dimension: d.into(), name: "Cap".into(), kind };
    let alias = |to: &str| Op::SetAttribute {
        dimension: "}Cubes".into(),
        hierarchy: String::new(),
        element: "}ClientGroups".into(),
        attribute: "Cap".into(),
        value: Some(AttrValue::Text(to.into())),
    };
    db.execute(vec![attribute("}Cubes", AttributeKind::Alias), alias("}ElementAttributes_A")]).unwrap();
    let make = || vec![attribute("A", AttributeKind::String)];
    for e in [db.execute(make()).unwrap_err(), db.prepare_catalog(make()).unwrap_err()] {
        assert!(e.to_string().contains("is an alias of '}ClientGroups' in }Cubes"), "{e}");
    }
    // (Taken away before it, the alias is in nobody's way.)
    db.prepare_catalog([vec![alias("")], make()].concat()).unwrap();
    db.execute(vec![alias("")]).unwrap();
    db.execute([vec![alias("}ElementAttributes_A")], make()].concat()).unwrap();
    assert_eq!(text(&db, "}CubeSecurity", &["}ClientGroups", "G1"]), "");
}
