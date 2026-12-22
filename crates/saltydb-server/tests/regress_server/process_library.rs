//! Forms of the process language that libraries of processes written for
//! the reference server use: a colon between two values, the number of a
//! dimension's levels, a subset made of all elements as a value, and a
//! number where the functions that write an attribute take a language.
//! Expected values are worked out by hand.

use saltydb_server::compat::SCHEMA_ALIAS;

use crate::*;

/// Runs a process sent with the request; its status and its error log.
fn run(s: &Server, prolog: &str) -> (String, String) {
    let process = json!({ "Name": "", "PrologProcedure": prolog });
    let r = s.ok("POST", "ExecuteProcessWithReturn?$expand=*", json!({ "Process": process }));
    let log = match r["ErrorLogFile"]["Filename"].as_str() {
        Some(file) => s.get(&format!("ErrorLogFiles('{file}')/Content")).text,
        None => String::new(),
    };
    (r["ProcessExecuteStatusCode"].as_str().unwrap_or_else(|| panic!("{r}")).to_string(), log)
}

/// The errors of a process's code as the compiler tells them.
fn compiled(s: &Server, name: &str, prolog: &str) -> Vec<String> {
    s.ok("POST", "Processes", json!({ "Name": name, "PrologProcedure": prolog }));
    let r = s.ok("POST", &format!("Processes('{name}')/{SCHEMA_ALIAS}.Compile"), Value::Null);
    r["value"].as_array().unwrap().iter().map(|e| e["Message"].as_str().unwrap_or_default().to_string()).collect()
}

/// `Wessin`: a total over two of its three leaves, and a flat hierarchy beside it.
fn wessin(s: &Server) {
    s.ok("POST", "Dimensions", dimension("Wessin", "Tot:C w1 w2 w3", "Tot>w1 Tot>w2"));
    s.ok("POST", "Dimensions('Wessin')/Hierarchies", hierarchy("Wessin Side", "k1 k2", ""));
}

const FAILS_UNLESS: &str = "IF(nOk = 0);\r\n  ProcessError;\r\nENDIF;";

/// A colon between two texts is the two with the colon between them (a
/// hierarchy and an element of it, each in a variable): it binds as the
/// bar does, and a number on either side is no text.
#[test]
fn a_colon_joins_a_hierarchy_and_an_element() {
    let s = serve();
    wessin(&s);
    let code = format!(
        "sHier = 'Wessin Side';\r\nsElem = 'k2';\r\nsBoth = sHier:sElem;\r\nsLong = 'a' | sHier:sElem | 'z';\r\n\
         nOk = IF(sBoth @= 'Wessin Side:k2' & sLong @= 'aWessin Side:k2z' & 'x':'y' @= 'x:y', 1, 0);\r\n{FAILS_UNLESS}\r\n\
         nOk = IF(DNLEV('Wessin':sHier) = 1 & ElementIndex('Wessin', sHier, sElem) = 2, 1, 0);\r\n{FAILS_UNLESS}"
    );
    assert_eq!(run(&s, &code), ("CompletedSuccessfully".to_string(), String::new()));
    // A number on a side of it is refused where the code is compiled.
    for (name, bad) in [("Wessin Left", "sBoth = 1:'k1';"), ("Wessin Right", "sBoth = 'k1':2;")] {
        let errors = compiled(&s, name, bad);
        assert!(errors.len() == 1 && errors[0].contains("invalid string expression"), "{bad}: {errors:?}");
    }
    assert_eq!(compiled(&s, "Wessin Both", "sBoth = 'Wessin':'Wessin Side';"), Vec::<String>::new());
}

/// `DNLEV` is the number of levels of a dimension's hierarchy: two where a
/// total stands over leaves, one of a flat hierarchy named after a colon,
/// none of a dimension that is not there.
#[test]
fn the_levels_of_a_dimension_are_counted() {
    let s = serve();
    wessin(&s);
    let code = format!(
        "nOk = IF(DNLEV('Wessin') = 2 & DnLev('Wessin:Wessin Side') = 1 & DNLEV('Wessin Nowhere') = 0, 1, 0);\r\n{FAILS_UNLESS}"
    );
    assert_eq!(run(&s, &code), ("CompletedSuccessfully".to_string(), String::new()));
    // One more level above the total.
    let code = format!(
        "DimensionElementInsertDirect('Wessin', '', 'Top', 'C');\r\nDimensionElementComponentAddDirect('Wessin', 'Top', 'Tot', 1);\r\n\
         nOk = IF(DNLEV('Wessin') = 3, 1, 0);\r\n{FAILS_UNLESS}"
    );
    assert_eq!(run(&s, &code), ("CompletedSuccessfully".to_string(), String::new()));
}

/// `Expand` finds a variable whose name is written with spaces in it (a
/// name made of a stem and a number): the name as written first, and else
/// without its spaces. A name that is no variable either way aborts the run.
#[test]
fn expand_finds_a_variable_named_with_spaces() {
    let s = serve();
    let code = format!(
        "nPlace1 = 7;\r\nnPlace2 = 9;\r\nsWord = 'ab';\r\nsName = 'nPlace ' | NumberToString(2);\r\n\
         sTwo = Expand('%' | sName | '%');\r\nsOne = Expand('% nPlace 1 %');\r\n\
         nOk = IF(StringToNumber(Trim(sTwo)) = 9 & StringToNumber(Trim(sOne)) = 7 & Expand('[% sWord %|%sWord%]') @= '[ab|ab]', 1, 0);\r\n{FAILS_UNLESS}"
    );
    assert_eq!(run(&s, &code), ("CompletedSuccessfully".to_string(), String::new()));
    let (status, log) = run(&s, "nPlace1 = 7;\r\nsNone = Expand('%nPlace 3%');");
    assert!(status == "Aborted" && log.contains("\"nPlace 3\" not found"), "{status} {log}");
}

/// Making a subset of all elements is also a value: 1 where it was done,
/// with the subset changed as by the statement.
#[test]
fn a_subset_made_of_all_elements_tells_that_it_was() {
    let s = serve();
    wessin(&s);
    let subsets = "Dimensions('Wessin')/Hierarchies('Wessin')/Subsets";
    s.ok("POST", subsets, json!({ "Name": "Wessin Pick", "Elements@odata.bind": ["Dimensions('Wessin')/Hierarchies('Wessin')/Elements('w2')"] }));
    let picked =
        |s: &Server| names(&s.ok("GET", &format!("{subsets}('Wessin Pick')/Elements?$select=Name"), Value::Null));
    assert_eq!(picked(&s), ["w2"]);
    let code = format!(
        "nOk = 0;\r\nIF(SubsetIsAllSet('Wessin', 'Wessin Pick', 1) = 1);\r\n  nOk = 1;\r\nENDIF;\r\n{FAILS_UNLESS}\r\n\
         nOk = HierarchySubsetIsAllSet('Wessin', 'Wessin', 'Wessin Pick', 1);\r\n{FAILS_UNLESS}"
    );
    assert_eq!(run(&s, &code), ("CompletedSuccessfully".to_string(), String::new()));
    assert_eq!(picked(&s), ["Tot", "w1", "w2", "w3"]);
    // As a statement it is what it was.
    assert_eq!(run(&s, "SubsetIsAllSet('Wessin', 'Wessin Pick', 0);").0, "CompletedSuccessfully");
    // Of a subset that is not there it has no value: the statement fails.
    let (status, log) = run(&s, "nOk = SubsetIsAllSet('Wessin', 'Wessin Nothing', 1);");
    assert_ne!(status, "CompletedSuccessfully", "{log}");
}

/// The functions that write an attribute take a number where they take a
/// language, and after it: the attribute is written as without it. A
/// language named there is refused as before, with or without the number.
#[test]
fn an_attribute_is_written_with_a_number_where_a_language_goes() {
    let s = serve();
    wessin(&s);
    let code = "AttrPutS('one', 'Wessin', 'w1', 'Label', 1);\r\n\
                AttrPutS('two', 'Wessin', 'w2', 'Label', '', 1);\r\n\
                ElementAttrPutS('three', 'Wessin', 'Wessin', 'w3', 'Label', 1);\r\n\
                ElementAttrPutS('side', 'Wessin', 'Wessin Side', 'k1', 'Label', '', 0);\r\n\
                AttrPutN(4, 'Wessin', 'w1', 'Size', 1);\r\n\
                ElementAttrPutN(5, 'Wessin', 'Wessin', 'w2', 'Size', '', 1);";
    assert_eq!(
        run(&s, "AttrInsert('Wessin', '', 'Label', 'S');\r\nAttrInsert('Wessin', '', 'Size', 'N');").0,
        "CompletedSuccessfully"
    );
    assert_eq!(run(&s, code), ("CompletedSuccessfully".to_string(), String::new()));
    let read = format!(
        "nOk = IF(ATTRS('Wessin', 'w1', 'Label') @= 'one' & ATTRS('Wessin', 'w2', 'Label') @= 'two' & ATTRS('Wessin', 'w3', 'Label') @= 'three' \
         & ElementAttrS('Wessin', 'Wessin Side', 'k1', 'Label') @= 'side' & ATTRN('Wessin', 'w1', 'Size') = 4 & ATTRN('Wessin', 'w2', 'Size') = 5, 1, 0);\r\n{FAILS_UNLESS}"
    );
    assert_eq!(run(&s, &read), ("CompletedSuccessfully".to_string(), String::new()));
    // A language is still not written for, whatever follows it; nothing is changed.
    for named in [
        "AttrPutS('uno', 'Wessin', 'w1', 'Label', 'es', 1);",
        "ElementAttrPutS('uno', 'Wessin', 'Wessin', 'w1', 'Label', 'es');",
    ] {
        let (status, log) = run(&s, named);
        assert!(status != "CompletedSuccessfully" && log.contains("per language"), "{named}: {status} {log}");
    }
    assert_eq!(run(&s, &read).0, "CompletedSuccessfully");
    // More than the flag, or a text for the number written, is refused where the code is compiled.
    let errors = compiled(&s, "Wessin Many", "AttrPutS('x', 'Wessin', 'w1', 'Label', '', 1, 1);");
    assert!(errors.len() == 1 && errors[0].contains("Wrong number of arguments"), "{errors:?}");
    let errors = compiled(&s, "Wessin Text", "AttrPutN('x', 'Wessin', 'w1', 'Size', 1);");
    assert!(errors.len() == 1 && errors[0].contains("invalid numeric expression"), "{errors:?}");
    // The attributes of cubes and dimensions take the language's place too: empty is written for, a language is not.
    assert_eq!(
        compiled(
            &s,
            "Wessin Cube",
            "CubeAttrPutS('v', 'Wessin Cube', 'Caption', 'en');\r\nDimensionAttrPutN(1, 'Wessin', 'Order', '');"
        ),
        Vec::<String>::new()
    );
    let (status, log) = run(&s, "DimensionAttrPutS('v', 'Wessin', 'Caption', 'en');");
    assert!(status != "CompletedSuccessfully" && log.contains("per language"), "{status} {log}");
}
