//! `DisplayInfo` and `DisplayInfoAbove` are worked out for a request that
//! shows them, and for no other (what the flags are: `blackbox`, s50 to
//! s52).

use crate::*;

const MDX: &str = "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, \
                   {[A].[A].[Tot], [A].[A].[a], [A].[A].[b], [A].[A].[c]} * {[M2].[M2].[x], [M2].[M2].[y]} ON 1 FROM [D]";
/// By row and member: Tot, the first of its three children, the next, the
/// last (x and y stand under nothing).
const INFO: [[u64; 2]; 8] =
    [[0x10000, 0], [0x10000, 0], [0x40101, 0], [0x40101, 0], [0x60101, 0], [0x60101, 0], [0x20101, 0], [0x20101, 0]];
const ABOVE: [[u64; 2]; 8] = [[0, 0], [0, 0], [0x20000, 0], [0x20000, 0], [0x20000, 0], [0x20000, 0], [0, 0], [0, 0]];

fn model() -> Server {
    let s = serve();
    small(&s);
    s.ok("POST", "Dimensions", dimension("M2", "x y", ""));
    s.ok("POST", "Cubes", cube("D", &["A", "M", "M2"]));
    s
}

fn known(s: &Server, id: &str) -> Vec<(bool, bool)> {
    saltydb_server::testkit::cellset_display_flags(&s.registry, "db", id).expect("the cellset")
}

fn flags(tuples: &Value, name: &str) -> Vec<Vec<u64>> {
    let members = |t: &Value| t["Members"].as_array().unwrap().iter().map(|m| m[name].as_u64().unwrap()).collect();
    tuples.as_array().unwrap().iter().map(members).collect()
}

/// Values, members' names and other properties, members through entities
/// of their own (their element expanded), tuples counted, and a value
/// spread over the cellset work no flags out; a request that shows one of
/// the two works out that one, of the axis it shows.
#[test]
fn display_flags_are_worked_out_for_a_request_that_shows_them() {
    let s = model();
    let query = |expand: &str| -> (String, Value) {
        let body = s.ok("POST", &format!("ExecuteMDX?$expand={expand}"), json!({ "MDX": MDX }));
        (body["ID"].as_str().unwrap().to_string(), body)
    };
    let nothing = vec![(false, false); 2];
    for expand in [
        "Cells($select=Value)",
        "Cells($select=Value;$expand=Members($select=Name))",
        "Axes($expand=Tuples($expand=Members($select=Name,UniqueName,Ordinal,Weight,Attributes)))",
        "Axes($expand=Tuples($expand=Members($select=Name;$expand=Element($select=Name,Type))))",
        "Axes($select=Cardinality;$expand=Tuples($count=true;$top=1))",
    ] {
        let (id, _) = query(expand);
        assert_eq!(known(&s, &id)[..2], nothing, "{expand}");
        let path = format!("Cellsets('{id}')/Axes(1)/Tuples(2)/Members?$select=Name");
        assert_eq!(s.ok("GET", &path, Value::Null)["value"][0]["Name"], "a");
        let path = format!("Cellsets('{id}')/Cells");
        s.ok("PATCH", &path, json!([{ "Ordinal": 4, "Value": "R>100" }]));
        assert_eq!(known(&s, &id)[..2], nothing, "{expand}, then members and a spread value");
        // Asked for later, one after the other, of one axis.
        let read = |name: &str, expand: &str| {
            let v = s.ok("GET", &format!("Cellsets('{id}')/Axes(1)/Tuples?$expand=Members({expand})"), Value::Null);
            flags(&v["value"], name)
        };
        assert_eq!(read("DisplayInfo", "$select=Name,DisplayInfo"), INFO, "{expand}");
        assert_eq!(known(&s, &id)[..2], [(false, false), (true, false)], "{expand}");
        assert_eq!(read("DisplayInfoAbove", "$select=Name,DisplayInfoAbove;$expand=Element($select=Name)"), ABOVE);
        assert_eq!(known(&s, &id)[..2], [(false, false), (true, true)], "{expand}");
        // (A tuple alone.)
        let path = format!("Cellsets('{id}')/Axes(1)/Tuples(5)/Members");
        let one = s.ok("GET", &path, Value::Null);
        assert_eq!(one["value"][0]["DisplayInfo"].as_u64(), Some(INFO[5][0]), "{one}");
        assert_eq!(one["value"][1]["DisplayInfoAbove"].as_u64(), Some(ABOVE[5][1]), "{one}");
    }
    // Shown by the query itself; nothing selected shows both.
    let (_, body) = query("Axes($expand=Tuples($expand=Members($select=Name,DisplayInfo,DisplayInfoAbove)))");
    assert_eq!(flags(&body["Axes"][1]["Tuples"], "DisplayInfo"), INFO);
    assert_eq!(flags(&body["Axes"][1]["Tuples"], "DisplayInfoAbove"), ABOVE);
    let (id, body) = query("Axes($expand=Tuples($expand=Members))");
    assert_eq!(flags(&body["Axes"][1]["Tuples"], "DisplayInfo"), INFO);
    assert_eq!(known(&s, &id)[..2], [(true, true); 2]);
}
