//! The dimensions the security cubes are read by: one made over others is
//! refused, and one there from before is told of.

use super::*;

/// Refuses a security cube made over other dimensions than it is read by.
/// Rights are read by position: in a `}CubeSecurity` over the groups and
/// then the cubes, a right written for one group on one cube is another
/// group's on another cube; and a `}CellSecurity_<cube>` that no cell of
/// the cube can go by restricted nothing, whatever was written in it. Nor
/// is a cube made beside a cell security or an overlay kept from before
/// that no cell of it can go by.
///
/// Asked where an operation comes in, as `keep_administrators` is.
/// `cubes` gives the dimensions of the cubes there are. (Of a
/// cube that is not there yet, its cell security is only asked to end with
/// the groups.)
pub fn keep_shape<'m>(op: &crate::Op, cubes: impl Fn(&str) -> Option<&'m [String]>) -> crate::Result<()> {
    let crate::Op::CreateCube { name, dimensions } = op else { return Ok(()) };
    if let Some(cube) = guards_control(name) {
        return Err(crate::Error::invalid(format!(
            "'{name}' is not made: '{cube}' is a control cube, whose cells go by no cell security and no security overlay, so it would restrict nothing"
        )));
    }
    if let Some((wanted, _)) = misshapen(name, dimensions, &cubes) {
        return Err(crate::Error::invalid(format!("the dimensions of '{name}' are {wanted}")));
    }
    for prefix in [CELL_SECURITY_PREFIX, OVERLAY_PREFIX] {
        let guard = format!("{prefix}{name}");
        let Some(kept) = cubes(&guard) else { continue };
        if misshapen(&guard, kept, |c| if names_equal(c, name) { Some(dimensions) } else { cubes(c) }).is_some() {
            return Err(crate::Error::invalid(format!(
                "cube '{name}' is not made beside the cube '{guard}' of an earlier one, which is over other \
                 dimensions and would restrict nothing: delete '{guard}' first"
            )));
        }
    }
    Ok(())
}

/// The control cube a cube is named as the cell security or the overlay of,
/// if it is.
fn guards_control(name: &str) -> Option<String> {
    let key = NameKey::new(name);
    let of = |prefix: &str| key.as_str().strip_prefix(NameKey::new(prefix).as_str()).map(str::to_string);
    [CELL_SECURITY_PREFIX, OVERLAY_PREFIX].iter().find_map(|p| of(p)).filter(|cube| cube.starts_with('}'))
}

/// What is wrong with the dimensions of a security cube: those it is read
/// by, and whether its rights are then read by the wrong place (otherwise
/// it restricts nothing). `None`: nothing, or it is no security cube.
/// `cubes` gives the dimensions of the cubes there are.
fn misshapen<'m>(
    name: &str,
    dimensions: &[String],
    cubes: impl Fn(&str) -> Option<&'m [String]>,
) -> Option<(String, bool)> {
    let fixed: &[(&str, &[&str])] = &[
        (CLIENT_GROUPS, &[CLIENTS, GROUPS]),
        (CLIENT_PROPERTIES, &[CLIENTS, CLIENT_PROPERTIES]),
        (CUBE_SECURITY, &[CUBES, GROUPS]),
        (DIMENSION_SECURITY, &[DIMENSIONS, GROUPS]),
        (PROCESS_SECURITY, &[PROCESSES, GROUPS]),
        (CHORE_SECURITY, &[CHORES, GROUPS]),
        (APPLICATION_SECURITY, &[APPLICATION_ENTRIES, GROUPS]),
        (CAPABILITIES, &[FEATURES, PERMISSIONS, GROUPS]),
    ];
    let same = |wanted: &[&str]| {
        wanted.len() == dimensions.len() && wanted.iter().zip(dimensions).all(|(w, d)| names_equal(w, d))
    };
    if let Some((_, wanted)) = fixed.iter().find(|(cube, _)| names_equal(cube, name)) {
        return (!same(wanted)).then(|| (wanted.join(", "), true));
    }
    let key = NameKey::new(name);
    let of = |prefix: &str| key.as_str().strip_prefix(NameKey::new(prefix).as_str()).map(str::to_string);
    if let Some(dimension) = of(ELEMENT_SECURITY_PREFIX) {
        return (!same(&[&dimension, GROUPS])).then(|| (format!("the dimension it is named for and {GROUPS}"), true));
    }
    let (cube, last) = [(CELL_SECURITY_PREFIX, GROUPS), (OVERLAY_PREFIX, OVERLAY_DIMENSION)]
        .into_iter()
        .find_map(|(prefix, last)| of(prefix).map(|cube| (cube, last)))?;
    let fits = dimensions.split_last().is_some_and(|(end, picked)| {
        names_equal(end, last)
            && cubes(&cube).is_none_or(|of_cube| picked.iter().all(|d| of_cube.iter().any(|c| names_equal(c, d))))
    });
    (!fits).then(|| (format!("some of the cube's, then {last}"), false))
}

/// The security cubes of a model with other dimensions than they are read
/// by, as they could be made before that was refused (see `keep_shape`):
/// each one's name, and what is wrong with it. They stay as they are.
pub fn misshapen_cubes(model: &Model) -> Vec<(String, String)> {
    let dimensions = |c: &str| model.cube(c).ok().map(|c| c.dimensions());
    let wrong = |cube: &std::sync::Arc<Cube>| {
        if guards_control(cube.name()).is_some() {
            let what = format!(
                "'{}' is of a control cube, whose cells go by no cell security and no security overlay: it restricts nothing, whatever is written in it. Delete it, and set the group's right on the cube in {CUBE_SECURITY}.",
                cube.name()
            );
            return Some((cube.name().to_string(), what));
        }
        let (wanted, misplaced) = misshapen(cube.name(), cube.dimensions(), dimensions)?;
        let effect = match misplaced {
            true => "rights are read by position, so what is written in it holds for other names or for none",
            false => "it restricts nothing, whatever is written in it",
        };
        let (name, has) = (cube.name(), cube.dimensions().join(", "));
        let what = format!(
            "The dimensions of the security cube '{name}' are {has}, not {wanted}: {effect}. Delete it and make it again."
        );
        Some((name.to_string(), what))
    };
    model.cubes().filter(|c| is_security_cube(c.name())).filter_map(wrong).collect()
}

/// Says in the server's log which security cubes of a database just opened
/// are misshapen (see `misshapen_cubes`).
pub(crate) fn warn_of_misshapen(database: &str, model: &Model) {
    for (cube, what) in misshapen_cubes(model) {
        tracing::warn!(database, cube, "{what}");
    }
}
