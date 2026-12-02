//! Streaming a cellset's cells (large cellsets are written as they are sent).

use super::*;

/// Cellsets with more cells than this are streamed when their cells are
/// expanded.
const STREAM_CELLS: usize = 1_000;

/// A large cellset's response, written cell by cell as it is sent (the
/// reply's JSON is never built whole); `None` for small cellsets and
/// expansions the streamed form does not cover. A cell `$filter` or
/// `$orderby` picks the cells first, a node each (memory audit 19: every
/// cell was rendered into a JSON tree, several hundred bytes a cell).
pub(crate) fn stream_cellset(
    model: &Arc<Model>,
    cs: &Arc<Cellset>,
    opts: &QueryOptions,
    context: String,
    status: u16,
) -> R<Option<Reply>> {
    let n = cs.cells.read().len();
    if n < STREAM_CELLS {
        return Ok(None);
    }
    let items = expand_items(&Node::Cellset(cs.clone()), opts)?;
    let Some((_, cell_opts)) = items.iter().find(|(p, _)| p.eq_ignore_ascii_case("Cells")) else { return Ok(None) };
    if !streamable(cell_opts) {
        return Ok(None);
    }
    let cell_opts = cell_opts.clone();
    // (The compact format has no place for a count: the general form.)
    let compact_asked = compact_format() && cell_opts.expand.is_empty();
    if compact_asked && wants_count(&cell_opts) {
        return Ok(None);
    }
    let pick = picked_cells(model, cs, &cell_opts)?;
    let total = pick.as_ref().map_or(n, Vec::len);
    let rest = QueryOptions {
        expand: opts.expand.iter().filter(|e| !e.property.eq_ignore_ascii_case("Cells")).cloned().collect(),
        ..opts.clone()
    };
    // Compact: `{"@odata.context", "value": [id, axes.., [cells]]}`.
    let compact = compact_format() && cell_opts.expand.is_empty();
    let head = match if compact { None } else { cellset_head(model, cs, &rest, &items, &context) } {
        Some(head) => head,
        None => {
            let mut head = render_entity(model, &Node::Cellset(cs.clone()), &rest)?;
            prepend_context(&mut head, context);
            if compact {
                strip_etags(&mut head);
                head = compact_body(head);
                COMPACT_WRITTEN.with(|c| c.set(true));
            }
            serde_json::to_vec(&head).map_err(|e| Reply::error(500, "500", e.to_string()))?
        }
    };
    let (model, cs) = (model.clone(), cs.clone());
    let write = move |w: &mut dyn std::io::Write| -> std::io::Result<()> {
        if compact {
            // The value array, reopened to append the cells.
            w.write_all(&head[..head.len() - 2])?;
            w.write_all(if head[head.len() - 3] == b'[' { b"[" } else { b",[" })?;
            write_cells(w, &model, &cs, &cell_opts, pick.as_deref())?;
            return w.write_all(b"]]}");
        }
        // The head object, reopened to append the cells.
        w.write_all(&head[..head.len() - 1])?;
        w.write_all(if head.len() > 2 { b"," } else { b"" })?;
        if wants_count(&cell_opts) {
            write!(w, "\"Cells@odata.count\":{total},")?;
        }
        w.write_all(b"\"Cells\":[")?;
        write_cells(w, &model, &cs, &cell_opts, pick.as_deref())?;
        w.write_all(b"]}")
    };
    Ok(Some(Reply::new(status, Body::Stream(Arc::new(write)))))
}

/// A cellset without its cells as `render_entity` gives it, with the axes
/// written entity by entity (a long axis held as JSON values, a property
/// map behind every tuple and member, was most of such a response: 0.6 s
/// before the first byte for 200,000 rows). `None` where that does not
/// apply or fails: the general rendering then answers, or says why not.
fn cellset_head(
    model: &Model,
    cs: &Arc<Cellset>,
    rest: &QueryOptions,
    items: &[(&'static str, QueryOptions)],
    context: &str,
) -> Option<Vec<u8>> {
    // The axes as the last of what is expanded beside the cells (they are
    // written after everything else), and all of them.
    let (_, axes) = items.iter().rfind(|(p, _)| !p.eq_ignore_ascii_case("Cells")).filter(|(p, _)| *p == "Axes")?;
    if axes.filter.is_some()
        || wants_count(axes)
        || !axes.orderby.is_empty()
        || axes.skip.is_some()
        || axes.top.is_some()
    {
        return None;
    }
    let node = Node::Cellset(cs.clone());
    let Some(Nav::Many(list)) = node.nav(model, "Axes") else { return None };
    if list.iter().all(|a| !matches!(a, Node::Axis(_, axis, _) if axis.tuples.len() >= STREAM_TUPLES)) {
        return None;
    }
    let others = QueryOptions {
        expand: rest.expand.iter().filter(|e| !e.property.eq_ignore_ascii_case("Axes")).cloned().collect(),
        ..rest.clone()
    };
    if others.expand.iter().any(|e| e.property == "*") {
        return None;
    }
    let mut head = render_entity(model, &node, &others).ok()?;
    prepend_context(&mut head, context.to_string());
    let mut out = serde_json::to_vec(&head).ok()?;
    out.pop();
    out.extend_from_slice(if out.len() > 1 { b",\"Axes\":[" } else { b"\"Axes\":[" });
    write_items(&mut out, model, &list, axes).ok()?;
    out.extend_from_slice(b"]}");
    Some(out)
}

/// `GET Cellsets('id')/Cells` for a large cellset, written cell by cell.
pub(super) fn stream_cell_collection(
    model: &Arc<Model>,
    cs: &Arc<Cellset>,
    opts: &QueryOptions,
    context: String,
) -> Option<Reply> {
    let n = cs.cells.read().len();
    if n < STREAM_CELLS || !streamable(opts) {
        return None;
    }
    // (A filter that cannot be worked out: the general form says why.)
    let pick = picked_cells(model, cs, opts).ok()?;
    let total = pick.as_ref().map_or(n, Vec::len);
    let head = match wants_root_count(opts) {
        true => serde_json::to_vec(&json!({ "@odata.context": context, "@odata.count": total })).ok()?,
        false => serde_json::to_vec(&json!({ "@odata.context": context })).ok()?,
    };
    if compact_format() && opts.expand.is_empty() {
        COMPACT_WRITTEN.with(|c| c.set(true));
    }
    let (model, cs, opts) = (model.clone(), cs.clone(), opts.clone());
    let write = move |w: &mut dyn std::io::Write| -> std::io::Result<()> {
        w.write_all(&head[..head.len() - 1])?;
        w.write_all(b",\"value\":[")?;
        write_cells(w, &model, &cs, &opts, pick.as_deref())?;
        w.write_all(b"]}")
    };
    Some(Reply::new(200, Body::Stream(Arc::new(write))))
}

/// Cell options the streamed form covers: all of them (a `$filter` or an
/// `$orderby` picks the cells first, see `picked_cells`).
fn streamable(_: &QueryOptions) -> bool {
    true
}

/// The cells a cell `$filter` and `$orderby` leave, in their order (by
/// their numbers in the cellset); `None` for every cell in its own order.
/// A cell is a node here (an `Arc` and a number), never a JSON tree.
fn picked_cells(model: &Model, cs: &Arc<Cellset>, opts: &QueryOptions) -> R<Option<Vec<usize>>> {
    if opts.filter.is_none() && opts.orderby.is_empty() {
        return Ok(None);
    }
    let n = cs.cells.read().len();
    let nodes: Vec<Node> = (0..n).map(|i| Node::Cell(cs.clone(), i)).collect();
    let kept = filter_items(model, nodes, opts, None)?;
    Ok(Some(
        kept.into_iter()
            .filter_map(|node| match node {
                Node::Cell(_, i) => Some(i),
                _ => None,
            })
            .collect(),
    ))
}

/// The properties of a cell, in the order they are rendered.
const CELL_PROPS: [&str; 14] = [
    "Ordinal",
    "Status",
    "Value",
    "FormatString",
    "FormattedValue",
    "Updateable",
    "RuleDerived",
    "Annotated",
    "Consolidated",
    "NullIntersected",
    "Language",
    "HasPicklist",
    "PicklistValues",
    "HasDrillthrough",
];

/// Cells `from..to` without expansions, written straight from the cells:
/// the selected properties are worked out once (as `render_entity` selects
/// them for a cell), not a property map per cell.
fn write_cells_plain(
    w: &mut dyn std::io::Write,
    model: &Model,
    cs: &Arc<Cellset>,
    opts: &QueryOptions,
    from: usize,
    to: usize,
) -> std::io::Result<()> {
    write_cells_picked(w, model, cs, opts, from, to, None)
}

/// [`write_cells_plain`] for the cells `pick[from..to]` when cells are
/// picked. In the compact format a cell is the array of its values.
pub(super) fn write_cells_picked(
    w: &mut dyn std::io::Write,
    model: &Model,
    cs: &Arc<Cellset>,
    opts: &QueryOptions,
    from: usize,
    to: usize,
    pick: Option<&[usize]>,
) -> std::io::Result<()> {
    let compact = compact_format();
    let explicit = opts.select.as_ref().filter(|sel| !sel.iter().any(|s| s == "*"));
    let chosen: Vec<usize> = match (&opts.select, explicit) {
        (_, Some(sel)) => {
            (0..CELL_PROPS.len()).filter(|i| sel.iter().any(|s| s.eq_ignore_ascii_case(CELL_PROPS[*i]))).collect()
        }
        // Cells show only Ordinal, Value and FormattedValue by default, or
        // what the query's CELL PROPERTIES named.
        (None, _) => (0..CELL_PROPS.len()).filter(|i| cs.cell_properties.contains(&CELL_PROPS[*i])).collect(),
        _ => (0..CELL_PROPS.len()).collect(),
    };
    // (What the query left out of its cells, where it is shown.)
    if chosen.iter().any(|p| Cellset::LAZY_PROPERTIES.contains(&CELL_PROPS[*p])) {
        cs.complete_flags(model);
    }
    // An entity whose key is not selected is identified by `@odata.id`.
    let with_id = !plain_metadata()
        && !compact
        && match (&opts.select, explicit) {
            (_, Some(sel)) => !sel.iter().any(|s| s.eq_ignore_ascii_case("Ordinal")),
            (None, _) => !cs.cell_properties.contains(&"Ordinal"),
            _ => false,
        };
    // (The id's start as JSON, made once: `"Cellsets('id')/Cells(`. A cell
    // adds its number and the end; a string was made and escaped per cell.)
    let mut id_start: Vec<u8> = Vec::new();
    serde_json::to_writer(&mut id_start, &format!("Cellsets{}/Cells(", key(&cs.id))).map_err(std::io::Error::other)?;
    id_start.pop();
    let mut buf: Vec<u8> = Vec::with_capacity(1 << 16);
    let text = |buf: &mut Vec<u8>, s: &str| serde_json::to_writer(buf, s).map_err(std::io::Error::other);
    let mut at = from;
    while at < to {
        // The cells' lock is held for a stretch of cells, not for the
        // whole (possibly slow) transfer.
        let stop = to.min(at + 4096);
        {
            let cells = cs.cells.read();
            for k in at..stop {
                let i = pick.map_or(k, |p| p[k]);
                let Some(c) = cells.view(i) else { break };
                if k > from {
                    buf.push(b',');
                }
                buf.push(if compact { b'[' } else { b'{' });
                let mut first = true;
                if with_id {
                    buf.extend_from_slice(b"\"@odata.id\":");
                    buf.extend_from_slice(&id_start);
                    buf.extend_from_slice(itoa::Buffer::new().format(i).as_bytes());
                    buf.extend_from_slice(b")\"");
                    first = false;
                }
                for &p in &chosen {
                    if !first {
                        buf.push(b',');
                    }
                    first = false;
                    if !compact {
                        buf.push(b'"');
                        buf.extend_from_slice(CELL_PROPS[p].as_bytes());
                        buf.extend_from_slice(b"\":");
                    }
                    match p {
                        0 => buf.extend_from_slice(itoa::Buffer::new().format(i).as_bytes()),
                        1 => buf.extend_from_slice(if c.is_null { b"\"Null\"" } else { b"\"Data\"" }),
                        2 => match &c.value {
                            _ if c.is_null => buf.extend_from_slice(b"null"),
                            // (As `num` renders it: whole numbers as
                            // integers, the rest in their shortest form.)
                            crate::cellset::ValueView::Number(n)
                                if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 =>
                            {
                                buf.extend_from_slice(itoa::Buffer::new().format(*n as i64).as_bytes());
                            }
                            crate::cellset::ValueView::Number(n) if n.is_finite() => {
                                buf.extend_from_slice(zmij::Buffer::new().format_finite(*n).as_bytes())
                            }
                            crate::cellset::ValueView::Number(_) => buf.extend_from_slice(b"null"),
                            crate::cellset::ValueView::String(s) => text(&mut buf, s)?,
                        },
                        3 => text(&mut buf, c.format_string)?,
                        // (A number in a plain format is written as its
                        // digits, with no string made of it.)
                        4 => {
                            let plain = match (&c.value, c.hidden) {
                                (crate::cellset::ValueView::Number(n), false) => {
                                    saltydb_core::mdx::format::plain_decimals(c.format_string).is_some_and(|decimals| {
                                        buf.push(b'"');
                                        let done = saltydb_core::mdx::format::push_fixed(
                                            &mut buf,
                                            if c.is_null { 0.0 } else { *n },
                                            decimals,
                                        );
                                        if done {
                                            buf.push(b'"');
                                        } else {
                                            buf.pop();
                                        }
                                        done
                                    })
                                }
                                _ => false,
                            };
                            if !plain {
                                text(&mut buf, &c.formatted())?;
                            }
                        }
                        5 => {
                            let u: u32 = if c.restricted {
                                268_435_713
                            } else if c.calculated {
                                268_435_460
                            } else if c.rule_derived {
                                268_435_716
                            } else {
                                258
                            };
                            buf.extend_from_slice(u.to_string().as_bytes());
                        }
                        6 => buf.extend_from_slice(if c.calculated || c.rule_derived { b"true" } else { b"false" }),
                        8 => buf.extend_from_slice(if c.consolidated { b"true" } else { b"false" }),
                        10 => buf.extend_from_slice(b"1033"),
                        11 => buf.extend_from_slice(if c.picklist.is_some() { b"true" } else { b"false" }),
                        12 => {
                            let values: Vec<&String> = c.picklist.into_iter().flatten().collect();
                            serde_json::to_writer(&mut buf, &values).map_err(std::io::Error::other)?;
                        }
                        7 => buf.extend_from_slice(if c.annotated { b"true" } else { b"false" }),
                        13 => {
                            let coords = cells.get(i).and_then(|r| r.coords);
                            buf.extend_from_slice(if has_drillthrough(model, cs, coords.as_deref()) {
                                b"true"
                            } else {
                                b"false"
                            });
                        }
                        // NullIntersected.
                        _ => buf.extend_from_slice(b"false"),
                    }
                }
                buf.push(if compact { b']' } else { b'}' });
            }
        }
        w.write_all(&buf)?;
        buf.clear();
        at = stop;
    }
    Ok(())
}

/// Writes a cellset's cells (honoring `$skip` / `$top`), comma separated.
fn write_cells(
    w: &mut dyn std::io::Write,
    model: &Model,
    cs: &Arc<Cellset>,
    opts: &QueryOptions,
    pick: Option<&[usize]>,
) -> std::io::Result<()> {
    let n = pick.map_or_else(|| cs.cells.read().len(), <[usize]>::len);
    let skip = opts.skip.unwrap_or(0);
    let end = n.min(skip.saturating_add(opts.top.unwrap_or(usize::MAX)));
    if opts.expand.is_empty() {
        return match pick {
            Some(_) => write_cells_picked(w, model, cs, opts, skip.min(end), end, pick),
            None => write_cells_plain(w, model, cs, opts, skip.min(end), end),
        };
    }
    for k in skip.min(end)..end {
        if k > skip {
            w.write_all(b",")?;
        }
        let i = pick.map_or(k, |p| p[k]);
        let v = render_entity(model, &Node::Cell(cs.clone(), i), opts).map_err(|_| std::io::Error::other("cell"))?;
        serde_json::to_writer(&mut *w, &v)?;
    }
    Ok(())
}
