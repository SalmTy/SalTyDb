//! A membership or a right given or taken away counts at the very next
//! request, by whatever a user signs in with, however often the same was
//! asked before (what is kept of memberships and of rights is kept from
//! the second question on); and the listings of users and groups tell what
//! each user and each group tells by itself.

use super::kit::*;
use serde_json::{json, Value};

/// What `u2` sees by each road: whether the cube `C` is theirs to read,
/// the elements of `A`, and the cells at v.
type Seen = (bool, Vec<String>, Vec<Value>);

/// The roads into the database: the headers a request comes with.
fn roads(s: &Server) -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    let token = s.by("u2", "POST", "ActiveUser/saltydb.CreateApiToken", json!({ "Name": "t" }));
    let token = token.ok().body["Token"].as_str().unwrap().to_string();
    let acting = saltydb_server::compat::IMPERSONATE_HEADER;
    let opened = s.acting(ADMIN, "u2", "GET", "Configuration", Value::Null);
    vec![
        ("a session", vec![("Cookie", s.session("u2", "pw"))]),
        ("a password", vec![("Authorization", basic("u2", "pw"))]),
        ("a token", vec![("Authorization", format!("Bearer {token}"))]),
        ("an administrator acting", vec![("Authorization", basic(ADMIN, "pw")), (acting, "u2".into())]),
        ("their session", vec![("Cookie", cookie_of(&opened))]),
    ]
}

fn seen(s: &Server, headers: &[(&str, String)]) -> Seen {
    let headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let cube = s.plain("db", &headers, "GET", "Cubes('C')?$select=Name", b"").status;
    assert!(cube == 200 || cube == 404, "{cube}");
    let elements = s.plain("db", &headers, "GET", &format!("{}/Elements?$select=Name", hier("A")), b"");
    let query = json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[A].[A].Members} ON 1 FROM [C]" }).to_string();
    let grid = s.plain("db", &headers, "POST", "ExecuteMDX?$expand=Cells($select=Value)", query.as_bytes());
    let cells = grid.body["Cells"].as_array().map(|all| all.iter().map(|c| c["Value"].clone()).collect());
    (cube == 200, names(&elements.ok().body["value"]), cells.unwrap_or_default())
}

#[test]
fn what_is_given_or_taken_away_counts_at_the_next_request_on_every_road() {
    let s = started();
    s.group("G2");
    s.user("u2", &["G1"]);
    s.user("u3", &["G2"]);
    s.rights("}CubeSecurity", "G2", "C:READ");
    s.elements("A", "G1", "Tot:READ a:READ b:READ c:READ");
    s.elements("A", "G2", "Tot:READ a:READ b:READ c:READ");
    s.cube("}CellSecurity_C", &["A", "M", "}Groups"]);
    let roads = roads(&s);
    let all = || ["Tot", "a", "b", "c"].map(String::from).to_vec();
    let every = || vec![json!(70), json!(10), json!(20), json!(40)];
    // (Each road three times: what is kept is kept, and used. One that
    // checks a password, once after every other change: a check takes most
    // of a second in a debug build.)
    let mut changes = 0;
    let mut asked = |want: Seen, what: &str| {
        changes += 1;
        for (road, headers) in &roads {
            let password = headers.iter().any(|(_, v)| v.starts_with("Basic"));
            let times = if password { changes % 2 } else { 3 };
            for n in 0..times {
                assert_eq!(seen(&s, headers), want, "{what}: {road}, request {n} after it");
            }
        }
        assert!(s.get("u3", "Cubes('C')").status == 200, "{what}: another user of the group");
    };
    let member = |text: &str| s.put("}ClientGroups", &["u2", "G2"], text);
    asked((false, all(), vec![]), "in G1");
    for round in 0..2 {
        member("G2");
        asked((true, all(), every()), "a member of G2");
        s.put("}CellSecurity_C", &["b", "v", "G2"], "NONE");
        asked((true, all(), vec![json!(70), json!(10), Value::Null, json!(40)]), "a cell hidden");
        // (Another group's right at the same cell opens it.)
        s.put("}CellSecurity_C", &["b", "v", "G1"], "READ");
        asked((true, all(), every()), "opened by G1");
        s.put("}CellSecurity_C", &["b", "v", "G1"], "");
        s.put("}CellSecurity_C", &["b", "v", "G2"], "");
        asked((true, all(), every()), "nothing said of the cell");
        for g in ["G1", "G2"] {
            s.put("}ElementSecurity_A", &["c", g], if round == 0 { "NONE" } else { "" });
        }
        let few = ["Tot", "a", "b"].map(String::from).to_vec();
        asked((true, few, vec![json!(70), json!(10), json!(20)]), "an element taken away");
        s.put("}ElementSecurity_A", &["c", "G2"], "READ");
        asked((true, all(), every()), "given back by one group");
        member("  ");
        let few = ["Tot", "a", "b"].map(String::from).to_vec();
        asked((false, few, vec![]), "a blank is no membership");
        s.put("}ElementSecurity_A", &["c", "G1"], "READ");
        asked((false, all(), vec![]), "out of G2");
    }
    // The group deleted, and made again under its name: nobody's.
    member("G2");
    asked((true, all(), every()), "a member of G2 again");
    s.user("u4", &[]);
    s.admin("DELETE", "Groups('G2')", Value::Null);
    s.group("G2");
    s.rights("}CubeSecurity", "G2", "C:READ");
    s.put("}ClientGroups", &["u3", "G2"], "G2");
    asked((false, all(), vec![]), "of a group deleted");
    member("G2");
    asked((true, all(), every()), "of the new one");
    // The cubes of rights and of memberships deleted and made again.
    s.put("}CellSecurity_C", &["a", "v", "G2"], "NONE");
    asked((true, all(), vec![json!(70), Value::Null, json!(20), json!(40)]), "a cell hidden");
    s.admin("DELETE", &at_cube("}CellSecurity_C"), Value::Null);
    asked((true, all(), every()), "no cell security");
    s.cube("}CellSecurity_C", &["A", "M", "}Groups"]);
    asked((true, all(), every()), "cell security made again");
    s.admin("DELETE", &at_cube("}ClientGroups"), Value::Null);
    s.cube("}ClientGroups", &["}Clients", "}Groups"]);
    s.put("}ClientGroups", &[ADMIN, "ADMIN"], "ADMIN");
    s.put("}ClientGroups", &["u3", "G2"], "G2");
    asked((false, vec![], vec![]), "memberships made again without them");
}

/// The listings expanded: of the users each with their groups, of the
/// groups each with its users in the order `Users` has, as an
/// administrator, whoever manages security and an ordinary user are each
/// shown them, after users and groups were deleted and made again.
#[test]
fn users_and_groups_are_listed_as_each_is_by_itself() {
    let s = started();
    s.user("sec", &["SecurityAdmin", "G1"]);
    for n in 2..6 {
        s.group(&format!("G{n}"));
    }
    for (user, groups) in [("u5", vec!["G5", "G2"]), ("u2", vec!["G2"]), ("u9", vec![]), ("u4", vec!["G4", "G2", "G5"])]
    {
        s.user(user, &groups);
    }
    let compare = |what: &str| {
        for who in [ADMIN, "sec", "u4"] {
            let users = s.get(who, "Users?$select=Name&$expand=Groups($select=Name)");
            let users = users.ok().body["value"].as_array().unwrap().clone();
            let of_users: Vec<(String, Vec<String>)> =
                users.iter().map(|u| (u["Name"].as_str().unwrap().into(), names(&u["Groups"]))).collect();
            assert_eq!(of_users.len(), if who == "u4" { 1 } else { s.names(ADMIN, "Users").len() }, "{what}: {who}");
            for (user, groups) in &of_users {
                assert_eq!(*groups, s.names(who, &format!("Users('{user}')/Groups")), "{what}: {who}: {user}");
            }
            let groups = s.get(who, "Groups?$select=Name&$expand=Users($select=Name)");
            let groups = groups.ok().body["value"].as_array().unwrap().clone();
            assert!(!groups.is_empty());
            for g in &groups {
                let group = g["Name"].as_str().unwrap();
                let has = |(u, all): &(String, Vec<String>)| all.iter().any(|g| g == group).then(|| u.clone());
                let want: Vec<String> = of_users.iter().filter_map(has).collect();
                assert_eq!(names(&g["Users"]), want, "{what}: {who}: the users of {group}");
                assert_eq!(s.names(who, &format!("Groups('{group}')/Users")), want, "{what}: {who}: {group} by itself");
            }
        }
        let review = s.admin("POST", "saltydb.AccessReview", json!({}));
        for u in review.body["Users"].as_array().unwrap() {
            let user = u["Name"].as_str().unwrap();
            let groups: Vec<&str> = u["Groups"].as_array().unwrap().iter().map(|g| g.as_str().unwrap()).collect();
            assert_eq!(groups, s.names(ADMIN, &format!("Users('{user}')/Groups")), "{what}: the review of {user}");
        }
    };
    compare("made");
    s.admin("DELETE", "Groups('G2')", Value::Null);
    compare("a group deleted");
    s.group("G2");
    s.put("}ClientGroups", &["u9", "G2"], "some text");
    compare("made again");
    s.admin("DELETE", "Users('u5')", Value::Null);
    s.user("u5", &["G3"]);
    s.put("}ClientGroups", &["u4", "G4"], " ");
    compare("a user made again");
}
