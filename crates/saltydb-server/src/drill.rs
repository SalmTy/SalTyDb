//! Drill-through: a cell's drill scripts
//! (`Cellsets('id')/Cells(n)/DrillthroughScripts`), their execution
//! (the execute action on `.../DrillthroughScripts('name')`: a cube drill answers with
//! the cellset of the view its process returns, a relational drill with the
//! rows of its data source), and the unbound `ExecuteCubeDrillthrough` /
//! `ExecuteRelationalDrillthrough`. The rules themselves are a cube's
//! `DrillthroughRules` (see `saltydb_core::drill`).

use serde_json::{json, Map, Value};

use saltydb_core::{drill, CellValue};
use saltydb_ti::{self as ti, DrillReturn};

use crate::odata::{QueryOptions, Segment};
use crate::rest::{bad_request, principal, Backend, Call, Reply, Services, R};

fn is(s: &Segment, name: &str) -> bool {
    crate::compat::unqualify(&s.name).as_deref().unwrap_or(&s.name.to_ascii_lowercase()) == name
}

/// Whether a path is a drill resource (handled here).
pub fn handles(segs: &[Segment]) -> bool {
    match segs {
        [cs, cell, scripts, ..] => {
            cs.name.eq_ignore_ascii_case("Cellsets")
                && cell.name.eq_ignore_ascii_case("Cells")
                && scripts.name.eq_ignore_ascii_case("DrillthroughScripts")
        }
        [one] => is(one, "executecubedrillthrough") || is(one, "executerelationaldrillthrough"),
        _ => false,
    }
}

/// Whether the current principal may read a cell of `cube` at `coords`.
pub(crate) fn cell_readable(
    model: &saltydb_core::Model,
    p: &saltydb_core::security::Principal,
    cube: &saltydb_core::Cube,
    coords: &[saltydb_core::ElementId],
) -> bool {
    #[cfg(test)]
    tests::READABLE_ASKED.with(|n| n.set(n.get() + 1));
    if p.admin {
        return true;
    }
    if !p.cube_level(model, cube.name()).can_read() {
        return false;
    }
    let Ok(dims) = model.cube_dimensions(cube) else { return false };
    if dims.len() != coords.len() {
        return false;
    }
    for (d, &e) in dims.iter().zip(coords) {
        if !p.element_allows(model, d.name(), e, saltydb_core::security::Level::Read) {
            return false;
        }
    }
    p.cell_level(model, cube, coords).is_none_or(|l| l.can_read())
}

/// Whether `name` names a drill process: `}Drill_` and more, compared as
/// names are (case and spaces aside; by characters, so a name with
/// characters of several bytes is no slice out of the middle of one).
pub(crate) fn is_drill_process(name: &str) -> bool {
    let key = saltydb_core::NameKey::new(name);
    let prefix = saltydb_core::NameKey::new(drill::PROCESS_PREFIX);
    key.as_str().strip_prefix(prefix.as_str()).is_some_and(|rest| !rest.is_empty())
}

/// Whether the current principal may run a drill process: as any process,
/// `READ` on it in `}ProcessSecurity` (administrators always; without
/// that cube no one else, as for every other process).
fn may_run(model: &saltydb_core::Model, p: &saltydb_core::security::Principal, process: &str) -> bool {
    p.process_level(model, process) >= saltydb_core::security::Level::Read
}

/// The drill scripts on `cube` at `coords` that the current principal may see
/// and execute (`READ` on the cell, its elements, and each `}Drill_<name>`
/// process, see `may_run`). The scripts are looked up first: a cell
/// with none (every cell of a cube without drill rules) costs no security
/// lookup, which for a restricted user means the cube's, each element's
/// and the cell security cube's, per cell of a cellset.
pub(crate) fn allowed_scripts(
    model: &saltydb_core::Model,
    cube: &saltydb_core::Cube,
    coords: &[saltydb_core::ElementId],
    hidden: bool,
) -> Vec<drill::Script> {
    if hidden {
        return Vec::new();
    }
    let scripts = drill::scripts(model, cube, coords);
    if scripts.is_empty() {
        return scripts;
    }
    let p = principal();
    if !cell_readable(model, &p, cube, coords) {
        return Vec::new();
    }
    scripts.into_iter().filter(|s| may_run(model, &p, &format!("{}{}", drill::PROCESS_PREFIX, s.name))).collect()
}

/// Whether `allowed_scripts` is not empty, by the same checks, without
/// making the list: a cell with no drill whose process exists
/// (`drill::has_scripts`, which reads no process's text) answers before
/// any security lookup.
pub(crate) fn has_allowed_scripts(
    model: &saltydb_core::Model,
    cube: &saltydb_core::Cube,
    coords: &[saltydb_core::ElementId],
    hidden: bool,
) -> bool {
    if hidden || !drill::has_scripts(model, cube, coords) {
        return false;
    }
    let p = principal();
    cell_readable(model, &p, cube, coords)
        && drill::names(model, cube, coords).iter().any(|name| {
            let process = format!("{}{name}", drill::PROCESS_PREFIX);
            model.process(&process).is_ok() && may_run(model, &p, &process)
        })
}

pub fn dispatch(db: &mut dyn Backend, call: &Call<'_>) -> R<Reply> {
    let Call { svc, method, segs, opts, body, prefix, .. } = *call;
    let model = db.model();
    if segs.len() == 1 {
        if method != "POST" {
            return Err(Reply::error(405, "278", format!("This resource does not take {method} requests.")));
        }
        let body: Value = serde_json::from_slice(body).map_err(|e| bad_request(e.to_string()))?;
        let bind = body
            .get("DrillthroughProcess@odata.bind")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request("'DrillthroughProcess@odata.bind' is required"))?;
        let name = bind
            .strip_prefix("Processes('")
            .and_then(|r| r.strip_suffix("')"))
            .map(|n| n.replace("''", "'"))
            .ok_or_else(|| bad_request(format!("'{bind}' is not a process")))?;
        if !is_drill_process(&name) {
            return Err(bad_request(format!("'{name}' is not a drill-through process")));
        }
        if !may_run(&model, &principal(), &name) {
            return Err(Reply::from(saltydb_core::Error::not_found("Process", name)));
        }
        let process = model.process(&name).map_err(Reply::from)?.clone();
        let params = json!({ "Parameters": body.get("Parameters").cloned().unwrap_or(json!([])) });
        let outcome = crate::process::run(db, svc, &process, &params)?;
        return reply(db, svc, outcome, opts, prefix, is(&segs[0], "executerelationaldrillthrough"));
    }
    let cs = segs[0]
        .key_text()
        .and_then(|id| svc.cellsets.get(id, &svc.identity.user))
        .ok_or_else(|| Reply::error(404, "278", "Cellset not found"))?;
    let i: usize =
        segs[1].key_text().and_then(|k| k.parse().ok()).ok_or_else(|| Reply::error(404, "278", "Cell not found"))?;
    let cell = cs.cells.read().get(i).ok_or_else(|| Reply::error(404, "278", "Cell not found"))?;
    let scripts = match (&cs.database, model.cube(&cs.cube), &cell.coords) {
        // (Not of a cell the cube of the cellset's name no longer has: see
        // `Cellset::addressing`.)
        (None, Ok(cube), Some(coords)) if cs.addresses(&model, cube, coords) => {
            allowed_scripts(&model, cube, coords, cell.hidden)
        }
        _ => Vec::new(),
    };
    let ctx = format!("{prefix}$metadata#Cellsets('{}')/Cells({i})/DrillthroughScripts", cs.id);
    // A script the cell does not offer the user: as on the reference server,
    // a cell that offers none is no resource to address (400), a cell that
    // offers others has no such script (404).
    let find = |s: &Segment| -> R<&drill::Script> {
        let name = s.key_text().unwrap_or_default();
        if scripts.is_empty() {
            let mut path = format!("Cellsets('{}')/Cells({i})/DrillthroughScripts('{name}')", cs.id);
            for more in &segs[3..] {
                path = format!("{path}/{}", more.name);
            }
            return Err(Reply::error(400, "278", format!("Resource \"{path}\" invalid.")));
        }
        scripts
            .iter()
            .find(|x| x.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| Reply::from(saltydb_core::Error::not_found("Drillthrough", name)))
    };
    match (method, &segs[2..]) {
        // (No scripts: no content, as on the reference server.)
        ("GET", [s]) if s.key.is_none() && scripts.is_empty() => Ok(Reply::no_content()),
        ("GET", [s]) if s.key.is_none() => {
            let value: Vec<Value> = scripts
                .iter()
                .map(|s| {
                    let ty = script_type(s.relational);
                    json!({ "@odata.type": ty, "Name": s.name })
                })
                .collect();
            Ok(Reply::json(200, json!({ "@odata.context": ctx, "value": value })))
        }
        ("GET", [s]) => {
            let found = find(s)?;
            let ty = script_type(found.relational);
            Ok(Reply::json(
                200,
                json!({ "@odata.context": format!("{ctx}/$entity"), "@odata.type": ty, "Name": found.name }),
            ))
        }
        ("POST", [s, action]) if is(action, "execute") || is(action, "executewithrowset") => {
            let found = find(s)?.clone();
            let process =
                model.process(&format!("{}{}", drill::PROCESS_PREFIX, found.name)).map_err(Reply::from)?.clone();
            let cube = model.cube(&cs.cube).map_err(Reply::from)?;
            let coords = cell.coords.as_ref().ok_or_else(|| bad_request("the cell has no drill-through"))?;
            let args = drill::arguments(&model, &process, cube, coords)
                .map_err(|e| Reply::error(400, "248", e.to_string()))?;
            let params: Vec<Value> = args
                .into_iter()
                .map(|(n, v)| match v {
                    ti::ParamValue::Text(t) => json!({ "Name": n, "Value": t }),
                    ti::ParamValue::Number(x) => json!({ "Name": n, "Value": x }),
                })
                .collect();
            let outcome = crate::process::run(db, svc, &process, &json!({ "Parameters": params }))?;
            reply(db, svc, outcome, opts, "../../../", found.relational)
        }
        _ => Err(Reply::error(405, "278", format!("This resource does not take {method} requests."))),
    }
}

/// The answer to a drill process's run: its view's cellset, or its rows.
fn reply(
    db: &mut dyn Backend,
    svc: &Services,
    outcome: ti::Outcome,
    opts: &QueryOptions,
    prefix: &str,
    relational: bool,
) -> R<Reply> {
    if let Some(log) = &outcome.log {
        let name = svc.error_logs.add(log);
        if matches!(outcome.status, ti::Status::Aborted) {
            let text = log.lines.join("\r\n");
            let _ = name;
            return Err(Reply::error(400, "248", text));
        }
    }
    match outcome.drill {
        Some(DrillReturn::View { cube, view }) if !relational => {
            let model = db.model();
            let c = model.cube(&cube).map_err(Reply::from)?;
            let v = model.view(c, &view).map_err(Reply::from)?;
            let level = principal().cube_level(&model, &cube);
            if !level.can_read() {
                return Err(Reply::from(saltydb_core::Error::not_found("Cube", cube)));
            }
            let text = crate::mdx::view_text(db, svc, &v, c.name())?;
            crate::mdx::execute_mdx_text(db, svc, &text, opts, prefix)
        }
        Some(DrillReturn::Rows { columns, rows }) if relational => {
            let value: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    let mut m = Map::new();
                    for (c, v) in columns.iter().zip(r) {
                        m.insert(
                            c.clone(),
                            match v {
                                CellValue::Number(x) => json!(x),
                                CellValue::String(s) => json!(s),
                            },
                        );
                    }
                    Value::Object(m)
                })
                .collect();
            Ok(Reply::json(
                200,
                json!({ "@odata.context": format!("{prefix}$metadata#Collection({})", crate::compat::type_name("DrillthroughRow")), "value": value }),
            ))
        }
        _ => Err(Reply::error(
            400,
            "248",
            if relational {
                "The drill process did not call ReturnSQLTableHandle."
            } else {
                "The drill process did not call ReturnViewHandle."
            },
        )),
    }
}

fn script_type(relational: bool) -> String {
    format!("#{}", crate::compat::type_name(if relational { "RelationalDrillthrough" } else { "CubeDrillthrough" }))
}

#[cfg(test)]
mod tests {
    use saltydb_core::{Database, DatabaseConfig, ElementType, Op};
    use std::cell::Cell;

    thread_local! {
        /// How many times `cell_readable` was asked on this thread.
        pub(super) static READABLE_ASKED: Cell<usize> = const { Cell::new(0) };
    }

    /// A cell of a cube without drill rules has no drill scripts, and
    /// telling so asks no security of the cell (a restricted user's
    /// HasDrillthrough over a large cellset paid the cube's, each element's
    /// and the cell security lookups for every cell, to find no script).
    #[test]
    fn a_cell_without_drill_rules_asks_no_security() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(DatabaseConfig::in_dir("D", dir.path())).unwrap();
        let add = |dim: &str, name: &str| Op::AddElement {
            dimension: dim.into(),
            hierarchy: String::new(),
            name: name.into(),
            element_type: ElementType::Numeric,
        };
        db.execute(vec![
            Op::CreateDimension { name: "Store".into() },
            add("Store", "s1"),
            add("Store", "s2"),
            Op::CreateDimension { name: "Hour".into() },
            add("Hour", "h9"),
            Op::CreateCube { name: "Footfall".into(), dimensions: vec!["Store".into(), "Hour".into()] },
        ])
        .unwrap();
        let model = db.model();
        let cube = model.cube("Footfall").unwrap();
        let d = model.dimension("Store").unwrap();
        let h = d.default_hierarchy().unwrap();
        let hour = model.dimension("Hour").unwrap();
        let h9 = hour.lookup_in(hour.default_hierarchy().unwrap(), "h9").unwrap();
        READABLE_ASKED.with(|n| n.set(0));
        for name in ["s1", "s2"] {
            let id = d.lookup_in(h, name).unwrap();
            assert!(super::allowed_scripts(&model, cube, &[id, h9], false).is_empty());
            assert!(!super::has_allowed_scripts(&model, cube, &[id, h9], false));
        }
        assert_eq!(READABLE_ASKED.with(Cell::get), 0, "security asked for cells that have no drill script");
    }
}
