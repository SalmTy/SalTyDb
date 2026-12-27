//! The cells of a query: grids read in blocks, calculated members worked
//! out over them, and the result's cells and axes.

use super::*;

/// Edge weights by parent (and hierarchy) and child.
type AxisWeights = rustc_hash::FxHashMap<(u16, ElementId), rustc_hash::FxHashMap<ElementId, f64>>;

/// What the tuples of an axis set: per tuple, the positions of the cube
/// and the element at each, one tuple after another in two arrays. (A
/// vector a tuple before, of sixteen bytes a member: as much again as the
/// axis's set itself, held beside it while the grid was read; memory audit
/// 28.)
#[derive(Default)]
struct AxisSets {
    /// (position, element) of every member of every tuple.
    pairs: Vec<(u32, ElementId)>,
    /// Where each tuple's end in `pairs`.
    ends: Vec<u32>,
}

impl AxisSets {
    fn with_capacity(tuples: usize, members: usize) -> Self {
        AxisSets { pairs: Vec::with_capacity(tuples.saturating_mul(members)), ends: Vec::with_capacity(tuples) }
    }

    fn len(&self) -> usize {
        self.ends.len()
    }

    /// Ends the tuple whose members were added last (`None`: more members
    /// than are counted).
    fn end_tuple(&mut self) -> Option<()> {
        self.ends.push(u32::try_from(self.pairs.len()).ok()?);
        Some(())
    }

    #[inline]
    fn tuple(&self, i: usize) -> &[(u32, ElementId)] {
        let from = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.pairs[from..self.ends[i] as usize]
    }
}

/// The coordinates of a grid's cells in their order (the first axis
/// fastest). They are made a stretch of the first axis at a time, copied and
/// then set a position at a time: made cell by cell they were a tenth of a
/// million-cell grid, and more or less with how the compiler laid out the
/// function they were made in.
struct Coordinates<'s> {
    /// The context's elements.
    base: &'s [ElementId],
    /// Per axis and tuple: the positions it sets, and to what.
    sets: &'s [AxisSets],
    /// Those of the first axis's tuples at the context, if they are many
    /// times in the grid.
    first: Vec<ElementId>,
    /// The tuples the next cell is of (at least one place: a grid of no
    /// axes is one cell).
    at: Vec<usize>,
}

impl<'s> Coordinates<'s> {
    /// Combinations of the other axes from which on the first axis's
    /// coordinates are copied, not made each time.
    const COPIED_FROM: usize = 8;

    fn new(base: &'s [ElementId], sets: &'s [AxisSets]) -> Self {
        let mut this = Coordinates { base, sets, first: Vec::new(), at: vec![0; sets.len().max(1)] };
        let others = sets.iter().skip(1).fold(1usize, |acc, a| acc.saturating_mul(a.len()));
        if let Some(tuples) = sets.first().filter(|_| others >= Self::COPIED_FROM) {
            let mut first = Vec::new();
            this.add_tuples(tuples, 0..tuples.len(), &mut first);
            this.first = first;
        }
        this
    }

    fn add_tuples(&self, tuples: &AxisSets, which: std::ops::Range<usize>, flat: &mut Vec<ElementId>) {
        flat.reserve(which.len() * self.base.len());
        for i in which {
            let at = flat.len();
            flat.extend_from_slice(self.base);
            for &(p, e) in tuples.tuple(i) {
                flat[at + p as usize] = e;
            }
        }
    }

    /// Adds the coordinates of the next `count` cells (there are as many).
    #[inline(never)]
    fn add(&mut self, mut count: usize, flat: &mut Vec<ElementId>) {
        let n = self.base.len();
        let width = self.sets.first().map_or(1, AxisSets::len);
        while count > 0 {
            let run = (width - self.at[0]).min(count);
            let here = self.at[0]..self.at[0] + run;
            let from = flat.len();
            match self.sets.first() {
                Some(tuples) if self.first.is_empty() => self.add_tuples(tuples, here, flat),
                Some(_) => flat.extend_from_slice(&self.first[here.start * n..here.end * n]),
                None => flat.extend_from_slice(self.base),
            }
            let added = &mut flat[from..];
            for (axis, at) in self.sets.iter().zip(&self.at).skip(1) {
                for &(p, e) in axis.tuple(*at) {
                    added[p as usize..].iter_mut().step_by(n).for_each(|id| *id = e);
                }
            }
            count -= run;
            self.at[0] += run;
            for (k, axis) in self.sets.iter().enumerate() {
                if self.at[k] < axis.len() {
                    break;
                }
                self.at[k] = 0;
                if let Some(next) = self.at.get_mut(k + 1) {
                    *next += 1;
                }
            }
        }
    }
}

impl<'a> Evaluator<'a> {
    /// The cells of a grid's tuples of elements, read as a block, for a
    /// grid that also has tuples with calculated members (see `execute`).
    /// The values read are kept for the formulas of those. `None` when no
    /// axis has a calculated member, when one has nothing else, or when the
    /// block path does not take the rest.
    pub(super) fn element_part(&mut self, ctx: &[Mem], axes: &[Vec<Tuple>]) -> Result<Option<ElementPart>> {
        // (Members of two hierarchies of one dimension meeting: cell by cell.)
        if !self.note_axes(ctx, axes.iter().filter_map(|a| a.first())) {
            return Ok(None);
        }
        let of_elements = |t: &Tuple| t.iter().all(|m| matches!(m.id, MId::Element(_)));
        // Each tuple's place among its axis's tuples of elements.
        let places: Vec<Vec<Option<usize>>> = axes
            .iter()
            .map(|a| {
                let mut next = 0;
                a.iter()
                    .map(|t| {
                        of_elements(t).then(|| {
                            next += 1;
                            next - 1
                        })
                    })
                    .collect()
            })
            .collect();
        let sizes: Vec<usize> = places.iter().map(|p| p.iter().flatten().count()).collect();
        if sizes.contains(&0) || sizes.iter().zip(axes).all(|(n, a)| *n == a.len()) {
            return Ok(None);
        }
        let mut part: Vec<Vec<Tuple>> =
            axes.iter().map(|a| a.iter().filter(|t| of_elements(t)).cloned().collect()).collect();
        let Some(cells) = self.element_grid(ctx, &mut part, &vec![false; axes.len()])? else { return Ok(None) };
        for i in 0..cells.len() {
            if let (Some(coords), Some(value)) = (cells.coords(i), cells.value(i)) {
                self.prefetched.insert(coords.to_vec(), value);
            }
        }
        Ok(Some(ElementPart { places, sizes, cells }))
    }

    /// Reads the cells of the grid in batches when the cube is stored on
    /// another node (instead of one round trip per cell).
    pub(super) fn prefetch(&mut self, ctx: &[Mem], axes: &[Vec<Tuple>]) -> Result<()> {
        let Some(cube) = self.cube else { return Ok(()) };
        if !self.note_axes(ctx, axes.iter().filter_map(|a| a.first())) {
            return Ok(());
        }
        let Some(total) = product(axes).filter(|t| *t > 0 && *t <= PREFETCH_MAX) else { return Ok(()) };
        let n = self.dims.len();
        let mut seen = std::collections::HashSet::new();
        let mut coords: Vec<Vec<ElementId>> = Vec::new();
        let mut idx = vec![0usize; axes.len()];
        for i in 0..total {
            crate::cancel::check_every(i, 4096)?;
            let mut c = ctx.to_vec();
            for (k, a) in axes.iter().enumerate().rev() {
                c = self.apply_tuple(&c, &a[idx[k]]);
            }
            if let Some(ids) = element_ids(&c[..n.min(c.len())]) {
                if seen.insert(ids.clone()) {
                    coords.push(ids);
                }
            }
            next_index(&mut idx, axes.iter().map(Vec::len));
        }
        if coords.len() < PREFETCH_MIN {
            return Ok(());
        }
        for chunk in coords.chunks(PREFETCH_BATCH) {
            // Cells another node holds come in one round trip; local ones
            // are computed as one slice.
            let refs: Vec<&[ElementId]> = chunk.iter().map(Vec::as_slice).collect();
            let values = self.read_block(cube, &refs)?;
            self.prefetched.extend(chunk.iter().cloned().zip(values));
        }
        Ok(())
    }

    /// The grid's cells when every member on the axes and in the context is
    /// an element of the cube (no calculated members): read in blocks as
    /// slices, straight from element ids, without a context or a cache per
    /// cell. `None` when the grid needs the general path.
    pub(super) fn element_grid(
        &mut self,
        ctx: &[Mem],
        axes: &mut [Vec<Tuple>],
        non_empty: &[bool],
    ) -> Result<Option<Cells>> {
        let Some(cube) = self.cube else { return Ok(None) };
        let n = self.dims.len();
        let total = self.cellset_size(axes)?;
        if ctx.len() < n || total < PREFETCH_MIN {
            return Ok(None);
        }
        if !self.note_axes(ctx, axes.iter().filter_map(|a| a.first())) {
            return Ok(None);
        }
        // Per axis tuple: the (position, element) it sets; a member of a
        // hierarchy outside the cube's dimensions or a calculated member
        // takes the general path.
        let mut sets: Vec<AxisSets> = Vec::with_capacity(axes.len());
        for a in axes.iter() {
            let mut per_tuple = AxisSets::with_capacity(a.len(), a.first().map_or(0, |t| t.len()));
            for t in a {
                for m in t {
                    let MId::Element(e) = m.id else { return Ok(None) };
                    let Some(p) = self.hiers[m.h as usize].pos else { return Ok(None) };
                    per_tuple.pairs.push((p as u32, e));
                }
                if per_tuple.end_tuple().is_none() {
                    return Ok(None);
                }
            }
            sets.push(per_tuple);
        }
        let Some(base) = element_ids(&ctx[..n]) else { return Ok(None) };
        // (The compiled rules are looked up once: every cell of the grid
        // is asked whether a rule gives it.)
        let compiled = self.model.compiled_rules(cube);
        let with_flags = self.opts.cell_flags;
        let picklists = with_flags.then(|| crate::picklist::Sources::new(self.model, cube, self.filter)).flatten();
        let format_string: Arc<str> = Arc::from("0.00");
        // Every cell of the grid, read in blocks (axis 0 fastest). A grid
        // read in one block (without NON EMPTY, or with it and no larger
        // than a block) has the coordinates of all its cells in one buffer,
        // `n` ids per cell, and its values beside them. A larger grid with
        // NON EMPTY is read sparse: a block's coordinates are a buffer of
        // its own, what the block keeps of the axes is noted as it is read,
        // and only its values that are not empty are kept, by their places,
        // a number in 16 bytes; the kept cells' coordinates are made again
        // from their tuples. (Every cell's coordinates and value were held
        // until NON EMPTY had seen them all: 172 MB at most for a grid of 3
        // million cells that kept 10,000, now 71 MB. A grid of one block
        // holds no more than a block of a sparse one, and its cells are the
        // ones read: made again from their tuples, a million cells NON
        // EMPTY that kept them all took a fifth longer to send.)
        let counts = |v: &CellValue| match v {
            CellValue::Number(x) => *x != 0.0,
            CellValue::String(s) => !s.is_empty(),
        };
        let mut keep: Vec<Option<Vec<bool>>> =
            axes.iter().zip(non_empty).map(|(a, ne)| ne.then(|| vec![false; a.len()])).collect();
        let non_empty_asked = keep.iter().any(Option::is_some);
        let mut all_values: Vec<CellValue> = Vec::new();
        // (Sparse: the numbers that are not zero, and the strings, but not
        // an empty one where a zero reads the same, by their places.)
        let mut numbers: Vec<(usize, f64)> = Vec::new();
        let mut texts: Vec<(usize, String)> = Vec::new();
        let mut coordinates = Coordinates::new(&base, &sets);
        let mut done = 0;
        let mut idx = vec![0usize; axes.len()];
        // Cells of another node come in round trips of a batch; local ones
        // in large blocks (a leaf grid is then one scan of its region), a
        // quarter as large with NON EMPTY (a block's values and coordinates
        // are what the grid holds at most, beside what it keeps).
        let batch = self.grid_batch(cube, non_empty_asked);
        let sparse = non_empty_asked && total > batch;
        let mut flat: Vec<ElementId> = if sparse { Vec::new() } else { Vec::with_capacity(total * n) };
        // NON EMPTY: an axis keeps the tuples with a non-empty cell against
        // the other axes (by its value, as in the general path); the cell
        // at `idx` counts or not, and `idx` moves on to the next cell.
        let note = |keep: &mut [Option<Vec<bool>>], idx: &mut [usize], counts: bool| {
            if counts && keep.iter().enumerate().any(|(k, m)| m.as_ref().is_some_and(|m| !m[idx[k]])) {
                for (k, m) in keep.iter_mut().enumerate() {
                    if let Some(m) = m {
                        m[idx[k]] = true;
                    }
                }
            }
            next_index(idx, axes.iter().map(Vec::len));
        };
        while done < total {
            crate::cancel::check()?;
            let from = done;
            done += batch.min(total - done);
            if sparse {
                flat.clear();
            }
            let start = flat.len();
            coordinates.add(done - from, &mut flat);
            let refs: Vec<&[ElementId]> = flat[start..].chunks_exact(n).collect();
            let values = self.read_block(cube, &refs)?;
            if !sparse {
                // (A grid read in one block is the block.)
                if all_values.is_empty() {
                    all_values = values;
                } else {
                    all_values.extend(values);
                }
                continue;
            }
            for (i, (v, ids)) in values.into_iter().zip(refs).enumerate() {
                note(&mut keep, &mut idx, counts(&v));
                match v {
                    CellValue::Number(0.0) => {}
                    CellValue::Number(x) => numbers.push((from + i, x)),
                    CellValue::String(s) if s.is_empty() && element_cell(&self.dims, ids).0 => {}
                    CellValue::String(s) => texts.push((from + i, s)),
                }
            }
        }
        if sparse {
            flat = Vec::new();
        } else if non_empty_asked {
            for v in &all_values {
                note(&mut keep, &mut idx, counts(v));
            }
        }
        // The kept grid, by index arithmetic into the cells read.
        let strides = strides(axes.iter().map(Vec::len));
        let kept = apply_keep(&keep, axes);
        let out_total = kept.iter().fold(1usize, |acc, k| acc * k.len());
        let (model, dims) = (self.model, &self.dims);
        let compiled = compiled.as_ref().and_then(|c| c.as_ref().as_ref().ok());
        // Where the cell at a place of the kept grid (axis 0 fastest) is
        // among the cells read.
        let at_of = |place: usize| -> usize {
            let (mut rest, mut at) = (place, 0usize);
            for (k, s) in kept.iter().zip(&strides) {
                at += k[rest % k.len()] * s;
                rest /= k.len();
            }
            at
        };
        // The coordinates of the cell at a place of the kept grid: the
        // context's, then what its tuples set (the first axis's first, as
        // they were read).
        let ids_of = |place: usize, out: &mut [ElementId]| {
            out.copy_from_slice(&base);
            let mut rest = place;
            for (k, tuples) in kept.iter().zip(&sets) {
                for &(p, e) in tuples.tuple(k[rest % k.len()]) {
                    out[p as usize] = e;
                }
                rest /= k.len();
            }
        };
        // A value read: a number, or a string.
        enum Got<'a> {
            Num(f64),
            Str(&'a str),
        }
        // The cell of these coordinates and value: its number, its flags,
        // and its string and picklist if it has them (an empty string is
        // the flag alone).
        type Made = (f64, u8, Option<String>, Option<crate::picklist::List>);
        let cell = |ids: &[ElementId], got: Got<'_>| -> Result<Made> {
            let (string_cell, consolidated) = element_cell(dims, ids);
            let (value, string, is_null) = match got {
                Got::Str(s) => (0.0, Some(s), false),
                Got::Num(x) if x == 0.0 && string_cell => (0.0, Some(""), false),
                Got::Num(0.0) => (0.0, None, true),
                Got::Num(x) => (x, None, false),
            };
            // (Asked only where the answer is wanted, or decides whether
            // a zero is a value: UNDEFVALS.)
            let rule_derived = match compiled {
                Some(c) if with_flags || c.undefvals => crate::rules::applies(model, cube, c, dims, ids)?,
                _ => false,
            };
            let is_null = is_null && !(rule_derived && compiled.is_some_and(|c| c.undefvals));
            // (None of a consolidation or a rule's cell: see
            // `CellView::shown_picklist`.)
            let listed = !rule_derived && !(consolidated && !string_cell);
            let picklist = picklists.as_ref().filter(|_| listed).and_then(|p| p.at(ids));
            let mut flags = 0;
            for (on, bit) in [
                (is_null, cells::NULL),
                (consolidated && !string_cell, cells::CONSOLIDATED),
                (rule_derived, cells::RULE_DERIVED),
                (string.is_some(), cells::STRING),
            ] {
                if on {
                    flags |= bit;
                }
            }
            Ok((value, flags, string.filter(|s| !s.is_empty()).map(str::to_string), picklist))
        };
        // The cells are made as the columns they are kept in (see
        // `Cells`): a number and a byte each, and their coordinates. Where
        // the grid was read in one block and nothing was left out, the
        // coordinates read are the cells' as they are.
        let whole = !sparse && out_total == total;
        let mut values = vec![0f64; out_total];
        let mut flags = vec![0u8; out_total];
        let mut coords: Vec<ElementId> = if whole { Vec::new() } else { vec![0; out_total * n] };
        // What a stretch of the cells from `from` on is: written to its
        // part of each column; the strings and picklists it has are given
        // back with their cells' numbers.
        type Beside = (Vec<(usize, String)>, Vec<(usize, crate::picklist::List)>);
        let fill = |from: usize, values: &mut [f64], flags: &mut [u8], coords: &mut [ElementId]| -> Result<Beside> {
            let mut beside: Beside = (Vec::new(), Vec::new());
            // (The places kept rise with the cells, so the values kept are
            // walked once.)
            let first = if !sparse || values.is_empty() { 0 } else { at_of(from) };
            let mut number = numbers.partition_point(|(at, _)| *at < first);
            let mut text = texts.partition_point(|(at, _)| *at < first);
            for i in 0..values.len() {
                let (value, flag, string, picklist) = if whole {
                    let at = from + i;
                    let got = match &all_values[at] {
                        CellValue::Number(x) => Got::Num(*x),
                        CellValue::String(s) => Got::Str(s),
                    };
                    cell(&flat[at * n..at * n + n], got)?
                } else if !sparse {
                    // (Read in one block: the cell's coordinates and value
                    // are among those read.)
                    let at = at_of(from + i);
                    coords[i * n..i * n + n].copy_from_slice(&flat[at * n..at * n + n]);
                    let got = match &all_values[at] {
                        CellValue::Number(x) => Got::Num(*x),
                        CellValue::String(s) => Got::Str(s),
                    };
                    cell(&coords[i * n..i * n + n], got)?
                } else {
                    let at = at_of(from + i);
                    let ids = &mut coords[i * n..i * n + n];
                    ids_of(from + i, ids);
                    while numbers.get(number).is_some_and(|(x, _)| *x < at) {
                        number += 1;
                    }
                    while texts.get(text).is_some_and(|(x, _)| *x < at) {
                        text += 1;
                    }
                    let got = match (numbers.get(number), texts.get(text)) {
                        (Some((x, v)), _) if *x == at => Got::Num(*v),
                        (_, Some((x, s))) if *x == at => Got::Str(s),
                        _ => Got::Num(0.0),
                    };
                    cell(ids, got)?
                };
                values[i] = value;
                flags[i] = flag;
                if let Some(s) = string {
                    beside.0.push((from + i, s));
                }
                if let Some(p) = picklist {
                    beside.1.push((from + i, p));
                }
            }
            Ok(beside)
        };
        let (busy, threads) = grid_threads(out_total, picklists.is_some());
        let per = out_total.div_ceil(threads).max(1);
        let parts: Vec<Result<Beside>> = if threads > 1 {
            let mut of_coords = coords.chunks_mut(per * n);
            crate::par::scope(|s| {
                let running: Vec<_> = values
                    .chunks_mut(per)
                    .zip(flags.chunks_mut(per))
                    .enumerate()
                    .map(|(part, (values, flags))| {
                        let coords = of_coords.next().unwrap_or_default();
                        let fill = &fill;
                        crate::par::spawn(s, move || fill(part * per, values, flags, coords))
                    })
                    .collect();
                // (A panic in one of them is raised again here.)
                running.into_iter().map(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
            })
        } else {
            vec![fill(0, &mut values, &mut flags, &mut coords)]
        };
        drop(busy);
        let (mut strings, mut lists) = (Vec::new(), Vec::new());
        for part in parts {
            let (s, p) = part?;
            strings.extend(s);
            lists.extend(p);
        }
        drop(all_values);
        Ok(Some(Cells::uniform(n, values, flags, if whole { flat } else { coords }, format_string, strings, lists)))
    }

    /// Cells read per block: a batch from another node; from this one large
    /// blocks (a leaf grid is then one scan of its region), a quarter as
    /// large with NON EMPTY (a block's values are held beside what is kept).
    fn grid_batch(&self, cube: &Cube, non_empty: bool) -> usize {
        if self.source.is_some_and(|s| s.is_remote(self.model, cube)) {
            PREFETCH_BATCH
        } else if non_empty {
            LOCAL_GRID_BATCH / 4
        } else {
            LOCAL_GRID_BATCH
        }
    }

    /// A calculated member's expression as a program over cells of
    /// elements, when it is one: numbers, arithmetic, comparisons, logic
    /// and `IIF` over members and tuples named in the query (and over
    /// other calculated members of the same hierarchy that are such
    /// programs themselves). Every cell it reads then has element
    /// coordinates that follow from the cell's own, so a grid's calculated
    /// cells can be worked out from cells read in blocks. `None`: the
    /// expression needs the interpreter (functions of the current member,
    /// sets, strings, members of other calculated hierarchies).
    ///
    /// `p` is the cube position of the calculated member's hierarchy;
    /// `over` the positions set by the tuples around this expression; each
    /// leaf found is added to `leaves` as the positions it sets.
    pub(super) fn block_program(
        &mut self,
        e: &Expr,
        ctx: &[Mem],
        p: usize,
        over: &[(usize, ElementId)],
        leaves: &mut Vec<Vec<(usize, ElementId)>>,
        depth: usize,
    ) -> Result<Option<BlockExpr>> {
        macro_rules! sub {
            ($e:expr) => {
                match self.block_program($e, ctx, p, over, leaves, depth)? {
                    Some(x) => Box::new(x),
                    None => return Ok(None),
                }
            };
        }
        Ok(Some(match e {
            Expr::Number(n) => BlockExpr::Const(V::Num(*n)),
            Expr::Null => BlockExpr::Const(V::Empty),
            Expr::Id(_) | Expr::Tuple(_) => {
                let items: &[Expr] = match e {
                    Expr::Tuple(items) => items,
                    _ => std::slice::from_ref(e),
                };
                let mut members: Vec<Mem> = Vec::with_capacity(items.len());
                for item in items {
                    let Expr::Id(parts) = item else { return Ok(None) };
                    // An attribute read through its dimension depends on the
                    // current member.
                    if self.attribute_shorthand(parts, ctx, true)?.is_some() {
                        return Ok(None);
                    }
                    match self.eval(item, ctx, None)? {
                        V::Member(Some(m)) => members.push(m),
                        // (Hidden from the user: the whole formula gives
                        // nothing, see `hidden_cell`.)
                        V::Member(None) if self.secured => return Ok(None),
                        // A member that does not exist: no tuple, no value.
                        V::Member(None) => return Ok(Some(BlockExpr::Const(V::Empty))),
                        _ => return Ok(None),
                    }
                }
                let mut set = over.to_vec();
                let mut inner: Option<u32> = None;
                for m in &members {
                    let Some(pos) = self.hiers[m.h as usize].pos else { return Ok(None) };
                    // A member of another hierarchy than the cell's has at
                    // this position meets it (`Evaluator::meet`): not laid
                    // out by position.
                    if self.several_at(pos) {
                        let apart = match self.axis_h.get(pos) {
                            Some(Some(h)) => *h == m.h,
                            Some(None) => ctx.get(pos).is_some_and(|base| !self.must_meet(*base, *m)),
                            None => false,
                        };
                        if !apart || over.iter().any(|(q, _)| *q == pos) {
                            return Ok(None);
                        }
                    }
                    match m.id {
                        MId::Element(el) => {
                            set.retain(|(q, _)| *q != pos);
                            set.push((pos, el));
                        }
                        // Another calculated member in the calculated
                        // member's place: its program, read from there.
                        MId::Calc(c) if pos == p && inner.is_none() => inner = Some(c),
                        MId::Calc(_) => return Ok(None),
                    }
                }
                match inner {
                    Some(c) => {
                        if depth >= BLOCK_PROGRAM_DEPTH {
                            return Ok(None);
                        }
                        // Elements named beside it for the same position
                        // would be replaced by it.
                        set.retain(|(q, _)| *q != p);
                        let expr = self.calcs[c as usize].expr.clone();
                        match self.block_program(&expr, ctx, p, &set, leaves, depth + 1)? {
                            Some(x) => BlockExpr::Calc(Box::new(x)),
                            None => return Ok(None),
                        }
                    }
                    None => {
                        // A cell that keeps the calculated member reads itself.
                        if !set.iter().any(|(q, _)| *q == p) {
                            return Ok(None);
                        }
                        leaves.push(set);
                        BlockExpr::Leaf(leaves.len() - 1)
                    }
                }
            }
            Expr::Unary { op: UnOp::Neg, expr } => BlockExpr::Neg(sub!(expr)),
            Expr::Unary { op: UnOp::Not, expr } => BlockExpr::Not(sub!(expr)),
            Expr::Binary { op: BinOp::Concat, .. } => return Ok(None),
            Expr::Binary { op, left, right } => {
                BlockExpr::Binary(*op, !self.model.mdx_ignores_case, sub!(left), sub!(right))
            }
            Expr::Call { name, args } if name.func() == Some(Func::Iif) && args.len() == 3 => {
                BlockExpr::Iif(sub!(&args[0]), sub!(&args[1]), sub!(&args[2]))
            }
            Expr::Call { name, args }
                if name.func().is_some_and(|f| functions::is_of_values(f, args.len())) && args.len() <= 8 =>
            {
                let mut subs = Vec::with_capacity(args.len());
                for a in args {
                    subs.push(*sub!(a));
                }
                BlockExpr::OfValues(name.func().expect("a function"), subs)
            }
            _ => return Ok(None),
        }))
    }

    /// The grid's cells when one axis has calculated members whose
    /// expressions are programs over element cells (see `block_program`)
    /// and everything else is elements: the element cells, and the cells
    /// the programs read, are read in blocks as in `element_grid`; a
    /// calculated cell is then its program over the values read. `None`
    /// when the grid needs the general path.
    pub(super) fn calc_grid(
        &mut self,
        ctx: &[Mem],
        axes: &mut [Vec<Tuple>],
        non_empty: &[bool],
    ) -> Result<Option<Cells>> {
        let Some(cube) = self.cube else { return Ok(None) };
        if !self.note_axes(ctx, axes.iter().filter_map(|a| a.first())) {
            return Ok(None);
        }
        if self.calcs.is_empty() {
            return Ok(None);
        }
        let n = self.dims.len();
        // (Within `MAX_SET_TUPLES`: `element_grid`, asked first, refuses a
        // larger grid.)
        let total: usize = axes.iter().map(Vec::len).product();
        if ctx.len() < n || total < PREFETCH_MIN {
            return Ok(None);
        }
        let Some(base) = element_ids(&ctx[..n]) else { return Ok(None) };
        // What each tuple sets (as in `element_grid`: two arrays an axis,
        // not a vector a tuple), and the calculated members of the one axis
        // that has them: which tuple, the member and its position.
        let mut sets: Vec<AxisSets> = Vec::with_capacity(axes.len());
        let mut calc_axis: Option<usize> = None;
        let mut calc_tuples: Vec<(usize, u32, usize)> = Vec::new();
        for (k, a) in axes.iter().enumerate() {
            let mut per_tuple = AxisSets::with_capacity(a.len(), a.first().map_or(0, |t| t.len()));
            for (i, t) in a.iter().enumerate() {
                let mut calc = false;
                for m in t {
                    let Some(p) = self.hiers[m.h as usize].pos else { return Ok(None) };
                    match m.id {
                        MId::Element(e) => per_tuple.pairs.push((p as u32, e)),
                        MId::Calc(c) if !calc && calc_axis.is_none_or(|x| x == k) => {
                            calc = true;
                            calc_tuples.push((i, c, p));
                            calc_axis = Some(k);
                        }
                        // Calculated members on two axes, or two in a tuple:
                        // their order of solving matters.
                        MId::Calc(_) => return Ok(None),
                    }
                }
                if per_tuple.end_tuple().is_none() {
                    return Ok(None);
                }
            }
            sets.push(per_tuple);
        }
        let Some(calc_axis) = calc_axis else { return Ok(None) };
        // Per tuple of the calculated axis: its calculated member, if it has one.
        let mut calc_of: Vec<Option<u32>> = vec![None; axes[calc_axis].len()];
        // The programs, by calculated member (its leaves as positions set).
        type Program = (BlockExpr, Vec<Vec<(usize, ElementId)>>);
        let mut programs: Vec<Option<Program>> = (0..self.calcs.len()).map(|_| None).collect();
        for (i, c, p) in calc_tuples {
            calc_of[i] = Some(c);
            if programs[c as usize].is_some() {
                continue;
            }
            let expr = self.calcs[c as usize].expr.clone();
            let mut leaves = Vec::new();
            match self.block_program(&expr, ctx, p, &[], &mut leaves, 0)? {
                Some(program) => programs[c as usize] = Some((program, leaves)),
                None => return Ok(None),
            };
        }
        let program = |c: u32| programs[c as usize].as_ref().expect("compiled");
        // The rows read along the calculated axis: its element tuples, then
        // per calculated tuple the cells its program reads (the tuple's own
        // elements, then what the leaf sets: a leaf has the last word, also
        // over the other axes). Deduplicated so leaves shared with element
        // tuples or other calculated members on the axis are read once!
        #[derive(PartialEq, Eq, Hash)]
        struct RowKey {
            base: Vec<(u32, ElementId)>,
            late: Vec<(usize, ElementId)>,
        }
        struct Row {
            /// The tuple of the calculated axis whose elements it sets.
            tuple: usize,
            late: Vec<(usize, ElementId)>,
        }
        let mut rows: Vec<Row> = Vec::new();
        let mut row_dedup: rustc_hash::FxHashMap<RowKey, usize> = Default::default();
        let mut row_of_leaf: Vec<Vec<usize>> = Vec::with_capacity(calc_of.len());
        let mut intern_row = |tuple: usize, late: Vec<(usize, ElementId)>| -> usize {
            let mut base_elems: Vec<(u32, ElementId)> = sets[calc_axis].tuple(tuple).to_vec();
            for &(p, e) in &late {
                if let Some(slot) = base_elems.iter_mut().find(|(bp, _)| *bp as usize == p) {
                    slot.1 = e;
                }
            }
            let late_only: Vec<(usize, ElementId)> =
                late.iter().copied().filter(|(p, _)| !base_elems.iter().any(|(bp, _)| *bp as usize == *p)).collect();
            let key = RowKey { base: base_elems, late: late_only };
            if let Some(&existing) = row_dedup.get(&key) {
                return existing;
            }
            let idx = rows.len();
            rows.push(Row { tuple, late });
            row_dedup.insert(key, idx);
            idx
        };
        for (tuple, calc) in calc_of.iter().enumerate() {
            match calc {
                None => row_of_leaf.push(vec![intern_row(tuple, Vec::new())]),
                Some(c) => {
                    let leaf_rows: Vec<usize> =
                        program(*c).1.iter().map(|leaf| intern_row(tuple, leaf.clone())).collect();
                    row_of_leaf.push(leaf_rows);
                }
            }
        }
        let lens: Vec<usize> =
            (0..axes.len()).map(|k| if k == calc_axis { rows.len() } else { axes[k].len() }).collect();
        let Some(read_total) =
            lens.iter().try_fold(1usize, |acc, l| acc.checked_mul(*l)).filter(|t| *t <= MAX_SET_TUPLES)
        else {
            return Ok(None);
        };
        let read_strides = strides(lens.iter().copied());
        let compiled = self.model.compiled_rules(cube);
        let picklists =
            self.opts.cell_flags.then(|| crate::picklist::Sources::new(self.model, cube, self.filter)).flatten();
        let n = n.max(1);
        let mut flat: Vec<ElementId> = Vec::with_capacity(read_total * n);
        let mut read: Vec<CellValue> = Vec::with_capacity(read_total);
        let mut idx = vec![0usize; lens.len()];
        let mut done = 0;
        // (With NON EMPTY in blocks a quarter as large, as in
        // `element_grid`: a block's values are held beside all those read.)
        let batch = self.grid_batch(cube, non_empty.iter().any(|x| *x));
        while done < read_total {
            crate::cancel::check()?;
            let from = done;
            while done < read_total && done - from < batch {
                let at = flat.len();
                flat.extend_from_slice(&base);
                for (k, a) in sets.iter().enumerate() {
                    let tuple = if k == calc_axis { rows[idx[k]].tuple } else { idx[k] };
                    for &(p, e) in a.tuple(tuple) {
                        flat[at + p as usize] = e;
                    }
                }
                for &(p, e) in &rows[idx[calc_axis]].late {
                    flat[at + p] = e;
                }
                next_index(&mut idx, lens.iter().copied());
                done += 1;
            }
            let refs: Vec<&[ElementId]> = flat[from * n..].chunks_exact(n).collect();
            let values = self.read_block(cube, &refs)?;
            read.extend(values);
        }
        // Which of the cells the programs read are hidden from the user
        // (none asked about where nothing may be). Asked here, once a cell:
        // the filter answers on the request's own thread alone.
        let mut hidden: Vec<bool> = Vec::new();
        if self.masks {
            let mut of_program = vec![false; rows.len()];
            for (calc, leaves) in calc_of.iter().zip(&row_of_leaf) {
                leaves.iter().filter(|_| calc.is_some()).for_each(|r| of_program[*r] = true);
            }
            let asked = |at: usize| of_program[at / read_strides[calc_axis] % rows.len()];
            let of_programs = flat.chunks_exact(n).enumerate().filter(|(at, _)| asked(*at));
            self.filter.ask_ahead(cube, &mut of_programs.map(|(_, ids)| ids));
            hidden.reserve_exact(read_total);
            for (at, ids) in flat.chunks_exact(n).enumerate() {
                crate::cancel::check_every(at, 65536)?;
                hidden.push(asked(at) && self.filter.cell_hidden(cube, ids));
            }
        }
        // Every cell of the grid: an element cell is one of the cells read,
        // a calculated cell its program over the cells read for its leaves.
        enum Cell {
            Read(usize),
            Calculated(V, u32),
        }
        let as_value = |v: &CellValue| V::from(v.clone());
        let mut keep: Vec<Option<Vec<bool>>> =
            axes.iter().zip(non_empty).map(|(a, ne)| ne.then(|| vec![false; a.len()])).collect();
        // The calculated cells worked out to find what NON EMPTY keeps, kept
        // for the result so none is worked out twice: a place for each
        // calculated cell of the grid (its calculated tuple's rank, then the
        // other axes' cells), none for an element cell, taken (and counted
        // in the query's memory) at the first calculated cell worked out.
        let calc_rank: Vec<u32> = {
            let mut next = 0u32;
            calc_of
                .iter()
                .map(|c| match c {
                    Some(_) => {
                        next += 1;
                        next - 1
                    }
                    None => u32::MAX,
                })
                .collect()
        };
        let calc_tuples = calc_of.iter().filter(|c| c.is_some()).count();
        let calc_stride: usize = axes[..calc_axis].iter().map(Vec::len).product();
        let calc_span = calc_stride * axes[calc_axis].len();
        let others_total = total / axes[calc_axis].len().max(1);
        let cache_slots = calc_tuples * others_total;
        const CALC_CACHE_MAX: usize = 2_000_000;
        let mut use_calc_cache =
            keep.iter().any(Option::is_some) && cache_slots <= CALC_CACHE_MAX && calc_cache_allowed();
        let mut calc_cache: Vec<Option<V>> = Vec::new();
        // The place of the grid's cell `i` (`idx` its tuples) among the calculated cells.
        let cache_slot = |i: usize, idx: &[usize]| -> usize {
            let other = i % calc_stride + (i / calc_span) * calc_stride;
            calc_rank[idx[calc_axis]] as usize * others_total + other
        };
        let axis_strides = strides(axes.iter().map(Vec::len));
        let make = |idx: &[usize], read: &[CellValue]| -> Cell {
            let mut others = 0usize;
            for (k, &i) in idx.iter().enumerate() {
                if k != calc_axis {
                    others += i * read_strides[k];
                }
            }
            let leaf_rows = &row_of_leaf[idx[calc_axis]];
            match calc_of[idx[calc_axis]] {
                None => Cell::Read(others + leaf_rows[0] * read_strides[calc_axis]),
                Some(c) => {
                    // (A formula that reads a hidden cell gives nothing.)
                    let met_hidden = std::cell::Cell::new(false);
                    let v = run_block(&program(c).0, &|leaf| {
                        let at = others + leaf_rows[leaf] * read_strides[calc_axis];
                        if hidden.get(at) == Some(&true) {
                            met_hidden.set(true);
                        }
                        as_value(&read[at])
                    });
                    let nothing = met_hidden.get() || matches!(v, V::Num(x) if x == 0.0);
                    Cell::Calculated(if nothing { V::Empty } else { v }, c)
                }
            }
        };
        // NON EMPTY, as in `element_grid`; a calculated cell counts when it
        // has a value.
        if keep.iter().any(Option::is_some) {
            let mut idx = vec![0usize; axes.len()];
            for i in 0..total {
                crate::cancel::check_every(i, 65536)?;
                if keep.iter().enumerate().any(|(k, m)| m.as_ref().is_some_and(|m| !m[idx[k]])) {
                    let counts = match make(&idx, &read) {
                        Cell::Calculated(v, _) => {
                            let non_empty = !Self::is_empty(&v);
                            if use_calc_cache && calc_cache.is_empty() {
                                let bytes = cache_slots.saturating_mul(std::mem::size_of::<Option<V>>());
                                // (Past the query's memory: worked out again where kept instead.)
                                if self.holding.take(bytes).is_ok() {
                                    calc_cache = vec![None; cache_slots];
                                    note_calc_cache(cache_slots);
                                } else {
                                    use_calc_cache = false;
                                }
                            }
                            if use_calc_cache {
                                calc_cache[cache_slot(i, &idx)] = Some(v);
                            }
                            non_empty
                        }
                        Cell::Read(at) => match &read[at] {
                            CellValue::Number(x) => *x != 0.0,
                            CellValue::String(s) => !s.is_empty(),
                        },
                    };
                    if counts {
                        for (k, m) in keep.iter_mut().enumerate() {
                            if let Some(m) = m {
                                m[idx[k]] = true;
                            }
                        }
                    }
                }
                next_index(&mut idx, axes.iter().map(Vec::len));
            }
        }
        let kept = apply_keep(&keep, axes);
        let plain_format: Arc<str> = Arc::from("0.00");
        let out_total = kept.iter().fold(1usize, |acc, k| acc * k.len());
        let mut formats_vec: Vec<Arc<str>> = vec![plain_format.clone()];
        let mut calc_fmt_id: Vec<u16> = vec![0; programs.len()];
        let mut any_custom_fmt = false;
        for (c, prog) in programs.iter().enumerate() {
            if prog.is_some() {
                let f: Arc<str> = self.calcs[c].format.as_deref().map_or_else(|| plain_format.clone(), Arc::from);
                let id = match formats_vec.iter().position(|k| Arc::ptr_eq(k, &f) || **k == *f) {
                    Some(at) => at as u16,
                    None if formats_vec.len() < u16::MAX as usize => {
                        formats_vec.push(f);
                        (formats_vec.len() - 1) as u16
                    }
                    None => (formats_vec.len() - 1) as u16,
                };
                if id != 0 {
                    any_custom_fmt = true;
                }
                calc_fmt_id[c] = id;
            }
        }
        let compiled_ok = compiled.as_ref().and_then(|c| c.as_ref().as_ref().ok());
        let check_rules = compiled_ok.filter(|c| self.opts.cell_flags || c.undefvals);
        let undefvals = compiled_ok.is_some_and(|c| c.undefvals);

        let mut values = vec![0f64; out_total];
        let mut flags = vec![0u8; out_total];
        let mut at_col = vec![u32::MAX; out_total];
        let mut len_col = vec![0u8; out_total];
        let mut fmt_col = if any_custom_fmt { vec![0u16; out_total] } else { Vec::new() };

        type PartOut = (Vec<ElementId>, Vec<(usize, String)>, Vec<(usize, crate::picklist::List)>);
        let model = self.model;
        let dims = &self.dims;
        let fill_part = |from: usize,
                         values: &mut [f64],
                         flags: &mut [u8],
                         at_col: &mut [u32],
                         len_col: &mut [u8],
                         mut fmt_col: Option<&mut [u16]>|
         -> Result<PartOut> {
            let count = values.len();
            let mut part_coords: Vec<ElementId> = Vec::with_capacity(count * n / 2);
            let mut part_strings: Vec<(usize, String)> = Vec::new();
            let mut part_picklists: Vec<(usize, crate::picklist::List)> = Vec::new();
            let mut pos = vec![0usize; kept.len()];
            if count > 0 {
                let mut rem = from;
                for (k, kk) in kept.iter().enumerate() {
                    let kl = kk.len().max(1);
                    pos[k] = rem % kl;
                    rem /= kl;
                }
            }
            let mut idx = vec![0usize; kept.len()];
            for i in 0..count {
                if (i & 65535) == 0 {
                    crate::cancel::check()?;
                }
                let mut flat_grid_idx = 0usize;
                for (((at, p), k), &s) in idx.iter_mut().zip(&pos).zip(&kept).zip(&axis_strides) {
                    let orig = k[*p];
                    *at = orig;
                    flat_grid_idx += orig * s;
                }
                let cell = match (calc_cache.is_empty(), calc_of[idx[calc_axis]]) {
                    (false, Some(c)) => match &calc_cache[cache_slot(flat_grid_idx, &idx)] {
                        Some(v) => Cell::Calculated(v.clone(), c),
                        None => make(&idx, &read),
                    },
                    _ => make(&idx, &read),
                };
                match cell {
                    Cell::Calculated(v, c) => {
                        let mut fl = crate::mdx::cells::CALCULATED;
                        if let Some(fc) = fmt_col.as_deref_mut() {
                            fc[i] = calc_fmt_id[c as usize];
                        }
                        match v {
                            V::Str(s) => {
                                fl |= crate::mdx::cells::STRING;
                                if !s.is_empty() {
                                    part_strings.push((from + i, s));
                                }
                                values[i] = 0.0;
                            }
                            V::Empty => {
                                fl |= crate::mdx::cells::NULL;
                                values[i] = 0.0;
                            }
                            V::Bool(b) => values[i] = f64::from(u8::from(b)),
                            other => values[i] = Self::num(&other),
                        }
                        flags[i] = fl;
                    }
                    Cell::Read(r) => {
                        let ids = &flat[r * n..r * n + n];
                        let v = &read[r];
                        let (string_cell, consolidated) = element_cell(dims, ids);
                        let rule_derived = match check_rules {
                            Some(c) => crate::rules::applies(model, cube, c, dims, ids)?,
                            None => false,
                        };
                        let mut fl = 0u8;
                        if consolidated && !string_cell {
                            fl |= crate::mdx::cells::CONSOLIDATED;
                        }
                        if rule_derived {
                            fl |= crate::mdx::cells::RULE_DERIVED;
                        }
                        // (Coordinates longer than the column can say, or past
                        // what it can address, are not kept, as `Cells::push`.)
                        if let Some(at) = coord_place(part_coords.len(), n) {
                            at_col[i] = at;
                            len_col[i] = n as u8;
                            part_coords.extend_from_slice(ids);
                        }
                        // (None of a consolidation or a rule's cell: see
                        // `CellView::shown_picklist`.)
                        let listed = !rule_derived && !(consolidated && !string_cell);
                        if let Some(p) = picklists.as_ref().filter(|_| listed).and_then(|p| p.at(ids)) {
                            part_picklists.push((from + i, p));
                        }
                        match v {
                            CellValue::String(s) => {
                                fl |= crate::mdx::cells::STRING;
                                if !s.is_empty() {
                                    part_strings.push((from + i, s.clone()));
                                }
                                values[i] = 0.0;
                            }
                            CellValue::Number(x) if *x == 0.0 && string_cell => {
                                fl |= crate::mdx::cells::STRING;
                                values[i] = 0.0;
                            }
                            CellValue::Number(0.0) => {
                                if !(rule_derived && undefvals) {
                                    fl |= crate::mdx::cells::NULL;
                                }
                                values[i] = 0.0;
                            }
                            CellValue::Number(x) => values[i] = *x,
                        }
                        flags[i] = fl;
                    }
                }
                next_index(&mut pos, kept.iter().map(Vec::len));
            }
            Ok((part_coords, part_strings, part_picklists))
        };

        let (busy, threads) = grid_threads(out_total, picklists.is_some());
        let threads = calc_grid_threads(picklists.is_none()).unwrap_or(threads);
        let per = out_total.div_ceil(threads).max(1);
        let parts: Vec<Result<PartOut>> = if threads > 1 {
            let mut of_at = at_col.chunks_mut(per);
            let mut of_len = len_col.chunks_mut(per);
            let mut of_fmt: Option<std::slice::ChunksMut<'_, u16>> = any_custom_fmt.then(|| fmt_col.chunks_mut(per));
            crate::par::scope(|s| {
                let running: Vec<_> = values
                    .chunks_mut(per)
                    .zip(flags.chunks_mut(per))
                    .enumerate()
                    .map(|(part, (v_chunk, f_chunk))| {
                        let a_chunk = of_at.next().unwrap();
                        let l_chunk = of_len.next().unwrap();
                        let fmt_chunk = of_fmt.as_mut().and_then(Iterator::next);
                        let fill_part = &fill_part;
                        crate::par::spawn(s, move || {
                            fill_part(part * per, v_chunk, f_chunk, a_chunk, l_chunk, fmt_chunk)
                        })
                    })
                    .collect();
                running.into_iter().map(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
            })
        } else {
            vec![fill_part(
                0,
                &mut values,
                &mut flags,
                &mut at_col,
                &mut len_col,
                any_custom_fmt.then_some(fmt_col.as_mut_slice()),
            )]
        };
        drop(busy);

        let mut resolved_parts = Vec::with_capacity(parts.len());
        let mut total_coords_len = 0usize;
        for p in parts {
            let p = p?;
            total_coords_len += p.0.len();
            resolved_parts.push(p);
        }
        let mut all_coords = Vec::with_capacity(total_coords_len);
        let mut all_strings = Vec::new();
        let mut all_picklists = Vec::new();
        for (part_idx, (p_coords, p_strings, p_picklists)) in resolved_parts.into_iter().enumerate() {
            let coord_offset = all_coords.len();
            if coord_offset > 0 && !p_coords.is_empty() {
                let c_start = part_idx * per;
                let c_end = ((part_idx + 1) * per).min(out_total);
                for (slot, len) in at_col[c_start..c_end].iter_mut().zip(&mut len_col[c_start..c_end]) {
                    if *slot != u32::MAX {
                        match coord_place(*slot as usize + coord_offset, *len as usize) {
                            Some(at) => *slot = at,
                            None => (*slot, *len) = (u32::MAX, 0),
                        }
                    }
                }
            }
            all_coords.extend(p_coords);
            all_strings.extend(p_strings);
            all_picklists.extend(p_picklists);
        }
        let mut cells = Cells::from_indexed(
            values,
            flags,
            all_coords,
            at_col,
            len_col,
            fmt_col,
            formats_vec,
            all_strings,
            all_picklists,
        );
        cells.shrink();
        note_calc_grid();
        Ok(Some(cells))
    }

    pub(super) fn cell_result(&mut self, coords: &[Mem]) -> Result<CellResult> {
        // (As it is: see `cell_unmasked`.)
        let v = self.cell_unmasked(coords)?;
        let coords = &coords[..self.dims.len().min(coords.len())];
        let calc = coords.iter().filter_map(|m| match m.id {
            MId::Calc(c) => Some(c),
            _ => None,
        });
        let calc_format =
            calc.clone().reduce(|a, b| self.outer_calc(a, b)).and_then(|c| self.calcs[c as usize].format.clone());
        let calculated = calc.count() > 0;
        let element_coords: Option<Vec<ElementId>> = (!calculated).then(|| {
            coords
                .iter()
                .map(|m| match m.id {
                    MId::Element(e) => e,
                    MId::Calc(_) => 0,
                })
                .collect()
        });
        let (string_cell, consolidated) =
            element_coords.as_ref().map_or((false, false), |ids| element_cell(&self.dims, ids));
        let format_string: Arc<str> = calc_format.map_or_else(|| Arc::from("0.00"), |f| Arc::from(f.as_str()));
        let (value, is_null) = match v {
            V::Str(s) => (CellValue::String(s), false),
            V::Empty if string_cell => (CellValue::String(String::new()), false),
            V::Empty => (CellValue::Number(0.0), true),
            V::Bool(b) => (CellValue::Number(f64::from(u8::from(b))), false),
            other => (CellValue::Number(Self::num(&other)), false),
        };
        let (calculates, undefvals) = match self.rules_kind {
            Some(kind) => kind,
            None => {
                let rules = self.cube.and_then(|c| self.model.compiled_rules(c));
                let kind = (rules.is_some(), rules.is_some_and(|c| c.as_ref().as_ref().is_ok_and(|c| c.undefvals)));
                self.rules_kind = Some(kind);
                kind
            }
        };
        let rule_derived = match (&element_coords, self.cube) {
            (Some(ids), Some(cube)) if calculates && (self.opts.cell_flags || undefvals) => {
                self.model.rule_applies(cube, ids)?
            }
            _ => false,
        };
        let is_null = is_null && !(rule_derived && undefvals);
        // (A cell of the cube's own elements is hidden by the server, by
        // its elements. One at which members meet has none to go by.)
        let hidden = calculated && self.cell_masked(coords);
        let (value, is_null) = if hidden { (CellValue::Number(0.0), true) } else { (value, is_null) };
        let picklist = match (&element_coords, self.cube) {
            _ if calculated || rule_derived || consolidated && !string_cell => None,
            (Some(ids), Some(cube)) if self.opts.cell_flags && crate::picklist::has_sources(self.model, cube) => {
                crate::picklist::picklist(self.model, cube, ids, self.filter)
            }
            _ => None,
        };
        Ok(CellResult {
            value,
            is_null,
            coords: element_coords.map(Coords::from),
            consolidated: consolidated && !string_cell,
            calculated,
            rule_derived,
            picklist,
            format_string,
            hidden,
            restricted: hidden,
            annotated: false,
        })
    }

    pub(super) fn axis_result(&self, set: &[Tuple]) -> AxisResult {
        let width = set.first().map_or(0, |t| t.len());
        let hierarchies: Vec<(Arc<Dimension>, String)> = set
            .first()
            .map(|t| {
                t.iter()
                    .map(|m| (self.hiers[m.h as usize].dim.clone(), self.hiers[m.h as usize].hier.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut places = vec![0u32; width * set.len()];
        // Which member is where: each looked up once (a member on an axis
        // of a crossjoin repeats, often in the next row).
        let mut members: Vec<AxisMember> = Vec::new();
        let mut mems: Vec<Mem> = Vec::new();
        let mut known: rustc_hash::FxHashMap<Mem, u32> = Default::default();
        // Edge weights by parent, each parent's children indexed once: a
        // parent with thousands of children is asked for by every one of
        // them.
        let mut weights = AxisWeights::default();
        let hierarchy_names: Vec<Arc<str>> = self.hiers.iter().map(|h| Arc::from(h.hier.as_str())).collect();
        let (mut text, mut path) = (String::new(), Vec::new());
        for (row, t) in set.iter().enumerate() {
            for (col, m) in t.iter().enumerate() {
                let member = if row > 0 && set[row - 1][col] == *m {
                    places[(row - 1) * width + col]
                } else {
                    *known.entry(*m).or_insert_with(|| {
                        members.push(self.axis_member(*m, &hierarchy_names, &mut weights, &mut text, &mut path));
                        mems.push(*m);
                        members.len() as u32 - 1
                    })
                };
                places[row * width + col] = member;
            }
        }
        // (The display flags are left to whoever asks for them: see
        // `ShownMembers`.)
        let shown = self.shown_members(mems);
        AxisResult { hierarchies, tuples: Tuples::of(members, places, width, set.len(), shown) }
    }

    /// A member as an axis reports it.
    fn axis_member(
        &self,
        m: Mem,
        hierarchy_names: &[Arc<str>],
        weights: &mut AxisWeights,
        text: &mut String,
        path: &mut Vec<ElementId>,
    ) -> AxisMember {
        let hi = &self.hiers[m.h as usize];
        let h = self.h(m.h);
        let (element, ordinal, weight) = match m.id {
            MId::Element(e) => {
                let tables = h.member_tables();
                let parent = match self.via_parent(m) {
                    Some(Mem { id: MId::Element(p), .. }) => Some(p),
                    _ => tables.parent(e),
                };
                // (Under a parent the user may know of, as `MEMBER_WEIGHT`.)
                let w = parent
                    .filter(|p| !self.secured || self.visible(Mem::el(m.h, *p)))
                    .and_then(|p| {
                        // (The first edge to a child counts, as a search in order finds it.)
                        let by_child = weights.entry((m.h, p)).or_insert_with(|| {
                            let mut by_child = rustc_hash::FxHashMap::default();
                            for (c, w) in h.children(p) {
                                by_child.entry(*c).or_insert(*w);
                            }
                            by_child
                        });
                        by_child.get(&e).copied()
                    })
                    .unwrap_or(0.0);
                (Some(e), tables.ordinal(e) as i64, w)
            }
            MId::Calc(c) => {
                let before = self.calcs[..c as usize].iter().filter(|x| x.h == m.h && x.meet.is_none()).count();
                // The reference server numbers calculated members from 2 x cardinality + 1.
                (None, 2 * h.len() as i64 + before as i64 + 1, 0.0)
            }
        };
        // (An element's names are copied once each, from where they are
        // kept and from a string kept for the whole axis.)
        let (name, unique_name): (Arc<str>, Arc<str>) = match m.id {
            MId::Element(e) if m.via == NO_VIA => {
                text.clear();
                let seen = |e: ElementId| self.visible(Mem::el(m.h, e));
                let seen = self.secured.then_some(&seen as names::Seen);
                Self::push_unique_name_of(text, path, &hi.dim, h, e, None, seen);
                (hi.dim.element_name(e).into(), text.as_str().into())
            }
            _ => (self.member_name(m).into(), self.unique_name(m).into()),
        };
        AxisMember {
            dimension: hi.dim.clone(),
            hierarchy: hierarchy_names[m.h as usize].clone(),
            element,
            name,
            unique_name,
            ordinal,
            weight,
            attributes_only: None,
        }
    }
}

/// Moves `idx`, a tuple of each axis of these lengths, to the next cell
/// (the first axis fastest).
#[inline]
pub(super) fn next_index(idx: &mut [usize], lens: impl IntoIterator<Item = usize>) {
    for (i, len) in idx.iter_mut().zip(lens) {
        *i += 1;
        if *i < len {
            return;
        }
        *i = 0;
    }
}

/// Each axis's stride among the cells of a grid of axes of these lengths
/// (the first axis fastest).
fn strides(lens: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut acc = 1usize;
    lens.into_iter()
        .map(|len| {
            let stride = acc;
            acc *= len;
            stride
        })
        .collect()
}

/// What NON EMPTY keeps (`keep`: per axis it applies to, whether each
/// tuple is kept): the places kept of each axis, all of one it does not
/// apply to. The tuples not kept are taken off the axes; those kept stay
/// where they are (a copy of each kept one was made beside the whole axis,
/// which is all of them where nothing is suppressed).
fn apply_keep(keep: &[Option<Vec<bool>>], axes: &mut [Vec<Tuple>]) -> Vec<Vec<usize>> {
    let kept = keep
        .iter()
        .zip(axes.iter())
        .map(|(m, a)| match m {
            Some(m) => (0..a.len()).filter(|i| m[*i]).collect(),
            None => (0..a.len()).collect(),
        })
        .collect();
    for (axis, m) in axes.iter_mut().zip(keep) {
        if let Some(m) = m {
            let mut at = 0;
            axis.retain(|_| {
                at += 1;
                m[at - 1]
            });
        }
    }
    kept
}

/// Whether a cell of these elements holds text (the last dimension's
/// element is a string one), and whether one of them is consolidated.
#[inline]
fn element_cell(dims: &[Arc<Dimension>], ids: &[ElementId]) -> (bool, bool) {
    let kind = |d: &Dimension, e: ElementId| {
        if (e as usize) < d.id_capacity() {
            d.element_type(e)
        } else {
            ElementType::Numeric
        }
    };
    let text = dims.last().zip(ids.last()).is_some_and(|(d, &e)| kind(d, e) == ElementType::String);
    (text, dims.iter().zip(ids).any(|(d, &e)| kind(d, e) == ElementType::Consolidated))
}

/// Grids of this many cells and more are made on several threads.
const GRID_CELLS_PARALLEL: usize = 1 << 16;

/// The threads a grid of `cells` is made on, and what holds them: a large
/// grid's cells are made on the cores other work leaves free (as many went
/// to making them, on one thread, as to reading their values on several:
/// 37 of 78 ms for a million cells). Not where cells have picklists: a list
/// of a dimension or a subset is worked out with the request's element
/// security, which keeps what it learns unshared and is asked on the
/// request's thread.
fn grid_threads(cells: usize, picklists: bool) -> (Option<crate::cube::BusyThreads>, usize) {
    let busy = (cells >= GRID_CELLS_PARALLEL && !picklists).then(crate::cube::take_threads);
    let threads = busy.as_ref().map_or(1, |b| b.0.min(cells / 16_384).max(1));
    (busy, threads)
}

/// Where coordinates of `len` ids begin in a column of them that holds
/// `start` ids, if the column can address them (`u32::MAX` says a cell
/// has none; a cell has at most `u8::MAX` ids), as `Cells::push` keeps them.
fn coord_place(start: usize, len: usize) -> Option<u32> {
    if len > u8::MAX as usize || start.saturating_add(len) >= u32::MAX as usize {
        return None;
    }
    u32::try_from(start).ok()
}

#[cfg(test)]
thread_local! {
    /// Tests: the places of calculated cells last taken on this thread.
    static CALC_CACHE_TAKEN: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Tests: no calculated cell kept between NON EMPTY and the result.
    static CALC_CACHE_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests: the grids with calculated members made on this thread.
    static CALC_GRIDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Tests: the threads a grid with calculated members is made on.
    static CALC_GRID_THREADS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[inline]
fn note_calc_cache(_slots: usize) {
    #[cfg(test)]
    CALC_CACHE_TAKEN.with(|c| c.set(Some(_slots)));
}

#[inline]
fn note_calc_grid() {
    #[cfg(test)]
    CALC_GRIDS.with(|c| c.set(c.get() + 1));
}

#[inline]
fn calc_cache_allowed() -> bool {
    #[cfg(test)]
    if CALC_CACHE_OFF.with(std::cell::Cell::get) {
        return false;
    }
    true
}

/// (Tests: the threads to make a grid on, where nothing keeps it on one.)
#[inline]
fn calc_grid_threads(_free: bool) -> Option<usize> {
    #[cfg(test)]
    if _free {
        return CALC_GRID_THREADS.with(std::cell::Cell::get);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The coordinates of a grid, made in stretches of any length, are the
    /// ones each cell's tuples give.
    #[test]
    fn coordinates_in_stretches() {
        let base: Vec<ElementId> = vec![7, 8, 9, 10];
        let axis = |positions: &[usize], len: usize| -> AxisSets {
            let mut sets = AxisSets::default();
            for t in 0..len {
                sets.pairs.extend(positions.iter().map(|p| (*p as u32, (100 * p + t) as ElementId)));
                sets.end_tuple().unwrap();
            }
            sets
        };
        for sets in [
            vec![],
            vec![axis(&[1, 3], 5)],
            vec![axis(&[2], 1), axis(&[0], 6)],
            vec![axis(&[1], 5), axis(&[3], 3)],
            vec![axis(&[2], 4), axis(&[0, 3], 9)],
            vec![axis(&[3], 3), axis(&[1], 4), axis(&[0], 5)],
            vec![axis(&[], 1), axis(&[2], 3)],
        ] {
            let total: usize = sets.iter().map(AxisSets::len).product();
            let mut expect = Vec::new();
            for cell in 0..total {
                let (mut ids, mut rest) = (base.clone(), cell);
                for a in &sets {
                    a.tuple(rest % a.len()).iter().for_each(|&(p, e)| ids[p as usize] = e);
                    rest /= a.len();
                }
                expect.extend(ids);
            }
            for batch in 1..=total {
                let (mut made, mut coordinates) = (Vec::new(), Coordinates::new(&base, &sets));
                let mut done = 0;
                while done < total {
                    let count = batch.min(total - done);
                    coordinates.add(count, &mut made);
                    done += count;
                }
                assert_eq!(made, expect, "{} axes, {batch} at a time", sets.len());
            }
        }
    }

    /// A cell's place in the column of coordinates: kept while the column
    /// can address it and the cell's ids fit its length byte, as
    /// `Cells::push` keeps them (`u32::MAX`: the cell has none).
    #[test]
    fn coordinates_past_the_column_are_not_kept() {
        let max = u32::MAX as usize;
        assert_eq!(coord_place(0, 3), Some(0));
        assert_eq!(coord_place(max - 4, 3), Some(u32::MAX - 4));
        assert_eq!(coord_place(max - 3, 3), None, "ends at u32::MAX");
        assert_eq!(coord_place(max, 3), None);
        assert_eq!(coord_place(max + 7, 3), None, "would wrap to 6");
        assert_eq!(coord_place(1 << 33, 3), None, "would wrap to 0");
        assert_eq!(coord_place(usize::MAX, 3), None);
        assert_eq!(coord_place(10, 255), Some(10));
        assert_eq!(coord_place(10, 256), None, "longer than the length byte says");
    }

    mod grids {
        use crate::mdx::{self, AllowAll, CellsetResult, MdxOptions};
        use crate::{CellValue, Database, DatabaseConfig, ElementType, Op};
        use std::cell::Cell;
        use std::sync::Arc;

        use super::super::{CALC_CACHE_OFF, CALC_CACHE_TAKEN, CALC_GRIDS, CALC_GRID_THREADS};

        /// Rg: Tot over r0..r{rows}; Mo: Jan, Feb; Ms: Sales, Units, Note
        /// (text). Sales of r{i} in Jan i % 7, Units i % 3, Feb Sales
        /// i % 4, a Note on every fifth.
        fn model(rows: usize) -> (tempfile::TempDir, Arc<Database>) {
            let dir = tempfile::tempdir().unwrap();
            let mut c = DatabaseConfig::in_dir("G", dir.path());
            c.storage.sync_mode = crate::config::SyncMode::Never;
            let db = Database::open(c).unwrap();
            let add = |d: &str, n: &str, t| Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name: n.into(),
                element_type: t,
            };
            let mut ops = vec![
                Op::CreateDimension { name: "Rg".into() },
                Op::CreateDimension { name: "Mo".into() },
                Op::CreateDimension { name: "Ms".into() },
                add("Rg", "Tot", ElementType::Consolidated),
                add("Mo", "Jan", ElementType::Numeric),
                add("Mo", "Feb", ElementType::Numeric),
                add("Ms", "Sales", ElementType::Numeric),
                add("Ms", "Units", ElementType::Numeric),
                add("Ms", "Note", ElementType::String),
            ];
            for i in 0..rows {
                ops.push(add("Rg", &format!("r{i}"), ElementType::Numeric));
                ops.push(Op::AddEdge {
                    dimension: "Rg".into(),
                    hierarchy: String::new(),
                    parent: "Tot".into(),
                    child: format!("r{i}"),
                    weight: 1.0,
                });
            }
            ops.push(Op::CreateCube { name: "K".into(), dimensions: vec!["Rg".into(), "Mo".into(), "Ms".into()] });
            db.execute(ops).unwrap();
            for i in 0..rows {
                let r = format!("r{i}");
                let at = |m: &str, me: &str| [r.as_str().into(), m.into(), me.into()];
                db.write_cell("K", &at("Jan", "Sales"), (i % 7) as f64).unwrap();
                db.write_cell("K", &at("Jan", "Units"), (i % 3) as f64).unwrap();
                db.write_cell("K", &at("Feb", "Sales"), (i % 4) as f64).unwrap();
                if i % 5 == 0 {
                    db.write_cell("K", &at("Jan", "Note"), CellValue::String(format!("n{i}"))).unwrap();
                }
            }
            (dir, db)
        }

        const WITH: &str =
            "WITH MEMBER [Ms].[Ms].[Ratio] AS [Ms].[Ms].[Sales] / [Ms].[Ms].[Units], FORMAT_STRING = '0.0' \
             MEMBER [Ms].[Ms].[Both] AS [Ms].[Ms].[Sales] + [Ms].[Ms].[Units] \
             MEMBER [Ms].[Ms].[Feb] AS ([Ms].[Ms].[Sales], [Mo].[Mo].[Feb]) - [Ms].[Ms].[Sales] ";

        fn run(db: &Database, q: &str) -> CellsetResult {
            mdx::execute(&db.model(), &mdx::parse_query(q).unwrap(), MdxOptions::default(), &AllowAll).unwrap()
        }

        /// Each cell as text: value, flags, format and coordinates.
        fn cells(r: &CellsetResult) -> Vec<String> {
            r.cells
                .iter()
                .map(|c| {
                    format!(
                        "{:?} null={} calc={} cons={} fmt={} at={:?}",
                        c.value,
                        c.is_null,
                        c.calculated,
                        c.consolidated,
                        c.format_string,
                        c.coords.as_deref()
                    )
                })
                .collect()
        }

        fn names(r: &CellsetResult, axis: usize) -> Vec<String> {
            r.axes[axis].tuples.iter().map(|t| t.iter().map(|m| m.name.clone()).collect::<Vec<_>>().join(".")).collect()
        }

        fn grids_made() -> usize {
            CALC_GRIDS.with(Cell::get)
        }

        /// Repeated tuples on both axes (an element and calculated members
        /// reading the same leaves, a member twice) give a cell each, and
        /// each is the cell asked for alone (a grid of one cell is worked
        /// out cell by cell, not as a grid).
        #[test]
        fn repeated_tuples_give_the_cells_asked_for_alone() {
            let (_dir, db) = model(6);
            let cols = ["Sales", "Ratio", "Sales", "Note", "Both", "Ratio", "Feb", "Units"];
            let rows = ["r0", "r1", "r1", "r5", "r3", "Tot", "r0"];
            let set = |d: &str, names: &[&str]| {
                names.iter().map(|n| format!("[{d}].[{d}].[{n}]")).collect::<Vec<_>>().join(", ")
            };
            for (on0, on1, d0, d1) in [(&cols[..], &rows[..], "Ms", "Rg"), (&rows[..], &cols[..], "Rg", "Ms")] {
                let before = grids_made();
                let q = format!(
                    "{WITH}SELECT {{{}}} ON 0, {{{}}} ON 1 FROM [K] WHERE ([Mo].[Mo].[Jan])",
                    set(d0, on0),
                    set(d1, on1)
                );
                let grid = run(&db, &q);
                assert_eq!(grids_made(), before + 1, "made as a grid: {q}");
                let got = cells(&grid);
                assert_eq!(got.len(), on0.len() * on1.len());
                for (j, b) in on1.iter().enumerate() {
                    for (i, a) in on0.iter().enumerate() {
                        let alone = run(
                            &db,
                            &format!(
                                "{WITH}SELECT {{[{d0}].[{d0}].[{a}]}} ON 0, {{[{d1}].[{d1}].[{b}]}} ON 1 FROM [K] WHERE ([Mo].[Mo].[Jan])"
                            ),
                        );
                        assert_eq!(got[j * on0.len() + i], cells(&alone)[0], "{a} x {b}");
                    }
                }
                // A tuple repeated gives the same cells as its first.
                let first = |names: &[&str], at: usize| names.iter().position(|n| *n == names[at]).unwrap();
                for (j, _) in on1.iter().enumerate() {
                    for (i, _) in on0.iter().enumerate() {
                        let k = first(on1, j) * on0.len() + first(on0, i);
                        assert_eq!(got[j * on0.len() + i], got[k]);
                    }
                }
            }
        }

        /// NON EMPTY keeps the calculated cells it worked out for the result
        /// in a place for each calculated cell only (none for an element
        /// cell), takes none where it worked out none, and the answers are
        /// those worked out without anything kept.
        #[test]
        fn non_empty_keeps_calculated_cells_only() {
            let (_dir, db) = model(40);
            let q = |non_empty_on: usize, cols: &str| {
                let ne = |k| if k == non_empty_on { "NON EMPTY " } else { "" };
                format!(
                    "{WITH}SELECT {}{{{cols}}} ON 0, {}{{[Rg].[Rg].Members}} ON 1 FROM [K] WHERE ([Mo].[Mo].[Jan])",
                    ne(0),
                    ne(1)
                )
            };
            let cols = "[Ms].[Ms].[Sales], [Ms].[Ms].[Ratio], [Ms].[Ms].[Units], [Ms].[Ms].[Feb], [Ms].[Ms].[Note]";
            // (41 rows, 5 columns: 2 calculated columns of 41 cells.)
            // (The same with the calculated members on the rows: their
            // cells are not side by side in the grid.)
            let q_rows = |non_empty_on: usize| {
                let ne = |k| if k == non_empty_on { "NON EMPTY " } else { "" };
                format!(
                    "{WITH}SELECT {}{{[Rg].[Rg].Members}} ON 0, {}{{{cols}}} ON 1 FROM [K] WHERE ([Mo].[Mo].[Jan])",
                    ne(0),
                    ne(1)
                )
            };
            for (query, taken) in [
                (q(0, cols), Some(2 * 41)),
                (q(1, cols), Some(2 * 41)),
                (q(2, cols), None),
                (q_rows(0), Some(2 * 41)),
                (q_rows(1), Some(2 * 41)),
            ] {
                CALC_CACHE_TAKEN.with(|c| c.set(None));
                let before = grids_made();
                let kept = run(&db, &query);
                assert_eq!(grids_made(), before + 1, "{query}");
                assert_eq!(CALC_CACHE_TAKEN.with(Cell::get), taken, "{query}");
                let mut plain = None;
                crate::scoped(&CALC_CACHE_OFF, true, || plain = Some(run(&db, &query)));
                let plain = plain.unwrap();
                assert_eq!(cells(&kept), cells(&plain), "{query}");
                assert_eq!((names(&kept, 0), names(&kept, 1)), (names(&plain, 0), names(&plain, 1)));
            }
            // The rows kept by a calculated first column: the cells it
            // worked out are kept.
            let first_decides = q(1, "[Ms].[Ms].[Feb], [Ms].[Ms].[Ratio]");
            CALC_CACHE_TAKEN.with(|c| c.set(None));
            let kept = run(&db, &first_decides);
            assert_eq!(CALC_CACHE_TAKEN.with(Cell::get), Some(2 * 41), "the first column is calculated");
            let mut plain = None;
            crate::scoped(&CALC_CACHE_OFF, true, || plain = Some(run(&db, &first_decides)));
            assert_eq!(cells(&kept), cells(&plain.unwrap()));
            // An element column first that has a value on every row: no
            // calculated cell is worked out to find what is kept, and no
            // place is taken.
            let rows_with_units =
                (0..40).filter(|i| i % 3 != 0).map(|i| format!("[Rg].[Rg].[r{i}]")).collect::<Vec<_>>();
            let element_only = format!(
                "{WITH}SELECT {{[Ms].[Ms].[Units], [Ms].[Ms].[Ratio]}} ON 0, NON EMPTY {{{}}} ON 1 FROM [K] WHERE ([Mo].[Mo].[Jan])",
                rows_with_units.join(", ")
            );
            CALC_CACHE_TAKEN.with(|c| c.set(None));
            let before = grids_made();
            let kept = run(&db, &element_only);
            assert_eq!(grids_made(), before + 1);
            assert_eq!(CALC_CACHE_TAKEN.with(Cell::get), None, "the element cells kept every row");
            assert_eq!(kept.cells.len(), 2 * rows_with_units.len());
        }

        /// A grid made on several threads is the grid made on one: values,
        /// texts, flags, formats and coordinates, with NON EMPTY and without.
        #[test]
        fn a_grid_made_on_several_threads_is_the_one_made_on_one() {
            let (_dir, db) = model(300);
            for non_empty in ["", "NON EMPTY "] {
                let q = format!(
                    "{WITH}SELECT {{[Ms].[Ms].[Sales], [Ms].[Ms].[Ratio], [Ms].[Ms].[Note], \
                     [Ms].[Ms].[Sales], [Ms].[Ms].[Feb]}} * {{[Mo].[Mo].[Jan], [Mo].[Mo].[Feb]}} ON 0, \
                     {non_empty}{{[Rg].[Rg].Members}} ON 1 FROM [K]"
                );
                let mut one = None;
                crate::scoped(&CALC_GRID_THREADS, Some(1), || one = Some(run(&db, &q)));
                let one = one.unwrap();
                for threads in [2, 3, 7] {
                    let before = grids_made();
                    let mut many = None;
                    crate::scoped(&CALC_GRID_THREADS, Some(threads), || many = Some(run(&db, &q)));
                    assert_eq!(grids_made(), before + 1);
                    let many = many.unwrap();
                    assert_eq!(cells(&many), cells(&one), "{threads} threads, {non_empty}");
                    assert_eq!(names(&many, 1), names(&one, 1));
                }
                assert!(one.cells.len() > 2000, "{}", one.cells.len());
                assert!(cells(&one).iter().any(|c| c.contains("\"n5\"")), "texts are in it");
            }
        }

        /// A user from whom cells of K are hidden, by the names of their
        /// elements, and the cells asked about.
        struct Hides<'a> {
            db: &'a Database,
            cells: &'a [[&'a str; 3]],
            asked: std::sync::Mutex<Vec<Vec<u32>>>,
            owner: std::thread::ThreadId,
        }

        impl<'a> Hides<'a> {
            fn new(db: &'a Database, cells: &'a [[&'a str; 3]]) -> Self {
                Hides { db, cells, asked: Default::default(), owner: std::thread::current().id() }
            }
        }

        impl mdx::MemberFilter for Hides<'_> {
            fn visible(&self, _: &str, _: &str, _: u32) -> bool {
                true
            }
            fn restricts_elements(&self) -> bool {
                false
            }
            fn hides_cells(&self, _: &crate::Cube) -> bool {
                !self.cells.is_empty()
            }
            fn cell_hidden(&self, cube: &crate::Cube, at: &[u32]) -> bool {
                assert_eq!(std::thread::current().id(), self.owner, "asked on its request's thread");
                self.asked.lock().unwrap().push(at.to_vec());
                let model = self.db.model();
                let name = |(d, e): (&str, &u32)| model.dimension(d).unwrap().element_name(*e).to_string();
                let names: Vec<String> = ["Rg", "Mo", "Ms"].into_iter().zip(at).map(name).collect();
                assert_eq!(cube.name(), "K");
                self.cells.iter().any(|k| k[..] == names[..])
            }
        }

        fn run_as(db: &Database, q: &str, cell_by_cell: bool, filter: &dyn mdx::MemberFilter) -> CellsetResult {
            let opts = MdxOptions { cell_by_cell, ..Default::default() };
            mdx::execute(&db.model(), &mdx::parse_query(q).unwrap(), opts, filter).unwrap()
        }

        /// Formulas over Sales and Units, each with a cell it may do
        /// without: what each reads of them is what the interpreter reads.
        const READS: [(&str, &str); 16] = [
            ("both", "{s} + {u}"),
            ("if", "IIF({s} > 3, {u}, 0 - 1)"),
            ("asks", "IIF({u} > 0, 1, 2)"),
            ("and", "IIF({s} > 3 AND {u} > 0, 1, 2)"),
            ("or", "IIF({s} > 3 OR {u} > 0, 1, 2)"),
            ("either", "IIF({s} > 3 XOR {u} > 0, 1, 2)"),
            ("first", "CoalesceEmpty({s}, {u}, 9)"),
            ("only", "CoalesceEmpty({u})"),
            ("text", "CoalesceEmpty([Ms].[Ms].[Note], {u})"),
            ("chosen", "CoalesceEmpty(IIF({s} > 1, [Ms].[Ms].[Note], {u}), 7)"),
            ("one", "CoalesceEmpty({s}, 5)"),
            ("round", "Round({s} / 3, {u})"),
            ("not", "IIF(NOT ({u} > 0), 1, 2)"),
            ("over", "[Ms].[Ms].[both] * 2"),
            ("late", "([Ms].[Ms].[Sales], [Mo].[Mo].[Feb]) - {s}"),
            ("deep", "IIF({s} > 3, [Ms].[Ms].[over], [Ms].[Ms].[first])"),
        ];

        /// A user from whom cells are hidden is given a grid by the same
        /// path as everybody else, a cell of it everybody's or none: none
        /// where the formula reads a hidden cell, and only there. Each cell
        /// read for a formula is asked about once, on the request's thread,
        /// and none where no cell may be hidden.
        #[test]
        fn a_grid_with_hidden_cells_is_made_as_one_without() {
            let (_dir, db) = model(40);
            // (Sales and Units: r0 0 0, r2 2 2, r5 5 2, r14 0 2, r4 4 1.)
            let hidden = [
                ["r5", "Jan", "Units"],
                ["r2", "Jan", "Units"],
                ["r14", "Jan", "Units"],
                ["r0", "Jan", "Units"],
                ["r9", "Feb", "Sales"],
                ["r4", "Jan", "Sales"],
                ["Tot", "Jan", "Units"],
            ];
            let at = |x: &str| x.replace("{s}", "[Ms].[Ms].[Sales]").replace("{u}", "[Ms].[Ms].[Units]");
            let with: String = READS.iter().map(|(n, x)| format!("MEMBER [Ms].[Ms].[{n}] AS {} ", at(x))).collect();
            let cols: Vec<String> = ["Sales", "Units"]
                .into_iter()
                .chain(READS.map(|(n, _)| n))
                .map(|n| format!("[Ms].[Ms].[{n}]"))
                .collect();
            let (cols, rows) = (cols.join(", "), "[Rg].[Rg].Members");
            for (on0, on1) in [(&*cols, rows), (rows, &*cols)] {
                for non_empty in ["", "NON EMPTY "] {
                    let q = format!(
                        "WITH {with} SELECT {{{on0}}} ON 0, {non_empty}{{{on1}}} ON 1 FROM [K] WHERE ([Mo].[Mo].[Jan])"
                    );
                    let made = |cell_by_cell: bool, filter: &dyn mdx::MemberFilter| {
                        let before = grids_made();
                        let r = run_as(&db, &q, cell_by_cell, filter);
                        assert_eq!(grids_made() - before, usize::from(!cell_by_cell), "{q}");
                        (cells(&r), names(&r, 0), names(&r, 1))
                    };
                    let all = made(false, &AllowAll);
                    assert_eq!(all, made(true, &AllowAll), "{q}");
                    let user = Hides::new(&db, &hidden);
                    let one_by_one = made(true, &user);
                    for (threads, cached) in [(1, true), (1, false), (4, true), (4, false)] {
                        user.asked.lock().unwrap().clear();
                        crate::scoped(&CALC_GRID_THREADS, Some(threads), || {
                            crate::scoped(&CALC_CACHE_OFF, !cached, || {
                                assert_eq!(made(false, &user), one_by_one, "{threads} threads, {cached}: {q}");
                            });
                        });
                        // (Sales, Units and Note of Jan, and Sales of Feb,
                        // of 41 rows.)
                        let mut asked = std::mem::take(&mut *user.asked.lock().unwrap());
                        assert_eq!(asked.len(), 4 * 41);
                        asked.sort();
                        asked.dedup();
                        assert_eq!(asked.len(), 4 * 41, "each once");
                    }
                    let nobody = Hides::new(&db, &[]);
                    assert_eq!(made(false, &nobody), all, "{q}");
                    assert!(nobody.asked.lock().unwrap().is_empty());
                }
            }
            // By hand, the formulas a row shows none of though others are
            // shown them: r5 (5, 2), r2 (2, 2), r14 (0, 2), r0 (0, 0),
            // without Units; r9 (2, 0) without Sales of Feb; r4 (4, 1)
            // without Sales; r1 with everything.
            let q = format!("WITH {with} SELECT {{{cols}}} ON 0, {{{rows}}} ON 1 FROM [K] WHERE ([Mo].[Mo].[Jan])");
            let (all, user) = (run(&db, &q), run_as(&db, &q, false, &Hides::new(&db, &hidden)));
            let (columns, at) = (names(&all, 0), names(&all, 1));
            let without = |row: &str| -> String {
                let r = at.iter().position(|n| n == row).unwrap() * columns.len();
                let none = |c: &usize| {
                    let (a, u) = (all.cells.get(r + c).unwrap(), user.cells.get(r + c).unwrap());
                    assert!(u.is_null || u.value == a.value, "{row} {}: {:?} {:?}", columns[*c], a.value, u.value);
                    u.is_null && !a.is_null
                };
                (0..columns.len()).filter(none).map(|c| columns[c].as_str()).collect::<Vec<_>>().join(" ")
            };
            for (row, none) in [
                ("r1", ""),
                ("r5", "both if asks and either only round not over deep"),
                ("r2", "both asks or either only text round not over"),
                ("r14", "both asks or either first only text chosen not over deep"),
                ("r0", "asks or either first chosen not deep"),
                ("r9", "late"),
                ("r4", "both if and or either first chosen one round over late deep"),
            ] {
                assert_eq!(without(row), none, "{row}");
            }
        }
    }
}
