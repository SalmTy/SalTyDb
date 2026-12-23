//! More requests as clients written for the reference server send them
//! (see `client_calls`): what a session's client calls itself, two facts
//! of the configuration, the event log asked for as a function, a filter
//! over the elements of a change and one that asks for a type, a subset
//! saved under a name, a member's ancestors, a cube's measures and time
//! dimension set, and a cell of a cellset updated by its place. Expected
//! values are worked out by hand.

use saltydb_server::compat::{SCHEMA_ALIAS, SESSION_CONTEXT_HEADER};
use saltydb_server::type_namespace;

use crate::*;

/// What a client names itself when it signs in is the `Context` of the
/// session it opens: for itself and in the list of sessions; a session
/// whose client said nothing has none; a later request does not rename a
/// session; no more than 256 characters are kept.
#[test]
fn a_session_shows_what_its_client_calls_itself() {
    let s = serve_secured();
    let auth = basic("Admin", ADMIN_PASSWORD);
    let sign_in = |context: Option<&str>| {
        let mut headers = vec![("Authorization", auth.as_str())];
        headers.extend(context.map(|c| (SESSION_CONTEXT_HEADER, c)));
        let a = s.send("GET", "ActiveSession", &headers, &Value::Null);
        assert_eq!(a.status, 200, "{}", a.text);
        let cookie = a.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
        (a.body["ID"].as_u64().unwrap(), cookie, a.body["Context"].clone())
    };
    let (desk, desk_cookie, shown) = sign_in(Some("Quillon Desk"));
    assert_eq!(shown, json!("Quillon Desk"));
    let (silent, _, shown) = sign_in(None);
    assert_eq!(shown, json!(""));
    let long = "x".repeat(300);
    let (wordy, _, shown) = sign_in(Some(&long));
    assert_eq!(shown, json!("x".repeat(256)));
    // A request of the session that names another client leaves it as it is.
    let a = s.send(
        "GET",
        "Sessions?$select=ID,Context",
        &[("Cookie", &desk_cookie), (SESSION_CONTEXT_HEADER, "Other")],
        &Value::Null,
    );
    assert_eq!(a.status, 200, "{}", a.text);
    let context = |id: u64| {
        a.body["value"].as_array().unwrap().iter().find(|x| x["ID"] == json!(id)).map(|x| x["Context"].clone())
    };
    assert_eq!(context(desk), Some(json!("Quillon Desk")), "{}", a.text);
    assert_eq!(context(silent), Some(json!("")), "{}", a.text);
    assert_eq!(context(wordy), Some(json!("x".repeat(256))), "{}", a.text);
}

/// `Configuration` says there is no admin host, to anyone, and where the
/// database's data is, to operations administrators alone.
#[test]
fn the_configuration_names_the_data_folder_to_operators_alone() {
    let s = guarded();
    let a = admin(&s, "GET", "Configuration", Value::Null);
    assert_eq!(a.body["AdminHost"], json!(""), "{}", a.text);
    let folder = a.body["DataBaseDirectory"].as_str().unwrap_or_else(|| panic!("{}", a.text)).to_string();
    assert!(std::path::Path::new(&folder).starts_with(s.dir.path()), "{folder}");
    assert_eq!(admin(&s, "GET", "Configuration/AdminHost/$value", Value::Null).text, "");
    assert_eq!(admin(&s, "GET", "Configuration/DataBaseDirectory/$value", Value::Null).text, folder);
    // Another user: no admin host either, and no folder.
    let a = s.by("u1", "GET", "Configuration", Value::Null);
    assert_eq!((a.status, &a.body["AdminHost"]), (200, &json!("")), "{}", a.text);
    assert!(a.body.as_object().unwrap().get("DataBaseDirectory").is_none(), "{}", a.text);
    assert_eq!(s.by("u1", "GET", "Configuration/DataBaseDirectory/$value", Value::Null).status, 404);
    assert!(!s.by("u1", "GET", "Configuration?$select=ServerName", Value::Null).text.contains(&folder));
}

/// `MessageLog()` is the event log's entries, filtered, ordered and paged
/// as `MessageLogEntries` is (an order by a text, as one client writes it,
/// leaves them as they are).
#[test]
fn the_event_log_is_asked_for_as_a_function() {
    let s = serve();
    let entries = s.ok("GET", "MessageLogEntries", Value::Null);
    let a = s.get("MessageLog()");
    assert_eq!(a.status, 200, "{}", a.text);
    assert!(a.body["@odata.context"].as_str().unwrap().ends_with("$metadata#MessageLogEntries"), "{}", a.text);
    assert!(a.body["value"].is_array());
    assert!(a.body["value"].as_array().map(Vec::len) >= entries["value"].as_array().map(Vec::len));
    let a = s.get("MessageLog()?$orderby='TimeStamp'&$filter=Logger eq 'no.such' and contains(Message, 'Quillon')");
    assert_eq!((a.status, &a.body["value"]), (200, &json!([])), "{}", a.text);
    // (With a key it is no function, and no resource.)
    assert_eq!(s.get("MessageLog('x')").status, 404);
    assert_eq!(s.post("MessageLog()", json!({})).status, 405);
}

/// A lambda over the element names of a change: `Tuple/any(e: e eq 'b')`
/// finds the changes of cells at `b`, and `all` those of nothing but.
#[test]
fn a_filter_ranges_over_the_elements_of_a_change() {
    let s = serve();
    small(&s);
    put(&s, "a", "v", 1);
    put(&s, "b", "v", 2);
    put(&s, "b", "w", 3);
    let found = |filter: &str| -> Vec<Value> {
        let a = s.get(&format!("TransactionLogEntries?$filter=Cube eq 'C' and {filter}"));
        assert_eq!(a.status, 200, "{filter}: {}", a.text);
        a.body["value"].as_array().unwrap().iter().map(|e| e["NewValue"].clone()).collect()
    };
    assert_eq!(found("Tuple/any(e: e eq 'b')"), [json!(2), json!(3)]);
    assert_eq!(found("Tuple/any(e: e eq 'a' or e eq 'w')"), [json!(1), json!(3)]);
    assert_eq!(found("Tuple/any(e: e eq 'ghost')"), Vec::<Value>::new());
    assert_eq!(found("Tuple/all(e: e ne 'v')"), [json!(3)]);
    assert_eq!(found("Tuple/any(e: startswith(e, 'w') and User ne '')"), [json!(3)]);
    // What is no list is refused as before.
    assert_eq!(s.get("TransactionLogEntries?$filter=Cube/any(e: e eq 'C')").status, 400);
    assert_eq!(s.get("TransactionLogEntries?$filter=Tuple/any(e: e/Name eq 'b')").status, 400);
}

/// `isof(value, type)` says what kind of value a property holds: the
/// chores that pass a text holding some letters are found, a number with
/// those digits is not.
#[test]
fn a_filter_asks_what_kind_of_value_a_parameter_is() {
    let s = serve();
    s.ok(
        "POST",
        "Processes",
        json!({ "Name": "P", "PrologProcedure": "x = 1;", "Parameters": [
            { "Name": "pText", "Type": "String", "Value": "" }, { "Name": "pCount", "Type": "Numeric", "Value": 0 }] }),
    );
    let chore = |name: &str, text: &str, count: u32| {
        json!({ "Name": name, "StartTime": "2031-01-01T00:00:00Z", "Frequency": "P1DT00H00M00S", "Active": false,
            "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('P')",
                "Parameters": [{ "Name": "pText", "Value": text }, { "Name": "pCount", "Value": count }] }] })
    };
    s.ok("POST", "Chores", chore("Texts", "Wibble 12", 7));
    s.ok("POST", "Chores", chore("Counts", "other", 12));
    let found = |filter: &str| {
        let a = s.get(&format!(
            "Chores?$filter={filter}&$expand=Tasks($expand=*,Process($select=Name),Chore($select=Name))"
        ));
        assert_eq!(a.status, 200, "{filter}: {}", a.text);
        names(&a.body)
    };
    let passes = |part: &str| {
        format!("Tasks/any(t: t/Parameters/any(p: isof(p/Value, Edm.String) and contains(tolower(p/Value), '{part}')))")
    };
    assert_eq!(found(&passes("wibble")), ["Texts"]);
    assert_eq!(found(&passes("12")), ["Texts"]);
    assert_eq!(found(&passes("ghost")), Vec::<String>::new());
    assert_eq!(found("Tasks/any(t: t/Parameters/any(p: isof(p/Value, Edm.Double) and p/Value eq 12))"), ["Counts"]);
    assert_eq!(found("Tasks/any(t: t/Parameters/any(p: isof(p/Value, Edm.Boolean)))"), Vec::<String>::new());
    // Each kind alone, by the parameter it is asked of: a text is no
    // number and a number no text. (The cases above find the same chores
    // whatever is answered for a text: the lower case of a number is null.)
    let kind = |name: &str, kind: &str| {
        let mut found =
            found(&format!("Tasks/any(t: t/Parameters/any(p: p/Name eq '{name}' and isof(p/Value, {kind})))"));
        found.sort();
        found
    };
    assert_eq!(kind("pText", "Edm.String"), ["Counts", "Texts"]);
    assert_eq!(kind("pCount", "Edm.String"), Vec::<String>::new());
    assert_eq!(kind("pCount", "Edm.Double"), ["Counts", "Texts"]);
    assert_eq!(kind("pText", "Edm.Double"), Vec::<String>::new());
    assert_eq!(kind("pCount", "Edm.Int32"), ["Counts", "Texts"]);
    assert_eq!(kind("pText", "Edm.Int32"), Vec::<String>::new());
    // Its arguments are counted, and a type it does not know is refused.
    for bad in ["isof()", "isof(Name, Edm.String, 1)", "isof(Name, 'Edm.String')", "isof(Name, Edm.Ghost)"] {
        assert_eq!(s.get(&format!("Chores?$filter={bad}&$expand=Tasks")).status, 400, "{bad}");
    }
}

/// `isof(type)` says what kind of view a view is, and a native view's
/// axes are read through its type in a filter: the native views that have
/// a subset on an axis are found as a client looks for them, cube by cube.
#[test]
fn the_native_views_that_use_a_subset_are_found() {
    let s = serve();
    small(&s);
    let subsets = "Dimensions('A')/Hierarchies('A')/Subsets";
    s.ok(
        "POST",
        subsets,
        json!({ "Name": "Low Pair", "Elements@odata.bind": ["Dimensions('A')/Hierarchies('A')/Elements('a')"] }),
    );
    let named = |d: &str, subset: &str| json!({ "Subset@odata.bind": format!("Dimensions('{d}')/Hierarchies('{d}')/Subsets('{subset}')") });
    let listed = |d: &str, e: &str| json!({ "Subset": { "Hierarchy@odata.bind": format!("Dimensions('{d}')/Hierarchies('{d}')"), "Elements@odata.bind": [format!("Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')")] } });
    let native = |name: &str, columns: Value, rows: Value| json!({ "@odata.type": concat!("#", type_namespace!(), ".NativeView"), "Name": name, "Columns": [columns], "Rows": [rows], "Titles": [] });
    s.ok("POST", "Cubes('C')/Views", native("By Subset", listed("M", "v"), named("A", "Low Pair")));
    s.ok("POST", "Cubes('C')/Views", native("Across", named("A", "Low Pair"), listed("M", "v")));
    s.ok("POST", "Cubes('C')/Views", native("By List", listed("M", "v"), listed("A", "a")));
    let query = "SELECT {[A].[A].[a]} ON 0, {[M].[M].[v]} ON 1 FROM [C]";
    s.ok(
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": concat!("#", type_namespace!(), ".MDXView"), "Name": "Asked", "MDX": query }),
    );
    let views = |filter: &str| -> Vec<String> {
        let a = s.get(&format!("Cubes?$select=Name&$filter=Name eq 'C'&$expand=Views($select=Name;$filter={filter})"));
        assert_eq!(a.status, 200, "{filter}: {}", a.text);
        let mut found = names(&a.body["value"][0]["Views"].clone().pipe(|v| json!({ "value": v })));
        found.sort();
        found
    };
    let t = SCHEMA_ALIAS;
    assert_eq!(views(&format!("isof({t}.NativeView)")), ["Across", "By List", "By Subset"]);
    assert_eq!(views(&format!("isof({t}.MDXView)")), ["Asked"]);
    assert_eq!(views(&format!("isof({t}.View)")), ["Across", "Asked", "By List", "By Subset"]);
    assert_eq!(views(&format!("isof({t}.Cube)")), Vec::<String>::new());
    // As the client writes it (its spaces and brackets too).
    let on = |axis: &str, subset: &str, dimension: &str| {
        format!(
            "({t}.NativeView/{axis}/any (r: replace(tolower(r/Subset/Name), ' ', '') eq '{subset}' \
             and replace(tolower(r/Subset/Hierarchy/Dimension/Name), ' ', '') eq '{dimension}'))"
        )
    };
    let uses = |subset: &str, dimension: &str| {
        format!(
            "isof({t}.NativeView) and({}or{} or{})",
            on("Rows", subset, dimension),
            on("Columns", subset, dimension),
            on("Titles", subset, dimension)
        )
    };
    assert_eq!(views(&uses("lowpair", "a")), ["Across", "By Subset"]);
    assert_eq!(views(&format!("isof({t}.NativeView) and {}", on("Rows", "lowpair", "a"))), ["By Subset"]);
    assert_eq!(views(&uses("lowpair", "m")), Vec::<String>::new());
    assert_eq!(views(&uses("ghost", "a")), Vec::<String>::new());
    // A path read through a type has no value on what is not of the type:
    // a view of the other kind with the name is not found by it, nor a
    // cube by a view's type. (The type was left out of the path: the MDX
    // view was found as a native one, and the cube as a view.)
    assert_eq!(views(&format!("{t}.NativeView/Name eq 'Across'")), ["Across"]);
    assert_eq!(views(&format!("{t}.MDXView/Name eq 'Across'")), Vec::<String>::new());
    assert_eq!(views(&format!("{t}.MDXView/Name eq 'Asked'")), ["Asked"]);
    assert_eq!(views(&format!("{t}.NativeView/Name eq 'Asked'")), Vec::<String>::new());
    assert_eq!(views(&format!("{t}.View/Name eq 'Asked'")), ["Asked"]);
    assert_eq!(views(&format!("{t}.NativeView/Name eq null")), ["Asked"]);
    // (Nothing to range over: no one of them, and all of none.)
    assert_eq!(views(&format!("{t}.MDXView/Rows/any()")), Vec::<String>::new());
    assert_eq!(views(&format!("not {t}.MDXView/Rows/any()")), ["Across", "Asked", "By List", "By Subset"]);
    let a = s.get(&format!("Cubes?$select=Name&$filter={t}.NativeView/Name eq 'C'"));
    assert_eq!((a.status, names(&a.body)), (200, Vec::<String>::new()), "{}", a.text);
    let a = s.get(&format!("Cubes?$select=Name&$filter={t}.Cube/Name eq 'C'"));
    assert_eq!((a.status, names(&a.body)), (200, vec!["C".to_string()]), "{}", a.text);
    // With the subsets of the axes expanded through the type, as the client reads them.
    let a = s.get(&format!(
        "Cubes?$select=Name&$expand=Views($filter={};$expand={t}.NativeView/Rows/Subset($select=Name;$expand=Hierarchy($select=Name)))",
        on("Rows", "lowpair", "a")
    ));
    assert_eq!(a.status, 200, "{}", a.text);
    let c = a.body["value"].as_array().unwrap().iter().find(|c| c["Name"] == "C").unwrap();
    assert_eq!(c["Views"][0]["Rows"][0]["Subset"]["Name"], json!("Low Pair"), "{}", a.text);
    assert_eq!(c["Views"][0]["Rows"][0]["Subset"]["Hierarchy"]["Name"], json!("A"), "{}", a.text);
}

/// A way to hand a value to a closure in a chain.
trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl Pipe for Value {}

/// `SaveAs` keeps a subset under a name: with `MakeStatic` what its
/// expression gives now, as a list that no longer follows the dimension;
/// among the public subsets or the caller's own; over one already there.
#[test]
fn a_subset_is_saved_under_a_name() {
    let s = serve();
    small(&s);
    let h = "Dimensions('A')/Hierarchies('A')";
    // (Every element but the total: one made later is of it too.)
    let leaves = "{Except({[A].[A].Members}, {[A].[A].[Tot]})}";
    let save = |from: &str, body: Value| s.post(&format!("{h}/{from}/{SCHEMA_ALIAS}.SaveAs"), body);
    let read = |subset: &str| {
        let v =
            s.ok("GET", &format!("{h}/{subset}?$select=Name,Expression&$expand=Elements($select=Name)"), Value::Null);
        (v["Expression"].clone(), names(&json!({ "value": v["Elements"] })))
    };
    for (collection, private) in [("Subsets", false), ("PrivateSubsets", true)] {
        s.ok("POST", &format!("{h}/{collection}"), json!({ "Name": "Leaves", "Expression": leaves }));
        // Under its own name: the same subset, now a list.
        let a = save(
            &format!("{collection}('Leaves')"),
            json!({ "Name": "Leaves", "MakePrivate": private, "MakeStatic": true }),
        );
        assert_eq!(a.status, 201, "{}", a.text);
        assert_eq!(a.body["Name"], json!("Leaves"), "{}", a.text);
        s.ok("POST", &format!("{h}/Elements"), json!({ "Name": format!("late {collection}"), "Type": "Numeric" }));
        let (expression, members) = read(&format!("{collection}('Leaves')"));
        assert!(expression.is_null() || expression == json!(""), "{expression}");
        assert_eq!(members[..3], ["a", "b", "c"], "{members:?}");
        assert!(!members.iter().any(|m| m == &format!("late {collection}")), "{members:?}");
    }
    // Under another name, as it is: the copy follows its expression, the first stays.
    s.ok("POST", &format!("{h}/Subsets"), json!({ "Name": "Moving", "Expression": leaves }));
    let a = save("Subsets('Moving')", json!({ "Name": "Copy" }));
    assert_eq!(a.status, 201, "{}", a.text);
    assert_eq!(read("Subsets('Copy')").0, json!(leaves));
    assert_eq!(read("Subsets('Moving')").0, json!(leaves));
    // A public one kept as the caller's own; over one already there.
    let a = save("Subsets('Leaves')", json!({ "Name": "Copy", "MakePrivate": true }));
    assert_eq!(a.status, 201, "{}", a.text);
    assert_eq!(read("PrivateSubsets('Copy')").1[..3], ["a", "b", "c"]);
    assert_eq!(read("Subsets('Copy')").0, json!(leaves));
    let a = save("Subsets('Leaves')", json!({ "Name": "Copy" }));
    assert_eq!(a.status, 201, "{}", a.text);
    assert!(read("Subsets('Copy')").0.as_str().unwrap_or("").is_empty());
    // What it does not take is refused, and nothing is made.
    for bad in
        [json!({ "Name": "Bad", "MakeStatic": "yes" }), json!({ "Name": "Bad", "Elements": [] }), json!({ "Name": "" })]
    {
        assert_eq!(save("Subsets('Leaves')", bad.clone()).status, 400, "{bad}");
    }
    assert_eq!(s.get(&format!("{h}/Subsets('Bad')")).status, 404);
    assert_eq!(save("Subsets('Ghost')", json!({ "Name": "x" })).status, 404);
}

/// `member.Ancestors`: the member's ancestors, the nearest first; of a
/// root, none.
#[test]
fn a_members_ancestors_are_listed_from_the_nearest() {
    let s = serve();
    s.ok(
        "POST",
        "Dimensions",
        dimension("Vandrel", "Top:C Mid:C Side:C low other", "Top>Mid Mid>low Side>low Top>other"),
    );
    let set = |mdx: &str| {
        let a = s.post("ExecuteMDXSetExpression?$expand=Tuples($expand=Members($select=Name))", json!({ "MDX": mdx }));
        assert_eq!(a.status, 201, "{mdx}: {}", a.text);
        let tuples = a.body["Tuples"].as_array().unwrap();
        tuples.iter().map(|t| t["Members"][0]["Name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(set("{[Vandrel].[Vandrel].[low].ANCESTORS}"), ["Mid", "Top"]);
    assert_eq!(set("{[Vandrel].[Vandrel].[other].Ancestors}"), ["Top"]);
    assert_eq!(set("{[Vandrel].[Vandrel].[Top].Ancestors}"), Vec::<String>::new());
    // (The function of two arguments is as it was.)
    assert_eq!(set("{Ancestors([Vandrel].[Vandrel].[low], 1)}"), ["Mid"]);
}

/// A cube is told which of its dimensions holds its measures, and which
/// its time, by a reference; a dimension that is not the cube's is
/// refused, and so is the change where cubes have no properties (where
/// users do not sign in).
#[test]
fn a_cube_is_told_its_measures_and_time_dimension() {
    let s = guarded();
    let dimension_of =
        |property: &str| s.by("Admin", "GET", &format!("Cubes('C')/{property}?$select=Name"), Value::Null);
    let patch = |body: Value| s.by("Admin", "PATCH", "Cubes('C')", body);
    assert_eq!(dimension_of("MeasuresDimension").body["Name"], json!("M"));
    assert_eq!(dimension_of("TimeDimension").status, 204);
    let a = patch(json!({ "MeasuresDimension@odata.bind": "Dimensions('a')" }));
    assert_eq!(a.status, 200, "{}", a.text);
    assert_eq!(dimension_of("MeasuresDimension").body["Name"], json!("A"));
    assert_eq!(dimension_of("TimeDimension").status, 204);
    let a = patch(json!({ "TimeDimension@odata.bind": "Dimensions('M')" }));
    assert_eq!(a.status, 200, "{}", a.text);
    assert_eq!(dimension_of("TimeDimension").body["Name"], json!("M"));
    assert_eq!(dimension_of("MeasuresDimension").body["Name"], json!("A"));
    admin(&s, "POST", "Dimensions", dimension("Elsewhere", "x", ""));
    for bad in [json!("Dimensions('Elsewhere')"), json!("Dimensions('Ghost')"), json!("Cubes('C')"), json!(7)] {
        let a = patch(json!({ "TimeDimension@odata.bind": bad }));
        assert_eq!(a.status, 400, "{bad}: {}", a.text);
    }
    assert_eq!(dimension_of("TimeDimension").body["Name"], json!("M"));
    // Who may not change the cube changes neither.
    assert!(s.by("u1", "PATCH", "Cubes('C')", json!({ "TimeDimension@odata.bind": "Dimensions('A')" })).status >= 400);
    assert_eq!(dimension_of("TimeDimension").body["Name"], json!("M"));
    // Where cubes have no properties it is said so.
    let s = serve();
    small(&s);
    let a = s.patch("Cubes('C')", json!({ "MeasuresDimension@odata.bind": "Dimensions('A')" }));
    assert_eq!(a.status, 400, "{}", a.text);
    assert!(a.text.contains("where users sign in"), "{}", a.text);
    assert_eq!(s.ok("GET", "Cubes('C')/MeasuresDimension?$select=Name", Value::Null)["Name"], json!("M"));
}

/// The update action of a cellset writes to the cell at a place of it: a
/// value, a spread, and a spread in the proportions of a reference cell
/// (30 over the leaves of `Tot` at `w` as 5 : 7 at `v`: 12.5 and 17.5).
#[test]
fn a_cell_of_a_cellset_is_updated_by_its_place() {
    let s = serve();
    small(&s);
    put(&s, "a", "v", 5);
    put(&s, "b", "v", 7);
    let cellset = |mdx: &str| s.ok("POST", "ExecuteMDX", json!({ "MDX": mdx }))["ID"].as_str().unwrap().to_string();
    let update = |id: &str, body: Value| s.post(&format!("Cellsets('{id}')/{SCHEMA_ALIAS}.Update"), body);
    let leaves =
        || values(&s, "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[A].[A].[a], [A].[A].[b], [A].[A].[c]} ON 1 FROM [C]");
    let element = |d: &str, e: &str| format!("Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')");
    // (As a client asks: one cell, each member a set of its own.)
    let total_w = cellset("SELECT {[A].[A].[Tot]}*{[M].[M].[w]} ON 0 FROM [C]");
    let a = update(
        &total_w,
        json!({ "BeginOrdinal": 0, "Value": "RP30", "ReferenceCube@odata.bind": "Cubes('C')",
            "ReferenceCell@odata.bind": [element("A", "Tot"), element("M", "v")] }),
    );
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(leaves(), [json!(5), json!(12.5), json!(7), json!(17.5), Value::Null, Value::Null]);
    // A clear, the target named as the reference (as the client sends it).
    let a = update(
        &total_w,
        json!({ "BeginOrdinal": 0, "Value": "C", "ReferenceCell@odata.bind": [element("A", "Tot"), element("M", "w")] }),
    );
    assert_eq!(a.status, 204, "{}", a.text);
    assert_eq!(leaves(), [json!(5), Value::Null, json!(7), Value::Null, Value::Null, Value::Null]);
    // A plain value at another place than the first.
    let grid = cellset("SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[A].[A].[a], [A].[A].[c]} ON 1 FROM [C]");
    assert_eq!(update(&grid, json!({ "BeginOrdinal": 3, "Value": 9 })).status, 204);
    assert_eq!(leaves(), [json!(5), Value::Null, json!(7), Value::Null, Value::Null, json!(9)]);
    // Refused, and nothing written: no such place, no value, what it does not take, a reference that is no cell.
    for bad in [
        json!({ "BeginOrdinal": 4, "Value": 1 }),
        json!({ "BeginOrdinal": 0 }),
        json!({ "BeginOrdinal": "0", "Value": 1 }),
        json!({ "BeginOrdinal": 0, "Value": 1, "Ordinal": 0 }),
        json!({ "BeginOrdinal": 0, "Value": "RP5", "ReferenceCell@odata.bind": [element("A", "ghost"), element("M", "v")] }),
    ] {
        let a = update(&grid, bad.clone());
        assert!(a.status == 400 || a.status == 404, "{bad}: {} {}", a.status, a.text);
    }
    assert_eq!(leaves(), [json!(5), Value::Null, json!(7), Value::Null, Value::Null, json!(9)]);
    assert_eq!(update("ghost", json!({ "BeginOrdinal": 0, "Value": 1 })).status, 404);
}
