//! What is asked of a change where it comes in, before it is staged and
//! logged: a rule kept here and not in `stage` holds for new changes alone.
//! (`stage` also applies what a log holds already, and what another node
//! proposed: refused or done otherwise there, a log written before the rule
//! was made stopped at that record, and the database did not open.)

use super::*;
use crate::security::{CELL_SECURITY_PREFIX, CLIENTS, OVERLAY_PREFIX};

/// Whether nothing here is asked of any of the operations: they write cells,
/// add elements and edges, or set attributes, which is what a load is made
/// of. (Any other is taken to be asked about: one that comes later is, until
/// it is named here.)
pub(super) fn ask_nothing(ops: &[Op]) -> bool {
    ops.iter().all(|op| {
        matches!(
            op,
            Op::WriteCells { .. }
                | Op::IncrementCells { .. }
                | Op::AddElement { .. }
                | Op::AddEdge { .. }
                | Op::SetAttribute { .. }
        )
    })
}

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
    #[cfg(test)]
    GONE_THROUGH.set(GONE_THROUGH.get() + ops.len());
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

#[cfg(test)]
thread_local! {
    /// Operations of this thread that what is asked here was asked of.
    static GONE_THROUGH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a load is made of is asked nothing where it comes in, however many
    /// transactions and operations it is; it is what would have been left as it
    /// is, also with locks, and beside an operation that is asked about it is
    /// asked too.
    #[test]
    fn a_load_is_asked_nothing_where_it_comes_in() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DatabaseConfig::in_dir("In", dir.path());
        config.storage.sync_mode = SyncMode::Never;
        let db = Database::open(config).unwrap();
        let (hierarchy, of) = (String::new, || "D".to_string());
        let element = |name: &str, element_type| Op::AddElement {
            dimension: of(),
            hierarchy: hierarchy(),
            name: name.into(),
            element_type,
        };
        let cells = || vec![CellWrite { coords: vec![0, 0], value: CellValue::Number(1.0) }];
        let load = || {
            vec![
                element("new", ElementType::Numeric),
                Op::AddEdge {
                    dimension: of(),
                    hierarchy: hierarchy(),
                    parent: "All".into(),
                    child: "new".into(),
                    weight: 1.0,
                },
                Op::SetAttribute {
                    dimension: of(),
                    hierarchy: hierarchy(),
                    element: "new".into(),
                    attribute: "Rate".into(),
                    value: Some(AttrValue::Number(2.0)),
                },
                Op::WriteCells { cube: "C".into(), cells: cells() },
                Op::IncrementCells { cube: "C".into(), cells: cells() },
            ]
        };
        db.execute(vec![
            Op::CreateDimension { name: of() },
            Op::CreateDimension { name: "E".into() },
            Op::AddElement {
                dimension: "E".into(),
                hierarchy: hierarchy(),
                name: "e".into(),
                element_type: ElementType::Numeric,
            },
            element("a", ElementType::Numeric),
            element("All", ElementType::Consolidated),
            Op::AddAttribute { dimension: of(), name: "Rate".into(), kind: AttributeKind::Numeric },
            Op::CreateCube { name: "C".into(), dimensions: vec![of(), "E".into()] },
            Op::CreateCube { name: "Other".into(), dimensions: vec![of(), "E".into()] },
            Op::CreateUser { name: "Rowan".into(), friendly_name: None, password_hash: None, enabled: true },
        ])
        .unwrap();
        // (As they were asked: no refusal, and nothing beside them.)
        db.execute(vec![Op::SetLock { target: LockTarget::Cube("Other".into()), owner: Some("Rowan".into()) }])
            .unwrap();
        let model = db.model();
        let text = |ops: &[Op]| format!("{ops:?}");
        assert!(ask_nothing(&load()));
        keep_unlocked(&model, &load()).unwrap();
        keep_shapes(&model, &load()).unwrap();
        keep_listed(&model, &load()).unwrap();
        assert!(!load().iter().any(clears_accounts));
        assert_eq!(text(&with_guards_deleted(&model, load())), text(&load()));
        assert_eq!(text(&with_users_deleted(&model, load(), 1, 1).unwrap()), text(&load()));
        // None of the others is taken for one.
        let deletes = Op::DeleteCube { name: "Other".into() };
        for op in [
            deletes.clone(),
            Op::ClearCube { cube: "C".into() },
            Op::DeleteElement { dimension: of(), hierarchy: hierarchy(), name: "a".into() },
            Op::DeleteUser { name: "Rowan".into() },
            // (What `keep_listed` asks about.)
            Op::CreateCube { name: "New".into(), dimensions: vec![of(), "E".into()] },
            Op::CreateDimension { name: "New".into() },
            Op::CreateEmptyDimension { name: "New".into() },
            Op::AddAttribute { dimension: "E".into(), name: "New".into(), kind: AttributeKind::String },
            Op::SetProcess { process: crate::ti::Process::new("New") },
            Op::SetChore { chore: crate::ti::Chore::new("New", 0) },
        ] {
            assert!(!ask_nothing(&[load().remove(0), op.clone()]), "{op:?}");
        }
        GONE_THROUGH.set(0);
        let mut tx = db.begin();
        tx.execute(load()).unwrap();
        for _ in 0..1000 {
            tx.execute(vec![Op::WriteCells { cube: "C".into(), cells: cells() }]).unwrap();
        }
        assert_eq!(GONE_THROUGH.get(), 0);
        // (Locked, and amid a load.)
        let refused = tx.execute(vec![Op::WriteCells { cube: "C".into(), cells: cells() }, deletes]);
        assert!(matches!(refused, Err(Error::AccessDenied { .. })), "{refused:?}");
        assert_eq!(GONE_THROUGH.get(), 2);
        tx.commit().unwrap();
    }
}
