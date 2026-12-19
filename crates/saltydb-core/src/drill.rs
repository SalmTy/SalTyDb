//! Drill-through, as on the reference server.
//!
//! * A cube's drill rules are the rules of the control cube
//!   `}CubeDrill_<cube>`: the cube's dimensions and `}CubeDrillString` (one
//!   string element, `CubeDrillString`). A string statement there names
//!   the drill processes of a cell (several separated by `&`), so drill
//!   rules use everything rules can (areas, `IF`, `DB`, ...).
//! * A drill named `x` is the process `}Drill_x`. Its first parameter takes
//!   the cube's name, the others the cell's elements, one per dimension in
//!   the cube's order. It ends with `ReturnViewHandle(cube, view)` (a cube
//!   drill: the view's cellset) or `ReturnSQLTableHandle` (a relational
//!   drill: the rows of its data source).

use crate::cube::Cube;
use crate::dimension::{ElementId, ElementType};
use crate::error::{Error, Result};
use crate::model::Model;
use crate::ops::Op;
use crate::ti::ParamValue;

pub const CUBE_PREFIX: &str = "}CubeDrill_";
pub const STRING_DIMENSION: &str = "}CubeDrillString";
pub const STRING_ELEMENT: &str = "CubeDrillString";
pub const PROCESS_PREFIX: &str = "}Drill_";

/// The control cube that holds a cube's drill rules.
pub fn rules_cube(cube: &str) -> String {
    format!("{CUBE_PREFIX}{cube}")
}

/// A cube's drill rules, if it has any.
pub fn rules(model: &Model, cube: &str) -> Option<String> {
    let c = model.cube(&rules_cube(cube)).ok()?;
    model.cube_rules(c).map(|r| r.text.clone()).filter(|t| !t.is_empty())
}

/// The changes that give a cube these drill rules (`None` or empty: none;
/// the control cube stays, as there).
pub fn set_rules_ops(model: &Model, cube: &str, text: Option<String>) -> Result<Vec<Op>> {
    let c = model.cube(cube)?;
    let name = rules_cube(c.name());
    let text = text.filter(|t| !t.trim().is_empty());
    let mut ops = Vec::new();
    if model.cube(&name).is_err() {
        if text.is_none() {
            return Ok(ops);
        }
        if model.dimension(STRING_DIMENSION).is_err() {
            ops.push(Op::CreateDimension { name: STRING_DIMENSION.into() });
            ops.push(Op::AddElement {
                dimension: STRING_DIMENSION.into(),
                hierarchy: String::new(),
                name: STRING_ELEMENT.into(),
                element_type: ElementType::String,
            });
        }
        let mut dims = c.dimensions().to_vec();
        dims.push(STRING_DIMENSION.into());
        ops.push(Op::CreateCube { name: name.clone(), dimensions: dims });
    }
    ops.push(Op::SetRules { cube: name, rules: text });
    Ok(ops)
}

/// The drill names the rules give a cell (empty: none).
pub fn names(model: &Model, cube: &Cube, coords: &[ElementId]) -> Vec<String> {
    let Ok(ctrl) = model.cube(&rules_cube(cube.name())) else { return Vec::new() };
    if model.cube_rules(ctrl).is_none() {
        return Vec::new();
    }
    let Some(element) = model
        .dimension(STRING_DIMENSION)
        .ok()
        .and_then(|d| d.default_hierarchy().and_then(|h| d.lookup_in(h, STRING_ELEMENT).ok()))
    else {
        return Vec::new();
    };
    let mut at = coords.to_vec();
    at.push(element);
    match model.read_cell(ctrl, &at) {
        Ok(crate::value::CellValue::String(s)) => {
            s.split('&').map(str::trim).filter(|n| !n.is_empty()).map(String::from).collect()
        }
        _ => Vec::new(),
    }
}

/// A drill of a cell whose process exists: its name and whether it is
/// relational (returns rows rather than a cellset).
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub name: String,
    pub relational: bool,
}

/// The drills of a cell that have a process.
pub fn scripts(model: &Model, cube: &Cube, coords: &[ElementId]) -> Vec<Script> {
    names(model, cube, coords)
        .into_iter()
        .filter_map(|name| {
            let p = model.process(&format!("{PROCESS_PREFIX}{name}")).ok()?;
            let relational = [&p.prolog, &p.metadata, &p.data, &p.epilog]
                .iter()
                .any(|t| t.to_ascii_lowercase().contains("returnsqltablehandle"));
            Some(Script { name, relational })
        })
        .collect()
}

/// Whether a cell has a drill whose process exists (`scripts` is not
/// empty): the first such drill answers, and no process's text is read.
pub fn has_scripts(model: &Model, cube: &Cube, coords: &[ElementId]) -> bool {
    names(model, cube, coords).iter().any(|name| model.process(&format!("{PROCESS_PREFIX}{name}")).is_ok())
}

/// The arguments of a drill process for a cell: the cube's name, then the
/// cell's elements by dimension.
pub fn arguments(
    model: &Model,
    process: &crate::ti::Process,
    cube: &Cube,
    coords: &[ElementId],
) -> Result<Vec<(String, ParamValue)>> {
    let dims = model.cube_dimensions(cube)?;
    if process.parameters.len() != dims.len() + 1 {
        return Err(Error::invalid("Unable to execute drillthrough: process parameter count error."));
    }
    let mut args = vec![(process.parameters[0].name.clone(), ParamValue::Text(cube.name().to_string()))];
    for ((p, d), id) in process.parameters[1..].iter().zip(dims.iter()).zip(coords) {
        args.push((p.name.clone(), ParamValue::Text(d.element_name(*id).to_string())));
    }
    Ok(args)
}
