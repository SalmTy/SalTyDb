//! Queries, processes and rules at the edges of what their functions take:
//! what each gave on the reference server (`gap_calls.json`, read from it one
//! by one). Every process run is rolled back.

use saltydb_core::mdx;
use saltydb_core::Op;
use saltydb_ti::Status;
use serde_json::Value;

use crate::*;

/// One set of `gap_calls.json`.
fn calls(set: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(include_str!("gap_calls.json")).unwrap();
    all[set].as_array().unwrap().clone()
}

/// Cubes `zC` and `zT` of regions, periods and measures, with attributes
/// and some cells.
fn model() -> Db {
    let db = open();
    let regions = "Total>North Total>South North>N1 North>N2 South>S1 South>S2*-1";
    dim(&db, "zR", "Total:C North:C N1 N2 South:C S1 S2 Orphan", regions);
    let periods = "Year>Q1 Year>Q2 Q1>Jan Q1>Feb Q1>Mar Q2>Apr Q2>May Q2>Jun";
    dim(&db, "zP", "Year:C Q1:C Jan Feb Mar Q2:C Apr May Jun", periods);
    dim(&db, "zM", "Sales Units Note:S", "");
    cube(&db, "zC", &["zR", "zP", "zM"]);
    cube(&db, "zT", &["zR", "zP", "zM"]);
    run_ok(
        &db,
        "AttrInsert('zR', '', 'Code', 'S'); AttrInsert('zR', '', 'Size', 'N'); AttrInsert('zR', '', 'Label', 'A');",
    );
    run_ok(
        &db,
        "AttrPutS('AA', 'zR', 'N1', 'Code'); AttrPutS('bb', 'zR', 'N2', 'Code'); AttrPutS('ab', 'zR', 'S1', 'Code');
         AttrPutN(3, 'zR', 'N1', 'Size'); AttrPutN(2, 'zR', 'S1', 'Size'); AttrPutN(1, 'zR', 'North', 'Size');
         AttrPutS('Lab', 'zR', 'N1', 'Label');",
    );
    for (r, p, m, v) in [
        ("N1", "Jan", "Sales", 10.0),
        ("N2", "Jan", "Sales", 20.0),
        ("S2", "Jan", "Sales", 40.0),
        ("N1", "Feb", "Sales", 1.005),
        ("N2", "Feb", "Sales", 0.125),
        ("S1", "Feb", "Sales", 2.5),
        ("N1", "Mar", "Sales", 1234.5),
        ("N2", "Mar", "Sales", -1234.5),
        ("N1", "Jan", "Units", 0.256),
        ("N2", "Jan", "Units", 45000.0),
        ("S1", "Jan", "Units", 12.0),
    ] {
        put(&db, "zC", &[r, p, m], v);
    }
    for (r, v) in [("N1", "hello"), ("N2", "HELLO"), ("S1", "he llo")] {
        put_s(&db, "zC", &[r, "Jan", "Note"], v);
    }
    db
}

/// A cell's value, to the twelve digits read from the reference server.
fn shown(c: &mdx::CellResult) -> Value {
    match &c.value {
        _ if c.is_null => Value::Null,
        CellValue::Number(n) => Value::from(*n),
        CellValue::String(s) => Value::from(s.as_str()),
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => (a - b).abs() <= 1e-11 * b.abs(),
        _ => a == b,
    }
}

#[test]
fn queries_answer_as_on_the_reference_server() {
    let db = model();
    let calls = calls("queries");
    assert!(calls.len() > 450, "{}", calls.len());
    let mut wrong = Vec::new();
    for call in &calls {
        let q = call[0].as_str().unwrap();
        let got = match try_query(&db, q) {
            Err(_) if call[1].is_null() => continue,
            Err(e) => {
                wrong.push(format!("{q}\n   {e}, not {call}"));
                continue;
            }
            Ok(r) => r,
        };
        let mut axes: Vec<String> = Vec::new();
        for a in &got.axes {
            let tuples = a.tuples.iter().map(|t| t.iter().map(|m| m.name.to_string()).collect::<Vec<_>>().join("/"));
            axes.push(tuples.collect::<Vec<_>>().join(","));
        }
        let values: Vec<Value> = got.cells.iter().map(|c| shown(&c)).collect();
        let formatted: Vec<String> = got.cells.iter().map(|c| c.formatted()).collect();
        let hold = call[2]
            .as_array()
            .is_some_and(|v| v.len() == values.len() && values.iter().zip(v).all(|(a, b)| same(a, b)));
        if serde_json::json!(axes) != call[1] || !hold || serde_json::json!(formatted) != call[3] {
            wrong.push(format!("{q}\n   {axes:?} {values:?} {formatted:?}\n   not {call}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), calls.len(), wrong.join("\n"));
}

#[test]
fn processes_run_as_on_the_reference_server() {
    let db = model();
    let calls = calls("runs");
    assert!(calls.len() > 100, "{}", calls.len());
    let mut wrong = Vec::new();
    for call in &calls {
        let code = call[0].as_str().unwrap();
        let o =
            run(&db, &prolog(&format!("{code}\r\nCellPutN(1, 'zT', 'V=' | zzv, 'Jan', 'Sales');\r\nProcessRollback;")));
        let lines = o.log.map(|l| l.lines).unwrap_or_default();
        let value = lines
            .iter()
            .find_map(|l| l.split_once("(Key): \"V="))
            .map(|(_, rest)| rest.trim_end().trim_end_matches('"').to_string());
        let others = lines.iter().any(|l| !l.contains("\"V=") && !l.contains("Rollback"));
        let end = match (&value, others) {
            (None, _) if o.status == Status::Aborted => "Aborted",
            (None, _) => "?",
            (Some(_), true) => "minor",
            (Some(_), false) => "ok",
        };
        if Some(end) != call[1].as_str() || value.as_deref() != call[2].as_str() {
            wrong.push(format!("{code}\n   {end} {value:?}, not {call} {lines:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), calls.len(), wrong.join("\n"));
}

#[test]
fn rules_give_what_they_give_on_the_reference_server() {
    let db = model();
    let calls = calls("rules");
    assert!(calls.len() > 40, "{}", calls.len());
    let mut wrong = Vec::new();
    for call in &calls {
        let e = call[0].as_str().unwrap();
        // (A text stands in brackets.)
        let (text, measure) = match call[1].as_str().is_some_and(|t| t.starts_with('[')) {
            true => (format!("['N1','Jan','Note'] = S: '[' | {e} | ']';"), "Note"),
            false => (format!("['N1','Jan','Sales'] = N: {e};"), "Sales"),
        };
        let m = db.model();
        if !saltydb_core::rules::check(&text, &m, m.cube("zT").unwrap()).is_empty() {
            if call[1] != "refused" {
                wrong.push(format!("{e}: refused"));
            }
            continue;
        }
        db.execute(vec![Op::SetRules { cube: "zT".into(), rules: Some(text) }]).unwrap();
        let q = format!("SELECT {{[zR].[zR].[N1]}} ON 0 FROM [zT] WHERE ([zP].[zP].[Jan], [zM].[zM].[{measure}])");
        let got = query(&db, &q);
        let got = shown(&got.cells.iter().next().unwrap());
        if !same(&got, &call[1]) {
            wrong.push(format!("{e}\n   {got}, not {}", call[1]));
        }
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), calls.len(), wrong.join("\n"));
}
