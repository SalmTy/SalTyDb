//! What clients written for the reference server write and then read back
//! (see `client_calls`): a user's type, an attribute of a consolidated
//! element through a cellset, a text with a line break through a file, a
//! dimension put in order by a process, and a cell of a dimension that has
//! no hierarchy of its own name. Expected values are worked out by hand.

use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::type_namespace;

use crate::*;

/// Runs a process sent with the request; its status and its error log.
fn run_unbound(s: &Server, process: Value) -> (String, String) {
    let r = s.ok("POST", "ExecuteProcessWithReturn?$expand=*", json!({ "Process": process }));
    let log = match r["ErrorLogFile"]["Filename"].as_str() {
        Some(file) => s.get(&format!("ErrorLogFiles('{file}')/Content")).text,
        None => String::new(),
    };
    (r["ProcessExecuteStatusCode"].as_str().unwrap_or_else(|| panic!("{r}")).to_string(), log)
}

fn element_names(s: &Server, path: &str) -> Vec<String> {
    names(&s.ok("GET", &format!("{path}?$select=Name"), Value::Null))
}

/// A user's `Type` is the administrative group it is in: all rights before
/// security, security before data, data before operations; a user in none
/// of them is a `User`, whatever other groups it has. It follows the groups.
#[test]
fn a_users_type_is_the_administrative_group_it_is_in() {
    let s = guarded();
    add_user(&s, "dorvil", &["DataAdmin", "G1"]);
    add_user(&s, "sefwin", &["DataAdmin", "SecurityAdmin", "OperationsAdmin"]);
    add_user(&s, "opquin", &["OperationsAdmin"]);
    add_user(&s, "advrix", &["DataAdmin", "ADMIN"]);
    let kind =
        |user: &str| admin(&s, "GET", &format!("Users('{user}')?$select=Type"), Value::Null).body["Type"].clone();
    assert_eq!(kind("u1"), "User");
    assert_eq!(kind("dorvil"), "DataAdmin");
    assert_eq!(kind("sefwin"), "SecurityAdmin");
    assert_eq!(kind("opquin"), "OperationsAdmin");
    assert_eq!(kind("advrix"), "Admin");
    assert_eq!(kind("Admin"), "Admin");
    // In a list, and asked for by it.
    let listed = admin(&s, "GET", "Users?$select=Name,Type&$filter=Type eq 'DataAdmin'", Value::Null);
    assert_eq!(names(&listed.body), ["dorvil"], "{}", listed.text);
    // Out of the group: a user again.
    admin(&s, "PATCH", "Users('dorvil')", json!({ "Groups@odata.bind": ["Groups('G1')"] }));
    let groups = admin(&s, "GET", "Users('dorvil')/Groups?$select=Name", Value::Null);
    if names(&groups.body).iter().any(|g| g == "DataAdmin") {
        admin(&s, "DELETE", "Users('dorvil')/Groups('DataAdmin')", Value::Null);
    }
    assert_eq!(kind("dorvil"), "User");
}

/// An attribute's value of a consolidated element is written through a
/// cellset as a leaf's is, a number as a text (it is stored, no total of
/// what lies under the element); a consolidated cell of another cube still
/// takes no plain value.
#[test]
fn an_attribute_of_a_consolidated_element_is_written_through_a_cellset() {
    let s = serve();
    small(&s);
    for (name, kind) in [("Wumrank", "Numeric"), ("Wumtag", "String")] {
        s.ok("POST", "Dimensions('A')/Hierarchies('A')/ElementAttributes", json!({ "Name": name, "Type": kind }));
    }
    let attributes = concat!("[", "}ElementAttributes_A", "]");
    let id = s.ok(
        "POST",
        "ExecuteMDX",
        json!({ "MDX": format!(
            "SELECT {{[A].[A].[Tot], [A].[A].[a]}} * {{{attributes}.[Wumrank], {attributes}.[Wumtag]}} ON 0 FROM {attributes}"
        ) }),
    )["ID"]
        .as_str()
        .unwrap()
        .to_string();
    let a = s.patch(
        &format!("Cellsets('{id}')/Cells"),
        json!([{ "Ordinal": 0, "Value": 3 }, { "Ordinal": 1, "Value": "whole" }, { "Ordinal": 2, "Value": 2.5 }]),
    );
    assert_eq!(a.status, 204, "{}", a.text);
    let held = |element: &str| {
        s.ok("GET", &format!("Dimensions('A')/Hierarchies('A')/Elements('{element}')?$select=Attributes"), Value::Null)
            ["Attributes"]
            .clone()
    };
    assert_eq!((held("Tot")["Wumrank"].clone(), held("Tot")["Wumtag"].clone()), (json!(3), json!("whole")));
    assert_eq!(held("a")["Wumrank"], json!(2.5));
    // (No total: `b` and `c` have none, and `Tot` keeps its own.)
    let a = s.patch(&format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 2, "Value": 40 }]));
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(held("Tot")["Wumrank"], json!(3));
    // A consolidation of an ordinary cube.
    let id = s.ok("POST", "ExecuteMDX", json!({ "MDX": "SELECT {[A].[A].[Tot]} ON 0 FROM [C] WHERE ([M].[M].[v])" }))
        ["ID"]
        .as_str()
        .unwrap()
        .to_string();
    let a = s.patch(&format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 3 }]));
    assert_eq!((a.status, a.code()), (400, "148"), "{}", a.text);
}

/// A quoted field of a text file goes on over the ends of lines until its
/// quote closes, an empty line among them: the record is all of those
/// lines, told by the line it begins on (the record after two of them
/// begins on line 7). A quote that is never closed ends the reading with an
/// error that names its line, and the file is not read into one record.
#[test]
fn a_process_reads_a_text_with_a_line_break_from_a_file() {
    let s = serve();
    small(&s);
    s.ok(
        "POST",
        "Contents('Blobs')/Contents",
        json!({ "@odata.type": concat!("#", type_namespace!(), ".Document"), "ID": "in.csv", "Name": "in.csv" }),
    );
    let put_doc = |t: &str| {
        let a = s.send_text(
            "PUT",
            "Contents('Blobs')/Contents('in.csv')/Content",
            &[("Content-Type", "application/octet-stream")],
            Some(t),
        );
        assert!(a.status < 300, "{}", a.text);
    };
    let load = || {
        run_unbound(
            &s,
            json!({ "Name": "", "DataProcedure": "CellPutS(vT, 'C', vA, 's');",
                "DataSource": { "Type": "ASCII", "asciiDelimiterType": "Character", "asciiDelimiterChar": ",",
                    "asciiQuoteCharacter": "\"", "dataSourceNameForServer": "in.csv.blb", "dataSourceNameForClient": "in.csv.blb" },
                "Variables": [{ "Name": "vA", "Type": "String", "Position": 1, "StartByte": 0, "EndByte": 0 },
                    { "Name": "vT", "Type": "String", "Position": 2, "StartByte": 0, "EndByte": 0 }] }),
        )
    };
    put_doc("\"a\",\"first\nsecond\"\r\n\"b\",\"plain\"\r\n\"c\",\"said \"\"so\"\"\r\n\r\nand, left\"\r\n\"ghost\",\"x\"\r\n");
    let (status, log) = load();
    assert_eq!(status, "HasMinorErrors", "{log}");
    assert!(log.contains("Data Source line (7)") && log.contains("ghost"), "{log}");
    assert_eq!(cell(&s, "a", "s"), "first\nsecond");
    assert_eq!(cell(&s, "b", "s"), "plain");
    // (A line end inside the quotes is one line feed, whatever the file's.)
    assert_eq!(cell(&s, "c", "s"), "said \"so\"\n\nand, left");
    // Never closed: refused at a megabyte, with the line the field begins on.
    put_doc(&format!("\"b\",\"closed\"\r\n\"a\",\"open\r\n{}", "0123456789abcdef0123456789abcdef\r\n".repeat(40_000)));
    let (status, log) = load();
    assert_eq!(status, "HasMinorErrors", "{log}");
    assert!(log.contains("the quoted field that begins on line 2 is not closed"), "{log}");
    // (The record before it was read; nothing of the open one.)
    assert_eq!(cell(&s, "b", "s"), "closed");
    assert_eq!(cell(&s, "a", "s"), "first\nsecond");
}

/// A quote inside a field that was written without quotes (an inch mark)
/// opens a quoted section as one at the start of a field does, as on the
/// reference server: the section runs to the next quote in the file, over
/// delimiters and line ends (each one line feed in the value), and neither
/// quote is kept. The line after the closing one is a record of its own
/// again, and a field written in quotes over two lines is read as before.
#[test]
fn a_quote_inside_a_field_opens_a_section_to_the_next_quote() {
    let s = serve();
    small(&s);
    s.ok(
        "POST",
        "Contents('Blobs')/Contents",
        json!({ "@odata.type": concat!("#", type_namespace!(), ".Document"), "ID": "in.csv", "Name": "in.csv" }),
    );
    let a = s.send_text(
        "PUT",
        "Contents('Blobs')/Contents('in.csv')/Content",
        &[("Content-Type", "application/octet-stream")],
        Some("a,5\" pipe\r\nb,plain\r\nc,3\" rod,x\r\nb,after\r\nc,\"two\r\nlines\"\r\n"),
    );
    assert!(a.status < 300, "{}", a.text);
    let (status, log) = run_unbound(
        &s,
        json!({ "Name": "", "DataProcedure": "CellPutS(vT, 'C', vA, 's');",
            "DataSource": { "Type": "ASCII", "asciiDelimiterType": "Character", "asciiDelimiterChar": ",",
                "asciiQuoteCharacter": "\"", "dataSourceNameForServer": "in.csv.blb", "dataSourceNameForClient": "in.csv.blb" },
            "Variables": [{ "Name": "vA", "Type": "String", "Position": 1, "StartByte": 0, "EndByte": 0 },
                { "Name": "vT", "Type": "String", "Position": 2, "StartByte": 0, "EndByte": 0 }] }),
    );
    assert_eq!(status, "CompletedSuccessfully", "{log}");
    // (Lines 1 to 3 are one record: a, the section with what follows the
    // closing quote, x.)
    assert_eq!(cell(&s, "a", "s"), "5 pipe\nb,plain\nc,3 rod");
    assert_eq!(cell(&s, "b", "s"), "after");
    assert_eq!(cell(&s, "c", "s"), "two\nlines");
}

/// A process sent with the request whose variables do not say which field
/// they are is refused, as on the reference server (code 114), and does
/// not run; with their positions it reads a native view made over REST as
/// one is made: empty cells and totals left out until a process says
/// otherwise.
#[test]
fn a_variable_without_a_position_is_refused_and_a_view_made_over_rest_leaves_out() {
    let s = serve();
    small(&s);
    s.ok("POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update("a", "v", 5));
    let axis = |d: &str| {
        json!([{ "Subset": { "Hierarchy@odata.bind": format!("Dimensions('{d}')/Hierarchies('{d}')"),
            "Expression": format!("{{[{d}].[{d}].Members}}") } }])
    };
    let kind = format!("{SCHEMA_ALIAS}.NativeView");
    s.ok(
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": kind, "Name": "N", "Columns": axis("M"), "Rows": axis("A"),
            "SuppressEmptyColumns": false, "SuppressEmptyRows": false }),
    );
    let process = |variables: Value, prolog: &str| {
        json!({ "Process": { "PrologProcedure": format!("n = 0;\n{prolog}"), "DataProcedure": "n = n + 1;",
            "EpilogProcedure": "CellPutN(n, 'C', 'b', 'v');", "Variables": variables,
            "DataSource": { "Type": "VIEW", "dataSourceNameForServer": "C", "view": "N" } } })
    };
    let bare = json!([{ "Name": "v1", "Type": "String" }, { "Name": "v2", "Type": "String" }]);
    let null = json!([{ "Name": "v1", "Type": "String", "Position": null }]);
    let one = json!([{ "Name": "v1", "Type": "String", "Position": 1 }, { "Name": "v2", "Type": "String" }]);
    for path in ["ExecuteProcess", "ExecuteProcessWithReturn"] {
        for variables in [&bare, &null, &one] {
            let a = s.post(path, process(variables.clone(), ""));
            assert_eq!((a.status, a.code()), (400, "114"), "{path} {variables}: {}", a.text);
        }
    }
    assert_eq!(cell(&s, "b", "v"), Value::Null, "nothing ran");
    let placed = json!([{ "Name": "v1", "Type": "String", "Position": 1, "StartByte": 0, "EndByte": 0 }]);
    let a = s.post("ExecuteProcess", process(placed.clone(), ""));
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(cell(&s, "b", "v"), 1.0, "the one stored leaf");
    let every = "ViewExtractSkipZeroesSet('C', 'N', 0);\nViewExtractSkipCalcsSet('C', 'N', 0);";
    let a = s.post("ExecuteProcess", process(placed, every));
    assert_eq!(a.status, 204, "{}", a.text);
    assert!(cell(&s, "b", "v").as_f64().unwrap() > 4.0, "every cell of the view");
    // A run that fails answers with its error, and its log is there to read.
    let logs = || s.ok("GET", "ErrorLogFiles", Value::Null)["value"].as_array().unwrap().len();
    let before = logs();
    let a = s.post("ExecuteProcess", process(json!([]), "ProcessError;"));
    assert!(a.status >= 400 && a.body["error"]["message"].is_string(), "{} {}", a.status, a.text);
    assert_eq!(logs(), before + 1, "the failed run's log");
}

/// A process sets the order of a dimension: its elements and the
/// components of its consolidations are put in it when the procedure's
/// changes land, an element the procedure adds among them. The order is
/// kept in the dimension's properties where the database has them, so that
/// a later change of the dimension is sorted too, and an argument left
/// empty keeps what they hold; a hierarchy beside the dimension's own sets
/// nothing.
#[test]
fn a_process_puts_a_dimension_in_order() {
    let order = |s: &Server, sign_in: bool| {
        let by = |method: &str, path: &str, body: Value| match sign_in {
            true => admin(s, method, path, body).body,
            false => s.ok(method, path, body),
        };
        let run = |code: &str| {
            let r =
                by("POST", "ExecuteProcessWithReturn", json!({ "Process": { "Name": "", "PrologProcedure": code } }));
            assert_eq!(r["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{code}: {r}");
        };
        let listed = |path: &str| {
            names(&by("GET", &format!("Dimensions('Yblun')/Hierarchies('Yblun')/{path}?$select=Name"), Value::Null))
        };
        by("POST", "Dimensions", dimension("Yblun", "Tot:C n3 n1 n2", "Tot>n1 Tot>n3"));
        assert_eq!(listed("Elements"), ["Tot", "n3", "n1", "n2"]);
        run("DimensionElementInsert('Yblun', '', 'n0', 'N');\r\nDimensionSortOrder('Yblun', 'ByName', 'Descending', 'ByName', 'Ascending');");
        assert_eq!(listed("Elements"), ["n0", "n1", "n2", "n3", "Tot"]);
        assert_eq!(listed("Elements('Tot')/Components"), ["n3", "n1"]);
        // Both turned round.
        run("HierarchySortOrder('Yblun', 'Yblun', 'ByName', 'Ascending', 'ByName', 'Descending');");
        assert_eq!(listed("Elements"), ["Tot", "n3", "n2", "n1", "n0"]);
        assert_eq!(listed("Elements('Tot')/Components"), ["n1", "n3"]);
        // A hierarchy beside the dimension's own.
        by("POST", "Dimensions('Yblun')/Hierarchies", hierarchy("Yblun Side", "q2 q1", ""));
        run("HierarchySortOrder('Yblun', 'Yblun Side', 'ByName', 'Ascending', 'ByName', 'Ascending');");
        assert_eq!(listed("Elements"), ["Tot", "n3", "n2", "n1", "n0"]);
    };
    let plain = serve();
    order(&plain, false);
    let secured = serve_secured();
    order(&secured, true);
    // Where the database has the properties, they hold the order: what is added later is sorted.
    let property = |name: &str| {
        let q = format!(
            "SELECT {{[{0}].[{0}].[{name}]}} ON 0 FROM [{0}] WHERE ([{1}].[{1}].[Yblun])",
            saltydb_core::security::DIMENSION_PROPERTIES,
            saltydb_core::security::DIMENSIONS
        );
        let r = admin(&secured, "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
        r.body["Cells"][0]["Value"].clone()
    };
    let properties = ["SORTELEMENTSTYPE", "SORTELEMENTSSENSE", "SORTCOMPONENTSTYPE", "SORTCOMPONENTSSENSE"];
    assert_eq!(properties.map(property), ["ByName", "Descending", "ByName", "Ascending"]);
    let listed = |path: &str| {
        let a = admin(
            &secured,
            "GET",
            &format!("Dimensions('Yblun')/Hierarchies('Yblun')/{path}?$select=Name"),
            Value::Null,
        );
        names(&a.body)
    };
    // The components alone turned round: the elements, one of them new, in the order the properties hold.
    let turn = "DimensionElementInsert('Yblun', '', 'n25', 'N');\r\nHierarchySortOrder('Yblun', 'Yblun', 'ByName', 'Descending', '', '');";
    let r = admin(
        &secured,
        "POST",
        "ExecuteProcessWithReturn",
        json!({ "Process": { "Name": "", "PrologProcedure": turn } }),
    );
    assert_eq!(r.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{}", r.text);
    assert_eq!(listed("Elements"), ["Tot", "n3", "n25", "n2", "n1", "n0"]);
    assert_eq!(listed("Elements('Tot')/Components"), ["n3", "n1"]);
    assert_eq!(properties.map(property), ["ByName", "Descending", "ByName", "Descending"]);
    // What is added later is sorted by them.
    admin(
        &secured,
        "POST",
        "Dimensions('Yblun')/Hierarchies('Yblun')/Elements",
        json!({ "Name": "n15", "Type": "Numeric" }),
    );
    assert_eq!(listed("Elements"), ["Tot", "n3", "n25", "n2", "n15", "n1", "n0"]);
}

/// A process writes to a cell of a dimension that has no hierarchy of its
/// own name, the element named with its hierarchy: an attribute of it, and
/// a cell of a cube over it. Without the hierarchy the name is no element.
#[test]
fn a_process_writes_where_a_dimension_has_no_hierarchy_of_its_name() {
    let s = serve();
    s.ok(
        "POST",
        "Dimensions",
        json!({ "Name": "Zq Alt", "Hierarchies": [hierarchy("Zq Geo", "Fr De Eu:C", "Eu>Fr Eu>De")] }),
    );
    assert_eq!(names(&s.ok("GET", "Dimensions('Zq Alt')/Hierarchies?$select=Name", Value::Null)), ["Zq Geo"]);
    assert_eq!(element_names(&s, "Dimensions('Zq Alt')/Hierarchies('Zq Geo')/Elements"), ["Fr", "De", "Eu"]);
    s.ok(
        "POST",
        "Dimensions('Zq Alt')/Hierarchies('Zq Geo')/ElementAttributes",
        json!([{ "Name": "Zqcur", "Type": "String" }, { "Name": "Zqpop", "Type": "Numeric" }]),
    );
    s.ok("POST", "Dimensions", dimension("M", "v w", ""));
    s.ok("POST", "Cubes", cube("Zq Cube", &["Zq Alt", "M"]));
    let attributes = concat!("}ElementAttributes_", "Zq Alt");
    let (status, log) = run_unbound(
        &s,
        json!({ "Name": "", "PrologProcedure": format!(
            "CellPutS('EUR', '{attributes}', 'Zq Geo:Fr', 'Zqcur');\r\nCellPutN(9, '{attributes}', 'Zq Geo:Eu', 'Zqpop');\r\n\
             CellPutN(4, 'Zq Cube', 'Zq Geo : De', 'v');\r\nnRead = CellGetN('Zq Cube', 'Zq Geo:Eu', 'v');\r\n\
             CellPutN(nRead * 10, 'Zq Cube', 'Zq Geo:Fr', 'w');"
        ) }),
    );
    assert_eq!(status, "CompletedSuccessfully", "{log}");
    let held = |element: &str| {
        s.ok(
            "GET",
            &format!("Dimensions('Zq Alt')/Hierarchies('Zq Geo')/Elements('{element}')?$select=Attributes"),
            Value::Null,
        )["Attributes"]
            .clone()
    };
    assert_eq!(held("Fr")["Zqcur"], json!("EUR"));
    assert_eq!(held("Eu")["Zqpop"], json!(9));
    assert_eq!(
        values(
            &s,
            "SELECT {[Zq Alt].[Zq Geo].[De], [Zq Alt].[Zq Geo].[Fr], [Zq Alt].[Zq Geo].[Eu]} * {[M].[M].[v], [M].[M].[w]} ON 0 FROM [Zq Cube]"
        ),
        [json!(4), Value::Null, Value::Null, json!(40), json!(4), json!(40)]
    );
    // Another hierarchy's name, and an element that is not in the one named.
    let (status, log) = run_unbound(
        &s,
        json!({ "Name": "", "PrologProcedure": "CellPutN(1, 'Zq Cube', 'Zq Nowhere:Fr', 'v');\r\nCellPutN(1, 'Zq Cube', 'Zq Geo:ghost', 'v');" }),
    );
    assert_eq!(status, "HasMinorErrors", "{log}");
    assert!(log.contains("Zq Nowhere:Fr") && log.contains("Zq Geo:ghost"), "{log}");
}

/// In a database that takes members named without their hierarchy, a
/// process reads a view whose sets are written so, on an axis and in a
/// subset the view names: the cells the same view shows a query (5 and 7
/// of four cells, zeros kept); and makes a subset by such names. In a
/// database that takes full names only, a set kept with such names has no
/// elements for a process, as it has none for a request.
#[test]
fn a_process_reads_a_view_whose_sets_name_members_loosely() {
    let s = serve_with(|c| c.engine.mdx_strict_names = false);
    s.ok("POST", "Dimensions", dimension("Glorbix", "g1 g2 g3", ""));
    s.ok("POST", "Dimensions", dimension("Mezquob", "m1 m2 m3", ""));
    s.ok("POST", "Cubes", cube("Quobcube", &["Glorbix", "Mezquob"]));
    let write = |g: &str, m: &str, v: i64| {
        s.ok(
            "POST",
            &format!("Cubes('Quobcube')/{SCHEMA_ALIAS}.Update"),
            json!({ "Cells": [{ "Tuple": [g, m] }], "Value": v }),
        );
    };
    write("g1", "m1", 5);
    write("g2", "m2", 7);
    s.ok(
        "POST",
        "Dimensions('Mezquob')/Hierarchies('Mezquob')/Subsets",
        json!({ "Name": "Quobpair", "Expression": "{[Mezquob].[m1], [Mezquob].[m2]}" }),
    );
    s.ok(
        "POST",
        "Cubes('Quobcube')/Views",
        json!({ "@odata.type": concat!("#", type_namespace!(), ".NativeView"), "Name": "Quobview",
            "Columns": [{ "Subset": { "Hierarchy@odata.bind": "Dimensions('Glorbix')/Hierarchies('Glorbix')", "Expression": "{[Glorbix].[g1], [Glorbix].[g2]}" } }],
            "Rows": [{ "Subset@odata.bind": "Dimensions('Mezquob')/Hierarchies('Mezquob')/Subsets('Quobpair')" }], "Titles": [] }),
    );
    let shown = s.ok(
        "POST",
        &format!("Cubes('Quobcube')/Views('Quobview')/{SCHEMA_ALIAS}.Execute?$expand=Cells($select=Value)"),
        json!({}),
    );
    let shown: Vec<Value> = shown["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
    assert_eq!(shown, [json!(5), Value::Null, Value::Null, json!(7)]);
    let (status, log) = run_unbound(
        &s,
        json!({ "Name": "",
            "PrologProcedure": "ViewExtractSkipZeroesSet('Quobcube', 'Quobview', 0);\r\nnSum = 0;\r\nnCount = 0;",
            "DataProcedure": "nSum = nSum + vN;\r\nnCount = nCount + 1;",
            "EpilogProcedure": "CellPutN(nSum, 'Quobcube', 'g3', 'm1');\r\nCellPutN(nCount, 'Quobcube', 'g3', 'm2');",
            "DataSource": { "Type": "View", "dataSourceNameForServer": "Quobcube", "view": "Quobview" },
            "Variables": [{ "Name": "vG", "Type": "String", "Position": 1, "StartByte": 0, "EndByte": 0 },
                { "Name": "vM", "Type": "String", "Position": 2, "StartByte": 0, "EndByte": 0 },
                { "Name": "vN", "Type": "Numeric", "Position": 3, "StartByte": 0, "EndByte": 0 }] }),
    );
    assert_eq!(status, "CompletedSuccessfully", "{log}");
    assert_eq!(
        values(&s, "SELECT {[Mezquob].[Mezquob].[m1], [Mezquob].[Mezquob].[m2]} ON 0 FROM [Quobcube] WHERE ([Glorbix].[Glorbix].[g3])"),
        [json!(12), json!(4)]
    );
    // A process gives sets by such names too, as a request does: for a subset of a dimension it names,
    // for one whose dimension the set tells, and for a subset that is there (3 and 1 elements).
    let code = [
        "SubsetCreateByMDX('Quobmade', '{[Glorbix].[g2], [Glorbix].[g3]}', 'Glorbix');",
        "SubsetCreateByMDX('Quobfree', '{[Glorbix].[g1], [Glorbix].[g2], [Glorbix].[g3]}');",
        "SubsetMDXSet('Glorbix', 'Quobmade', '{[Glorbix].[g3]}');",
        "CellPutN(SubsetGetSize('Glorbix', 'Quobfree') * 10 + SubsetGetSize('Glorbix', 'Quobmade'), 'Quobcube', 'g3', 'm3');",
    ];
    let (status, log) = run_unbound(&s, json!({ "Name": "", "PrologProcedure": code.join("\r\n") }));
    assert_eq!(status, "CompletedSuccessfully", "{log}");
    assert_eq!(
        values(&s, "SELECT {[Mezquob].[Mezquob].[m3]} ON 0 FROM [Quobcube] WHERE ([Glorbix].[Glorbix].[g3])"),
        [json!(31)]
    );
    // Where the database takes full names only, such a set is to a process what it is to a request: of no elements.
    let strict = serve();
    strict.ok("POST", "Dimensions", dimension("Glorbix", "g1 g2 g3", ""));
    let subsets = "Dimensions('Glorbix')/Hierarchies('Glorbix')/Subsets";
    strict.ok("POST", subsets, json!({ "Name": "Quobpair", "Expression": "{[Glorbix].[g1], [Glorbix].[g2]}" }));
    assert_eq!(element_names(&strict, &format!("{subsets}('Quobpair')/Elements")), Vec::<String>::new());
    let (status, log) = run_unbound(
        &strict,
        json!({ "Name": "", "PrologProcedure": "IF(SubsetGetSize('Glorbix', 'Quobpair') <> 0);\r\nProcessError;\r\nENDIF;" }),
    );
    assert_eq!(status, "CompletedSuccessfully", "{log}");
}
