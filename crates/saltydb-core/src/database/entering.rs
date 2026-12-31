//! What is asked of a change where it comes in, before it is staged and
//! logged: a rule kept here and not in `stage` holds for new changes alone.
//! (`stage` also applies what a log holds already, and what another node
//! proposed: refused or done otherwise there, a log written before the rule
//! was made stopped at that record, and the database did not open.)

use super::*;
use crate::security::{CELL_SECURITY_PREFIX, CLIENTS, OVERLAY_PREFIX};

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

/// Refuses to make a cube, a dimension, a process or a chore whose name is
/// written as an alias of another in the list of its kind (`}Cubes`,
/// `}Dimensions`, `}Processes`, `}Chores`): the list would not have it, and a
/// right written under its name would be the other's. (Not where an
/// operation before it changes the list or its attributes: the alias may be
/// gone by then.)
pub(super) fn keep_listed(model: &Model, ops: &[Op]) -> Result<()> {
    use crate::security::{CHORES, CUBES, DIMENSIONS, PROCESSES};
    for (i, op) in ops.iter().enumerate() {
        let (list, name) = match op {
            Op::CreateCube { name, .. } => (CUBES, name.clone()),
            Op::AddAttribute { dimension, .. }
                if model.dimension(dimension).is_ok_and(|d| d.attributes().len() == 0) =>
            {
                (CUBES, format!("{ATTRIBUTES_PREFIX}{dimension}"))
            }
            Op::CreateDimension { name } | Op::CreateEmptyDimension { name } if !name.starts_with('}') => {
                (DIMENSIONS, name.clone())
            }
            Op::SetProcess { process } if model.process(&process.name).is_err() => (PROCESSES, process.name.clone()),
            Op::SetChore { chore } if model.chore(&chore.name).is_err() => (CHORES, chore.name.clone()),
            _ => continue,
        };
        let Ok(listing) = model.dimension(list) else { continue };
        let Some(other) = listing.alias_written(&name).filter(|e| listing.element(*e).is_some()) else { continue };
        let attributes = format!("{ATTRIBUTES_PREFIX}{list}");
        let changes = |op: &Op| match op {
            Op::DeleteElement { dimension, .. }
            | Op::DetachElement { dimension, .. }
            | Op::ReplaceHierarchy { dimension, .. }
            | Op::DeleteAttribute { dimension, .. }
            | Op::SetAttribute { dimension, .. } => names_equal(dimension, list),
            op => op.cells_of().is_some_and(|c| names_equal(c, &attributes)),
        };
        if !ops[..i].iter().any(changes) {
            let other = listing.element_name(other);
            return Err(Error::invalid(format!(
                "the name '{name}' is an alias of '{other}' in {list}: take that away first"
            )));
        }
    }
    Ok(())
}

/// The cubes that restrict the cells of one: its cell security and its
/// security overlay.
fn guards(cube: &str) -> [String; 2] {
    [CELL_SECURITY_PREFIX, OVERLAY_PREFIX].map(|prefix| format!("{prefix}{cube}"))
}

/// The cubes as operations not staged yet leave them: those of a model,
/// with those the operations make and delete.
struct Cubes<'a> {
    model: &'a Model,
    changed: rustc_hash::FxHashMap<NameKey, Option<(&'a str, &'a [String])>>,
}

impl<'a> Cubes<'a> {
    fn of(model: &'a Model) -> Cubes<'a> {
        Cubes { model, changed: Default::default() }
    }

    /// The name and the dimensions of a cube, if there is one.
    fn get(&self, cube: &str) -> Option<(&'a str, &'a [String])> {
        match self.changed.get(&NameKey::new(cube)) {
            Some(changed) => *changed,
            None => self.model.cube(cube).ok().map(|c| (c.name(), c.dimensions())),
        }
    }

    fn then(&mut self, op: &'a Op) {
        match op {
            Op::CreateCube { name, dimensions } => {
                self.changed.insert(NameKey::new(name), Some((name, dimensions)));
            }
            Op::DeleteCube { name } => {
                self.changed.insert(NameKey::new(name), None);
            }
            _ => {}
        }
    }
}

/// [`crate::security::keep_shape`] of each operation, on the cubes as those
/// before it leave them.
pub(super) fn keep_shapes(model: &Model, ops: &[Op]) -> Result<()> {
    let mut cubes = Cubes::of(model);
    for op in ops {
        crate::security::keep_shape(op, |c| cubes.get(c).map(|(_, dimensions)| dimensions))?;
        cubes.then(op);
    }
    Ok(())
}

/// The deletions that go with that of `cube`: of its cell security and its
/// overlay, those of `named` that are there and that `next` (the operations
/// after it) does not delete as it is.
pub(super) fn guards_left(cube: &str, named: impl Fn(&str) -> Option<String>, next: &[Op]) -> Vec<Op> {
    let mut left = Vec::new();
    for guard in guards(cube) {
        let said = next
            .iter()
            .map_while(|op| match op {
                Op::DeleteCube { name } => Some(name),
                _ => None,
            })
            .any(|name| names_equal(name, &guard));
        if let Some(name) = named(&guard).filter(|_| !said) {
            left.push(Op::DeleteCube { name });
        }
    }
    left
}

/// The operations with the deletion of a cube's cell security and of its
/// security overlay after that of the cube, said in the log. (Left, they
/// held for a cube made later under the name, or, where that had other
/// dimensions, restricted nothing.) Whoever may delete the cube deletes
/// them with it: they are asked nothing about these.
pub(super) fn with_guards_deleted(model: &Model, ops: Vec<Op>) -> Vec<Op> {
    if !ops.iter().any(|op| matches!(op, Op::DeleteCube { .. })) {
        return ops;
    }
    let mut cubes = Cubes::of(model);
    let mut added: Vec<(usize, Vec<Op>)> = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        if let Op::DeleteCube { name } = op {
            let left = guards_left(name, |c| cubes.get(c).map(|(name, _)| name.to_string()), &ops[i + 1..]);
            if !left.is_empty() {
                added.push((i, left));
            }
        }
        cubes.then(op);
    }
    let mut added = added.into_iter().peekable();
    let mut out = Vec::with_capacity(ops.len() + 2);
    for (i, op) in ops.into_iter().enumerate() {
        out.push(op);
        if let Some((_, left)) = added.next_if(|(at, _)| *at == i) {
            out.extend(left);
        }
    }
    out
}
