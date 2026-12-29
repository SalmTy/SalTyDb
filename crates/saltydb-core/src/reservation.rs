//! Data reservations: a user reserves a slice of a cube (an element or a
//! wildcard per dimension) so that, depending on the cube's
//! `DATARESERVATIONMODE` property, other users cannot write into it, or
//! writes need a reservation, as on the reference server.

use crate::name::names_equal;
use serde::{Deserialize, Serialize};

use std::sync::Arc;

use crate::dimension::Dimension;
use crate::model::Model;
use crate::name::NameKey;
use crate::{CellValue, Denial, ElementId};

/// A user's reservation of a slice of a cube.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    pub cube: String,
    pub user: String,
    /// One element name per cube dimension; empty for any element.
    pub address: Vec<String>,
    /// When it was acquired (seconds since the Unix epoch).
    pub time: u64,
}

/// `DATARESERVATIONMODE` of a cube (`}CubeProperties`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Reservations are kept but not enforced (also the empty default).
    Off,
    /// Writes into another user's reservation are refused.
    Allowed,
    /// Writes need the writer's own reservation; reservations are exclusive.
    Required,
    /// Writes need the writer's own reservation; reservations may overlap.
    RequiredShared,
}

impl Mode {
    pub fn parse(s: &str) -> Mode {
        match s.trim().to_ascii_uppercase().as_str() {
            "ALLOWED" => Mode::Allowed,
            "REQUIRED" => Mode::Required,
            "REQUIREDSHARED" => Mode::RequiredShared,
            _ => Mode::Off,
        }
    }
}

/// Whether `outer` (empty: any element) is `inner` or one of its ancestors
/// (a consolidation covers the elements beneath it).
fn element_covers(d: &Dimension, outer: &str, inner: &str) -> bool {
    if outer.is_empty() || names_equal(outer, inner) {
        return true;
    }
    let Some(h) = d.default_hierarchy() else { return false };
    match (d.lookup_in(h, outer), d.lookup_in(h, inner)) {
        (Ok(o), Ok(i)) => h.is_ancestor(o, i),
        _ => false,
    }
}

impl Reservation {
    /// Whether two addresses share a cell (`dims`: the cube's dimensions).
    pub fn overlaps(&self, dims: &[Arc<Dimension>], address: &[String]) -> bool {
        self.address
            .iter()
            .zip(address)
            .zip(dims)
            .all(|((a, b), d)| b.is_empty() || element_covers(d, a, b) || element_covers(d, b, a))
    }

    /// Whether this is another user's reservation sharing a cell with
    /// `address`: one that keeps `user` from reserving it.
    pub fn conflicts(&self, user: &str, dims: &[Arc<Dimension>], address: &[String]) -> bool {
        !names_equal(&self.user, user) && self.overlaps(dims, address)
    }

    /// Whether this reservation lies within `address`.
    pub fn within(&self, address: &[String]) -> bool {
        self.address.iter().zip(address).all(|(a, b)| b.is_empty() || (!a.is_empty() && names_equal(a, b)))
    }

    /// Whether the reservation covers a cell (element names per dimension).
    pub fn covers(&self, dims: &[Arc<Dimension>], cell: &[&str]) -> bool {
        self.address.iter().zip(cell).zip(dims).all(|((a, c), d)| element_covers(d, a, c))
    }

    pub fn same_address(&self, address: &[String]) -> bool {
        self.address.len() == address.len() && self.address.iter().zip(address).all(|(a, b)| names_equal(a, b))
    }

    /// `time|user|e1|...|en` (the reference server's `CubeDataReservationGet` form).
    pub fn describe(&self, delimiter: &str) -> String {
        let mut parts = vec![timestamp(self.time), self.user.clone()];
        parts.extend(self.address.iter().cloned());
        parts.join(delimiter)
    }
}

/// `yyyymmddhhmmss` (UTC).
pub fn timestamp(secs: u64) -> String {
    crate::time::utc(secs as i64).compact()
}

impl Model {
    /// The cube's reservations, newest first.
    pub fn reservations<'a>(&'a self, cube: &'a str) -> impl Iterator<Item = &'a Reservation> + 'a {
        self.reservations.iter().filter(move |r| names_equal(&r.cube, cube))
    }

    /// The cube's `DATARESERVATIONMODE`.
    pub fn reservation_mode(&self, cube: &str) -> Mode {
        use crate::security::{CUBES, CUBE_PROPERTIES};
        let Ok(props) = self.cube(CUBE_PROPERTIES) else { return Mode::Off };
        let (Some(c), Some(p)) =
            (self.control_id(CUBES, cube), self.control_id(CUBE_PROPERTIES, "DATARESERVATIONMODE"))
        else {
            return Mode::Off;
        };
        match self.read_cell(props, &[c, p]) {
            Ok(CellValue::String(s)) => Mode::parse(&s),
            _ => Mode::Off,
        }
    }

    /// Why `user` may not write a cell under the cube's reservations: a
    /// reservation is required, or another user's reservation, or `None`.
    /// (Cell by cell, by names: the oracle [`ReservationChecker`] is
    /// tested against.)
    #[cfg(test)]
    pub fn reservation_conflict(&self, cube: &str, user: &str, cell: &[&str]) -> Option<Denial> {
        let mode = self.reservation_mode(cube);
        if mode == Mode::Off {
            return None;
        }
        let Ok(dims) = self.cube(cube).and_then(|c| self.cube_dimensions(c)) else { return None };
        let mut own = false;
        let mut other = false;
        for r in self.reservations(cube).filter(|r| r.covers(&dims, cell)) {
            if names_equal(&r.user, user) {
                own = true;
            } else {
                other = true;
            }
        }
        verdict(mode, own, other)
    }

    /// Pre-resolves the cube's active data reservations for `user` so a batch
    /// of cell writes can be checked by `ElementId` without per-cell control
    /// cube reads, dimension lookups, or string hashing. Returns `None` when
    /// `DATARESERVATIONMODE` is `Off` (or `Allowed` with no other user's
    /// reservations). It covers exactly the cells `reservation_conflict`
    /// does: an address shorter or longer than the cube's dimensions is
    /// matched on the dimensions they share (the rest any element), and an
    /// element outside the default hierarchy is matched by its name.
    pub fn reservation_checker<'a>(
        &self,
        cube: &str,
        dims: &'a [Arc<Dimension>],
        user: &str,
    ) -> Option<ReservationChecker<'a>> {
        let mode = self.reservation_mode(cube);
        if mode == Mode::Off {
            return None;
        }
        CHECKERS_MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let user_key = NameKey::new(user);
        let mut entries = Vec::new();
        for r in self.reservations(cube) {
            let own = NameKey::new(&r.user) == user_key;
            if mode == Mode::Allowed && own {
                continue;
            }
            if mode == Mode::RequiredShared && !own {
                continue;
            }
            let matchers = r.address.iter().zip(dims).map(|(a, d)| DimCover::new(d, a)).collect();
            entries.push((own, matchers));
        }
        if mode == Mode::Allowed && entries.is_empty() {
            return None;
        }
        Some(ReservationChecker { mode, entries })
    }
}

/// What one dimension's part of a reservation's address covers.
enum DimCover<'a> {
    Any,
    Element {
        d: &'a Dimension,
        /// The default hierarchy: an element in it is covered when it is
        /// in `within`; one outside it is looked at by its name.
        home: Option<&'a crate::dimension::Hierarchy>,
        within: Within,
        name: String,
    },
}

/// The elements of the default hierarchy an address part covers.
enum Within {
    Nothing,
    One(ElementId),
    /// A consolidation: an element is covered when it is the consolidation
    /// or beneath it, found by walking up from the element (no set of its
    /// descendants is built: a reservation on a total over a million leaves
    /// would hold them all, once per reservation, for every write).
    Under(ElementId),
}

impl<'a> DimCover<'a> {
    fn new(d: &'a Dimension, a: &str) -> DimCover<'a> {
        if a.is_empty() {
            return DimCover::Any;
        }
        let home = d.default_hierarchy();
        let within = match home.map(|h| (h, d.lookup_in(h, a))) {
            Some((h, Ok(id))) if h.children(id).is_empty() => Within::One(id),
            Some((_, Ok(id))) => Within::Under(id),
            _ => Within::Nothing,
        };
        DimCover::Element { d, home, within, name: a.to_string() }
    }

    #[inline]
    fn covers(&self, id: ElementId) -> bool {
        match self {
            DimCover::Any => true,
            DimCover::Element { d, home, within, name } => match home {
                Some(h) if h.contains(id) => match within {
                    Within::Nothing => false,
                    Within::One(e) => *e == id,
                    Within::Under(e) => h.is_ancestor(*e, id),
                },
                // (An element outside the default hierarchy, rare in a write.)
                _ => element_covers(d, name, d.element_name(id)),
            },
        }
    }
}

/// How often the reservations of a cube were resolved for the cells of a
/// write (counted for the tests: once a request, not once a cell).
#[doc(hidden)]
pub static CHECKERS_MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Pre-resolved data reservation checker for a batch of cell writes on one cube.
pub struct ReservationChecker<'a> {
    mode: Mode,
    entries: Vec<(bool, Vec<DimCover<'a>>)>,
}

impl ReservationChecker<'_> {
    /// The same answer as `Model::reservation_conflict` for the cell.
    #[inline]
    pub fn conflict(&self, coords: &[ElementId]) -> Option<Denial> {
        let mut own = false;
        let mut other = false;
        for (is_own, matchers) in &self.entries {
            if matchers.iter().zip(coords).all(|(m, &c)| m.covers(c)) {
                if *is_own {
                    own = true;
                } else {
                    other = true;
                }
                if (self.mode == Mode::Allowed && other) || (self.mode == Mode::RequiredShared && own) || (own && other)
                {
                    break;
                }
            }
        }
        verdict(self.mode, own, other)
    }
}

/// Why a cell covered by the user's own reservations (`own`) and by
/// others' (`other`) may not be written under `mode`.
fn verdict(mode: Mode, own: bool, other: bool) -> Option<Denial> {
    match mode {
        Mode::Off => None,
        Mode::Allowed => other.then_some(Denial::Reserved),
        Mode::Required | Mode::RequiredShared if !own => Some(Denial::ReservationNeeded),
        Mode::Required if other => Some(Denial::Reserved),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dimension::{AttrValue, AttributeKind};
    use crate::security::{CUBES, CUBE_PROPERTIES};
    use crate::{Database, DatabaseConfig, ElementSpec, ElementType, Op};

    fn add(dim: &str, hier: &str, name: &str, t: ElementType) -> Op {
        Op::AddElement { dimension: dim.into(), hierarchy: hier.into(), name: name.into(), element_type: t }
    }

    fn edge(dim: &str, hier: &str, parent: &str, child: &str) -> Op {
        Op::AddEdge {
            dimension: dim.into(),
            hierarchy: hier.into(),
            parent: parent.into(),
            child: child.into(),
            weight: 1.0,
        }
    }

    /// Cube K over Rg (Tot = a + b, Sub = c, alias A1 of a; a second
    /// hierarchy Alt with Grp = a + c and a Sub of its own), Ms (vw = v + w)
    /// and Yr (y1, y2).
    fn model(dir: &std::path::Path) -> Arc<Database> {
        use ElementType::{Consolidated as C, Numeric as N};
        let db = Database::open(DatabaseConfig::in_dir("R", dir)).unwrap();
        let mut ops = vec![Op::CreateDimension { name: "Rg".into() }];
        for (n, t) in [("Tot", C), ("a", N), ("b", N), ("c", N), ("Sub", C)] {
            ops.push(add("Rg", "", n, t));
        }
        ops.extend([edge("Rg", "", "Tot", "a"), edge("Rg", "", "Tot", "b"), edge("Rg", "", "Sub", "c")]);
        ops.push(Op::CreateDimension { name: "Ms".into() });
        for (n, t) in [("v", N), ("w", N), ("vw", C)] {
            ops.push(add("Ms", "", n, t));
        }
        ops.extend([edge("Ms", "", "vw", "v"), edge("Ms", "", "vw", "w")]);
        ops.push(Op::CreateDimension { name: "Yr".into() });
        ops.extend([add("Yr", "", "y1", N), add("Yr", "", "y2", N)]);
        // (A user: the security objects, among them the cubes' properties.)
        ops.push(Op::CreateUser { name: "u1".into(), friendly_name: None, password_hash: None, enabled: true });
        db.execute(ops).unwrap();
        db.execute(vec![
            Op::CreateHierarchy { dimension: "Rg".into(), name: "Alt".into() },
            add("Rg", "Alt", "Grp", C),
            add("Rg", "Alt", "a", N),
            add("Rg", "Alt", "c", N),
            add("Rg", "Alt", "Sub", C),
            edge("Rg", "Alt", "Grp", "a"),
            edge("Rg", "Alt", "Grp", "c"),
            edge("Rg", "Alt", "Sub", "a"),
            Op::AddAttribute { dimension: "Rg".into(), name: "Code".into(), kind: AttributeKind::Alias },
            Op::SetAttribute {
                dimension: "Rg".into(),
                hierarchy: String::new(),
                element: "a".into(),
                attribute: "Code".into(),
                value: Some(AttrValue::Text("A1".into())),
            },
            Op::CreateCube { name: "K".into(), dimensions: vec!["Rg".into(), "Ms".into(), "Yr".into()] },
        ])
        .unwrap();
        db
    }

    fn set_mode(db: &Database, mode: &str) {
        db.write_cell(
            CUBE_PROPERTIES,
            &[ElementSpec::new("K"), ElementSpec::new("DATARESERVATIONMODE")],
            CellValue::String(mode.into()),
        )
        .unwrap();
    }

    fn reservation(user: &str, address: &[&str]) -> Reservation {
        Reservation {
            cube: "K".into(),
            user: user.into(),
            address: address.iter().map(|s| (*s).to_string()).collect(),
            time: 1,
        }
    }

    /// Every element of every hierarchy of each dimension.
    fn all_ids(d: &Dimension) -> Vec<ElementId> {
        let mut ids: Vec<ElementId> = d.hierarchies().flat_map(|h| h.members()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn conflict(m: &Model, dims: &[Arc<Dimension>], user: &str, coords: &[ElementId]) -> Option<Denial> {
        m.reservation_checker("K", dims, user).and_then(|c| c.conflict(coords))
    }

    /// The checker gives `reservation_conflict`'s answer for every cell of
    /// the cube (every element of every hierarchy), every mode, several
    /// users and reservations short of the cube's dimensions, longer than
    /// them, on consolidations, on an alias, on another hierarchy's
    /// consolidation and on a name the dimension does not have.
    #[test]
    fn the_checker_covers_the_cells_reservation_conflict_covers() {
        let dir = tempfile::tempdir().unwrap();
        let db = model(dir.path());
        let held = [
            reservation("u1", &["a", "", ""]),
            reservation("u2", &["Tot", "v"]),
            reservation("u1", &["", "vw"]),
            reservation("u2", &["Sub", "w", "y2"]),
            reservation("u2", &["A1", "", ""]),
            reservation("u1", &["nope", "", ""]),
            reservation("u1", &["Grp", "v", "y1", "extra"]),
            reservation("U2", &["Tot", "vw", "y1"]),
            reservation("u1", &[]),
        ];
        let mut sets: Vec<Vec<Reservation>> = held.iter().map(|r| vec![r.clone()]).collect();
        sets.push(held.to_vec());
        sets.push(vec![held[1].clone(), held[2].clone()]);
        let mut compared = 0usize;
        for mode in ["ALLOWED", "REQUIRED", "REQUIREDSHARED", ""] {
            set_mode(&db, mode);
            let base = db.model();
            assert!(base.dimension(CUBES).is_ok());
            for set in &sets {
                let mut m = (*base).clone();
                m.reservations = Arc::new(set.clone());
                let dims = m.cube_dimensions(m.cube("K").unwrap()).unwrap();
                let ids: Vec<Vec<ElementId>> = dims.iter().map(|d| all_ids(d)).collect();
                for &r in &ids[0] {
                    for &s in &ids[1] {
                        for &y in &ids[2] {
                            let coords = [r, s, y];
                            let names: Vec<&str> = dims.iter().zip(&coords).map(|(d, &e)| d.element_name(e)).collect();
                            for user in ["u1", "u2", "U1", "u3"] {
                                assert_eq!(
                                    conflict(&m, &dims, user, &coords),
                                    m.reservation_conflict("K", user, &names),
                                    "mode {mode:?}, user {user}, cell {names:?}, reservations {set:?}"
                                );
                                compared += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(compared > 1000, "{compared}");
    }

    /// A reservation shorter than the cube's dimensions covers every element
    /// of the dimensions it leaves out, and one on a consolidation covers
    /// the elements beneath it (worked out by hand).
    #[test]
    fn short_reservations_and_consolidations_are_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let db = model(dir.path());
        set_mode(&db, "REQUIRED");
        let mut m = (*db.model()).clone();
        m.reservations = Arc::new(vec![reservation("u2", &["Tot", "v"])]);
        let dims = m.cube_dimensions(m.cube("K").unwrap()).unwrap();
        let id = |d: usize, n: &str| dims[d].lookup_in(dims[d].default_hierarchy().unwrap(), n).unwrap();
        let (a, c, v, w, y2) = (id(0, "a"), id(0, "c"), id(1, "v"), id(1, "w"), id(2, "y2"));
        assert_eq!(conflict(&m, &dims, "u2", &[a, v, y2]), None, "u2's own reservation, any year");
        assert_eq!(conflict(&m, &dims, "u1", &[a, v, y2]), Some(Denial::ReservationNeeded), "u1 has none");
        assert_eq!(conflict(&m, &dims, "u2", &[c, v, y2]), Some(Denial::ReservationNeeded), "c is not under Tot");
        assert_eq!(conflict(&m, &dims, "u2", &[a, w, y2]), Some(Denial::ReservationNeeded), "w is not v");
        m.reservations = Arc::new(vec![reservation("u2", &["Tot", "v"]), reservation("u1", &["a"])]);
        assert_eq!(conflict(&m, &dims, "u1", &[a, v, y2]), Some(Denial::Reserved), "u2's covers it too");
        assert_eq!(conflict(&m, &dims, "u1", &[a, w, y2]), None, "only u1's covers it");
        set_mode(&db, "ALLOWED");
        let mut m = (*db.model()).clone();
        m.reservations = Arc::new(vec![reservation("u2", &["Tot"])]);
        assert_eq!(conflict(&m, &dims, "u1", &[a, w, y2]), Some(Denial::Reserved));
        assert_eq!(conflict(&m, &dims, "u1", &[c, w, y2]), None);
    }
}
