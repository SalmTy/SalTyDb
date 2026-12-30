//! Picklists: allowed values offered for a cell.
//!
//! A cell's picklist comes from the `}PickList_<cube>` control cube (same
//! dimensions plus `}PickList`, element `Value`) when it holds a definition
//! for the cell, else from the `Picklist` attribute of the first cell
//! coordinate whose element has one. Definitions:
//!
//! * `static:A:B:C` (the character after `static` is the separator, e.g.
//!   `static|A|B`)
//! * `dimension:Dim`: the elements of the dimension's default hierarchy
//! * `subset:Dim:Subset`: the members of a public subset
//!
//! A list naming a dimension or a subset is the elements the user who asks
//! may read (none of a dimension hidden from them: it takes no value then,
//! whether or not the dimension has an element of the name): worked out with the request's element security (a dynamic
//! subset's query too), as any other list of elements is. Where that query
//! fails for them alone, for what it reads that is hidden from them, the
//! list is empty in the same way; one that fails for everybody is none.
//! A user who may
//! not read the cube's control cube is shown no picklist of its cells (of
//! the attribute neither), as on the reference server; a value written is
//! held to the cell's list all the same (see [`Sources::refuses`]).

use std::sync::Arc;

use parking_lot::Mutex;
use rustc_hash::FxHashMap;

use crate::cube::Cube;
use crate::dimension::{AttrValue, Dimension, ElementId};
use crate::mdx::MemberFilter;
use crate::model::Model;
use crate::value::CellValue;
use crate::{Error, Result};

const ATTRIBUTE: &str = "Picklist";

/// A picklist's values: one list for every cell given the same definition
/// (each cell of a cellset held a copy: 80 MB for a million cells).
pub type List = Arc<Vec<String>>;

/// The name of a cube's control cube of picklists is this and the cube's.
const CONTROL_PREFIX: &str = "}PickList_";

/// The name of the control cube that holds `cube`'s picklists.
pub fn control_cube(cube: &str) -> String {
    format!("{CONTROL_PREFIX}{cube}")
}

/// The cube whose picklists a control cube of picklists holds (`None`: not
/// such a cube's name).
pub fn cube_of_control(name: &str) -> Option<&str> {
    let n = CONTROL_PREFIX.len();
    (name.len() > n && name.get(..n)?.eq_ignore_ascii_case(CONTROL_PREFIX)).then(|| &name[n..])
}

/// Whether any picklist can apply to cells of a cube (cheap pre-check).
pub fn has_sources(model: &Model, cube: &Cube) -> bool {
    model.cube(&control_cube(cube.name())).is_ok()
        || cube.dimensions().iter().any(|d| model.dimension(d).is_ok_and(|d| d.attribute(ATTRIBUTE).is_some()))
}

/// The picklist values of a cell, if it has a picklist, as the user
/// `filter` answers for may see them.
pub fn picklist(model: &Model, cube: &Cube, coords: &[ElementId], filter: &dyn MemberFilter) -> Result<Option<List>> {
    Sources::new(model, cube, filter).map_or(Ok(None), |s| s.at(coords))
}

/// Where the picklists of a cube's cells come from, found once for the
/// cells of a request. (Every cell of a grid found the control cube by a
/// name it put together, both cubes' dimensions by name and the attribute
/// in each of them; a list given as a dimension or a subset was made anew
/// for every cell having it, a dynamic subset's query run for each.
/// Micro-optimizations audit 3.)
pub struct Sources<'a> {
    model: &'a Model,
    /// The asking user's element security.
    filter: &'a dyn MemberFilter,
    /// Whether the lists are to be shown (see [`Sources::of`]).
    shown: bool,
    /// The control cube, with the element of its last dimension the
    /// definitions are held at.
    control: Option<(&'a Cube, ElementId)>,
    dims: Vec<Arc<Dimension>>,
    /// The cube's dimensions that have the attribute, by position.
    with_attribute: Vec<usize>,
    /// The lists of the definitions, by the definition as written: the
    /// same for as long as the model is.
    lists: Mutex<FxHashMap<Box<str>, Option<List>>>,
    /// The list an element's attribute gives, by the position of its
    /// dimension in the cube and the element (its attribute was read, and
    /// its definition looked up, for every cell).
    attributes: Mutex<FxHashMap<(usize, ElementId), Option<List>>>,
    /// The definitions the control cube holds for cells asked about ahead (see
    /// `read_ahead`).
    ahead: Mutex<FxHashMap<Box<[ElementId]>, CellValue>>,
}

impl<'a> Sources<'a> {
    /// `None`: no cell of the cube has a picklist.
    pub fn new(model: &'a Model, cube: &Cube, filter: &'a dyn MemberFilter) -> Option<Self> {
        Self::of(model, cube, filter, true)
    }

    /// `shown`: the lists the user is shown (none where they may not read
    /// the control cube); the lists a value written is held to otherwise.
    fn of(model: &'a Model, cube: &Cube, filter: &'a dyn MemberFilter, shown: bool) -> Option<Self> {
        let dims = model.cube_dimensions(cube).ok()?;
        let control = model.cube(&control_cube(cube.name())).ok().and_then(|pc| {
            let pdims = model.cube_dimensions(pc).ok()?;
            if pdims.len() != dims.len() + 1 {
                return None;
            }
            let last = &pdims[dims.len()];
            let value = last.lookup_default("Value")?;
            Some((&**pc, value))
        });
        let with_attribute: Vec<usize> =
            dims.iter().enumerate().filter(|(_, d)| d.attribute(ATTRIBUTE).is_some()).map(|(p, _)| p).collect();
        if control.is_none() && with_attribute.is_empty() {
            return None;
        }
        if shown && control.is_some_and(|(pc, _)| !filter.cube_readable(pc) || filter.cube_masked(pc)) {
            return None;
        }
        Some(Sources {
            model,
            filter,
            shown,
            control,
            dims,
            with_attribute,
            lists: Mutex::new(FxHashMap::default()),
            attributes: Mutex::new(FxHashMap::default()),
            ahead: Mutex::new(FxHashMap::default()),
        })
    }

    /// The lists the values written to a cube's cells are held to (see
    /// [`Sources::refuses`]).
    pub fn held_to(model: &'a Model, cube: &Cube, filter: &'a dyn MemberFilter) -> Option<Self> {
        Self::of(model, cube, filter, false)
    }

    /// Whether the control cube's definitions rest on cells of other nodes.
    pub fn asks_elsewhere(&self) -> bool {
        self.control.is_some_and(|(pc, _)| {
            crate::rules::is_routed()
                && crate::rules::routed(|r| r.is_some_and(|r| crate::rules::rules_read_elsewhere(r, self.model, pc)))
        })
    }

    /// Reads what the control cube holds for `cells` together: where its rules
    /// read a cube of another node each was a round trip. (What does not come
    /// now is asked for again with its cell.)
    pub fn read_ahead<'k>(&self, cells: impl Iterator<Item = &'k [ElementId]>) {
        let Some((pc, value)) = self.control else { return };
        let keys: Vec<Vec<ElementId>> = cells.map(|k| k.iter().copied().chain([value]).collect()).collect();
        let refs: Vec<&[ElementId]> = keys.iter().map(Vec::as_slice).collect();
        let read = || crate::rules::with_remote_memo(|| self.model.read_many(pc, &refs));
        if let (Ok(definitions), None) = crate::unreached::apart(|| crate::unreached::heard(read)) {
            self.ahead.lock().extend(keys.into_iter().map(Vec::into_boxed_slice).zip(definitions));
        }
    }

    /// Whether a cell has a picklist without the value (nothing, an empty cell,
    /// is in every list). The list is the cell's whether or not the user may
    /// read the control cube (as on the reference server: a value is refused
    /// for a list the user is not shown), of the elements they may read.
    ///
    /// An error where the list is not known: what it goes by is on another node
    /// that did not answer, the rule that gives it fails (here or at that node),
    /// its subset's query is refused for want of memory, or the request has been
    /// cancelled. A value that cannot be checked is not written. (It was taken,
    /// as for a cell without a list.)
    pub fn refuses(&self, coords: &[ElementId], value: &CellValue) -> Result<bool> {
        let (text, number) = match value {
            CellValue::Number(n) => (String::new(), Some(*n)),
            CellValue::String(t) => (t.trim().to_lowercase(), None),
        };
        if number == Some(0.0) || number.is_none() && text.is_empty() {
            return Ok(false);
        }
        let list = self.at(coords)?;
        crate::cancel::check()?;
        Ok(list.is_some_and(|list| {
            !list.iter().any(|v| match number {
                Some(n) => v.trim().parse() == Ok(n),
                None => v.trim().to_lowercase() == text,
            })
        }))
    }

    /// The picklist values of the cell at `coords`, if it has a picklist. An
    /// error where what it goes by is on another node that did not answer:
    /// the cell may have one. (It was shown as one without.) Any other failure
    /// is an error of the lists values are held to alone: a cell is shown
    /// without a list then.
    pub fn at(&self, coords: &[ElementId]) -> Result<Option<List>> {
        if !crate::rules::is_routed() {
            return self.list_at(coords);
        }
        match crate::unreached::heard(|| self.list_at(coords)) {
            (list, None) => list,
            (_, Some(e)) => Err(e),
        }
    }

    /// What a definition was read as: a failure is none of a list shown.
    fn read<T>(&self, definition: Result<T>) -> Result<Option<T>> {
        match definition {
            Ok(d) => Ok(Some(d)),
            Err(_) if self.shown => Ok(None),
            Err(e) => Err(unknown(e)),
        }
    }

    fn list_at(&self, coords: &[ElementId]) -> Result<Option<List>> {
        if let Some((pc, value)) = self.control {
            let mut k = Vec::with_capacity(coords.len() + 1);
            k.extend_from_slice(coords);
            k.push(value);
            let known = self.ahead.lock().get(&k[..]).cloned();
            let definition = known.map_or_else(|| self.model.read_cell(pc, &k), Ok);
            if let Some(CellValue::String(def)) = self.read(definition)? {
                if let Some(v) = self.list(&def)? {
                    return Ok(Some(v));
                }
            }
        }
        for &p in &self.with_attribute {
            let (Some(d), Some(&e)) = (self.dims.get(p), coords.get(p)) else { break };
            let known = self.attributes.lock().get(&(p, e)).cloned();
            let list = match known {
                Some(list) => list,
                None => {
                    let list = match self.read(self.model.attribute(d, ATTRIBUTE, e))?.flatten().as_deref() {
                        Some(AttrValue::Text(def)) => self.list(def)?,
                        _ => None,
                    };
                    self.attributes.lock().insert((p, e), list.clone());
                    list
                }
            };
            if list.is_some() {
                return Ok(list);
            }
        }
        Ok(None)
    }

    /// Whether a definition lists elements of a dimension the user may not
    /// read: it offers them none, and takes no value of theirs. (Held to
    /// the whole list, a value written was a question whether the dimension
    /// has the element.)
    fn of_a_hidden_dimension(&self, def: &str) -> bool {
        let lower = def.to_ascii_lowercase();
        let named = match (lower.strip_prefix("dimension:"), lower.strip_prefix("subset:")) {
            (Some(_), _) => &def[10..],
            (_, Some(_)) => def[7..].split(':').next().unwrap_or_default(),
            _ => return false,
        };
        self.model.dimension(named).is_ok_and(|d| !self.filter.dimension_readable(d.name()))
    }

    fn list(&self, def: &str) -> Result<Option<List>> {
        let def = def.trim();
        if let Some(known) = self.lists.lock().get(def) {
            return Ok(known.clone());
        }
        // (Outside the lock: a dynamic subset's members are a query.)
        let made = match self.of_a_hidden_dimension(def) {
            true => Some(Arc::new(Vec::new())),
            false => self.read(parse(self.model, def, self.filter))?.flatten().map(Arc::new),
        };
        self.lists.lock().insert(def.into(), made.clone());
        Ok(made)
    }
}

/// Whether what failed may be done when asked again, whatever was asked: it
/// says nothing of the definition.
fn passes(e: &Error) -> bool {
    e.of_the_cluster()
        || matches!(
            e,
            Error::MemoryLimit(_) | Error::Cancelled | Error::LockTimeout(_) | Error::Deadlock(_) | Error::Io(_)
        )
}

/// The refusal of a value whose list is not known for `e`. (An error of the
/// list's own, such as a cube its rule names that is not there, is told as
/// one: it is not the cube written to that is missing.)
fn unknown(e: Error) -> Error {
    match passes(&e) {
        true => e,
        false => Error::invalid(format!("the value cannot be checked, as the cell's picklist fails: {e}")),
    }
}

/// The user of a filter with nothing hidden from them, and without private
/// subsets, which are nobody else's: whether a query fails for everybody.
struct Unrestricted<'a>(&'a dyn MemberFilter);

impl MemberFilter for Unrestricted<'_> {
    fn visible(&self, _: &str, _: &str, _: ElementId) -> bool {
        true
    }
    fn restricts_elements(&self) -> bool {
        false
    }
    fn user(&self) -> &str {
        self.0.user()
    }
}

/// The list of a definition (trimmed). An error where it is not known now
/// (see `passes`).
fn parse(model: &Model, def: &str, filter: &dyn MemberFilter) -> Result<Option<Vec<String>>> {
    match def.get(..7) {
        Some(kind) if kind.eq_ignore_ascii_case("subset:") => of_subset(model, &def[7..], filter),
        _ => Ok(written(model, def, filter)),
    }
}

/// The list of a definition that is no subset's.
fn written(model: &Model, def: &str, filter: &dyn MemberFilter) -> Option<Vec<String>> {
    let lower = def.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("static").map(|_| &def[6..]) {
        let mut chars = rest.chars();
        let sep = chars.next()?;
        return Some(chars.as_str().split(sep).map(str::to_string).collect());
    }
    if lower.starts_with("dimension:") {
        let d = model.dimension(&def[10..]).ok()?;
        let h = d.default_hierarchy()?;
        let hidden = filter.restricts_dimension(d.name());
        return Some(
            h.members()
                .filter(|&e| !hidden || filter.visible(d.name(), h.name(), e))
                .map(|e| d.element_name(e).to_string())
                .collect(),
        );
    }
    None
}

/// The list of a subset, given as `Dimension:Subset`.
fn of_subset(model: &Model, named: &str, filter: &dyn MemberFilter) -> Result<Option<Vec<String>>> {
    let found = || {
        let (dim, sub) = named.split_once(':')?;
        let d = model.dimension(dim).ok()?;
        let h = d.default_hierarchy()?;
        Some((d, h, h.subset(sub)?))
    };
    let Some((d, h, s)) = found() else { return Ok(None) };
    let hidden = filter.restricts_dimension(d.name());
    let Some(expr) = &s.expression else {
        // (The names of elements deleted since stay in a subset.)
        let there =
            |name: &&String| d.try_lookup_in(h, name).is_some_and(|e| !hidden || filter.visible(d.name(), h.name(), e));
        return Ok(Some(s.elements.iter().filter(there).cloned().collect()));
    };
    let members = |filter| crate::mdx::execute_set(model, expr, crate::mdx::MdxOptions::default(), filter);
    // (Refused for what other queries hold, it was taken for one that fails for
    // everybody, and any value was written.)
    match members(filter) {
        Ok(axis) => Ok(Some(axis.tuples.iter().filter_map(|t| t.first().map(|m| m.name.to_string())).collect())),
        Err(e) if passes(&e) => Err(e),
        // (No list, any value was taken: that of a cell whose list reads a
        // cube hidden from the user.)
        Err(_) => match members(&Unrestricted(filter)) {
            Ok(_) => Ok(Some(Vec::new())),
            Err(e) if passes(&e) => Err(e),
            Err(_) => Ok(None),
        },
    }
}
