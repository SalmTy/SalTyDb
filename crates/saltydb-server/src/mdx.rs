//! MDX REST actions: `ExecuteMDX`, `ExecuteMDXSetExpression` and
//! the update-cells action on `Cellsets('id')`.

use saltydb_core::name::names_equal;
use std::sync::Arc;

use saltydb_core::mdx;
use saltydb_core::{Denial, Error, Op};
use serde_json::Value;

use crate::cellset::Cellset;
use crate::odata::QueryOptions;
use crate::rest::{
    bad_request, json_to_cell_value, prepend_context, render_entity, select_expand_context, Backend, Node, Reply,
    Services, R,
};

/// Executes an unbound root action.
pub fn root_action(
    db: &mut dyn Backend,
    svc: &Services,
    name: &str,
    body: &mut Value,
    opts: &QueryOptions,
) -> R<Reply> {
    // (The text is taken out of the body, to be shared with the names of the
    // query read from it: they are places in it. Left in the body it was
    // held twice.)
    let text: Arc<str> = match body.get_mut("MDX") {
        Some(Value::String(s)) if !s.is_empty() => std::mem::take(s).into(),
        _ => return Err(bad_request("The request needs a query in 'MDX'.")),
    };
    let text = &text;
    // (White space alone is a statement with nothing in it.)
    if text.trim().is_empty() {
        return Err(Reply::error(400, "501", "MDX syntax error: the statement is empty"));
    }
    root_action_inner(db, svc, name, text, opts)
}

/// The reference server reports MDX failures as `400` with error code `501`.
fn mdx_error(e: Error) -> Reply {
    match &e {
        Error::NotFound { kind: "Element", name } => {
            Reply::error(400, "501", format!("Member '{name}' does not exist.")).retried_if_behind()
        }
        Error::NotFound { kind: "Database", .. } => Reply::from(e),
        Error::NotFound { kind: "Subset", name } => Reply::error(
            400,
            "248",
            format!("Could not execute MDX expression. Error Code:rte114. Error:{name}: Cannot resolve subset"),
        )
        .retried_if_behind(),
        // Evaluation failures the reference server reports as "Could not execute MDX expression".
        Error::MdxRuntime(m) => Reply::error(400, "248", format!("MDX runtime error: {m}")),
        Error::Invalid(m) => Reply::error(400, "501", m.clone()),
        Error::NotFound { .. } => Reply::error(400, "501", e.to_string()).retried_if_behind(),
        _ => Reply::from(e),
    }
}

/// The query of a view, its titles where the caller finds them
/// (`public`: a public view, whose named subsets are the public ones).
pub(crate) fn view_text(
    db: &dyn Backend,
    svc: &Services,
    view: &saltydb_core::view::View,
    cube: &str,
    public: bool,
) -> R<String> {
    let saltydb_core::view::ViewKind::Native(native) = &view.kind else { return Ok(view.mdx(cube, public)) };
    let model = db.model();
    let source = db.database().cloned();
    let p = crate::rest::principal();
    let filter = saltydb_core::security::ElementFilter::new(&model, &p);
    let source = source.as_deref().map(|d| d as &dyn mdx::CellSource);
    match native.settled(&model, svc.mdx, &filter, source, public).map_err(mdx_error)? {
        Some(v) => Ok(v.to_mdx(cube, public)),
        None => Err(Reply::error(400, "92", "Unable to construct view array. Failed to execute view.")),
    }
}

/// Executes an MDX query and answers with the new cellset; `prefix` makes
/// the context URL relative to the request path (views: `../../`).
pub(crate) fn execute_mdx_text(
    db: &mut dyn Backend,
    svc: &Services,
    text: &str,
    opts: &QueryOptions,
    prefix: &str,
) -> R<Reply> {
    let mut reply = root_action_inner(db, svc, "executemdx", &Arc::from(text), opts)?;
    if let crate::rest::Body::Json(Value::Object(m)) = &mut reply.body {
        if let Some(Value::String(c)) = m.get_mut("@odata.context") {
            *c = format!("{prefix}{c}");
        }
    }
    for (_, at) in reply.headers.iter_mut().filter(|(k, _)| *k == "Location") {
        *at = format!("{prefix}{at}");
    }
    Ok(reply)
}

fn root_action_inner(
    db: &mut dyn Backend,
    svc: &Services,
    name: &str,
    text: &Arc<str>,
    opts: &QueryOptions,
) -> R<Reply> {
    match name {
        "executemdx" => {
            let query = mdx::parser::parse_query_of(text).map_err(mdx_error)?;
            // `FROM [database].[cube]`: runs as the caller's user in that database.
            if let Some(d) = query.cube.database.as_ref().filter(|d| !names_equal(d, &svc.database)) {
                let target = (svc.resolve)(d)?;
                let identity = crate::rest::identity_in(&*db, svc, &target)?;
                return crate::rest::in_database(&target, &identity, || {
                    execute_query(db, svc, query, text, opts, &identity)
                })
                .map(|reply| crate::rest::streamed_in(reply, &target, &identity));
            }
            execute_query(db, svc, query, text, opts, &svc.identity)
        }
        "executemdxsetexpression" => {
            let model = db.model();
            let source = db.database().cloned();
            let p = crate::rest::principal();
            let filter = saltydb_core::security::ElementFilter::new(&model, &p);
            let axis = mdx::execute_set_with(
                &model,
                text,
                svc.mdx,
                &filter,
                source.as_deref().map(|d| d as &dyn mdx::CellSource),
            )
            .map_err(mdx_error)?;
            let context = format!("$metadata#MemberSets{}/$entity", select_expand_context("MemberSet", opts, 0));
            let node = Node::Axis(None, Arc::new(axis), 1);
            // A long set is written tuple by tuple as it is sent: held
            // whole as JSON values it was most of the request (200,000
            // members: 0.38 s of 0.6).
            if let Node::Axis(_, axis, _) = &node {
                if axis.tuples.len() >= crate::rest::STREAM_TUPLES && !opts.expand.is_empty() {
                    // (What the request asks for is checked on the set's
                    // first tuple: a request that cannot be answered is
                    // refused before the response begins.)
                    let first = mdx::AxisResult { hierarchies: axis.hierarchies.clone(), tuples: axis.tuples.head(1) };
                    render_entity(&model, &Node::Axis(None, Arc::new(first), 1), opts)?;
                    let (model, opts) = (model.clone(), opts.clone());
                    let write = move |w: &mut dyn std::io::Write| {
                        crate::rest::write_entity(w, &model, &node, &opts, Some(&context))
                    };
                    return Ok(Reply::new(201, crate::rest::Body::Stream(Arc::new(write))));
                }
            }
            let mut v = render_entity(&model, &node, opts)?;
            prepend_context(&mut v, context);
            Ok(Reply::json(201, v))
        }
        _ => Err(bad_request(format!("unknown action '{name}'"))),
    }
}

/// The server's other databases as a query's caller may read them
/// (`[database].[cube].(tuple)`): the caller is the same user there, with
/// that database's groups and security.
struct OtherDatabases {
    /// The database the query runs in.
    own: String,
    mode: crate::config::SecurityMode,
    identity: crate::auth::Identity,
    resolve: Arc<dyn Fn(&str) -> saltydb_core::Result<Arc<saltydb_core::Database>> + Send + Sync>,
}

/// A caller's view of another database's members.
struct ForeignFilter {
    model: Arc<saltydb_core::Model>,
    user: String,
    principal: parking_lot::Mutex<saltydb_core::security::Principal>,
}

impl mdx::MemberFilter for ForeignFilter {
    fn visible(&self, dimension: &str, _hierarchy: &str, element: saltydb_core::ElementId) -> bool {
        self.principal.lock().element_allows(&self.model, dimension, element, saltydb_core::security::Level::Read)
    }

    fn restricts_elements(&self) -> bool {
        self.principal.lock().restricts_elements(&self.model)
    }

    fn restricts_dimension(&self, dimension: &str) -> bool {
        self.principal.lock().restricts_dimension(&self.model, dimension)
    }

    fn private_subset(
        &self,
        dimension: &str,
        hierarchy: &str,
        name: &str,
    ) -> Option<Arc<saltydb_core::dimension::Subset>> {
        self.model.private_subset(&self.principal.lock().user, dimension, hierarchy, name).cloned()
    }

    fn user(&self) -> &str {
        &self.user
    }

    // (Every question a query of that database itself asks: what is written
    // inside the tuple reads cubes and cells there as such a query does.)
    fn first_visible(
        &self,
        d: &saltydb_core::Dimension,
        h: &saltydb_core::Hierarchy,
    ) -> Option<saltydb_core::ElementId> {
        self.principal.lock().first_seen(&self.model, d, h)
    }

    fn cube_readable(&self, cube: &saltydb_core::Cube) -> bool {
        self.principal.lock().reads_cells(&self.model, cube)
    }

    fn dimension_readable(&self, dimension: &str) -> bool {
        self.principal.lock().dimension_level(&self.model, dimension).can_read()
    }

    fn deepest_level(&self, d: &saltydb_core::Dimension, h: &saltydb_core::Hierarchy) -> Option<u32> {
        self.principal.lock().seen_in(&self.model, d, h).map(|s| s.levels.len() as u32)
    }

    fn cube_masked(&self, cube: &saltydb_core::Cube) -> bool {
        self.principal.lock().masks_values(&self.model, cube.name())
    }

    // (Not whether any right there hides a cell, as `ElementFilter` says:
    // this one is made anew for every cell read, and telling may take a
    // pass over the security cube.)
    fn hides_cells(&self, cube: &saltydb_core::Cube) -> bool {
        let p = self.principal.lock();
        p.masks_values(&self.model, cube.name()) || p.cell_security(&self.model, cube).is_some()
    }

    fn cell_hidden(&self, cube: &saltydb_core::Cube, coords: &[saltydb_core::ElementId]) -> bool {
        let p = self.principal.lock();
        p.masks_values(&self.model, cube.name())
            || p.cell_level(&self.model, cube, coords).is_some_and(|l| !l.can_read())
    }
}

/// The other databases a query run in `own` by `identity` reads
/// (`[database].[cube]`), each as that identity is a user there: for a
/// query pushed to the node leading its cube (`cluster::serve`).
pub(crate) fn other_databases(
    own: &saltydb_core::Database,
    identity: crate::auth::Identity,
    resolve: Arc<dyn Fn(&str) -> saltydb_core::Result<Arc<saltydb_core::Database>> + Send + Sync>,
) -> impl mdx::Databases {
    OtherDatabases { own: own.name().to_string(), mode: crate::config::security(own).mode, identity, resolve }
}

impl mdx::Databases for OtherDatabases {
    fn open(&self, database: &str, cube: &str) -> saltydb_core::Result<Option<mdx::ForeignCube>> {
        if names_equal(database, &self.own) {
            return Ok(None);
        }
        let denied = || Error::denied(Denial::NoRead);
        let target = (self.resolve)(database)?;
        let identity = crate::auth::identity_in(self.mode, &self.own, &self.identity, &target).ok_or_else(denied)?;
        let model = target.model();
        let principal = identity.principal_in(&target);
        if !principal.reads_cells(&model, model.cube(cube)?) {
            return Err(denied());
        }
        Ok(Some(mdx::ForeignCube {
            filter: Box::new(ForeignFilter {
                model: model.clone(),
                user: principal.user.clone(),
                principal: parking_lot::Mutex::new(principal),
            }),
            model,
            source: Some(target),
        }))
    }
}

/// Runs a parsed MDX query and answers with the new cellset.
fn execute_query(
    db: &mut dyn Backend,
    svc: &Services,
    query: mdx::ast::Query,
    text: &str,
    opts: &QueryOptions,
    identity: &crate::auth::Identity,
) -> R<Reply> {
    // `FROM [database].[cube]` queries another hosted database.
    let target: Option<Arc<saltydb_core::Database>> = match &query.cube.database {
        Some(d) if !names_equal(d, &svc.database) => Some((svc.resolve)(d)?),
        _ => db.database().cloned(),
    };
    let database = query.cube.database.as_ref().and_then(|d| {
        (!names_equal(d, &svc.database)).then(|| target.as_ref().map(|t| t.name().to_string())).flatten()
    });
    let model = match &target {
        Some(t) if database.is_some() => t.model(),
        _ => db.model(),
    };
    // Whether a rule gives each cell, and the cells' picklists, are worked
    // out with the cells only where this request shows them (and when
    // another one asks otherwise): most show values.
    let shown: Option<&[String]> =
        opts.expand.iter().find(|e| e.property.eq_ignore_ascii_case("Cells")).and_then(|e| e.options.select.as_deref());
    let own = crate::cellset::rest_cell_properties(query.cell_properties.as_deref());
    let cells_expanded = opts.expand.iter().any(|e| e.property.eq_ignore_ascii_case("Cells") || e.property == "*");
    // (Not for another database's cube: a later reader has the model of
    // its own database, not the cube's, so they are worked out here. On a
    // cluster this request is itself that first reader: it asks other nodes
    // for all the cells together, and says so where one does not answer.)
    let clustered = db.settings_of().is_some_and(saltydb_core::Database::is_clustered);
    let shows_flags =
        database.is_some() || cells_expanded && Cellset::selects_lazy(shown, &own) != crate::cellset::Need::NOTHING;
    let opts_mdx =
        saltydb_core::mdx::MdxOptions { cell_flags: shows_flags && (database.is_some() || !clustered), ..svc.mdx };
    let cube = model.cube(&query.cube.cube).map_err(mdx_error)?.clone();
    // (Nor of a cube over a dimension hidden from the user, whether or not
    // the query names it, as on the reference server.)
    if !crate::rest::principal().reads_cells(&model, &cube) {
        return Err(Error::denied(Denial::NoRead).into());
    }
    let others = Arc::new(OtherDatabases {
        own: target.as_ref().map_or_else(|| svc.database.clone(), |t| t.name().to_string()),
        mode: target.as_ref().map_or(crate::config::SecurityMode::None, |t| crate::config::security(t).mode),
        identity: identity.clone(),
        resolve: svc.resolve.clone(),
    });
    // Where the query's reads are served is decided once for all of it.
    let pin = saltydb_core::ReadPin::default();
    // (A change set that has changed nothing yet asks as a request on its own
    // does, where the cells are not here.)
    let asks = target.as_deref().or_else(|| db.untouched());
    let mut marked = false;
    let result = match (&target, &svc.cluster) {
        // MDX pushdown: the leader of the cube's shard materializes the cellset.
        (_, Some(cluster)) if asks.is_some_and(|t| !pin.run(|| t.serves_reads(&cube))) => {
            let t = asks.expect("a database to ask");
            // (The request's sandbox and session subsets are its own
            // database's: another database's cube is read without them,
            // as where this node reads it. The sandbox as the request sees
            // it: not one made anew under its name since.)
            let sandbox = model.seen_through();
            let session_subsets = if database.is_none() { db.session_subsets() } else { Default::default() };
            marked = true;
            // (That node has the cells the flags go by: it works them out, for
            // this request or for the reader to come where it shows no cells. Not
            // for one that shows its cells without them: a picklist that goes by a
            // third node that does not answer refused a query of values too.)
            let cell_flags = shows_flags || !cells_expanded;
            let opts = saltydb_core::mdx::MdxOptions { cell_flags, ..opts_mdx };
            t.refuse_if_unfinished(cube.shard()).and_then(|()| {
                cluster.execute_mdx(t.name(), cube.shard(), text, opts, &model, identity, sandbox, session_subsets)
            })
        }
        // Materialize the cellset on the shard owning the cube, next to
        // its cells (NUMA-local reads and allocations).
        (Some(t), _) => match t.executor_for_cube(cube.name()) {
            Some(ex) => {
                // (The snapshot here: a worker of the shard must not wait for
                // a commit lock a writer holds while it waits for the worker.)
                let taken = mdx::take_snapshot(&model, &query)?;
                let (m, q, d, identity, others) =
                    (model.clone(), query.clone(), t.clone(), identity.clone(), others.clone());
                // (Cancelled with the request: the executor carries its
                // token, see `saltydb_core::context`.)
                ex.run(move || {
                    pin.run(|| {
                        let p = identity.principal_in(&d);
                        let filter = saltydb_core::security::ElementFilter::new(&m, &p);
                        d.routed(|| {
                            mdx::execute_taken(&m, &q, opts_mdx, &filter, Some(&*d), Some(&*others), Some(taken))
                        })
                    })
                })
            }
            None => pin.run(|| {
                let p = crate::rest::principal();
                let filter = saltydb_core::security::ElementFilter::new(&model, &p);
                // (By the database's router: which rows of a large grid can hold
                // something is asked of the rules, and those may read cubes that
                // are on other nodes.)
                t.routed(|| mdx::execute_taken(&model, &query, opts_mdx, &filter, Some(&**t), Some(&*others), None))
            }),
        },
        // Inside a change set: its own model, and the cells as it reads them
        // (by the thread's router on a cluster: see `batch::run_group`).
        (None, _) => {
            let p = crate::rest::principal();
            let filter = saltydb_core::security::ElementFilter::new(&model, &p);
            mdx::execute_taken(&model, &query, opts_mdx, &filter, None, Some(&*others), None)
        }
    }
    .map_err(mdx_error)?;
    let mut result = result;
    apply_cell_security(&model, &mut result, opts_mdx.cell_flags);
    // The caller's holds on another database's cube are marked here, with
    // its model (a later reader has its own database's: see
    // `Cellset::refresh_holds`, which marks those of a cube of its own).
    if database.is_some() {
        if let Some(holds) = model.holds(&svc.identity.user, &result.cube).filter(|h| !h.is_empty()) {
            crate::cellset::mark_holds(&mut result.cells, holds);
        }
    }
    // Read through a sandbox: the cells it changed are marked (`Updateable`
    // 0x10) by the first reader of that, as they are now. (None outside
    // one, nor where another node answered: it marked them.)
    let sandbox = match db.sandbox() {
        Some(_) if database.is_none() && !marked => {
            model.cube(&result.cube).ok().and_then(|c| c.sandbox_state().cloned())
        }
        _ => None,
    };
    let dimensions = model.cube(&result.cube).and_then(|c| model.cube_dimensions(c)).unwrap_or_default();
    let cellset = svc.cellsets.insert(
        &svc.owner(),
        database,
        result.cube,
        dimensions,
        result.axes,
        result.cells,
        result.cell_properties.as_deref(),
        result.flags_pending,
        !opts_mdx.cell_flags,
        sandbox,
    );
    // (Made inside a change set: it goes if the change set is undone.)
    if db.database().is_none() {
        crate::batch::made_in_change_set(&cellset.id);
    }
    let context = format!("$metadata#Cellsets{}/$entity", select_expand_context("Cellset", opts, 0));
    // (Made, so it says where it is, as on the reference server.)
    let place = crate::rest::entity("Cellsets", &cellset.id);
    if let Some(reply) = crate::rest::stream_cellset(&model, &cellset, opts, context.clone(), 201)? {
        return Ok(reply.with_header("Location", place));
    }
    let mut v = render_entity(&model, &Node::Cellset(cellset), opts)?;
    prepend_context(&mut v, context);
    Ok(Reply::json(201, v).with_header("Location", place))
}

/// The updates of a cellset's cells: `{"Updates":[{"Ordinal":0,"Value":5}]}`
/// (`Updates`), the list alone (`Patch`), both read as they come (see
/// `read_list`), or one update.
pub enum CellsetUpdates<'b> {
    Updates(&'b [u8]),
    Patch(&'b [u8]),
    One(Value),
}

/// The update-cells action on `Cellsets('id')`: `{"Updates":[{"Ordinal":0,"Value":5}]}`.
/// All updates are applied to the cube in one transaction. Like the reference server, the
/// cellset itself stays a snapshot: values it already holds are not refreshed.
pub fn update_cellset(db: &mut dyn Backend, svc: &Services, cs: &Arc<Cellset>, body: &[u8]) -> R<Reply> {
    update_cellset_as(db, svc, cs, CellsetUpdates::Updates(body), false)
}

/// `PATCH` of a cellset's cells: as `update_cellset`, with the error codes
/// the reference server gives that request (90, 143, 148; the action's are
/// all 278).
pub fn patch_cellset(db: &mut dyn Backend, svc: &Services, cs: &Arc<Cellset>, updates: CellsetUpdates) -> R<Reply> {
    update_cellset_as(db, svc, cs, updates, true)
}

fn update_cellset_as(
    db: &mut dyn Backend,
    svc: &Services,
    cs: &Arc<Cellset>,
    updates: CellsetUpdates,
    coded: bool,
) -> R<Reply> {
    let code = |code: &'static str, message: &str| Reply::error(400, if coded { code } else { "278" }, message);
    let spread_error = |e: Error| match e {
        Error::TypeMismatch(m) if coded => Reply::error(400, "143", m.clone()),
        e => spread_error(e),
    };
    // (Refused once the body is known to hold a list of updates: a body
    // without one is told so first.)
    let target = (|| -> R<_> {
        let other = match &cs.database {
            None => None,
            Some(d) => Some((svc.resolve)(d)?),
        };
        let target_model = match &other {
            None => db.model(),
            Some(o) => o.model(),
        };
        let target_cube = target_model.cube(&cs.cube)?.clone();
        Ok((other, target_model, target_cube))
    })();
    let user = svc.identity.user.clone();
    let mut writes = Vec::new();
    let mut hold_ops = Vec::new();
    // (A value reached a cell other than the one it was written to.)
    let mut reached = false;
    let listed = {
        let set = target.as_ref().ok();
        let holds = set.and_then(|(_, m, c)| m.holds(&user, c.name()).cloned());
        let picklists = set.is_some_and(|(_, m, c)| saltydb_core::picklist::has_sources(m, c));
        // (What the query left out of its cells is not worked out: a cell a
        // rule gives is refused by the write itself, and a value is checked
        // against its cell's picklist as it is now. Every cell's rule flag
        // and picklist were, for a write of one cell: half a second and 80
        // MB on a cellset of 1M cells.)
        let cells = cs.cells.read();
        let db = &*db;
        let spread_src: Option<Box<dyn saltydb_core::spread::SpreadSource + '_>> =
            set.map(|(other, target_model, _)| {
                let src: Box<dyn saltydb_core::spread::SpreadSource + '_> = match other {
                    None => crate::rest::spread_source(db, target_model),
                    Some(o) => Box::new(saltydb_core::DatabaseSource { db: o, model: target_model }),
                };
                src
            });
        let locks = match set {
            Some((_, m, c)) => saltydb_core::database::CellLocks::of(m, c).map_err(Reply::from),
            None => Err(Reply::no_content()),
        };
        let principal = crate::rest::principal();
        let picklist_filter = set
            .filter(|_| picklists)
            .map(|(_, m, c)| (m, c, saltydb_core::security::ElementFilter::new(m, &principal)));
        let lists = picklist_filter.as_ref().and_then(|(m, c, f)| saltydb_core::picklist::Sources::held_to(m, c, f));
        // In a `PATCH`, as on the reference server: a cube read with its
        // values masked is refused 67 before any value is looked at (as the
        // cube's update action is), and no cell of a cube read but not
        // written is updatable (188; the update action answers 144 or 285).
        // (Another database: as its rights say, below. The cellset's update
        // action keeps its own codes.)
        let masked_cube =
            coded && set.is_some_and(|(other, m, c)| other.is_none() && principal.masks_values(m, c.name()));
        let read_only_cube = coded
            && !masked_cube
            && set.is_some_and(|(other, m, c)| {
                let level = principal.cube_level(m, c.name());
                other.is_none() && level.can_read() && !(level.can_write() && principal.reads_cells(m, c))
            });
        // A cell of a control cube with an element read but not written is
        // refused 149 in a `PATCH`, as a data cube's is (the update action
        // answers 285), as on the reference server.
        let control_dims = set
            .filter(|(other, _, c)| coded && !masked_cube && !read_only_cube && other.is_none() && c.is_control())
            .and_then(|(_, m, c)| m.cube_dimensions(c).ok());
        // (What is an administrator's alone to write there.)
        let reach = set
            .filter(|(other, _, c)| other.is_none() && crate::rest::reach::Reach::has_read_only(c.name()))
            .map(|(_, m, _)| crate::rest::reach::Reach::of(m, &principal));
        let mut pages = GridPages::default();
        // (The list, until a value has its cell asked about by itself.)
        let mut list = match &updates {
            CellsetUpdates::Updates(body) | CellsetUpdates::Patch(body) => Some(*body),
            CellsetUpdates::One(_) => None,
        };
        let mut each = |event: crate::rest::ListEvent| -> R<()> {
            let (_, target_model, target_cube) = match &target {
                Ok(set) => set,
                Err(e) => return Err(e.clone()),
            };
            let src = spread_src.as_deref().expect("target is Ok");
            // (A list begins: a key given twice counts the last time.)
            let Some(u) = event else {
                writes.clear();
                hold_ops.clear();
                reached = false;
                return Ok(());
            };
            let Some(ordinal) = u.get("Ordinal").and_then(Value::as_u64).map(|o| o as usize) else {
                return Err(bad_request("CellsetCell \"Ordinal\" property must be specified. Failed to update cell."));
            };
            let Some(view) = cells.view(ordinal) else {
                return Err(code("90", "The value is not valid for this cell."));
            };
            let Some(cell_coords) = cells.coords(ordinal) else {
                return Err(bad_request(Error::RuleApplies.to_string()));
            };
            if u.get("Value").is_none() {
                return Err(bad_request(
                    "Missing properties within Updates parameter. The CellsetUpdate complex type requires at least Ordinal and Value properties.",
                ));
            }
            if masked_cube {
                return Err(Error::denied(Denial::NoWrite).into());
            }
            if read_only_cube {
                return Err(Reply::error(400, "188", "Attempt to update a non-updatable cell"));
            }
            if let Some(dims) = &control_dims {
                use saltydb_core::security::Level;
                if dims.iter().zip(cell_coords.iter()).any(|(d, &e)| {
                    !principal.element_allows(target_model, d.name(), e, Level::Write)
                        && principal.element_allows(target_model, d.name(), e, Level::Read)
                }) || reach.as_ref().is_some_and(|r| r.read_only(target_cube.name(), cell_coords))
                {
                    return Err(code("149", "No write access to an element of the cell."));
                }
            }
            let value = json_to_cell_value(u.get("Value"))?;
            // Consolidated cells only accept spreading commands. (An
            // attribute of a consolidated element is no consolidation: it
            // is stored as a leaf's is, and was refused here.)
            if view.consolidated
                && target_cube.attribute_dimension().is_none()
                && !matches!(&value, saltydb_core::CellValue::String(s) if !s.trim().is_empty() && s.trim().parse::<f64>().is_err())
            {
                return Err(code(
                    "148",
                    "The cell is a consolidation: write to its leaves, or spread a value over them.",
                ));
            }
            // (Asked of the cell itself, before what the value makes of it; a
            // cell the cube no longer has is told so below.)
            if cs.addresses(target_model, target_cube, cell_coords) {
                // (A number for a leaf: with the others as they are written.)
                if holds.is_some()
                    || picklists
                    || !crate::rest::is_plain(target_model, target_cube, cell_coords, &value)?
                {
                    let locks = locks.as_ref().map_err(Clone::clone)?;
                    if let Some(body) = list.take() {
                        crate::rest::asked_ahead(target_model, target_cube, body, lists.as_ref(), |u| {
                            let at = cells.coords(u.get("Ordinal")?.as_u64()? as usize)?.to_vec();
                            cs.addresses(target_model, target_cube, &at).then_some(at)
                        });
                    }
                    crate::rest::check_target(target_model, target_cube, locks, cell_coords, &value)?;
                }
                crate::rest::spread_capabilities(target_model, target_cube, cell_coords, &value)?;
            }
            let e =
                expand_cell(target_model, src, target_cube, cs, &cells, ordinal, value, holds.as_deref(), &mut pages)
                    .map_err(spread_error)?;
            if !e.totals.is_empty() {
                let locks = locks.as_ref().map_err(Clone::clone)?;
                crate::rest::check_totals(target_model, target_cube, locks, &e)?;
            }
            reached |= e.writes.iter().any(|w| *cell_coords != *w.coords);
            if let [w] = e.writes.as_slice() {
                if let Some(lists) = &lists {
                    // (On a cluster by the cells the lists go by, wherever
                    // they are.)
                    if *cell_coords == *w.coords && principal.routed(|| lists.refuses(&w.coords, &w.value))? {
                        // (The reference server's text, as it is: no sentence;
                        // its code 243 for a `PATCH`.)
                        return Err(code("243", "ValueNotInPickList"));
                    }
                }
            }
            writes.extend(e.writes);
            if let Some(change) = e.holds {
                hold_ops.push(Op::SetHolds { user: user.clone(), cube: target_cube.name().into(), change });
            }
            Ok(())
        };
        match updates {
            CellsetUpdates::Updates(body) => crate::rest::read_list(body, Some("Updates"), false, &mut each)?,
            CellsetUpdates::Patch(body) => crate::rest::read_list(body, None, true, &mut each)?,
            CellsetUpdates::One(u) => {
                each(None)?;
                each(Some(u))?;
                crate::rest::Listed::Whole
            }
        }
    };
    if matches!(listed, crate::rest::Listed::Other(_)) {
        return Err(bad_request(
            "No parameters specified. Please specify at least Slice and/or Cell as well as Value parameters.",
        ));
    }
    let (other, _, _) = target?;
    // Another database's cube takes no write from a change set of this one:
    // it would be written at once, kept when the change set is undone.
    if other.is_some() && db.database().is_none() {
        return Err(bad_request(
            "A cellset of another database's cube is not written inside a change set: write it outside one.",
        ));
    }
    // (One change, the holds and the writes: whole or not at all.)
    let mut ops = hold_ops;
    if !writes.is_empty() {
        ops.push(Op::WriteCells { cube: cs.cube.clone(), cells: writes });
    }
    if !ops.is_empty() {
        match &other {
            None => db.execute(ops).map_err(crate::rest::refused_of(reached)).map_err(spread_error)?,
            // Another database: checked against the caller's rights there.
            Some(o) => {
                let lately = crate::rest::signed_in_lately(&*db, svc) && crate::rest::signed_in_lately_to(o, svc);
                if !lately && ops.iter().any(crate::rest::needs_fresh_sign_in) {
                    return Err(Error::sign_in_again("A change to users, groups, security or tokens").into());
                }
                let identity = crate::rest::identity_in(&*db, svc, o)?;
                crate::rest::credentials::check_acting(&db.model(), Some(&svc.means), &ops)?;
                crate::rest::check_ops(&o.model(), &identity.principal_in(o), &ops)
                    .map_err(crate::rest::refused_of(reached))?;
                saltydb_core::Database::execute(o, ops).map_err(spread_error)?;
            }
        };
    }
    Ok(Reply::no_content())
}

/// The reference server reports spreading failures on cellsets as code 278 with a message.
fn spread_error(e: Error) -> Reply {
    match e {
        Error::TypeMismatch(m) | Error::ConsolidationHold(m) | Error::Invalid(m) => bad_request(m),
        Error::RuleApplies | Error::NotUpdatable | Error::SpreadConsolidationRule => bad_request(e.to_string()),
        other => Reply::from(other),
    }
}

/// What the caller may see of each cell, and (`writes`) what they may do
/// with it, as `Updateable` shows it (see `cellset::updateable`): cells
/// without `READ` show no value, cells cell security leaves below `WRITE`
/// are read-only, and with `writes` every other cell a write is refused
/// at too (see `restrict_writes`). Without `writes` those are left to
/// the first reader of a property that shows them (`Cellset::complete_flags`):
/// a request that shows values alone does not work them out. (The
/// caller's holds are marked as each reader comes: see
/// `Cellset::refresh_holds`.)
pub(crate) fn apply_cell_security(
    model: &saltydb_core::Model,
    result: &mut saltydb_core::mdx::CellsetResult,
    writes: bool,
) {
    let Ok(cube) = model.cube(&result.cube) else { return };
    if writes {
        restrict_writes(model, cube, &mut result.cells, &crate::rest::principal(), |_| true);
    }
    hide_cells(model, cube, &mut result.cells);
    // A cell the caller may not write that a rule leaves its value (`STET`)
    // shows as a rule's (where the rule flags were worked out with the
    // cells; otherwise as they are: see `Cellset::complete_flags`).
    if writes && !result.flags_pending {
        if let Ok(Some(rules)) = saltydb_core::mdx::RuleFlags::new(model, cube) {
            rules.mark_read_only(&mut result.cells);
        }
    }
}

/// The cells the caller may not read show no value (cell security, and a
/// control cube read with its values masked); those cell security leaves
/// below `WRITE` are read-only. Done as the query runs: what a
/// cellset shows is settled then.
fn hide_cells(model: &saltydb_core::Model, cube: &saltydb_core::Cube, cells: &mut saltydb_core::mdx::Cells) {
    let n = cells.len();
    let p = crate::rest::principal();
    if p.admin {
        return;
    }
    // A control cube read with its values masked: every cell empty and
    // read-only (see `Principal::masks_values`).
    if p.masks_values(model, cube.name()) {
        for i in 0..n {
            cells.restrict(i);
            cells.hide(i);
        }
        return;
    }
    // (Resolved once for the cellset; none at all: nothing to do.)
    let Some(security) = p.cell_security(model, cube) else { return };
    // (A security cube that gives the user's groups WRITE or more wherever
    // it gives them anything marks no cell.)
    if !security.restricts(saltydb_core::security::Level::Write) {
        return;
    }
    security.read_ahead((0..n).filter_map(|i| cells.coords(i)));
    for i in 0..n {
        let Some(level) = cells.coords(i).and_then(|k| security.level(k)) else { continue };
        if !level.can_write() {
            cells.restrict(i);
        }
        if !level.can_read() {
            cells.hide(i);
        }
    }
}

/// Marks read-only the cells of `cube` `p` may not write for every other
/// reason a write is refused: a lock, and for users other than
/// administrators a read-only user, cube and element security, the
/// security overlay, data reservations and the memberships and rights that
/// are an administrator's alone to give. What depends on a cell's
/// elements is worked out of the cells `holds` says the cube still has
/// alone (a cellset read after its dimensions changed: the ids of the
/// others are of other elements, see `Cellset::addressing`); those are
/// left as the query left them, as their rules and picklists are.
/// (Element security alone asked the rights of every element of every
/// cell: a query of 180 cells that showed values alone spent more on it
/// than on its cells.)
pub(crate) fn restrict_writes(
    model: &saltydb_core::Model,
    cube: &saltydb_core::Cube,
    cells: &mut saltydb_core::mdx::Cells,
    p: &saltydb_core::security::Principal,
    holds: impl Fn(&[saltydb_core::ElementId]) -> bool,
) {
    let n = cells.len();
    // Locked cubes and elements take no writes from anyone.
    if model.has_locks() {
        if let Ok(dims) = model.cube_dimensions(cube) {
            for i in 0..n {
                if cells
                    .coords(i)
                    .is_some_and(|k| holds(k) && saltydb_core::database::cell_locked(model, cube, &dims, k))
                {
                    cells.restrict(i);
                }
            }
        }
    }
    if p.admin {
        return;
    }
    // A user who may write nothing of the cube.
    if crate::rest::read_only_user(model, &p.user)
        || !p.cube_level(model, cube.name()).can_write()
        || !p.reads_cells(model, cube)
    {
        for i in 0..n {
            cells.restrict(i);
        }
    } else {
        // Element security, of the dimensions that have it.
        let secured: Vec<(usize, String)> = cube
            .dimensions()
            .iter()
            .enumerate()
            .filter(|(_, d)| saltydb_core::security::secures_elements(model, d))
            .map(|(at, d)| (at, d.to_string()))
            .collect();
        let overlay = p.overlay(model, cube);
        let dims = model.cube_dimensions(cube).unwrap_or_default();
        let reservations = model.reservation_checker(cube.name(), &dims, &p.user);
        if !secured.is_empty() || overlay.is_some() || reservations.is_some() {
            for i in 0..n {
                let Some(k) = cells.coords(i).filter(|k| holds(k)) else { continue };
                let element_read_only = secured.iter().any(|(at, d)| {
                    k.get(*at).is_some_and(|&e| !p.element_allows(model, d, e, saltydb_core::security::Level::Write))
                });
                let locked = || overlay.as_ref().is_some_and(|o| o.locked(k));
                let reservation = || reservations.as_ref().is_some_and(|r| r.conflict(k).is_some());
                if element_read_only || locked() || reservation() {
                    cells.restrict(i);
                }
            }
        }
    }
    // Memberships of `ADMIN` and `DataAdmin`, and rights to run what changes
    // security (see `Reach::read_only`).
    if crate::rest::reach::Reach::has_read_only(cube.name()) {
        let reach = crate::rest::reach::Reach::of(model, p);
        for i in 0..n {
            if cells.coords(i).is_some_and(|k| holds(k) && reach.read_only(cube.name(), k)) {
                cells.restrict(i);
            }
        }
    }
}

/// The pages of a cellset an update spreads over, worked out once for the
/// update (its tuples' consolidations) and for as long as it writes to the
/// same page (the page as a grid).
#[derive(Default)]
struct GridPages {
    consolidated: Option<(Vec<bool>, Vec<bool>)>,
    page: Option<(usize, saltydb_core::spread::Grid)>,
}

/// A value written to cell `ordinal` of a cellset, as what it writes (or
/// the holds it changes): a spreading command with directions over the
/// cell's page laid out as a grid, anything else at the cell alone (the
/// page is laid out only for a command with directions: it was for every
/// value written, a page per value).
#[allow(clippy::too_many_arguments)]
fn expand_cell(
    model: &saltydb_core::Model,
    src: &dyn saltydb_core::spread::SpreadSource,
    cube: &saltydb_core::Cube,
    cs: &Cellset,
    cells: &crate::cellset::Cells,
    ordinal: usize,
    value: saltydb_core::CellValue,
    holds: Option<&saltydb_core::spread::Holds>,
    pages: &mut GridPages,
) -> saltydb_core::Result<saltydb_core::spread::Expansion> {
    let Some(view) = cells.view(ordinal) else { return Err(Error::Invalid("No such cell.".into())) };
    // (Of a cube or a dimension made again since the query: another cell.)
    let gone = || Error::Invalid("The cell is no longer in the cube: run the query again.".into());
    let is_string_cell = matches!(view.value, crate::cellset::ValueView::String(_)) && !view.consolidated;
    if saltydb_core::spread::needs_grid(is_string_cell, &value) {
        let (cols_c, rows_c) = pages.consolidated.get_or_insert_with(|| page_consolidated(cs));
        let cols = cols_c.len().max(1);
        let page_len = cols * rows_c.len().max(1);
        let page_start = ordinal / page_len * page_len;
        if pages.page.as_ref().is_none_or(|(s, _)| *s != page_start) {
            pages.page = Some((page_start, build_grid_page(cells, cols_c, rows_c, page_start, page_len)));
        }
        let (_, grid) = pages.page.as_ref().expect("laid out above");
        if grid.cells.iter().filter_map(|c| c.coords.as_deref()).any(|k| !cs.addresses(model, cube, k)) {
            return Err(gone());
        }
        return saltydb_core::spread::expand_grid(model, src, cube, grid, ordinal - page_start, value, holds);
    }
    // (The cell alone as the grid: a command that is none, a calculated
    // cell, the rest as written at the cell, as over its page.)
    let cell = saltydb_core::spread::GridCell {
        coords: if view.calculated { None } else { cells.coords(ordinal).map(|c| c.to_vec()) },
        consolidated: view.consolidated,
        string: is_string_cell,
        col_consolidated: false,
        row_consolidated: false,
    };
    if cell.coords.as_deref().is_some_and(|k| !cs.addresses(model, cube, k)) {
        return Err(gone());
    }
    let grid = saltydb_core::spread::Grid { cols: 1, cells: vec![cell] };
    saltydb_core::spread::expand_grid(model, src, cube, &grid, 0, value, holds)
}

/// Per-tuple consolidation flags for axes 0 and 1 of a cellset.
fn page_consolidated(cs: &Cellset) -> (Vec<bool>, Vec<bool>) {
    let consolidated = |axis: Option<&std::sync::Arc<saltydb_core::mdx::AxisResult>>| -> Vec<bool> {
        match axis {
            None => vec![false],
            Some(a) => {
                let member_cons: Vec<bool> = a
                    .tuples
                    .members()
                    .iter()
                    .map(|m| m.element.is_some_and(|e| !m.dimension.element_type(e).is_leaf()))
                    .collect();
                let (width, places) = a.tuples.member_places();
                (0..a.tuples.len())
                    .map(|t| places[t * width..(t + 1) * width].iter().any(|m| member_cons[*m as usize]))
                    .collect()
            }
        }
    };
    (consolidated(cs.axes.first()), consolidated(cs.axes.get(1)))
}

/// The page (axes 0 and 1) starting at `start` of a cellset, as a spreading grid.
fn build_grid_page(
    cells: &crate::cellset::Cells,
    cols_c: &[bool],
    rows_c: &[bool],
    start: usize,
    page_len: usize,
) -> saltydb_core::spread::Grid {
    let cols = cols_c.len().max(1);
    let end = (start + page_len).min(cells.len());
    let grid_cells = (start..end)
        .map(|i| {
            let v = cells.view(i).expect("a cell of the page");
            let local = i - start;
            saltydb_core::spread::GridCell {
                coords: if v.calculated { None } else { cells.coords(i).map(|c| c.to_vec()) },
                consolidated: v.consolidated,
                string: matches!(v.value, crate::cellset::ValueView::String(_)) && !v.consolidated,
                col_consolidated: cols_c.get(local % cols).copied().unwrap_or(false),
                row_consolidated: rows_c.get(local / cols).copied().unwrap_or(false),
            }
        })
        .collect();
    saltydb_core::spread::Grid { cols, cells: grid_cells }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saltydb_core::{CellValue, CellWrite, ElementType};

    /// The page of a cellset holding `ordinal` as a spreading grid, laid
    /// out as every update laid it out for every value written before the
    /// grid was laid out only for commands with directions (the tuples'
    /// consolidations read tuple by tuple).
    fn page_as_before(
        cs: &Cellset,
        cells: &crate::cellset::Cells,
        ordinal: usize,
    ) -> (saltydb_core::spread::Grid, usize) {
        let consolidated = |axis: Option<&Arc<saltydb_core::mdx::AxisResult>>| -> Vec<bool> {
            match axis {
                None => vec![false],
                Some(a) => a
                    .tuples
                    .iter()
                    .map(|t| t.iter().any(|m| m.element.is_some_and(|e| !m.dimension.element_type(e).is_leaf())))
                    .collect(),
            }
        };
        let cols_c = consolidated(cs.axes.first());
        let rows_c = consolidated(cs.axes.get(1));
        let cols = cols_c.len().max(1);
        let page = cols * rows_c.len().max(1);
        let start = ordinal / page * page;
        let end = (start + page).min(cells.len());
        let grid_cells = (start..end)
            .map(|i| {
                let c = cells.get(i).expect("a cell of the page");
                let local = i - start;
                saltydb_core::spread::GridCell {
                    coords: if c.calculated { None } else { c.coords.as_ref().map(|c| c.to_vec()) },
                    consolidated: c.consolidated,
                    string: matches!(c.value, CellValue::String(_)) && !c.consolidated,
                    col_consolidated: cols_c.get(local % cols).copied().unwrap_or(false),
                    row_consolidated: rows_c.get(local / cols).copied().unwrap_or(false),
                }
            })
            .collect();
        (saltydb_core::spread::Grid { cols, cells: grid_cells }, ordinal - start)
    }

    /// A value written to a cell of a cellset expands as it did over the
    /// cell's page laid out as a grid for every value: a number, a text, a
    /// number written with groups, no text, a command without directions
    /// (at the cell alone now) and with them (over the page laid out once
    /// and kept while the writes stay on it), holds, commands that are
    /// none, on leaves, strings, totals, cells a rule gives and cells of a
    /// calculated member, on the pages of a third axis, in any order of
    /// cells.
    #[test]
    fn a_value_written_to_a_cellset_cell_expands_as_over_its_whole_page() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = saltydb_core::DatabaseConfig::in_dir("Pages", dir.path());
        c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let db = saltydb_core::Database::open(c).unwrap();
        let add = |d: &str, name: &str, t: ElementType| Op::AddElement {
            dimension: d.into(),
            hierarchy: String::new(),
            name: name.into(),
            element_type: t,
        };
        let edge = |d: &str, p: &str, c: &str| Op::AddEdge {
            dimension: d.into(),
            hierarchy: String::new(),
            parent: p.into(),
            child: c.into(),
            weight: 1.0,
        };
        let mut ops = vec![
            Op::CreateDimension { name: "Shore".into() },
            Op::CreateDimension { name: "Gauge".into() },
            Op::CreateDimension { name: "Tide".into() },
            add("Shore", "Coast", ElementType::Consolidated),
        ];
        for s in ["North", "South", "East"] {
            ops.push(add("Shore", s, ElementType::Numeric));
            ops.push(edge("Shore", "Coast", s));
        }
        ops.push(add("Gauge", "Level", ElementType::Numeric));
        ops.push(add("Gauge", "Flow", ElementType::Numeric));
        ops.push(add("Gauge", "Remark", ElementType::String));
        ops.push(add("Tide", "Spring", ElementType::Numeric));
        ops.push(add("Tide", "Neap", ElementType::Numeric));
        ops.push(Op::CreateCube {
            name: "Readings".into(),
            dimensions: vec!["Shore".into(), "Gauge".into(), "Tide".into()],
        });
        saltydb_core::Database::execute(&db, ops).unwrap();
        saltydb_core::Database::execute(
            &db,
            vec![Op::SetRules { cube: "Readings".into(), rules: Some("['Flow', 'East'] = N: 4;".into()) }],
        )
        .unwrap();
        let model = db.model();
        let cube = model.cube("Readings").unwrap().clone();
        let mut writes = Vec::new();
        for (i, s) in ["North", "South"].iter().enumerate() {
            for t in ["Spring", "Neap"] {
                let coords = model.resolve(&cube, &[(*s).into(), "Level".into(), t.into()]).unwrap();
                writes.push(CellWrite { coords, value: CellValue::Number(10.0 * (i + 1) as f64) });
            }
        }
        saltydb_core::Database::execute(&db, vec![Op::WriteCells { cube: "Readings".into(), cells: writes }]).unwrap();
        let mdx = "WITH MEMBER [Gauge].[Gauge].[Twice] AS [Gauge].[Gauge].[Level] * 2 \
                   SELECT {[Gauge].[Gauge].[Level], [Gauge].[Gauge].[Flow], [Gauge].[Gauge].[Remark], [Gauge].[Gauge].[Twice]} ON 0, \
                   {[Shore].[Shore].Members} ON 1, {[Tide].[Tide].[Spring], [Tide].[Tide].[Neap]} ON 2 FROM [Readings]";
        let q = saltydb_core::mdx::parse_query(mdx).unwrap();
        let opts = saltydb_core::mdx::MdxOptions { cell_flags: true, ..Default::default() };
        let r = saltydb_core::mdx::execute(&model, &q, opts, &saltydb_core::mdx::AllowAll).unwrap();
        let store = crate::cellset::CellsetStore::new(std::time::Duration::from_secs(60), 100, 0);
        let cs = store.insert(
            &crate::cellset::TEST_OWNER,
            None,
            "Readings".into(),
            model.cube_dimensions(model.cube("Readings").unwrap()).unwrap(),
            r.axes,
            r.cells,
            None,
            false,
            false,
            None,
        );
        let cells = cs.cells.read();
        let n = cells.len();
        assert_eq!(n, 4 * 4 * 2);
        let src = saltydb_core::DatabaseSource { db: &db, model: &model };
        let values: Vec<CellValue> = [
            "R>5", "S<>12", "P^|100", "R|7", "C<>", "H>", "RH^", "R+>3", "R~<2", "RP>3", "LS<1", "SL>1:9", "GR|2:10",
            "R5", "S12", "C", "H", "P%10", "LS6", "abc", "1,234.5", "1 234", "", "  ", "12", "Q>4", "R>", "R>x",
        ]
        .iter()
        .map(|t| CellValue::String((*t).to_string()))
        .chain([CellValue::Number(7.0), CellValue::Number(-2.5)])
        .collect();
        let orders: [Vec<usize>; 2] = [(0..n).collect(), (0..n).rev().collect()];
        let (mut written, mut spread) = (0, 0);
        for value in &values {
            for order in &orders {
                // (One update writes this value to every cell, in this order.)
                let mut pages = GridPages::default();
                for &ordinal in order {
                    let now = expand_cell(&model, &src, &cube, &cs, &cells, ordinal, value.clone(), None, &mut pages);
                    let (grid, origin) = page_as_before(&cs, &cells, ordinal);
                    let before =
                        saltydb_core::spread::expand_grid(&model, &src, &cube, &grid, origin, value.clone(), None);
                    assert_eq!(format!("{now:?}"), format!("{before:?}"), "{value:?} written to cell {ordinal}");
                    if let Ok(e) = &now {
                        written += usize::from(!e.writes.is_empty());
                        spread += usize::from(e.writes.len() > 1);
                    }
                }
            }
        }
        assert!(written > 100 && spread > 10, "{written} cells written, {spread} spread");
    }
}
