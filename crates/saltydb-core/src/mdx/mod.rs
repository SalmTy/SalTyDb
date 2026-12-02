//! MDX: parser and evaluator.

pub mod ast;
pub mod cells;
pub mod eval;
pub mod format;
pub mod func;
pub mod parser;

pub use cells::{CellView, Cells, ValueView};
pub use eval::{
    query_memory, AllowAll, AxisMember, AxisResult, CellFlags, CellResult, CellSource, CellsetResult, Databases,
    Evaluator, ForeignCube, MdxOptions, MemberFilter, TupleMember, TupleRef, Tuples,
};
pub use parser::{parse_expression, parse_query};

use crate::model::Model;
use crate::Result;

/// Parses and executes an MDX query against a model. `FROM [db].[cube]`
/// is resolved by the caller (see `CubeRef::database`).
pub fn execute(
    model: &Model,
    query: &ast::Query,
    opts: MdxOptions,
    filter: &dyn MemberFilter,
) -> Result<CellsetResult> {
    execute_with(model, query, opts, filter, None)
}

/// Like [`execute`], reading cells through `source` (a clustered database
/// fetches other nodes' cells remotely).
pub fn execute_with(
    model: &Model,
    query: &ast::Query,
    opts: MdxOptions,
    filter: &dyn MemberFilter,
    source: Option<&dyn CellSource>,
) -> Result<CellsetResult> {
    execute_in(model, query, opts, filter, source, None)
}

/// Like [`execute_with`], with the server's other databases at hand for
/// `[database].[cube].(tuple)`.
pub fn execute_in(
    model: &Model,
    query: &ast::Query,
    opts: MdxOptions,
    filter: &dyn MemberFilter,
    source: Option<&dyn CellSource>,
    databases: Option<&dyn Databases>,
) -> Result<CellsetResult> {
    execute_taken(model, query, opts, filter, source, databases, None)
}

/// The snapshot a query reads, taken here with its cubes' writers paused
/// for a moment, to be read where the query runs (`execute_taken`): a
/// query run on a shard's worker must not wait for a commit lock there, as
/// a writer holding one may be waiting for that very worker.
pub fn take_snapshot(model: &Model, query: &ast::Query) -> Result<crate::cube::Taken> {
    let cube = model.cube(&query.cube.cube)?;
    let cubes = read_set(model, cube, query);
    let _paused: Vec<_> = cubes
        .iter()
        .map(|c| crate::cancel::lock(&c.commit, || format!("the writers of cube '{}'", c.name())))
        .collect();
    Ok(crate::cube::Snapshot::capture(&cubes))
}

/// Like [`execute_in`], reading `taken` (see [`take_snapshot`]) when given.
pub fn execute_taken(
    model: &Model,
    query: &ast::Query,
    opts: MdxOptions,
    filter: &dyn MemberFilter,
    source: Option<&dyn CellSource>,
    databases: Option<&dyn Databases>,
    taken: Option<crate::cube::Taken>,
) -> Result<CellsetResult> {
    let cube = model.cube(&query.cube.cube)?;
    let run = || -> Result<CellsetResult> {
        let mut ev = Evaluator::new(model, cube, opts, filter)?;
        if let Some(s) = source {
            ev = ev.with_source(s);
        }
        if let Some(d) = databases {
            ev = ev.with_databases(d);
        }
        let mut result = ev.execute(query)?;
        if crate::diagnostics::cache_report() {
            crate::diag!("[caches] {}", crate::rules::cache_report(model));
        }
        result.database = query.cube.database.clone();
        Ok(result)
    };
    // A cellset is one consistent snapshot of the cubes it reads: run
    // optimistically and repeat when any of them changed meanwhile; after a
    // few attempts, run once with their writers paused.
    // The versions are taken with the cubes' writers paused for a moment,
    // so they are one state across cubes; the query then reads that state
    // while writers carry on.
    let _snapshot = match taken {
        Some(t) => t.install(),
        None => {
            let cubes = read_set(model, cube, query);
            let _paused: Vec<_> = cubes
                .iter()
                .map(|c| crate::cancel::lock(&c.commit, || format!("the writers of cube '{}'", c.name())))
                .collect();
            crate::cube::Snapshot::take(&cubes)
        }
    };
    crate::rules::with_remote_memo(run)
}

/// The cubes a query can read: its cube, the cubes it names, and the cubes
/// their rules read (transitively), sorted by name (the lock order).
fn read_set(
    model: &Model,
    cube: &std::sync::Arc<crate::cube::Cube>,
    query: &ast::Query,
) -> Vec<std::sync::Arc<crate::cube::Cube>> {
    use crate::name::NameKey;
    let mut todo: Vec<std::sync::Arc<crate::cube::Cube>> = vec![cube.clone()];
    // Every name and string written in the query that is a cube's name
    // (a cube read as `[cube].(...)`, or named to `LookupCube`; a member
    // of that name brings the cube in too, which costs a lock and nothing
    // else). The query was printed whole and searched once per cube of the
    // model for this: 75 ms for a set of 20,000 members written out in a
    // model of 300 cubes.
    let mut named = |name: &str| {
        // (Looked up without an error made for every name that is no cube.)
        if let Some(c) = crate::name::with_key(name, |k| model.cubes.get(k)) {
            if c.attribute_dimension().is_none() && !todo.iter().any(|t| std::sync::Arc::ptr_eq(t, c)) {
                todo.push(c.clone());
            }
        }
    };
    query_names(query, &mut named);
    let mut out: Vec<std::sync::Arc<crate::cube::Cube>> = Vec::new();
    while let Some(c) = todo.pop() {
        if out.iter().any(|o| std::sync::Arc::ptr_eq(o, &c)) {
            continue;
        }
        if let Some(compiled) = model.compiled_rules(&c) {
            if let Ok(compiled) = compiled.as_ref() {
                match compiled.dependencies() {
                    Some(deps) => todo.extend(deps.iter().filter_map(|d| model.cube(d).ok().cloned())),
                    None => todo.extend(model.cubes().filter(|x| x.attribute_dimension().is_none()).cloned()),
                }
            }
        }
        out.push(c);
    }
    out.sort_by_key(|c| NameKey::new(c.name()));
    out
}

/// Every name and string a query is written with.
fn query_names(query: &ast::Query, f: &mut dyn FnMut(&str)) {
    use ast::{Expr, WithItem};
    fn ids(parts: &[ast::IdPart], f: &mut dyn FnMut(&str)) {
        parts.iter().for_each(|p| f(&p.name));
    }
    fn expr(e: &Expr, f: &mut dyn FnMut(&str)) {
        match e {
            Expr::Number(_) | Expr::Null => {}
            Expr::Str(s) => f(s),
            Expr::Id(parts) => ids(parts, f),
            Expr::Tuple(items) | Expr::Set(items) => items.iter().for_each(|i| expr(i, f)),
            Expr::Call { name, args } => {
                f(name);
                args.iter().for_each(|a| expr(a, f));
            }
            Expr::Method { target, name, args } => {
                f(name);
                expr(target, f);
                args.iter().flatten().for_each(|a| expr(a, f));
            }
            Expr::Unary { expr: inner, .. } => expr(inner, f),
            Expr::Binary { left, right, .. } => {
                expr(left, f);
                expr(right, f);
            }
            Expr::Range(a, b) => {
                expr(a, f);
                expr(b, f);
            }
            Expr::Case { operand, whens, otherwise } => {
                operand.iter().for_each(|o| expr(o, f));
                for (when, then) in whens {
                    expr(when, f);
                    expr(then, f);
                }
                otherwise.iter().for_each(|o| expr(o, f));
            }
            Expr::Is { expr: inner, what } => {
                expr(inner, f);
                expr(what, f);
            }
            Expr::CubeTuple { database, cube, items } => {
                database.iter().for_each(|d| f(d));
                f(cube);
                items.iter().for_each(|i| expr(i, f));
            }
        }
    }
    for item in &query.with {
        match item {
            WithItem::Member { path, expr: e, format_string, .. } => {
                ids(path, f);
                expr(e, f);
                format_string.iter().for_each(|s| f(s));
            }
            WithItem::Set { name, expr: e } => {
                f(name);
                expr(e, f);
            }
        }
    }
    for axis in &query.axes {
        expr(&axis.set, f);
        axis.properties.iter().flatten().for_each(|p| ids(p, f));
    }
    query.cube.database.iter().for_each(|d| f(d));
    f(&query.cube.cube);
    query.slicer.iter().for_each(|s| expr(s, f));
    query.slicer_properties.iter().flatten().for_each(|p| ids(p, f));
    query.cell_properties.iter().flatten().for_each(|p| f(p));
}

/// Evaluates a standalone set expression.
pub fn execute_set(model: &Model, mdx: &str, opts: MdxOptions, filter: &dyn MemberFilter) -> Result<AxisResult> {
    Evaluator::evaluate_set(model, mdx, opts, filter, None)
}

/// Like [`execute_set`], reading cells through `source`.
pub fn execute_set_with(
    model: &Model,
    mdx: &str,
    opts: MdxOptions,
    filter: &dyn MemberFilter,
    source: Option<&dyn CellSource>,
) -> Result<AxisResult> {
    Evaluator::evaluate_set(model, mdx, opts, filter, source)
}
