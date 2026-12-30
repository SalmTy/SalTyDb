//! What reading a cell hidden from the user gives: nothing, and nothing is
//! what a formula that reads it gives, by itself or within a function over
//! a set.

use super::*;

impl<'a> Evaluator<'a> {
    /// What reading a cell hidden from the user gives. A formula ends: a
    /// sum, a ratio or a condition worked out with the cell as empty, or
    /// without it, is a figure nobody else is shown. A condition or an
    /// order of an axis goes on, the cell as empty; a set of the query made
    /// so is no formula's to read (see `met_set`).
    pub(super) fn hidden_cell(&mut self) -> Result<V> {
        if !self.in_formula {
            self.take_empty();
            return Ok(V::Empty);
        }
        self.hid = true;
        Err(err("a cell the formula reads is hidden from the user"))
    }

    /// Counts a hidden cell taken as an empty one, or a question about a
    /// hidden member answered no: a set that is kept, or a figure over one,
    /// is known by it to be the user's own (see `met_set`, `mark`).
    pub(super) fn take_empty(&self) {
        self.taken_empty.set(self.taken_empty.get() + 1);
    }

    /// `v`, worked out in a function over a set: where it is a hidden
    /// cell's, so is the function at `key`, and the set need not be gone
    /// through again at the query's other cells.
    #[inline]
    pub(super) fn keep_hidden<T>(&mut self, key: Option<&KeptKey>, v: Result<T>) -> Result<T> {
        if v.is_err() && self.hid && self.collecting.is_none() {
            if let Some(key) = key {
                self.hidden_at.insert(key.clone());
            }
        }
        v
    }

    /// Notes of a figure kept at `key` that hidden cells were taken as
    /// empty in it, where more were than `before` it was worked out. An
    /// axis has it so again; to a formula it is a hidden cell itself.
    pub(super) fn mark(&mut self, key: &KeptKey, before: u64) {
        if self.taken_empty.get() > before {
            self.hidden_at.insert(key.clone());
        }
    }

    /// Reads a hidden cell where a function over a set is known to read
    /// one at `key` (see `keep_hidden`, `mark`).
    pub(super) fn known_hidden(&mut self, key: &KeptKey) -> Result<()> {
        if self.hidden_at.contains(key) {
            self.hidden_cell()?;
        }
        Ok(())
    }
}
