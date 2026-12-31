//! What is asked, and that each user in turn, on one thread, is told what
//! they are told alone.

use crate::kit::Server;
use crate::model::{one_thread, start, told, DBS, USERS};
use saltydb_core::compat::{NAME_PREFIX, SUBSET_TO_SET};
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::testkit::RequestThreads;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

const COMPACT: &str = concat!("application/json;", saltydb_server::schema_alias!(), ".compact=v0");
pub const ROWS: &str = "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [C]";

/// A request that changes nothing: its name, method, path, a header, body.
pub struct Question {
    pub name: &'static str,
    method: &'static str,
    path: String,
    accept: Option<&'static str>,
    body: Value,
}

fn get(name: &'static str, path: &str) -> Question {
    Question { name, method: "GET", path: path.into(), accept: None, body: Value::Null }
}

fn mdx(name: &'static str, query: &str, mdx: &str) -> Question {
    let path = format!("ExecuteMDX?{query}");
    Question { name, method: "POST", path, accept: None, body: json!({ "MDX": mdx }) }
}

pub fn questions() -> &'static [Question] {
    static ALL: OnceLock<Vec<Question>> = OnceLock::new();
    ALL.get_or_init(|| {
        let cells = "$expand=Cells($select=Value,FormattedValue,Updateable,RuleDerived)";
        let axes = "$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)";
        let h = "Dimensions('R')/Hierarchies('R')";
        let of = |member: &str| format!("SELECT {{[M].[M].[v]}} ON 0, {{[R].[R].[{member}]}} ON 1 FROM [C]");
        let with =
            |what: &str, on: &str| format!("WITH {what} SELECT {{{on}}} ON 0, {{[R].[R].Members}} ON 1 FROM [C]");
        let plain = |q: Question, accept| Question { accept: Some(accept), ..q };
        let requests = |paths: &[&str]| {
            let one = |(i, p): (usize, &&str)| json!({ "id": i.to_string(), "method": "GET", "url": p });
            let mut all: Vec<Value> = paths.iter().enumerate().map(one).collect();
            for (i, q) in [ROWS, "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [H]"].iter().enumerate() {
                all.push(json!({ "id": format!("q{i}"), "method": "POST", "url": format!("ExecuteMDX?{axes}"),
                    "headers": { "Content-Type": "application/json" }, "body": { "MDX": q } }));
            }
            json!({ "requests": all })
        };
        let many = "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[Day].[Day].Members} * {[R].[R].Members} ON 1 FROM [W]";
        let sums = "WITH MEMBER [M].[M].[near] AS [M].[M].[v] * 2 \
             MEMBER [M].[M].[all] AS SUM({[R].[R].Members}, [M].[M].[v]) \
             MEMBER [M].[M].[most] AS MAX({[R].[R].[r1], [R].[R].[r2]}, [M].[M].[v]) \
             SELECT {[M].[M].[v], [M].[M].[near], [M].[M].[all], [M].[M].[most]} ON 0, \
             {[R].[R].Members} ON 1 FROM [K]";
        let tuples =
            "$expand=Axes($expand=Tuples($expand=Members($select=Name,Attributes))),Cells($select=Value,Updateable)";
        vec![
            mdx("many cells", "$expand=Cells($select=Value,Updateable,FormattedValue)", many),
            mdx("many tuples", tuples, many),
            plain(mdx("many cells, without metadata", "$expand=Cells", many), "application/json;odata.metadata=none"),
            plain(mdx("many cells, compact", "$expand=Cells($select=Value,Updateable)", many), COMPACT),
            mdx("rows", axes, ROWS),
            mdx("cells", cells, ROWS),
            mdx("a cell", cells, &of("r2")),
            mdx("a member that reads it", cells, &with("MEMBER [M].[M].[c] AS [M].[M].[v] * 2 + 1", "[M].[M].[c]")),
            mdx(
                "a member that reads one hidden",
                cells,
                &with("MEMBER [M].[M].[c] AS ([M].[M].[v], [R].[R].[r2]) * 1", "[M].[M].[c]"),
            ),
            mdx(
                "a sum over a set",
                axes,
                "WITH MEMBER [R].[R].[s] AS SUM({[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]}) \
                 SELECT {[M].[M].[w]} ON 0, {[R].[R].[s]} ON 1 FROM [C]",
            ),
            mdx(
                "a named set",
                axes,
                "WITH SET Those AS {[R].[R].[Tot].Children} SELECT {[M].[M].[v]} ON 0, {Those} ON 1 FROM [C]",
            ),
            mdx(
                "a filter by an attribute",
                axes,
                "SELECT {[M].[M].[v]} ON 0, FILTER({[R].[R].Members}, \
                 [R].[R].CurrentMember.Properties(\"Label\") <> \"\") ON 1 FROM [C]",
            ),
            mdx(
                "rows that are not empty",
                axes,
                "SELECT {[M].[M].[v]} ON 0, NON EMPTY {[R].[R].Members} ON 1 FROM [C]",
            ),
            mdx("a cube that is hidden", axes, "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [H]"),
            mdx(
                "a picklist",
                "$expand=Cells($select=PicklistValues,HasPicklist)",
                "SELECT {[M].[M].[p]} ON 0, {[R].[R].Members} ON 1 FROM [C]",
            ),
            mdx(
                "a drill",
                "$expand=Cells($select=HasDrillthrough)",
                "SELECT {[M].[M].[drillable]} ON 0, {[R].[R].Members} ON 1 FROM [C]",
            ),
            mdx(
                "a private subset",
                axes,
                &format!("SELECT {{[M].[M].[v]}} ON 0, {{{SUBSET_TO_SET}([R].[R], \"Mine\")}} ON 1 FROM [C]"),
            ),
            mdx(
                "a subset of the session",
                axes,
                &format!("SELECT {{[M].[M].[v]}} ON 0, {{{SUBSET_TO_SET}([R].[R], \"Now\")}} ON 1 FROM [C]"),
            ),
            mdx(
                "every element, by a function",
                axes,
                &format!("SELECT {{[M].[M].[v]}} ON 0, {{{NAME_PREFIX}SUBSETALL([R].[R])}} ON 1 FROM [C]"),
            ),
            mdx("a sandbox", &format!("!sandbox=Plan&{axes}"), ROWS),
            mdx("a sandbox that is shared", &format!("!sandbox=Common&{axes}"), ROWS),
            mdx("rights given by rules", cells, "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [K]"),
            mdx("sums over cells hidden by rules", axes, sums),
            mdx(
                "the total over hidden cells",
                axes,
                "WITH MEMBER [M].[M].[t] AS [Gate].([R].[R].[Tot], [M].[M].[v]) + [K].([R].[R].[Tot], [M].[M].[v]) \
                 SELECT {[M].[M].[t]} ON 0, {[R].[R].Members} ON 1 FROM [C]",
            ),
            Question {
                name: "a view",
                method: "POST",
                path: format!("Cubes('C')/Views('All')/{SCHEMA_ALIAS}.Execute?{axes}"),
                accept: None,
                body: Value::Null,
            },
            get("elements", &format!("{h}/Elements?$select=Name,Attributes")),
            get("an element", &format!("{h}/Elements('r3')?$select=Name,Attributes")),
            get("members", &format!("{h}/Members?$select=Name&$expand=Children($select=Name)")),
            get("private subsets", &format!("{h}/PrivateSubsets?$select=Name,Expression")),
            get("cubes", "Cubes?$select=Name"),
            get("a cube", "Cubes('H')?$select=Name"),
            // (Their text is the administrator's alone, of the users who ask here.)
            get("the rules of cubes", "Cubes?$select=Name,Rules,DrillthroughRules"),
            Question {
                name: "which rule gives a cell",
                method: "POST",
                path: format!("Cubes('C')/{SCHEMA_ALIAS}.TraceCellCalculation"),
                accept: None,
                body: json!({ "Tuple": ["r2", "w"] }),
            },
            get("processes", "Processes?$select=Name"),
            get("who I am", "ActiveUser?$select=Name,Type&$expand=Groups($select=Name)"),
            get("users", "Users?$select=Name"),
            get("what runs", "Threads"),
            get("sandboxes", "Sandboxes?$select=Name"),
            plain(
                Question { name: "elements, without metadata", ..get("", &format!("{h}/Elements?$select=Attributes")) },
                "application/json;odata.metadata=none",
            ),
            plain(mdx("without metadata", axes, ROWS), "application/json;odata.metadata=none"),
            plain(Question { name: "compact", ..get("", &format!("{h}/Elements?$select=Name")) }, COMPACT),
            plain(mdx("cells, compact", "$expand=Cells($select=Value)", ROWS), COMPACT),
            get("with metadata", &format!("{h}/Elements?$select=Name")),
            get("nothing", "Cubes('Nowhere')"),
            Question {
                name: "a batch",
                method: "POST",
                path: "$batch".into(),
                accept: None,
                body: requests(&[
                    "Cubes?$select=Name",
                    "Dimensions('R')/Hierarchies('R')/Elements?$select=Name,Attributes",
                    "ActiveUser?$select=Name",
                    "Sandboxes?$select=Name",
                    "Dimensions('R')/Hierarchies('R')/PrivateSubsets?$select=Name,Expression",
                ]),
            },
        ]
    })
}

pub fn ask(s: &Server, db: &str, user: &str, q: &Question) -> String {
    let cookie = s.cookie(db, user);
    ask_with(s, db, &[("Cookie", &cookie)], q)
}

pub fn ask_with(s: &Server, db: &str, who: &[(&str, &str)], q: &Question) -> String {
    let mut headers = who.to_vec();
    headers.extend(q.accept.map(|a| ("Accept", a)));
    told(s.raw(db, &headers, q.method, &q.path, &q.body))
}

/// What the request is told alone: on a server of its own kind, where each
/// request has a new thread, asked by itself.
pub fn alone(db: &str, user: &str, q: &Question) -> String {
    type Told = HashMap<(String, String, &'static str), String>;
    static TOLD: OnceLock<Told> = OnceLock::new();
    let told = TOLD.get_or_init(|| {
        let s = start(RequestThreads::New);
        let mut told = Told::new();
        for db in DBS {
            for user in USERS {
                for q in questions() {
                    told.insert((db.into(), user.into(), q.name), ask(&s, db, user, q));
                }
            }
        }
        told
    });
    told[&(db.to_string(), user.to_string(), q.name)].clone()
}

#[track_caller]
pub fn same_as_alone(s: &Server, db: &str, user: &str, q: &Question, after: &str) {
    let (got, want) = (ask(s, db, user, q), alone(db, user, q));
    if got != want {
        let at = got.bytes().zip(want.bytes()).take_while(|(a, b)| a == b).count().saturating_sub(60);
        let cut = |t: &str| t.chars().skip(at).take(400).collect::<String>();
        panic!(
            "{}, asked by {user} at {db}, after {after}: from {at}\n got {}\nwant {}",
            q.name,
            cut(&got),
            cut(&want)
        );
    }
}

/// The answers differ between the users and the databases, so that one
/// given in the place of another would be seen.
#[test]
fn the_questions_tell_users_and_databases_apart() {
    let same_for_all = ["nothing", "a cube", "with metadata"];
    for q in questions() {
        let answers: std::collections::BTreeSet<String> =
            DBS.iter().flat_map(|db| USERS.map(|u| alone(db, u, q))).collect();
        assert!(answers.len() > 1 || same_for_all.contains(&q.name), "{}: {answers:?}", q.name);
        assert!(!answers.iter().any(|a| a.contains(" 500 ")), "{}: {answers:?}", q.name);
    }
    let by_name = |name: &str| questions().iter().find(|q| q.name == name).unwrap();
    let values = |user: &str| alone("north", user, by_name("a cell"));
    assert!(values("b1").contains("\"Value\":2") && !values("a1").contains("\"Value\":2"), "{}", values("a1"));
    assert!(alone("south", "a1", by_name("rows")).contains("300"));
    assert!(!alone("north", "a1", by_name("rows")).contains("r3"));
    assert!(alone("north", "c1", by_name("rows")).starts_with('4'));
    assert!(alone("north", "a1", by_name("a sandbox")).contains("70"));
    // (A sandbox of one name: one's own, or the one shared; and rights by the
    // cells rules read, with what is hidden from the asker among them.)
    let common = |user: &str| alone("north", user, by_name("a sandbox that is shared"));
    assert!(common("a1").contains("71") && common("o1").contains("71") && common("b1").contains("81"));
    assert!(common("a2").starts_with("400"), "{}", common("a2"));
    let ruled = |db: &str, user: &str, value: u32| {
        alone(db, user, by_name("rights given by rules")).contains(&format!("\"Value\":{value}"))
    };
    assert!(ruled("north", "admin", 3) && ruled("north", "o1", 1) && !ruled("north", "o1", 3));
    assert!(ruled("north", "a1", 2) && !ruled("north", "b1", 2) && !ruled("north", "d1", 2));
    assert!(ruled("south", "admin", 100) && !ruled("south", "o1", 100) && !ruled("south", "b1", 100));
    // (What is written after the request ran, on another thread, is written as
    // the request asked, and as its user.)
    let many = |name: &str, user: &str| alone("north", user, by_name(name));
    assert!(many("many cells", "b1").contains("@odata.id") && many("many cells", "b1").contains("\"Value\":3"));
    assert!(!many("many cells, without metadata", "b1").contains("@odata.id"));
    assert!(
        !many("elements, without metadata", "b1").contains("@odata.id"),
        "{}",
        many("elements, without metadata", "b1")
    );
    assert!(!many("many cells, compact", "b1").contains("\"Value\":"), "{}", many("many cells, compact", "b1"));
    let told = many("many tuples", "b1");
    assert!(told.contains("v     3") && told.contains("north three") && !told.contains("north one"), "{told}");
    assert!(
        alone("north", "a1", by_name("elements")).contains("v     1"),
        "{}",
        alone("north", "a1", by_name("elements"))
    );
}

/// One question, asked by one user after another at both databases, all on
/// one thread.
fn in_turns(name: &str) {
    let s = one_thread();
    let q = questions().iter().find(|q| q.name == name).expect("a question");
    let mut before = "nobody".to_string();
    for (db, user) in [
        ("north", "admin"),
        ("north", "a1"),
        ("north", "b1"),
        ("south", "b1"),
        ("south", "a1"),
        ("north", "a1"),
        ("north", "c1"),
        ("north", "o1"),
        ("south", "admin"),
        ("south", "o1"),
        ("north", "b1"),
        ("south", "c1"),
        ("north", "a1"),
        ("north", "a1"),
        ("north", "a2"),
        ("north", "d1"),
        ("north", "a2"),
        ("south", "a2"),
        ("south", "d1"),
        ("south", "a1"),
    ] {
        same_as_alone(&s, db, user, q, &before);
        before = format!("{user} at {db}");
    }
}

macro_rules! in_turns {
    ($($test:ident $name:literal;)*) => {
        $(#[test] fn $test() { in_turns($name) })*
        #[test]
        fn every_question_is_asked_in_turns() {
            let named = [$($name),*];
            assert_eq!(questions().iter().map(|q| q.name).collect::<Vec<_>>(), named);
        }
    };
}

in_turns! {
    many_cells_are_each_users_own "many cells";
    many_tuples_are_each_users_own "many tuples";
    many_cells_without_metadata_are_each_users_own "many cells, without metadata";
    many_cells_compact_are_each_users_own "many cells, compact";
    rows_are_each_users_own "rows";
    cells_are_each_users_own "cells";
    a_cell_hidden_from_one_is_not_from_another "a cell";
    a_calculated_member_is_each_users_own "a member that reads it";
    a_calculated_member_that_reads_a_hidden_cell_is_each_users_own "a member that reads one hidden";
    a_sum_over_a_set_is_each_users_own "a sum over a set";
    a_named_set_is_each_users_own "a named set";
    a_filter_by_an_attribute_is_each_users_own "a filter by an attribute";
    rows_that_are_not_empty_are_each_users_own "rows that are not empty";
    a_hidden_cube_stays_hidden "a cube that is hidden";
    a_picklist_is_each_users_own "a picklist";
    a_drill_is_each_users_own "a drill";
    a_private_subset_is_each_users_own "a private subset";
    a_sessions_subset_is_each_sessions_own "a subset of the session";
    every_element_by_a_function_is_each_users_own "every element, by a function";
    a_sandbox_is_each_users_own "a sandbox";
    a_shared_sandbox_is_whose_it_is "a sandbox that is shared";
    rights_given_by_rules_are_each_users_own "rights given by rules";
    sums_over_hidden_cells_are_each_users_own "sums over cells hidden by rules";
    a_total_over_hidden_cells_is_told_as_alone "the total over hidden cells";
    a_view_is_each_users_own "a view";
    elements_and_attributes_are_each_users_own "elements";
    an_element_hidden_from_one_is_not_from_another "an element";
    members_and_children_are_each_users_own "members";
    private_subsets_are_each_users_own "private subsets";
    cubes_are_each_users_own "cubes";
    a_cube_hidden_by_name_stays_hidden "a cube";
    rules_are_read_by_who_may_read_them "the rules of cubes";
    the_rule_of_a_cell_is_told_to_who_reads_rules "which rule gives a cell";
    processes_are_each_users_own "processes";
    who_asks_is_who_asks "who I am";
    users_are_listed_to_each_as_they_may_see "users";
    what_runs_is_each_users_own "what runs";
    sandboxes_are_each_users_own "sandboxes";
    elements_without_metadata_are_each_users_own "elements, without metadata";
    an_answer_without_metadata_is_each_users_own "without metadata";
    a_compact_answer_is_each_users_own "compact";
    compact_cells_are_each_users_own "cells, compact";
    an_answer_with_metadata_is_each_users_own "with metadata";
    what_is_not_there_is_told_alike "nothing";
    a_batch_is_each_users_own "a batch";
}

/// All of them, one after another, in both orders.
#[test]
fn each_question_after_each_other_on_one_thread() {
    let s = one_thread();
    let all: Vec<&Question> = questions().iter().collect();
    for round in 0..2 {
        for (i, q) in all.iter().enumerate() {
            let (q, before) =
                if round == 0 { (*q, i.wrapping_sub(1)) } else { (all[all.len() - 1 - i], all.len() - i) };
            let after = all.get(before).map_or("nothing", |b| b.name);
            for user in ["a1", "b1", "o1"] {
                same_as_alone(&s, DBS[(i + round) % 2], user, q, after);
            }
        }
    }
}
