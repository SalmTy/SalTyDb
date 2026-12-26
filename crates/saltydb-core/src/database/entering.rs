//! What is asked of a change where it comes in, before it is staged and
//! logged: a rule kept here and not in `stage` holds for new changes alone.
//! (`stage` also applies what a log holds already, and what another node
//! proposed: refused or done otherwise there, a log written before the rule
//! was made stopped at that record, and the database did not open.)

use super::*;
use crate::security::CLIENTS;

/// Refuses to sort, reorder or replace the structure of a dimension that is
/// locked, and to delete it, or a cube that is. (`check_dimension_lock`
/// refuses the changes of single elements.
/// These are not among them: they are in the logs of databases whose
/// dimensions and cubes were locked.) What a deletion takes with it (the
/// attributes of a dimension, the picklists and drill rules of a cube) is
/// asked about as well. A lock the operations take away before counts
/// no more, nor that of a user they delete, and one they set themselves does
/// not yet: what a commit sorts was changed before it.
pub(super) fn keep_unlocked(model: &Model, ops: &[Op]) -> Result<()> {
    if !model.has_locks() {
        return Ok(());
    }
    let mut locks = Locks { model, dimensions: Vec::new(), cubes: Vec::new(), holders: Vec::new() };
    for op in ops {
        match op {
            Op::SetLock { target: LockTarget::Dimension(d), owner: None } => locks.dimensions.push(d),
            Op::SetLock { target: LockTarget::Cube(c), owner: None } => locks.cubes.push(c),
            Op::DeleteUser { name } => locks.holders.push(name),
            Op::DeleteDimension { name } => {
                let attributes = format!("{ATTRIBUTES_PREFIX}{name}");
                locks.dimension_open(name)?;
                locks.dimension_open(&attributes)?;
                locks.cube_open(&attributes)?;
                locks.dimensions.push(name);
            }
            Op::DeleteCube { name } => {
                locks.cube_open(name)?;
                locks.cube_open(&crate::picklist::control_cube(name))?;
                locks.cube_open(&crate::drill::rules_cube(name))?;
                locks.cubes.push(name);
            }
            Op::ReplaceHierarchy { dimension, .. }
            | Op::SortDimension { dimension, .. }
            | Op::ReorderElements { dimension, .. }
            | Op::PlaceElements { dimension, .. }
            | Op::SetHierarchyProperties { dimension, .. } => locks.dimension_open(dimension)?,
            _ => {}
        }
    }
    Ok(())
}

/// The locks of a model, but for those that earlier operations took away:
/// of what they unlocked or deleted, and of the holders they deleted.
struct Locks<'a> {
    model: &'a Model,
    dimensions: Vec<&'a str>,
    cubes: Vec<&'a str>,
    holders: Vec<&'a str>,
}

impl Locks<'_> {
    fn holds(&self, target: LockTarget) -> bool {
        self.model.lock_owner(&target).is_some_and(|by| !self.holders.iter().any(|u| names_equal(u, by)))
    }

    fn dimension_open(&self, name: &str) -> Result<()> {
        if !self.dimensions.iter().any(|d| names_equal(d, name)) && self.holds(LockTarget::Dimension(name.into())) {
            return Err(dimension_locked(name));
        }
        Ok(())
    }

    fn cube_open(&self, name: &str) -> Result<()> {
        if !self.cubes.iter().any(|c| names_equal(c, name)) && self.holds(LockTarget::Cube(name.into())) {
            return Err(Error::denied_as(
                crate::Denial::CubeLocked,
                "The cube, or one that is deleted with it, is locked: it cannot be deleted.",
            ));
        }
        Ok(())
    }
}

/// The operations with the cells a clear of `}ClientProperties` leaves as
/// they are written again after it (see `security::cells_kept`), read of
/// `model` as the operations find it, after `before` in its transaction.
/// (`Op::ClearCube` itself clears them
/// all, as the logs written before have it.)
pub(super) fn with_accounts_kept(model: &Model, before: &[Op], ops: Vec<Op>) -> Result<Vec<Op>> {
    let written: rustc_hash::FxHashSet<&[ElementId]> = before
        .iter()
        .filter_map(|op| op.cell_writes())
        .filter(|(cube, _)| names_equal(cube, crate::security::CLIENT_PROPERTIES))
        .flat_map(|(_, cells)| cells.iter().map(|c| &c.coords[..]))
        .collect();
    let mut out = Vec::with_capacity(ops.len());
    for op in ops {
        let clears = clears_accounts(&op);
        out.push(op);
        if clears {
            let cells = crate::security::cells_kept(model, |cell| written.contains(cell))?;
            if !cells.is_empty() {
                out.push(Op::WriteCells { cube: crate::security::CLIENT_PROPERTIES.into(), cells });
            }
        }
    }
    Ok(out)
}

/// Whether an operation clears `}ClientProperties`.
pub(super) fn clears_accounts(op: &Op) -> bool {
    matches!(op, Op::ClearCube { cube } if names_equal(cube, crate::security::CLIENT_PROPERTIES))
}

/// The operations with a `DeleteUser` after each that deletes the element
/// of a user in `}Clients`: a user deleted as that element is gone as one
/// deleted as a user is, with its tokens, sandboxes and locks. (It stayed
/// among the users, and could be neither deleted nor made again.)
pub(super) fn with_users_deleted(model: &Model, ops: Vec<Op>, cache_limit: usize, now: u64) -> Result<Vec<Op>> {
    let deletes = |op: &Op| match op {
        Op::DeleteElement { dimension, .. }
        | Op::ReleaseElements { dimension }
        | Op::ReplaceHierarchy { dimension, .. }
        | Op::DeleteHierarchy { dimension, .. } => names_equal(dimension, CLIENTS),
        _ => false,
    };
    let Some(last) = ops.iter().rposition(deletes) else { return Ok(ops) };
    let mut after = model.clone();
    let mut out = Vec::with_capacity(ops.len() + 1);
    let mut rest = ops.into_iter();
    for _ in 0..=last {
        let op = rest.next().expect("up to the last of them");
        // (Of one element: that one alone is looked for among the users.)
        let one = match &op {
            Op::DeleteElement { hierarchy, name, .. } if deletes(&op) => {
                let clients = after.dimension(CLIENTS)?;
                let h = if hierarchy.is_empty() { clients.name() } else { hierarchy };
                clients.lookup(h, name).ok().map(|e| clients.element_name(e).to_string())
            }
            _ => None,
        };
        stage(&mut after, &op, &mut Vec::new(), cache_limit, now)?;
        let looks = deletes(&op);
        out.push(op);
        if !looks {
            continue;
        }
        let clients = after.dimension(CLIENTS)?.clone();
        let gone = |user: &str| {
            !clients
                .hierarchies()
                .any(|h| clients.try_lookup_in(h, user).is_some_and(|e| names_equal(clients.element_name(e), user)))
        };
        let users: Vec<String> = match &one {
            Some(name) => after.user(name).map(|u| u.name.clone()).into_iter().collect(),
            None => after.users.values().map(|u| u.name.clone()).collect(),
        };
        for name in users.into_iter().filter(|u| gone(u)) {
            // (Deleted next as it is: a transaction's, asked again by the
            // node that leads.)
            let next = rest.as_slice().iter().find_map(|op| match op {
                Op::DeleteUser { name: n } if names_equal(n, &name) => Some(true),
                Op::CreateUser { name: n, .. } if names_equal(n, &name) => Some(false),
                _ => None,
            });
            if next == Some(true) {
                continue;
            }
            let op = Op::DeleteUser { name };
            stage(&mut after, &op, &mut Vec::new(), cache_limit, now)?;
            out.push(op);
        }
    }
    out.extend(rest);
    Ok(out)
}
