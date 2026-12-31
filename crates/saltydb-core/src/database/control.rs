//! Control cubes in `}Cubes`, and the rights written when one is made.
//!
//! As on the reference server, `}Cubes` lists every cube, the control
//! cubes too (attributes, picklists, properties, security), so each has a
//! row in `}CubeSecurity`; and making one writes rights there once:
//!
//! * `}ElementAttributes_<dim>`: `WRITE` for every group that exists then,
//!   but the built-in ones (`ADMIN`, `DataAdmin`, `SecurityAdmin`,
//!   `OperationsAdmin`); a group made later gets nothing. None for the
//!   attributes of `}Clients` and `}Groups`: who may say who a user is
//!   is written there by an administrator, or nobody else may;
//! * `}PickList_<cube>`: `READ` for the groups whose stored right on the
//!   cube is `WRITE` or more then; what the cube's rights become later
//!   does not change it.
//!
//! A database without `}CubeSecurity` gets no rights written (it has no
//! cube security to write them in).

use super::stage::{sync_attribute_objects, track_control_element};
use super::*;
use crate::security::{is_builtin_group, CUBES, CUBE_SECURITY, GROUPS};

/// Lists in `}Cubes` every cube of the model it does not list yet, in the
/// model's order (where `}Cubes` is made, and where a stored model is
/// read whose `}Cubes` predates the listing of control cubes: see
/// `recover::restore`). A cube made or deleted later is listed or taken
/// out where it is (`track_control_element`); this is the same listing,
/// worked out whole: what the model holds is the one source.
pub(super) fn list_cubes(model: &mut Model, effects: &mut Vec<Effect>, cache_limit: usize, now: u64) -> Result<()> {
    let Ok(listing) = model.dimension(CUBES) else { return Ok(()) };
    let Some(h) = listing.default_hierarchy() else { return Ok(()) };
    let missing: Vec<String> =
        model.cubes().filter(|c| listing.try_lookup_in(h, c.name()).is_none()).map(|c| c.name().to_string()).collect();
    for name in missing {
        track_control_element(model, CUBES, &name, true, effects, cache_limit, now)?;
    }
    Ok(())
}

/// Rebuilds the attribute control objects of `dim` after a change of its
/// attributes, its cube listed in `}Cubes` when it is made (with the rights
/// written then) and taken out when it goes with the last attribute.
pub(super) fn stage_attribute_objects(
    model: &mut Model,
    dim: &str,
    effects: &mut Vec<Effect>,
    cache_limit: usize,
    now: u64,
) -> Result<()> {
    let ctrl = format!("{ATTRIBUTES_PREFIX}{}", model.dimension(dim)?.name());
    let had = model.cubes.contains_key(&NameKey::new(&ctrl));
    sync_attribute_objects(model, dim, now)?;
    let has = model.cubes.contains_key(&NameKey::new(&ctrl));
    if has && !had {
        track_control_element(model, CUBES, &ctrl, true, effects, cache_limit, now)?;
        if !crate::security::is_security_attribute_cube(&ctrl) {
            let groups = granted_groups(model);
            grant(model, &ctrl, &groups, "WRITE", effects)?;
        }
    } else if had && !has {
        track_control_element(model, CUBES, &ctrl, false, effects, cache_limit, now)?;
    }
    Ok(())
}

/// The rights written when cube `name` is made: `READ` on a control cube
/// of picklists for the groups with `WRITE` or more on its cube.
pub(super) fn grant_on_making(model: &mut Model, name: &str, effects: &mut Vec<Effect>) -> Result<()> {
    let Some(cube) = crate::picklist::cube_of_control(name) else { return Ok(()) };
    let (Ok(sec), Ok(listing)) = (model.cube(CUBE_SECURITY), model.dimension(CUBES)) else { return Ok(()) };
    let Some(id) = listing.own_default(cube) else { return Ok(()) };
    if !is_rights_cube(model, sec) {
        return Ok(());
    }
    let mut groups = Vec::new();
    sec.with_store(|store| {
        store.for_each_text(|k, v| {
            if k[0] == id && crate::security::Level::parse(v).can_write() {
                groups.push(k[1]);
            }
        });
    });
    groups.sort_unstable();
    grant(model, name, &groups, "READ", effects)
}

/// Every group but the built-in ones, in `}Groups`'s order.
fn granted_groups(model: &Model) -> Vec<ElementId> {
    let Ok(groups) = model.dimension(GROUPS) else { return Vec::new() };
    let Some(h) = groups.default_hierarchy() else { return Vec::new() };
    h.members().filter(|&g| !is_builtin_group(groups.element_name(g))).collect()
}

/// Whether `}CubeSecurity` is the cube of rights by cube and group.
fn is_rights_cube(model: &Model, sec: &Cube) -> bool {
    let key = |d: &str| NameKey::new(d);
    model
        .cube_dimensions(sec)
        .is_ok_and(|dims| dims.len() == 2 && key(dims[0].name()) == key(CUBES) && key(dims[1].name()) == key(GROUPS))
}

/// Writes `level` in `}CubeSecurity` for cube `cube` and each of `groups`.
/// (At the cube's own element: at one that had its name for an alias, every
/// group got `WRITE` on another cube.)
fn grant(model: &mut Model, cube: &str, groups: &[ElementId], level: &str, effects: &mut Vec<Effect>) -> Result<()> {
    if groups.is_empty() {
        return Ok(());
    }
    let (Ok(sec), Ok(listing)) = (model.cube(CUBE_SECURITY), model.dimension(CUBES)) else { return Ok(()) };
    if !is_rights_cube(model, sec) {
        return Ok(());
    }
    let Some(id) = listing.own_default(cube) else { return Ok(()) };
    let cells: Vec<CellWrite> =
        groups.iter().map(|&g| CellWrite { coords: vec![id, g], value: CellValue::String(level.into()) }).collect();
    let (cube, writes) = validate_writes(model, CUBE_SECURITY, &cells, false)?;
    effects.push(Effect::Writes { cube, writes });
    Ok(())
}
