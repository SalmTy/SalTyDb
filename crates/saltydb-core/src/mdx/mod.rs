//! MDX: parser and evaluator.

pub mod ast;
pub mod cells;
pub mod eval;
pub mod format;
pub mod func;
pub mod parser;

pub use cells::{CellView, Cells, Hold, ValueView};
pub use eval::{
    query_memory, AllowAll, AxisMember, AxisResult, CellResult, CellSource, CellsetResult, Databases, Evaluator,
    ForeignCube, MdxOptions, MemberFilter, RuleFlags, TupleMember, TupleRef, Tuples,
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
    execute_taken(model, query, opts, filter, None, None, None)
}

/// The snapshot a query reads, taken here with its cubes' writers paused
/// for a moment, to be read where the query runs (`execute_taken`): a
/// query run on a shard's worker must not wait for a commit lock there, as
/// a writer holding one may be waiting for that very worker.
pub fn take_snapshot(model: &Model, query: &ast::Query) -> Result<crate::cube::Taken> {
    let cube = model.cube(&query.cube.cube)?;
    let cubes = read_set(model, cube, query);
    Ok(crate::cube::Snapshot::capture_consistent(&cubes))
}

/// Like [`execute`], reading cells through `source` (a clustered database
/// fetches other nodes' cells remotely), with the server's other databases
/// at hand for `[database].[cube].(tuple)`, and reading `taken` (see
/// [`take_snapshot`]) when given.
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
        let make = || -> Result<Evaluator<'_>> {
            let mut ev = Evaluator::new(model, cube, opts, filter)?;
            if let Some(s) = source {
                ev = ev.with_source(s);
            }
            if let Some(d) = databases {
                ev = ev.with_databases(d);
            }
            Ok(ev)
        };
        let mut result = Evaluator::worked_out(make, |ev| ev.execute(query))?;
        if crate::diagnostics::on(crate::diagnostics::Switch::CacheReport) {
            crate::diag!("[caches] {}", crate::rules::cache_report(model));
        }
        result.database = query.cube.database.clone();
        Ok(result)
    };
    // A cellset is one consistent snapshot of the cubes it reads: the
    // versions are taken with the cubes' writers paused for a moment, so
    // they are one state across cubes; the query then reads that state
    // while writers carry on.
    let _snapshot = match taken {
        Some(t) => t.install(),
        None => {
            let cubes = read_set(model, cube, query);
            crate::rules::come_up(model, &cubes)?;
            crate::cube::Snapshot::capture_consistent(&cubes).install()
        }
    };
    // (By a router of the thread, where the query has no source of its own:
    // decided once where each cube is read, as a source's reads are.)
    if source.is_none() && crate::rules::is_routed() && crate::ReadPin::current().is_none() {
        return crate::ReadPin::default().run(|| crate::rules::with_remote_memo(run));
    }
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
        // (As deep as the expression: a row of operators is a tree as deep
        // as the row is long.)
        crate::with_stack(|| {
            match e {
                Expr::Str(s) => f(s),
                Expr::Id(parts) => ids(parts, f),
                Expr::Call { name, .. } => f(name),
                Expr::Method { name, .. } => f(name),
                Expr::CubeTuple { cube, .. } => {
                    cube.database.iter().for_each(|d| f(d));
                    f(&cube.cube);
                }
                _ => {}
            }
            e.for_each_child(|c| expr(c, f));
        })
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

#[cfg(test)]
mod tests {
    use super::ast::{BinOp, CubeRef, Expr, Query, WithItem};

    /// The names of a query are found however deep its expressions are (a
    /// row of operators is a tree as deep as the row is long), without
    /// running off the stack.
    #[test]
    fn names_of_a_deep_expression_are_found() {
        let mut e = Expr::Str("first".into());
        for _ in 0..200_000 {
            e = Expr::Binary { op: BinOp::Add, left: Box::new(e), right: Box::new(Expr::Number(1.0)) };
        }
        let query = Query {
            with: vec![WithItem::Set { name: "s".into(), expr: e }],
            axes: Vec::new(),
            cube: CubeRef { database: None, cube: "c".into() },
            slicer: None,
            slicer_properties: None,
            cell_properties: None,
        };
        let mut names = Vec::new();
        super::query_names(&query, &mut |n| names.push(n.to_string()));
        assert_eq!(names, ["s", "first", "c"]);
        // (A tree this deep is dropped a level at a time, past the stack:
        // the parser never makes one.)
        std::mem::forget(query);
    }
}
