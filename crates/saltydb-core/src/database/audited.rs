//! What the audit log says of a commit (`Engine.AuditLog`): the changes of
//! the model, and what is written in the cells of the security cubes (rights,
//! memberships, `IsDisabled`, the attributes of users and groups), which
//! changes who may do what as the operations on users and groups do.

use super::*;
use crate::store::Overlay;

/// An entry to be written: the object's type, its name, what was done.
pub(super) type Entry = (&'static str, String, String);

/// Whether a write of a cube's cells is in the audit log. (A name of no
/// control cube is not looked at further: every ordinary write asks.)
fn is_audited(cube: &str) -> bool {
    use crate::security::{is_security_attribute_cube, is_security_cube};
    cube.trim_start().starts_with('}') && (is_security_cube(cube) || is_security_attribute_cube(cube))
}

/// The entries of a commit's operations, the names of their cells those of
/// `model`; none without an audit log.
pub(super) fn entries<'o>(db: &Database, ops: impl IntoIterator<Item = &'o Op>, model: &Model) -> Vec<Entry> {
    match db.config.engine.audit_log {
        true => grouped_ops(ops, model),
        false => Vec::new(),
    }
}

/// The entries of a commit of cells alone (and of views and subsets), in
/// operations and in the overlays a transaction holds them in: `written`
/// are its cubes, `cleared` those it empties first. Nothing is looked at
/// where they are all ordinary cubes.
pub(super) fn entries_of_cells(
    db: &Database,
    model: &Model,
    ops: &[Op],
    written: &[Arc<Cube>],
    cleared: &[Arc<Cube>],
    [streamed, added]: [&[(Arc<Cube>, Overlay)]; 2],
) -> Vec<Entry> {
    if !db.config.engine.audit_log || !written.iter().any(|c| c.is_control()) {
        return Vec::new();
    }
    let mut rights = Rights::default();
    for cube in cleared.iter().filter(|c| is_audited(c.name())) {
        rights.of(cube.name()).cleared = true;
    }
    for (cells, adds) in [(streamed, false), (added, true)] {
        for (cube, cells) in cells.iter().filter(|(c, _)| is_audited(c.name())) {
            rights.of(cube.name()).write(model, cube, cells.len(), CellWrite::of_overlay(cells), adds);
        }
    }
    ops.iter().for_each(|op| rights.note(model, op));
    rights.entries().collect()
}

/// Writes entries to the audit log, for the user the thread acts for.
pub(super) fn write(db: &Database, entries: Vec<Entry>, now: u64) {
    if entries.is_empty() {
        return;
    }
    let user = crate::audit::actor();
    db.audit.append(entries.into_iter().map(|(object_type, object_name, description)| crate::audit::AuditEntry {
        id: 0,
        time: now,
        description: crate::audit::said_here(description, &user),
        user: user.clone(),
        object_type: object_type.to_string(),
        object_name,
        hash: String::new(),
    }));
}

/// Writes the entries of what was sent to a cluster's groups, by the node that
/// was asked for it: `done` is what became of it. One without an answer may
/// have been made, and is told as such; one refused was not.
pub(super) fn write_sent(db: &Database, mut entries: Vec<Entry>, done: &Result<u64>) {
    match done {
        Ok(_) => {}
        Err(Error::Cluster { sent: true, .. }) => {
            for (_, _, description) in &mut entries {
                description.push_str(" (sent, without an answer: it may not have been made)");
            }
        }
        Err(_) => return,
    }
    write(db, entries, now_ms());
}

/// Cells an entry names; the rest of a commit's in the cube are counted.
const NAMED: usize = 5;
/// Characters of a text an entry shows.
const SHOWN: usize = 60;

/// What a commit writes in the cells of security cubes: an entry a cube,
/// with the first cells and the count of the others. (Rights are loaded by
/// the million: an entry each would be the log.)
#[derive(Default)]
struct Rights(Vec<InCube>);

struct InCube {
    cube: String,
    cleared: bool,
    cells: usize,
    named: Vec<String>,
}

impl Rights {
    fn of(&mut self, cube: &str) -> &mut InCube {
        let at = self.0.iter().position(|w| names_equal(&w.cube, cube)).unwrap_or(self.0.len());
        if at == self.0.len() {
            self.0.push(InCube { cube: cube.to_string(), cleared: false, cells: 0, named: Vec::new() });
        }
        &mut self.0[at]
    }

    /// Notes an operation, where it writes or clears such a cube.
    fn note(&mut self, model: &Model, op: &Op) {
        let Some(name) = op.cells_of().filter(|c| is_audited(c)) else { return };
        let cube = model.cube(name).ok();
        let to = self.of(cube.map_or(name, |c| c.name()));
        match (op.cell_writes(), cube) {
            (None, _) => to.cleared = true,
            (Some((_, cells)), Some(cube)) => to.write(model, cube, cells.len(), cells.iter().cloned(), op.adds()),
            // (Deleted in the same commit.)
            (Some((_, cells)), None) => to.cells += cells.len(),
        }
    }

    fn entries(self) -> impl Iterator<Item = Entry> {
        let of = |w: InCube| {
            let mut said = Vec::new();
            if w.cleared {
                said.push("all cells cleared".to_string());
            }
            if w.cells > 0 {
                let more = w.cells - w.named.len();
                let (first, and) = (w.named.join(", "), if w.named.is_empty() { "" } else { ", and " });
                said.push(match more {
                    0 => format!("cells written: {first}"),
                    _ => format!("cells written: {first}{and}{more} more"),
                });
            }
            let mut text = said.join("; ");
            text[..1].make_ascii_uppercase();
            ("Cube", w.cube, text)
        };
        self.0.into_iter().filter(|w| w.cleared || w.cells > 0).map(of)
    }
}

impl InCube {
    fn write(&mut self, model: &Model, cube: &Cube, count: usize, cells: impl Iterator<Item = CellWrite>, adds: bool) {
        self.cells += count;
        let room = NAMED.saturating_sub(self.named.len());
        if room == 0 {
            return;
        }
        // (A user's attributes may be personal data: named, not shown.)
        let shown = !crate::security::is_security_attribute_cube(cube.name());
        let dims = model.cube_dimensions(cube).unwrap_or_default();
        let named = |cell: CellWrite| {
            let element = |(d, &e): (&Arc<Dimension>, &ElementId)| match d.element(e) {
                Some(_) => format!("'{}'", d.element_name(e)),
                None => "(deleted)".to_string(),
            };
            let at: Vec<String> = dims.iter().zip(&cell.coords).map(element).collect();
            let sign = if adds { "+" } else { "=" };
            let value = match &cell.value {
                CellValue::Number(n) => number_text(*n),
                CellValue::String(s) => format!("'{}'", s.chars().take(SHOWN).collect::<String>()),
            };
            match shown {
                true => format!("({}) {sign} {value}", at.join(", ")),
                false => format!("({})", at.join(", ")),
            }
        };
        self.named.extend(cells.take(room).map(named));
    }
}

/// A change's description with what it names (in quotes) left out: changes
/// of one kind to one object read the same.
fn kind_of(description: &str) -> String {
    let mut out = String::with_capacity(description.len());
    let mut quoted = false;
    for ch in description.chars() {
        if ch == '\'' {
            quoted = !quoted;
            out.push(ch);
        } else if !quoted {
            out.push(ch);
        }
    }
    out
}

/// A transaction's audit entries, the changes of one kind to one object as
/// one entry: "Element 'a' added, and 199 more of the same kind". (A
/// process building a dimension of 100,000 elements wrote 200,000 entries,
/// each written out and hashed: 3.4 times the time the build took without
/// the log.)
#[cfg(test)]
fn grouped(entries: impl Iterator<Item = (&'static str, String, String)>) -> Vec<(&'static str, String, String)> {
    let mut groups = Groups::default();
    for entry in entries {
        groups.add(entry);
    }
    groups.entries()
}

/// The audit entries of a transaction's operations, grouped (see
/// `grouped`). The operations a large build is made of (elements, edges,
/// attributes of a dimension) are counted by their kind and dimension
/// without being written out: only the first of each group is. (Written
/// out each, a dimension of 200,000 elements took a quarter longer to
/// build.)
fn grouped_ops<'o>(ops: impl IntoIterator<Item = &'o Op>, model: &Model) -> Vec<(&'static str, String, String)> {
    let mut groups = Groups::default();
    let mut rights = Rights::default();
    // The group of a kind of operation on a dimension, once known.
    let mut known: std::collections::HashMap<(u8, &str), usize> = std::collections::HashMap::new();
    for op in ops {
        let op = match op {
            Op::Addressed { op, .. } => op,
            op => op,
        };
        if op.cells_of().is_some() {
            rights.note(model, op);
            continue;
        }
        let quick = match op {
            Op::AddElement { dimension, .. } => Some((0, dimension.as_str())),
            Op::DeleteElement { dimension, .. } | Op::DetachElement { dimension, .. } => Some((1, dimension.as_str())),
            Op::AddEdge { dimension, .. } => Some((2, dimension.as_str())),
            Op::DeleteEdge { dimension, .. } => Some((3, dimension.as_str())),
            Op::AddAttribute { dimension, .. } => Some((4, dimension.as_str())),
            Op::DeleteAttribute { dimension, .. } => Some((5, dimension.as_str())),
            _ => None,
        };
        if let Some(&group) = quick.and_then(|q| known.get(&q)) {
            groups.out[group].4 += 1;
            continue;
        }
        let Some(entry) = audit_of(op) else { continue };
        let group = groups.add(entry);
        if let Some(q) = quick {
            known.insert(q, group);
        }
    }
    let mut entries = groups.entries();
    entries.extend(rights.entries());
    entries
}

/// Audit entries by object and kind, wherever they come in the transaction
/// (a dimension built adds an element, then its edge, then the next
/// element), in the order each group was first seen.
#[derive(Default)]
struct Groups {
    out: Vec<(&'static str, String, String, String, usize)>,
    at: std::collections::HashMap<(&'static str, String, String), usize>,
}

impl Groups {
    /// Counts an entry in its group, which is returned.
    fn add(&mut self, (object_type, object_name, description): (&'static str, String, String)) -> usize {
        let kind = kind_of(&description);
        match self.at.entry((object_type, object_name.clone(), kind.clone())) {
            std::collections::hash_map::Entry::Occupied(e) => {
                self.out[*e.get()].4 += 1;
                *e.get()
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(self.out.len());
                self.out.push((object_type, object_name, description, kind, 1));
                self.out.len() - 1
            }
        }
    }

    fn entries(self) -> Vec<(&'static str, String, String)> {
        self.out
            .into_iter()
            .map(|(t, n, d, _, count)| match count {
                1 => (t, n, d),
                _ => (t, n, format!("{d}, and {} more of the same kind", count - 1)),
            })
            .collect()
    }
}

/// What the audit log says of a model change: the object's type, its name
/// and what was done.
fn audit_of(op: &Op) -> Option<(&'static str, String, String)> {
    Some(match op {
        Op::CreateDimension { name } | Op::CreateEmptyDimension { name } => {
            ("Dimension", name.clone(), "Dimension created".into())
        }
        Op::DeleteDimension { name } => ("Dimension", name.clone(), "Dimension deleted".into()),
        Op::CreateHierarchy { dimension, name } => {
            ("Hierarchy", format!("{dimension}:{name}"), "Hierarchy created".into())
        }
        Op::DeleteHierarchy { dimension, name } => {
            ("Hierarchy", format!("{dimension}:{name}"), "Hierarchy deleted".into())
        }
        Op::ReplaceHierarchy { dimension, hierarchy, .. } => {
            ("Hierarchy", format!("{dimension}:{hierarchy}"), "Hierarchy replaced".into())
        }
        Op::AddElement { dimension, name, .. } => ("Dimension", dimension.clone(), format!("Element '{name}' added")),
        Op::DeleteElement { dimension, name, .. } | Op::DetachElement { dimension, name, .. } => {
            ("Dimension", dimension.clone(), format!("Element '{name}' deleted"))
        }
        Op::AddEdge { dimension, parent, child, .. } => {
            ("Dimension", dimension.clone(), format!("'{child}' added to '{parent}'"))
        }
        Op::DeleteEdge { dimension, parent, child, .. } => {
            ("Dimension", dimension.clone(), format!("'{child}' removed from '{parent}'"))
        }
        Op::AddAttribute { dimension, name, .. } => {
            ("Dimension", dimension.clone(), format!("Attribute '{name}' added"))
        }
        Op::DeleteAttribute { dimension, name } => {
            ("Dimension", dimension.clone(), format!("Attribute '{name}' deleted"))
        }
        Op::CreateSubset { dimension, hierarchy, name, .. } => {
            ("Subset", format!("{dimension}:{hierarchy}:{name}"), "Subset saved".into())
        }
        Op::DeleteSubset { dimension, hierarchy, name } => {
            ("Subset", format!("{dimension}:{hierarchy}:{name}"), "Subset deleted".into())
        }
        Op::AddSubsetElements { dimension, hierarchy, name, .. }
        | Op::RemoveSubsetElements { dimension, hierarchy, name, .. }
        | Op::SetSubsetAll { dimension, hierarchy, name } => {
            ("Subset", format!("{dimension}:{hierarchy}:{name}"), "Subset saved".into())
        }
        Op::CreateCube { name, .. } => ("Cube", name.clone(), "Cube created".into()),
        Op::DeleteCube { name } => ("Cube", name.clone(), "Cube deleted".into()),
        Op::SetRules { cube, rules } => {
            ("Cube", cube.clone(), if rules.is_some() { "Rules saved".into() } else { "Rules deleted".into() })
        }
        Op::CreateView { cube, view } => ("View", format!("{cube}:{}", view.name), "View saved".into()),
        Op::DeleteView { cube, name } => ("View", format!("{cube}:{name}"), "View deleted".into()),
        Op::PatchView { cube, name, .. } => ("View", format!("{cube}:{name}"), "View saved".into()),
        Op::SetProcess { process } => ("Process", process.name.clone(), "Process saved".into()),
        Op::PatchProcess { name, .. } => ("Process", name.clone(), "Process saved".into()),
        Op::DeleteProcess { name } => ("Process", name.clone(), "Process deleted".into()),
        Op::SetChore { chore } => ("Chore", chore.name.clone(), "Chore saved".into()),
        Op::PatchChore { name, .. } => ("Chore", name.clone(), "Chore saved".into()),
        Op::DeleteChore { name } => ("Chore", name.clone(), "Chore deleted".into()),
        Op::CreateUser { name, .. } => ("User", name.clone(), "User created".into()),
        Op::UpdateUser { name, password_hash, .. } => (
            "User",
            name.clone(),
            if password_hash.is_some() { "Password changed".into() } else { "User changed".into() },
        ),
        Op::DeleteUser { name } => ("User", name.clone(), "User deleted".into()),
        Op::CreateApiToken { user, token } => {
            ("User", user.clone(), format!("Application token '{}' created", token.name))
        }
        Op::DeleteApiToken { user, id } => ("User", user.clone(), format!("Application token {id} revoked")),
        Op::SetUserGroups { user, groups } => ("User", user.clone(), format!("Groups set to {}", groups.join(", "))),
        Op::SetAttribute { dimension, element, attribute, .. }
            if crate::security::is_security_attribute_cube(&format!("{ATTRIBUTES_PREFIX}{dimension}")) =>
        {
            ("Dimension", dimension.clone(), format!("Attribute '{attribute}' of '{element}' set"))
        }
        Op::CreateGroup { name } => ("Group", name.clone(), "Group created".into()),
        Op::DeleteGroup { name } => ("Group", name.clone(), "Group deleted".into()),
        _ => return None,
    })
}

#[cfg(test)]
mod audit_grouping_tests {
    use super::*;

    /// A transaction's changes of one kind to one object are one audit
    /// entry, however they interleave; other changes keep their own.
    #[test]
    fn like_changes_are_one_entry() {
        let e = |t: &'static str, n: &str, d: &str| (t, n.to_string(), d.to_string());
        let got = grouped(
            vec![
                e("Dimension", "Quay", "Element 'a' added"),
                e("Dimension", "Quay", "Edge 'T' -> 'a' added"),
                e("Dimension", "Quay", "Element 'b' added"),
                e("Dimension", "Quay", "Edge 'T' -> 'b' added"),
                e("Dimension", "Dock", "Element 'c' added"),
                e("Cube", "Ledger", "Cube created"),
            ]
            .into_iter(),
        );
        let descriptions: Vec<&str> = got.iter().map(|(_, _, d)| d.as_str()).collect();
        assert_eq!(
            descriptions,
            [
                "Element 'a' added, and 1 more of the same kind",
                "Edge 'T' -> 'a' added, and 1 more of the same kind",
                "Element 'c' added",
                "Cube created",
            ]
        );
    }

    /// Counting a build's operations by kind gives what writing each out
    /// and grouping the entries gives.
    #[test]
    fn operations_are_grouped_as_their_entries_are() {
        let element = |dimension: &str, name: &str| Op::AddElement {
            dimension: dimension.into(),
            hierarchy: String::new(),
            name: name.into(),
            element_type: crate::ElementType::Numeric,
        };
        let edge = |dimension: &str, child: &str| Op::AddEdge {
            dimension: dimension.into(),
            hierarchy: String::new(),
            parent: "T".into(),
            child: child.into(),
            weight: 1.0,
        };
        let ops = vec![
            Op::CreateDimension { name: "Quay".into() },
            element("Quay", "a"),
            edge("Quay", "a"),
            Op::CreateDimension { name: "Dock".into() },
            element("Dock", "c"),
            element("Quay", "b"),
            edge("Quay", "b"),
            Op::CreateCube { name: "Ledger".into(), dimensions: vec!["Quay".into(), "Dock".into()] },
            edge("Dock", "c"),
            element("Quay", "d"),
        ];
        let counted = grouped_ops(&ops, &Model::default());
        assert_eq!(counted, grouped(ops.iter().filter_map(audit_of)));
        assert!(counted.iter().any(|(_, n, d)| n == "Quay" && d == "Element 'a' added, and 2 more of the same kind"));
    }
}
