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

#[cfg(test)]
thread_local! {
    /// Values worked out in full by `eval_value` (a number and a member
    /// found before are not).
    static WORKED_OUT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Expressions answered by `eval_hiding`, their value beside whether a
    /// hidden member was met.
    static ASKED_HIDING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline(always)]
pub(super) fn note_worked_out() {
    #[cfg(test)]
    WORKED_OUT.set(WORKED_OUT.get() + 1);
}

#[inline(always)]
pub(super) fn note_asked_hiding() {
    #[cfg(test)]
    ASKED_HIDING.set(ASKED_HIDING.get() + 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CellWrite, Database, DatabaseConfig, Op};

    /// A condition asked at every member of a set: its member and its number
    /// are read without being worked out in full, and a value read is not
    /// asked beside it whether a hidden member was met.
    #[test]
    fn a_condition_takes_the_short_ways_to_its_values() {
        const N: usize = 200;
        let dir = tempfile::tempdir().unwrap();
        let mut config = DatabaseConfig::in_dir("D", dir.path());
        config.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(config).unwrap();
        let mut ops = Vec::new();
        let names = |d: &str, n: usize| (0..n).map(|i| format!("{d}{i}")).collect::<Vec<_>>();
        for (dim, names) in [("Quay", names("q", N)), ("Crate", names("c", 2))] {
            ops.push(Op::CreateDimension { name: dim.into() });
            ops.extend(names.into_iter().map(|name| Op::AddElement {
                dimension: dim.into(),
                hierarchy: String::new(),
                name,
                element_type: ElementType::Numeric,
            }));
        }
        ops.push(Op::CreateCube { name: "Dock".into(), dimensions: vec!["Quay".into(), "Crate".into()] });
        let cell = |i: usize| CellWrite { coords: vec![i as ElementId, 0], value: CellValue::Number(i as f64) };
        ops.push(Op::WriteCells { cube: "Dock".into(), cells: (0..N).map(cell).collect() });
        db.execute(ops).unwrap();
        let model = db.model();
        let counts = |condition: &str| {
            let query = format!(
                "SELECT FILTER({{[Quay].[Quay].Members}}, {condition}) ON 0 FROM [Dock] WHERE ([Crate].[Crate].[c1])"
            );
            let parsed = crate::mdx::parse_query(&query).unwrap();
            let before = (WORKED_OUT.get(), ASKED_HIDING.get());
            let r = crate::mdx::execute(&model, &parsed, crate::mdx::MdxOptions::default(), &crate::mdx::AllowAll);
            assert_eq!(r.unwrap().axes[0].tuples.len(), N - 3, "{condition}");
            (WORKED_OUT.get() - before.0, ASKED_HIDING.get() - before.1)
        };
        // (Each condition is asked twice at a member, once to note the cells
        // to read ahead; a member's name is looked up once.)
        let (short, hiding) = counts("[Crate].[Crate].[c0] > 2");
        assert!(short <= 2 * N + 1, "{short}: the condition itself, neither of its sides");
        assert_eq!(hiding, 0);
        // The function and its text are worked out, and none of it asks.
        let (long, hiding) = counts("[Crate].[Crate].[c0] > LEN('ab')");
        assert!(long >= 6 * N, "{long}");
        assert_eq!(hiding, 0);
        // (A part of a sum does ask.)
        assert!(counts("[Crate].[Crate].[c0] + 0 > 2").1 >= 2 * N);
    }
}
