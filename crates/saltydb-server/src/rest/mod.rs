//! OData v4 REST resources for one database, compatible with the reference server.
//!
//! Only resources for features that are actually implemented are exposed:
//! Dimensions, Hierarchies, Elements, Edges, ElementAttributes, Cubes and
//! cell updates. Everything is driven by a small entity graph ([`Node`]),
//! so path navigation, `$expand`, `$select` and `$filter` work uniformly at
//! any depth. Payload shapes, context URLs and error codes follow what a
//! real reference server returns (verified with the reference probe).
//!
//! `dispatch` is a pure function of the request so it can be reused by
//! `$batch` and asynchronous (`Prefer: respond-async`) execution.

use saltydb_core::name::names_equal;
use std::sync::Arc;

use saltydb_core::dimension::Edge;
use saltydb_core::error::sentence;
use saltydb_core::{
    AttrValue, AttributeKind, CellValue, Cube, Database, Denial, Dimension, ElementId, ElementType, Error, Model,
    NameKey, Op,
};
use serde_json::{json, Map, Value};

use crate::cellset::Cellset;
use crate::filter::{self, Target};
use crate::odata::{parse_path, Key, QueryOptions, Segment};
use saltydb_core::mdx::{AxisMember, AxisResult, Evaluator};

mod actions;
mod address;
mod admin;
mod body;
mod cells;
pub(crate) mod credentials;
pub(crate) use credentials::without_password;
mod elsewhere;
pub(crate) mod ended;
mod graph;
mod render;
mod tags;
mod within;
mod writes;
pub(crate) use actions::*;
pub(crate) use address::names_nothing;
use address::{resolve, Target2};
use admin::*;
pub(crate) use body::*;
pub(crate) use cells::*;
use elsewhere::{attributes_of, cellset_elsewhere, Elsewhere};
pub(crate) use elsewhere::{in_database, streamed_in};
pub(crate) use graph::*;
pub(crate) use render::*;
use tags::{with_etag, Tags};
use within::{InSession, Sandboxed};
use writes::*;
pub(crate) use writes::{bind_path, refuse_signs};

#[derive(Clone)]
pub enum Body {
    Json(Value),
    Text(String),
    Xml(String),
    /// A document's bytes (`application/octet-stream`).
    Bytes(Vec<u8>),
    Empty,
    /// JSON written as it is produced (large cellsets): sent in chunks, never
    /// held whole in memory.
    Stream(Arc<dyn Fn(&mut dyn std::io::Write) -> std::io::Result<()> + Send + Sync>),
}

/// The `Content-Type` of JSON without metadata (`odata.metadata=none`).
pub(crate) const PLAIN_JSON: &str = "application/json; odata.metadata=none; odata.streaming=true; charset=utf-8";

impl Body {
    /// The `Content-Type` a body is sent with in a reply of `status` (as the
    /// reference server sends it).
    pub fn content_type(&self, status: u16) -> Option<&'static str> {
        match self {
            Body::Json(_) if status >= 400 => Some("application/json; charset=utf-8"),
            Body::Json(_) => Some("application/json; odata.metadata=minimal; odata.streaming=true; charset=utf-8"),
            Body::Text(_) => Some("text/plain; charset=utf-8"),
            Body::Xml(_) => Some("application/xml; charset=utf-8"),
            Body::Bytes(_) => Some("application/octet-stream"),
            Body::Stream(_) => Some("application/json; odata.metadata=minimal; odata.streaming=true; charset=utf-8"),
            Body::Empty => None,
        }
    }

    /// The body's bytes, copied.
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Body::Json(v) => serde_json::to_vec(v).unwrap_or_default(),
            Body::Text(t) | Body::Xml(t) => t.clone().into_bytes(),
            Body::Bytes(b) => b.clone(),
            Body::Empty => Vec::new(),
            Body::Stream(f) => {
                let mut out = Vec::new();
                let _ = f(&mut out);
                out
            }
        }
    }

    /// The body's bytes, taken: text and bytes are moved, not copied, and a
    /// JSON tree is let go once it is written.
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Body::Json(v) => serde_json::to_vec(&v).unwrap_or_default(),
            Body::Text(t) | Body::Xml(t) => t.into_bytes(),
            Body::Bytes(b) => b,
            Body::Empty => Vec::new(),
            Body::Stream(f) => {
                let mut out = Vec::new();
                let _ = f(&mut out);
                out
            }
        }
    }
}

#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub body: Body,
    /// Extra response headers (`ETag`, `Location`).
    pub headers: Vec<(&'static str, String)>,
    /// Whether a node of a cluster answers the request again once its
    /// catalog has caught up with its leader's (see `dispatch`). Not sent.
    pub(crate) retry: Retry,
    /// The request was refused for the user's rights (answered `400` as
    /// the reference server answers, or `403`): written to the audit log.
    /// Not sent.
    pub(crate) denied: bool,
}

/// When a reply is answered again on a node whose catalog was behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Retry {
    /// By its status: a `404`, or a query that failed.
    ByStatus,
    /// The request was refused for what this node's model holds or lacks (a
    /// name it does not know, one it holds as taken), whatever its status.
    IfBehind,
    /// Never: code ran for it (a process, a chore), and may have committed
    /// or done what cannot be done twice before it failed.
    Never,
}

impl Reply {
    pub fn new(status: u16, body: Body) -> Reply {
        Reply { status, body, headers: Vec::new(), retry: Retry::ByStatus, denied: status == 403 }
    }

    pub fn json(status: u16, v: Value) -> Reply {
        Reply::new(status, Body::Json(v))
    }

    pub fn no_content() -> Reply {
        Reply::new(204, Body::Empty)
    }

    /// Error body: `{"error":{"code":"278","message":"..."}}`.
    pub fn error(status: u16, code: &str, message: impl Into<String>) -> Reply {
        Reply::json(status, json!({ "error": { "code": code, "message": message.into() } }))
    }

    /// A method the resource does not take (405).
    pub(crate) fn not_allowed(method: &str) -> Reply {
        Reply::error(405, "278", format!("This resource does not take {method} requests."))
    }

    /// The same reply, answered again where the node's catalog was behind
    /// (see `Retry::IfBehind`).
    pub(crate) fn retried_if_behind(mut self) -> Reply {
        self.retry = Retry::IfBehind;
        self
    }

    /// The same reply, never answered again (see `Retry::Never`).
    pub(crate) fn never_retried(mut self) -> Reply {
        self.retry = Retry::Never;
        self
    }

    pub(crate) fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Reply {
        self.headers.push((name, value.into()));
        self
    }

    /// The `Content-Type` this reply is sent with (as the reference server sends it).
    pub fn content_type(&self) -> Option<&'static str> {
        self.body.content_type(self.status)
    }

    /// The same reply with a streamed body produced into memory (where the
    /// body is needed as a value: batches, asynchronous results).
    pub fn materialized(self) -> Reply {
        match &self.body {
            Body::Stream(_) => {
                let bytes = self.body_bytes();
                let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                Reply { body: Body::Json(v), ..self }
            }
            _ => self,
        }
    }

    /// Serialized body bytes.
    pub fn body_bytes(&self) -> Vec<u8> {
        self.body.to_bytes()
    }
}

/// A request as the resource handlers (`chore::dispatch`, ...) take it:
/// the services, the method, the path parsed, the query options, the body
/// and the context prefix. (They took these as six to eight arguments each,
/// and a value every request carries had to be added to all of them.)
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub svc: &'a Services,
    pub method: &'a str,
    pub segs: &'a [Segment],
    pub opts: &'a QueryOptions,
    pub body: &'a [u8],
    /// See [`Request::upload`].
    pub upload: Option<&'a std::path::Path>,
    /// The context URL's prefix (`../` per segment).
    pub prefix: &'a str,
    /// `.../$count` was asked for.
    pub count_only: bool,
    /// The request's query, as it was sent.
    pub query: Option<&'a str>,
}

/// Shared services every request can use.
pub struct Services {
    /// Name of the database the request addresses.
    pub database: String,
    pub cellsets: Arc<crate::cellset::CellsetStore>,
    /// Resolves another hosted database (cross-database MDX).
    pub resolve: Arc<dyn Fn(&str) -> saltydb_core::Result<Arc<Database>> + Send + Sync>,
    pub mdx: saltydb_core::mdx::MdxOptions,
    /// Cluster peers (MDX pushdown); `None` on a single node.
    pub cluster: Option<Arc<crate::cluster::Cluster>>,
    /// Who the request runs as.
    pub identity: crate::auth::Identity,
    /// What the request signed in with.
    pub means: crate::auth::Means,
    /// Which user of that name asks, as the database had them when the
    /// request came (see `server::principal_of`).
    pub principal: Option<ElementId>,
    /// Sessions of the database (`IsActive`, the close action on `ActiveSession`).
    pub sessions: Option<Arc<crate::auth::Sessions>>,
    /// The request's session id, if any.
    pub session: Option<String>,
    /// Where the request came from, if that is known.
    pub peer: Option<std::net::IpAddr>,
    /// Process error logs of the database.
    pub error_logs: Arc<crate::process::ErrorLogs>,
    /// Process debugging sessions of the database.
    pub debug_sessions: Arc<crate::debug::DebugSessions>,
    /// The server's running work.
    pub threads: Arc<crate::threads::Threads>,
    /// Subsets of the database's sessions.
    pub session_subsets: Arc<crate::session_subsets::SessionSubsets>,
    /// The port the server listens on, and whether it speaks HTTPS.
    pub http_port: u16,
    pub secure: bool,
    /// Most threads the reads of a batch run on (1: one after another), as
    /// the setting is now.
    pub batch_readers: Arc<std::sync::atomic::AtomicUsize>,
    /// The configuration file as the server read it at start.
    pub config: Arc<crate::config::Config>,
    /// What the request itself asks for: `Some(false)` one after another,
    /// `Some(true)` in parallel.
    pub batch_parallel: Option<bool>,
}

impl Services {
    /// What the request's session subsets are kept under: its session, or
    /// its user when it has no session.
    pub(crate) fn session_key(&self) -> String {
        self.session.clone().unwrap_or_else(|| format!("user:{}", self.identity.user.to_lowercase()))
    }

    /// Whom the request's cellsets are kept for: its user (a user made
    /// later under the name of a deleted one is another, also one made
    /// while the request runs).
    pub(crate) fn owner(&self) -> crate::cellset::Owner<'_> {
        crate::cellset::Owner { user: &self.identity.user, principal: self.principal }
    }
}

thread_local! {
    static PRINCIPAL: std::cell::RefCell<Option<std::rc::Rc<saltydb_core::security::Principal>>> = const { std::cell::RefCell::new(None) };
    static SESSIONS: std::cell::RefCell<Option<Arc<crate::auth::Sessions>>> = const { std::cell::RefCell::new(None) };
    static PLAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static COMPACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static COMPACT_WRITTEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Why the request could not read what it shows as nothing, once there is
    /// a reason (see `not_read`; `None`: no request is being answered).
    static NOT_READ: std::cell::RefCell<Option<Option<Error>>> = const { std::cell::RefCell::new(None) };
    /// Where the request's attributes come from, when not from their
    /// dimensions alone.
    static ATTRIBUTES: std::cell::RefCell<Option<Attributes>> = const { std::cell::RefCell::new(None) };
}

/// Whether each of a request's thread-locals is as on a new thread (see
/// `kept_threads`).
pub(crate) struct Left {
    pub(crate) principal: bool,
    pub(crate) sessions: bool,
    pub(crate) plain: bool,
    pub(crate) compact: bool,
    pub(crate) compact_written: bool,
    pub(crate) attributes: bool,
    pub(crate) not_read: bool,
}

pub(crate) fn left() -> Left {
    Left {
        principal: PRINCIPAL.with_borrow(Option::is_none),
        sessions: SESSIONS.with_borrow(Option::is_none),
        plain: !PLAIN.get(),
        compact: !COMPACT.get(),
        compact_written: !COMPACT_WRITTEN.get(),
        attributes: ATTRIBUTES.with_borrow(Option::is_none),
        not_read: NOT_READ.with_borrow(Option::is_none),
    }
}

/// What attributes are rendered from beside the values written to their
/// dimensions: the cells of the request's model, for rules of attribute
/// cubes.
#[derive(Clone)]
pub(crate) struct Attributes {
    pub(crate) model: Arc<Model>,
    pub(crate) db: Option<Arc<Database>>,
}

impl Attributes {
    /// An element's attribute (a rule that cannot be worked out gives none).
    fn value(&self, d: &Dimension, attribute: &str, id: ElementId) -> Option<AttrValue> {
        let read = || self.model.attribute(d, attribute, id).ok().flatten().map(std::borrow::Cow::into_owned);
        match &self.db {
            Some(db) => db.routed(read),
            None => read(),
        }
    }
}

/// Whether the response being written on this thread is in the compact
/// format (values without their names).
fn compact_format() -> bool {
    COMPACT.with(|c| c.get())
}

pub(crate) fn with_compact<T>(compact: bool, f: impl FnOnce() -> T) -> T {
    saltydb_core::scoped(&COMPACT, compact, f)
}

/// Whether the response being written on this thread was asked for with
/// `odata.metadata=none`: entities then carry no `@odata.id`.
pub(crate) fn plain_metadata() -> bool {
    PLAIN.with(|p| p.get())
}

pub(crate) fn with_plain<T>(plain: bool, f: impl FnOnce() -> T) -> T {
    saltydb_core::scoped(&PLAIN, plain, f)
}

/// Runs `f` as another principal.
#[cfg(test)]
pub(crate) fn with_principal<T>(p: saltydb_core::security::Principal, f: impl FnOnce() -> T) -> T {
    let _scope = RequestScope::enter(
        std::rc::Rc::new(p),
        SESSIONS.with(|s| s.borrow().clone()),
        ATTRIBUTES.with(|l| l.borrow().clone()),
    );
    f()
}

/// What rendering a request reads from its thread: who asks, the database's
/// sessions, where attributes come from. Set while the request is dispatched, and again on
/// the thread a streamed body is written on (after the dispatch, elsewhere:
/// without it, security would not apply there). Put back when dropped, a
/// panic included (the thread serves other requests after).
pub(crate) struct RequestScope {
    _principal: saltydb_core::ScopedRef<Option<std::rc::Rc<saltydb_core::security::Principal>>>,
    _sessions: saltydb_core::ScopedRef<Option<Arc<crate::auth::Sessions>>>,
    _attributes: saltydb_core::ScopedRef<Option<Attributes>>,
}

impl RequestScope {
    pub(crate) fn enter(
        principal: std::rc::Rc<saltydb_core::security::Principal>,
        sessions: Option<Arc<crate::auth::Sessions>>,
        attributes: Option<Attributes>,
    ) -> RequestScope {
        RequestScope {
            _principal: saltydb_core::ScopedRef::set(&PRINCIPAL, Some(principal)),
            _sessions: saltydb_core::ScopedRef::set(&SESSIONS, sessions),
            _attributes: saltydb_core::ScopedRef::set(&ATTRIBUTES, attributes),
        }
    }
}

/// The caller's identity in another hosted database, or the reference
/// server's "no read rights" error when the caller has no access there.
pub(crate) fn identity_in(db: &dyn Backend, svc: &Services, target: &Database) -> R<crate::auth::Identity> {
    let mode = db.database().map_or(crate::config::SecurityMode::None, |d| crate::config::security(d).mode);
    let own = db.database().map(|d| d.name().to_string()).unwrap_or_default();
    crate::auth::identity_in(mode, &own, &svc.identity, target).ok_or_else(|| Error::denied(Denial::NoRead).into())
}

/// The caller of the request this thread serves. A thread outside any
/// request (no `RequestScope`) is nobody: no rights at all, not the system
/// (code that forgot to carry the caller across a thread ran as an
/// administrator; architecture A11). It is told once in the event log.
pub(crate) fn principal() -> std::rc::Rc<saltydb_core::security::Principal> {
    PRINCIPAL.with(|p| p.borrow().clone()).unwrap_or_else(|| {
        static TOLD: std::sync::Once = std::sync::Once::new();
        TOLD.call_once(|| tracing::warn!("security asked for outside any request: answered as nobody"));
        std::rc::Rc::new(saltydb_core::security::Principal::new(String::new(), Vec::new(), false))
    })
}

fn user_active(user: &str) -> bool {
    SESSIONS.with(|s| s.borrow().as_ref().is_some_and(|s| s.is_active(user)))
        || principal().user.eq_ignore_ascii_case(user)
}

/// Enforces object security on everything a request changes.
struct Secured<'a> {
    inner: &'a mut dyn Backend,
    principal: std::rc::Rc<saltydb_core::security::Principal>,
    /// Whether the request's user gave their credentials lately enough for
    /// the changes `Security.ReauthMinutes` guards (see `signed_in_lately`).
    fresh: bool,
    /// The request, which knows of an administrator who acts as the user
    /// (see `credentials`).
    svc: Option<&'a Services>,
}

/// Whether the request's user gave their credentials lately enough for the
/// changes and actions `Security.ReauthMinutes` guards: always without the
/// setting or without security; otherwise when the request sent them, or
/// its session was opened or sent them again within those minutes. Never
/// once the application token it signed in with is gone, whatever the
/// setting says: a request let in before (a batch) leaves no way in.
pub(crate) fn signed_in_lately(db: &dyn Backend, svc: &Services) -> bool {
    db.settings_of().is_none_or(|d| still_signed_in(d, svc))
}

/// [`signed_in_lately`], for the request's own database.
pub(crate) fn still_signed_in(db: &Database, svc: &Services) -> bool {
    svc.means.holds(&db.model(), &svc.identity.user) && signed_in_lately_to(db, svc)
}

/// Whether the credentials were given lately enough for another database's
/// `Security.ReauthMinutes`.
pub(crate) fn signed_in_lately_to(db: &Database, svc: &Services) -> bool {
    let security = crate::config::security(db).clone();
    if security.reauth_minutes == 0 || security.mode == crate::config::SecurityMode::None {
        return true;
    }
    let within = std::time::Duration::from_secs(security.reauth_minutes.saturating_mul(60));
    match (&svc.sessions, &svc.session) {
        (Some(sessions), Some(token)) => sessions.proved_within(token, within),
        _ => false,
    }
}

/// Refused unless the caller is an administrator: `denial` (with its
/// code) and `message`.
pub(crate) fn admin_only(denial: Denial, message: &str) -> R<()> {
    match principal().admin {
        true => Ok(()),
        false => Err(Error::denied_as(denial, message).into()),
    }
}

/// `401` with a challenge: a client asks its user for the credentials
/// and sends the request again with them.
pub(crate) fn sign_in_again_reply(message: String) -> Reply {
    let mut r = Reply::error(401, "278", message);
    r.headers.push(("WWW-Authenticate", "Basic realm=\"SalTyDB\", Bearer".to_string()));
    r
}

/// The changes `Security.ReauthMinutes` guards: what changes who may do
/// what (`security::touches_security`: users, groups and their
/// memberships, the elements, hierarchies and attributes of `}Clients`
/// and `}Groups`, the security cubes), a token given up excepted, and
/// the cells and rules of every other control cube, the attribute cubes
/// excepted; and processes and chores saved, changed or activated. Names are compared as the model finds them (case and spaces
/// ignored): an operation names its cube or dimension as its writer
/// spelled it.
pub(crate) fn needs_fresh_sign_in(op: &Op) -> bool {
    use saltydb_core::cube::ATTRIBUTES_PREFIX;
    use saltydb_core::name::with_key;
    match op {
        Op::CreateUser { .. }
        | Op::UpdateUser { .. }
        | Op::DeleteUser { .. }
        | Op::SetUserGroups { .. }
        | Op::CreateGroup { .. }
        | Op::DeleteGroup { .. }
        | Op::CreateApiToken { .. } => true,
        // (What a chore runs on its schedule has every right and nobody's
        // sign-in: a process saved to change security, and a chore to run
        // it, went round the rest.)
        Op::SetProcess { .. } | Op::PatchProcess { .. } | Op::SetChore { .. } | Op::PatchChore { .. } => true,
        // (A control cube's rules decide its cells as much as a write does.)
        Op::WriteCells { cube, .. }
        | Op::SandboxWrite { cube, .. }
        | Op::IncrementCells { cube, .. }
        | Op::ClearCube { cube }
        | Op::SetRules { cube, .. }
        // (Deleted, a control cube's rights and memberships go as a clear
        // takes them.)
        | Op::DeleteCube { name: cube }
            if with_key(cube, |k| k.starts_with('}') && !with_key(ATTRIBUTES_PREFIX, |p| k.starts_with(p))) =>
        {
            true
        }
        // (Given up, not made.)
        Op::DeleteApiToken { .. } => false,
        Op::Addressed { op, .. } => needs_fresh_sign_in(op),
        // (The elements of `}Clients` and `}Groups` are the users and the
        // groups: one deleted takes the user's or the group's memberships
        // with it, as `DeleteGroup` does; an alias of a user is a name it
        // signs in by.)
        op => saltydb_core::security::touches_security(op),
    }
}

/// `ReadOnlyUser` in `}ClientProperties`: the user writes no cells.
pub(crate) fn read_only_user(model: &Model, user: &str) -> bool {
    use saltydb_core::security::{CLIENTS, CLIENT_PROPERTIES};
    let Ok(cube) = model.cube(CLIENT_PROPERTIES) else { return false };
    let (Some(u), Some(p)) = (model.control_id(CLIENTS, user), model.control_id(CLIENT_PROPERTIES, "ReadOnlyUser"))
    else {
        return false;
    };
    match model.read_cell(cube, &[u, p]) {
        Ok(saltydb_core::CellValue::Number(n)) => n != 0.0,
        Ok(_) => false,
        // (A rule that cannot be told may say so.)
        Err(_) => true,
    }
}

/// Whether a user (no administrator) may write cells of a cube: the user,
/// the cube, then of each cell what others reserved (`reservations`: of a
/// total written as its leaves only they are asked about), cell security,
/// the overlay and the right on each element.
pub(crate) fn check_cells<'c>(
    model: &Model,
    p: &saltydb_core::security::Principal,
    c: &Cube,
    cells: impl Iterator<Item = &'c [ElementId]> + Clone,
    reservations: bool,
) -> saltydb_core::Result<()> {
    use saltydb_core::security::Level;
    if c.is_control() {
        return writes::check_control_cube_write(model, p, c, cells);
    }
    if read_only_user(model, &p.user) {
        return Err(Error::denied(Denial::ReadOnlyUser));
    }
    // (A cube read masked: as a control cube's, as on the reference server.)
    if p.masks_values(model, c.name()) {
        return Err(Error::denied(Denial::NoWrite));
    }
    if !p.cube_level(model, c.name()).can_write() {
        return Err(Error::denied(Denial::CubeNoWrite));
    }
    // (A cube over a dimension hidden from the user.)
    if !p.reads_cells(model, c) {
        return Err(Error::denied(Denial::NoRead));
    }
    let dims = model.cube_dimensions(c)?;
    // Data reservations (administrators write anyway, as on the reference server).
    let checker = reservations.then(|| model.reservation_checker(c.name(), &dims, &p.user)).flatten();
    let security = p.cell_security(model, c);
    let overlay = p.overlay(model, c);
    if let Some(security) = &security {
        security.read_ahead(cells.clone());
    }
    for cell in cells {
        if let Some(denial) = checker.as_ref().and_then(|r| r.conflict(cell)) {
            return Err(Error::denied(denial));
        }
        if security.as_ref().is_some_and(|s| !s.allows(cell, Level::Write))
            || overlay.as_ref().is_some_and(|o| o.locked(cell))
        {
            return Err(Error::denied(Denial::Cell));
        }
        for (d, &e) in dims.iter().zip(cell) {
            if !p.element_allows(model, d.name(), e, Level::Write) {
                if p.element_allows(model, d.name(), e, Level::Read) {
                    return Err(Error::denied_as(Denial::Cell, "No write access to an element of the cell."));
                }
                return Err(Error::not_found("Element", d.element_name(e)));
            }
        }
    }
    Ok(())
}

pub(crate) fn check_ops(model: &Model, p: &saltydb_core::security::Principal, ops: &[Op]) -> saltydb_core::Result<()> {
    // The rights of the built-in groups in the cubes of group rights take
    // no value, from anyone: a string cell refused, as on the reference
    // server.
    for op in ops {
        if let Op::WriteCells { cube, cells } | Op::SandboxWrite { cube, cells, .. } = op {
            if saltydb_core::security::is_group_rights_cube(cube)
                && cells.iter().any(|c| saltydb_core::security::fixed_group_right(model, cube, &c.coords))
            {
                return Err(Error::denied(Denial::StringCell));
            }
        }
    }
    // The account cells of the users (`IsDisabled`): the configured
    // administrator is not disabled, by the cell as by its user.
    let accounts = |op: &Op| match op {
        Op::WriteCells { cube, cells } => saltydb_core::security::enabled_by(model, cube, cells),
        _ => Vec::new(),
    };
    for (user, enabled) in ops.iter().flat_map(accounts) {
        if !enabled && model.is_admin_user(&user) {
            return Err(Error::denied_as(Denial::NoWrite, "Cannot enable or disable an admin or security admin."));
        }
    }
    if p.admin {
        return Ok(());
    }
    // The administrators are out of a security administrator's reach, as
    // they are when it acts as another user: who is one, an administrator's
    // password, tokens and account are an administrator's to change. (A
    // security administrator made itself one otherwise.)
    use saltydb_core::security::{is_admin_group, Principal};
    // (Of as many users as the request names, by one look at who is in
    // which group.)
    let is_admin = |user: &str| Principal::among(model, user, &p.memberships(model)).is_some_and(|u| u.admin);
    let admins_only = || Error::denied(Denial::NoAdmin);
    // A publish: as the writes and the discard it needs rights for.
    let published = crate::sandbox::checked_as(model, ops);
    let ops = published.as_deref().unwrap_or(ops);
    for op in ops {
        // A write into a sandbox: the sandbox the user's or shared with the
        // user, then what a write to the cube needs, looked at in the cells
        // as they are. (They were copied whole into a write to be looked at.)
        if let Op::SandboxWrite { owner, name, .. } = op {
            if !model.sandbox(owner, name).is_some_and(|s| s.open_to(&p.user)) {
                return Err(Error::not_found("Sandbox", name.clone()));
            }
        }
        match op {
            Op::WriteCells { cube, cells } | Op::SandboxWrite { cube, cells, .. } => {
                check_cells(model, p, model.cube(cube)?, cells.iter().map(|c| c.coords.as_slice()), true)?;
                // (By the cell as by the user: whoever writes the cube.)
                if accounts(op).iter().any(|(user, _)| is_admin(user)) {
                    return Err(admins_only());
                }
            }
            // Annotations: for whoever may read the cell (and is not read-only).
            Op::SetAnnotation { annotation } => {
                if read_only_user(model, &p.user) {
                    return Err(Error::denied(Denial::ReadOnlyUser));
                }
                use saltydb_core::security::CellDenial;
                let cube = model.cube(&annotation.cube).map_err(|_| Error::not_found("Cube", &annotation.cube))?;
                if p.masks_values(model, cube.name()) {
                    return Err(Error::denied(Denial::NoWrite));
                }
                match p.cell_access(model, cube, &annotation.coords) {
                    Ok(()) => {}
                    Err(CellDenial::Cube) => return Err(Error::not_found("Cube", &annotation.cube)),
                    Err(CellDenial::Arity) => return Err(Error::invalid("annotation coordinate count mismatch")),
                    Err(CellDenial::Element(at)) => {
                        let d = &model.cube_dimensions(cube)?[at];
                        return Err(Error::not_found("Element", d.element_name(annotation.coords[at])));
                    }
                    Err(CellDenial::Cell) => return Err(Error::denied_as(Denial::Cell, "No access to the cell.")),
                }
            }
            Op::DeleteAnnotation { id } => {
                if read_only_user(model, &p.user) {
                    return Err(Error::denied(Denial::ReadOnlyUser));
                }
                if let Some(a) = model.annotations().get(id) {
                    let Ok(cube) = model.cube(&a.cube) else {
                        return Err(Error::not_found("Annotation", id.clone()));
                    };
                    if !crate::drill::cell_readable(model, p, cube, &a.coords) {
                        return Err(Error::not_found("Annotation", id.clone()));
                    }
                }
            }
            Op::CreatePrivateView { user, cube, .. }
            | Op::DeletePrivateView { user, cube, .. }
            | Op::PatchPrivateView { user, cube, .. } => {
                if !user.eq_ignore_ascii_case(&p.user) {
                    return Err(Error::denied(Denial::NoAdmin));
                }
                if !p.cube_level(model, cube).can_read() {
                    return Err(Error::not_found("Cube", cube.clone()));
                }
            }
            Op::CreatePrivateSubset { user, dimension, .. }
            | Op::DeletePrivateSubset { user, dimension, .. }
            | Op::AddPrivateSubsetElements { user, dimension, .. }
            | Op::RemovePrivateSubsetElements { user, dimension, .. } => {
                if !user.eq_ignore_ascii_case(&p.user) {
                    return Err(Error::denied(Denial::NoAdmin));
                }
                if !p.dimension_level(model, dimension).can_read() {
                    return Err(Error::not_found("Dimension", dimension.clone()));
                }
                // (In the order given, those that are not there with those
                // that are hidden: neither tells which it is.)
                if let Op::CreatePrivateSubset { hierarchy, elements, .. }
                | Op::AddPrivateSubsetElements { hierarchy, elements, .. } = op
                {
                    let d = model.dimension(dimension)?;
                    let h = d.hierarchy_or_err(if hierarchy.is_empty() { d.name() } else { hierarchy })?;
                    for name in elements {
                        element_seen(model, d, h, name)?;
                    }
                }
            }
            Op::SetLock { target, owner } => {
                use saltydb_core::ops::LockTarget;
                let may_lock = match target {
                    LockTarget::Cube(c) => p.cube_level(model, c).can_lock(),
                    LockTarget::Dimension(d) => p.dimension_level(model, d).can_lock(),
                    LockTarget::Element { dimension, element } => {
                        let d = model.dimension(dimension)?;
                        let id =
                            d.lookup_default(element).ok_or_else(|| Error::not_found("Element", element.clone()))?;
                        p.may_lock_element(model, d.name(), id)
                    }
                };
                // Only the holder (or an administrator) unlocks; a lock held
                // by someone else is not taken over.
                let held = model.lock_owner(target);
                if held.is_some_and(|h| !h.eq_ignore_ascii_case(&p.user)) {
                    return Err(Error::denied(Denial::NoAdmin));
                }
                if owner.is_some() && !may_lock {
                    return Err(Error::denied(Denial::NoLock));
                }
            }
            // Sandboxes: their owner's; a write needs what a write to the
            // cube needs, from the owner or a user the sandbox is shared with.
            Op::CreateSandbox { owner, .. } | Op::DeleteSandbox { owner, .. } | Op::ShareSandbox { owner, .. } => {
                if !owner.eq_ignore_ascii_case(&p.user) {
                    return Err(Error::denied(Denial::NoAdmin));
                }
                if matches!(op, Op::CreateSandbox { .. }) && !p.capability(model, "UseSandbox") {
                    return Err(Error::denied_as(Denial::NoAdmin, "CapabilityDenied: UseSandbox"));
                }
            }
            Op::DiscardSandbox { owner, name, .. } => {
                if !model.sandbox(owner, name).is_some_and(|s| s.open_to(&p.user)) {
                    return Err(Error::not_found("Sandbox", name.clone()));
                }
            }
            Op::CopySandbox { owner, name, to_owner, .. } => {
                if !model.sandbox(owner, name).is_some_and(|s| s.open_to(&p.user)) {
                    return Err(Error::not_found("Sandbox", name.clone()));
                }
                if !p.capability(model, "UseSandbox") {
                    return Err(Error::denied_as(Denial::NoAdmin, "CapabilityDenied: UseSandbox"));
                }
                if !to_owner.eq_ignore_ascii_case(&p.user) {
                    if is_admin(to_owner) {
                        return Err(admins_only());
                    }
                    let to = Principal::for_user(model, to_owner).ok_or_else(|| Error::not_found("User", to_owner))?;
                    let to = to.beside(p);
                    if !to.capability(model, "UseSandbox") {
                        return Err(Error::denied_as(Denial::NoAdmin, "CapabilityDenied: UseSandbox"));
                    }
                }
            }
            Op::SetHolds { user, cube, .. } => {
                if !user.eq_ignore_ascii_case(&p.user) {
                    return Err(Error::denied(Denial::NoAdmin));
                }
                if !p.cube_level(model, cube).can_read() {
                    return Err(Error::not_found("Cube", cube.clone()));
                }
            }
            // A user's own application tokens; anyone's for security admins.
            Op::CreateApiToken { user, .. } | Op::DeleteApiToken { user, .. } => {
                if !user.eq_ignore_ascii_case(&p.user) && (!p.can_manage_security() || is_admin(user)) {
                    return Err(Error::denied(Denial::NoAdmin));
                }
            }
            // A user's own password and friendly name are theirs to change
            // (whether they are enabled, and their groups, are not).
            Op::UpdateUser { name, enabled: None, .. } if name.eq_ignore_ascii_case(&p.user) => {}
            Op::CreateUser { .. }
            | Op::UpdateUser { .. }
            | Op::DeleteUser { .. }
            | Op::CreateGroup { .. }
            | Op::DeleteGroup { .. }
            | Op::SetUserGroups { .. } => {
                if !p.can_manage_security() {
                    return Err(Error::denied(Denial::NoAdmin));
                }
                // (An administrator's password, in the reference server's words.)
                if matches!(op, Op::UpdateUser { name, password_hash: Some(_), .. } if is_admin(name)) {
                    return Err(Error::denied_as(
                        Denial::NoWrite,
                        "You lack the security privileges to change an ADMIN's password.",
                    ));
                }
                let reaches_admins = match op {
                    Op::UpdateUser { name, .. } | Op::DeleteUser { name } => is_admin(name),
                    // (The configured administrator is one as it is made.)
                    Op::CreateUser { name, .. } => model.is_admin_user(name),
                    Op::SetUserGroups { user, groups } => {
                        is_admin(user) || groups.iter().any(|g| is_admin_group(model, g))
                    }
                    Op::DeleteGroup { name } => is_admin_group(model, name),
                    _ => false,
                };
                if reaches_admins {
                    return Err(admins_only());
                }
            }
            _ => {
                if !p.can_change_model()
                    || saltydb_core::security::is_administrators_change(op, p.can_manage_security())
                {
                    return Err(Error::denied(Denial::NoAdmin));
                }
            }
        }
    }
    Ok(())
}

impl Backend for Secured<'_> {
    fn model(&self) -> Arc<Model> {
        self.inner.model()
    }
    fn execute(&mut self, ops: Vec<Op>) -> saltydb_core::Result<()> {
        if !self.fresh && ops.iter().any(needs_fresh_sign_in) {
            return Err(Error::sign_in_again("A change to users, groups, security or tokens"));
        }
        credentials::check_giving_up(&*self.inner, self.svc, &ops)?;
        let model = self.inner.model();
        check_ops(&model, &self.principal, &ops)?;
        credentials::check_acting(&model, self.svc.map(|svc| &svc.means), &ops)?;
        let ended = ended::Ended::by(&model, &ops);
        self.inner.execute(ops)?;
        ended.end();
        Ok(())
    }
    fn inner(&self) -> Option<&dyn Backend> {
        Some(&*self.inner)
    }
}

/// What a request runs against: the database itself, or a transaction
/// (for `$batch` atomicity groups).
/// The resources served by modules of their own: which requests each
/// takes, in the order they are asked, and its dispatcher.
type Route = (fn(&[Segment], &str) -> bool, fn(&mut dyn Backend, &Call<'_>) -> R<Reply>);
const ROUTES: [Route; 11] = [
    (crate::sessions::handles, |_, c| crate::sessions::dispatch(c)),
    (|s, _| crate::threads::handles(s), |_, c| crate::threads::dispatch(c)),
    (|s, _| crate::debug::handles(s), crate::debug::dispatch),
    (|s, _| crate::chore::handles(s), crate::chore::dispatch),
    (|s, _| crate::configuration::handles(s), |db, c| crate::configuration::dispatch(&*db, c)),
    (|s, _| crate::sandbox::handles(s), crate::sandbox::dispatch),
    (|s, _| crate::annotations::handles(s), crate::annotations::dispatch),
    (|s, _| crate::process::handles(s), crate::process::dispatch),
    (|s, _| crate::contents::handles(s), crate::contents::dispatch),
    (|s, _| crate::logs::handles(s), crate::logs::dispatch),
    (|s, _| crate::drill::handles(s), crate::drill::dispatch),
];

pub trait Backend {
    fn model(&self) -> Arc<Model>;
    fn execute(&mut self, ops: Vec<Op>) -> saltydb_core::Result<()>;
    /// The backend this one wraps: what it does not change is asked of
    /// that one.
    fn inner(&self) -> Option<&dyn Backend> {
        None
    }
    /// Executor of the shard owning `cube` (None: run on the caller's thread,
    /// e.g. inside a transaction that holds the database's write lock).
    fn executor_for_cube(&self, cube: &str) -> Option<Arc<saltydb_core::executor::ShardExecutor>> {
        self.inner()?.executor_for_cube(cube)
    }
    /// Reads one cell (from another node when the cube lives there).
    fn read_cell(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> saltydb_core::Result<CellValue> {
        match self.inner() {
            Some(inner) => inner.read_cell(model, cube, coords),
            None => model.read_cell(cube, coords),
        }
    }
    /// The database itself, when this backend is not a transaction.
    fn database(&self) -> Option<&Arc<Database>> {
        self.inner()?.database()
    }
    /// The database, a transaction's too: for its settings. (Security's
    /// were asked of `database`: a change set of a batch has none, and
    /// went by no password policy and no recent sign-in.)
    fn settings_of(&self) -> Option<&Database> {
        self.inner()?.settings_of()
    }
    /// How cells are read in a change set of a clustered database, whose
    /// cells may be on other nodes; `None` where the model has them all, or
    /// where `database` reads them.
    fn reads(&self) -> Option<saltydb_core::RunReads<&Database>> {
        self.inner()?.reads()
    }
    /// The database of a change set that has changed nothing so far: it
    /// reads what a request on its own does.
    fn untouched(&self) -> Option<&Database> {
        self.inner()?.untouched()
    }
    /// The sandbox the request works in, as (owner, name).
    fn sandbox(&self) -> Option<(String, String)> {
        self.inner()?.sandbox()
    }
    /// The subsets of the request's session.
    fn session_subsets(&self) -> crate::session_subsets::Entries {
        self.inner().map(Backend::session_subsets).unwrap_or_default()
    }
}

impl Backend for Arc<Database> {
    fn model(&self) -> Arc<Model> {
        Database::model(self)
    }
    fn executor_for_cube(&self, cube: &str) -> Option<Arc<saltydb_core::executor::ShardExecutor>> {
        Database::executor_for_cube(self, cube)
    }
    fn read_cell(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> saltydb_core::Result<CellValue> {
        saltydb_core::mdx::CellSource::read_cell(&**self, model, cube, coords)
    }
    fn database(&self) -> Option<&Arc<Database>> {
        Some(self)
    }
    fn settings_of(&self) -> Option<&Database> {
        Some(self)
    }
    fn execute(&mut self, ops: Vec<Op>) -> saltydb_core::Result<()> {
        Database::execute(self, ops).map(|_| ())
    }
}

impl Backend for saltydb_core::Transaction<'_> {
    fn model(&self) -> Arc<Model> {
        saltydb_core::Transaction::model(self)
    }
    fn execute(&mut self, ops: Vec<Op>) -> saltydb_core::Result<()> {
        saltydb_core::Transaction::execute(self, ops)
    }
    fn settings_of(&self) -> Option<&Database> {
        Some(saltydb_core::Transaction::database(self))
    }
    fn read_cell(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> saltydb_core::Result<CellValue> {
        match Backend::reads(self) {
            Some(reads) => saltydb_core::mdx::CellSource::read_cell(&reads, model, cube, coords),
            None => model.read_cell(cube, coords),
        }
    }
    fn reads(&self) -> Option<saltydb_core::RunReads<&Database>> {
        self.change_set_reads()
    }
    fn untouched(&self) -> Option<&Database> {
        saltydb_core::Transaction::untouched(self).then(|| saltydb_core::Transaction::database(self))
    }
}

/// Maps engine errors onto the HTTP statuses and error codes clients act on
/// (the reference server's); the texts are SalTyDB's own.
impl From<Error> for Reply {
    fn from(e: Error) -> Reply {
        match &e {
            Error::NotFound { kind: "Edge", name } if name.is_empty() => {
                Reply::error(404, "278", "No such edge: an edge is named by its parent and its component.")
            }
            Error::NotFound { .. } => Reply::error(404, "278", e.to_string()),
            // (A name taken in this node's model may have been freed through
            // another node a moment before.)
            Error::AlreadyExists { kind: "Dimension", .. } => {
                Reply::error(400, "52", e.to_string()).retried_if_behind()
            }
            Error::AlreadyExists { .. } => Reply::error(400, "278", e.to_string()).retried_if_behind(),
            Error::InvalidName { .. } => Reply::error(400, "54", e.to_string()),
            Error::Cycle { .. } => Reply::error(400, "29", e.to_string()),
            Error::DuplicateEdge { .. } => Reply::error(400, "24", e.to_string()),
            Error::LeafTypeConflict(_) => Reply::error(400, "271", e.to_string()),
            Error::LeafConsolidation(_) => Reply::error(400, "272", e.to_string()),
            Error::LeavesConsolidation => Reply::error(400, "275", e.to_string()),
            Error::TextComponent(_) => Reply::error(400, "26", e.to_string()),
            Error::InUse(_) => Reply::error(400, "31", e.to_string()),
            Error::ConsolidatedWrite(_) => Reply::error(400, "148", e.to_string()),
            Error::RuleApplies => Reply::error(400, "147", e.to_string()),
            Error::StringCellUpdate => Reply::error(400, "285", e.to_string()),
            Error::NotUpdatable => Reply::error(400, "188", e.to_string()),
            Error::ConsolidationHold(m) => Reply::error(400, "184", m.clone()),
            Error::SpreadConsolidationRule => Reply::error(400, "185", e.to_string()),
            Error::AccessDenied { denial, message } => {
                Reply { denied: true, ..Reply::error(400, denial.code(), message.clone()) }
            }
            Error::SignInAgain(_) => sign_in_again_reply(e.to_string()),
            Error::TypeMismatch(m) => Reply::error(400, "143", sentence(m)),
            Error::WrongArity { .. } => Reply::error(400, "500", e.to_string()),
            Error::Invalid(m) => Reply::error(400, "278", sentence(m)),
            Error::MdxRuntime(m) => Reply::error(400, "278", sentence(&format!("MDX runtime error: {m}"))),
            Error::MemoryLimit(_) | Error::SandboxFull(_) => Reply::error(500, "88", e.to_string()),
            Error::Cancelled => Reply::error(500, "174", e.to_string()),
            Error::LockTimeout(_) | Error::Deadlock(_) => Reply::error(409, "278", e.to_string()),
            // The cluster cannot serve the request now (no leader, a node
            // that stopped answering): the service is unavailable, the
            // request was not wrong and the server is not broken.
            Error::Cluster { sent, message } => Reply::error(
                503,
                "503",
                sentence(&if *sent { message.clone() } else { format!("not sent: {message}") }),
            ),
            Error::Config(_) | Error::Log(_) | Error::Stored(_) | Error::Remote(_) | Error::Io(_) => {
                Reply::error(500, "500", e.to_string())
            }
        }
    }
}

/// A path or query options that are not well formed (400).
impl From<crate::odata::ODataError> for Reply {
    fn from(e: crate::odata::ODataError) -> Reply {
        bad_request(e.to_string())
    }
}

/// A request refused as malformed (400); the text made a sentence.
pub(crate) fn bad_request(msg: impl Into<String>) -> Reply {
    Reply::error(400, "278", sentence(&msg.into()))
}

fn unresolved(name: &str, on: &str) -> Reply {
    match on {
        "EntityContainer" => Reply::error(404, "278", format!("'{name}' is not a resource of this service.")),
        _ => Reply::error(404, "278", format!("'{name}' is not a property or action of {on}.")),
    }
}

pub(crate) type R<T> = std::result::Result<T, Reply>;

pub struct Request<'a> {
    pub method: &'a str,
    /// Percent-decoded resource path relative to the service root.
    pub path: &'a str,
    /// Raw query string.
    pub query: Option<&'a str>,
    pub body: &'a [u8],
    /// A document's content, received into this file instead of `body`
    /// (see `contents::prepare_upload`).
    pub upload: Option<&'a std::path::Path>,
    pub conditions: Conditions,
}

/// What a request's headers ask of the entity it names and of the answer.
#[derive(Debug, Clone, Default)]
pub struct Conditions {
    /// `If-Match`: the request is for an entity with one of these tags.
    pub if_match: Option<String>,
    /// `If-None-Match`: ... with none of them.
    pub if_none_match: Option<String>,
    /// `Accept: application/json;odata.metadata=none`.
    pub plain: bool,
    /// `Accept: application/json;<alias>.compact=v0`: the compact format,
    /// where `$format` does not say.
    pub compact: bool,
    /// `Accept` names only kinds of content the service does not give
    /// (`text/csv`).
    pub unacceptable: bool,
    /// `Accept` leaves out JSON (`text/plain`, `application/http`): what
    /// answers with JSON is not given then (see `answers_with_json`).
    pub no_json: bool,
}

impl Conditions {
    /// Refuses a request whose `Accept` leaves out what would answer it,
    /// before it does anything, as on the reference server. `json`: it is
    /// answered with JSON or with nothing, and does not ask for a format of
    /// its own (`$format`).
    pub fn accept(&self, json: bool) -> R<()> {
        match self.unacceptable || (json && self.no_json) {
            true => Err(bad_request("The content asked for in 'Accept' is not given.")),
            false => Ok(()),
        }
    }

    /// Whether the `Accept` values given leave out JSON (none given: any
    /// content is taken).
    pub fn no_json<'a>(accept: impl Iterator<Item = &'a str>) -> bool {
        let mut any = false;
        for range in accept.flat_map(|value| value.split(',')) {
            let kind = range.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            if ["*/*", "application/*", "application/json"].contains(&kind.as_str()) {
                return false;
            }
            any |= !kind.is_empty();
        }
        any
    }

    /// Whether the `Accept` values given leave out every kind of content the
    /// service answers with (none given: any).
    pub fn unacceptable<'a>(accept: impl Iterator<Item = &'a str>) -> bool {
        const GIVEN: &[&str] = &[
            "*/*",
            "application/*",
            "application/json",
            "application/xml",
            "application/octet-stream",
            "application/http",
            "multipart/mixed",
            "text/*",
            "text/plain",
            "text/xml",
            "text/html",
        ];
        let mut any = false;
        for value in accept {
            for range in value.split(',') {
                let kind = range.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                if kind.is_empty() {
                    continue;
                }
                any = true;
                if GIVEN.contains(&kind.as_str()) {
                    return false;
                }
            }
        }
        any
    }
}

/// Requests that change an entity if it still has a tag, one at a time:
/// two of one tag must not both find it.
static CONDITIONAL: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// A reply's entity tag.
fn tag_of(reply: &Reply) -> Option<String> {
    if let Some((_, tag)) = reply.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("ETag")) {
        return Some(tag.clone());
    }
    match &reply.body {
        Body::Json(v) => v.get("@odata.etag").and_then(Value::as_str).map(String::from),
        _ => None,
    }
}

/// A request run where its conditions hold: `412` where the entity has not
/// the tag `If-Match` names, `304` for a read of one that has a tag
/// `If-None-Match` names. What a write leaves unchanged is told before it
/// is run; a read is answered by its own reply's tag.
fn dispatch_if(db: &mut dyn Backend, svc: &Services, req: &Request) -> R<Reply> {
    let c = &req.conditions;
    if c.if_match.is_none() && c.if_none_match.is_none() {
        return dispatch_inner(db, svc, req);
    }
    let wanted = c.if_match.as_deref().map(|t| Tags::parse(t, true)).transpose()?;
    let unwanted = c.if_none_match.as_deref().map(|t| Tags::parse(t, false)).transpose()?;
    let failed = || Reply::error(412, "278", "");
    if req.method == "GET" {
        let reply = dispatch_inner(db, svc, req)?;
        if reply.status >= 400 {
            return Ok(reply);
        }
        let tag = tag_of(&reply);
        if wanted.is_some_and(|t| !t.hold(tag.as_deref())) {
            return Err(failed());
        }
        // (What is shown of other entities with it, `$expand`, is not in an
        // entity's tag: told unchanged by it, a hierarchy read with its
        // elements was the one of before an attribute's value or a right of
        // its reader changed.)
        let alone = QueryOptions::parse_query(req.query).is_ok_and(|(o, _)| o.expand.is_empty());
        return Ok(match alone && unwanted.is_some_and(|t| t.hold(tag.as_deref())) {
            true => Reply::new(304, Body::Empty),
            false => reply,
        });
    }
    let _one = CONDITIONAL.lock();
    let tag = match (&wanted, &unwanted) {
        (None | Some(Tags::Any), None) => None,
        _ => {
            let read =
                Request { method: "GET", query: None, body: &[], upload: None, conditions: Default::default(), ..*req };
            dispatch_inner(db, svc, &read).ok().filter(|r| r.status < 400).and_then(|r| tag_of(&r))
        }
    };
    let held = |t: Tags| t.hold_object(tag.as_deref());
    if wanted.is_some_and(|t| !held(t)) || unwanted.is_some_and(held) {
        return Err(failed());
    }
    dispatch_inner(db, svc, req)
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

/// Formats numbers the way the reference server does: integral values without a fraction.
pub(crate) fn num(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        Value::from(n as i64)
    } else {
        Value::from(n)
    }
}

/// A time as ISO 8601 UTC to the microsecond.
pub(crate) fn iso_us(us: u64) -> String {
    let iso = saltydb_core::time::utc((us / 1_000_000) as i64).iso();
    format!("{}.{:06}Z", &iso[..iso.len() - 1], us % 1_000_000)
}

/// A time as ISO 8601 UTC to the second (`2026-11-16T17:42:16Z`).
pub(crate) fn iso_seconds(ms: u64) -> String {
    saltydb_core::time::utc((ms / 1000) as i64).iso()
}

pub(crate) use saltydb_core::time::iso_ms;

/// The entity tag of an entity's rendered properties: a weak tag, a
/// 160-bit hash of the entity's full representation.
pub(crate) fn entity_tag(seed: &str, props: &Map<String, Value>) -> String {
    etag(seed, props)
}

fn etag(seed: &str, props: &Map<String, Value>) -> String {
    // The seed, a zero byte and the properties as compact JSON, in a
    // buffer the thread keeps.
    thread_local! {
        static BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    BUF.with(|buf| {
        let mut buf = buf.borrow_mut();
        buf.clear();
        buf.extend_from_slice(seed.as_bytes());
        buf.push(0);
        let _ = serde_json::to_writer(&mut *buf, props);
        let hex = tag_hex(&buf);
        format!("W/\"{}\"", std::str::from_utf8(&hex).expect("hex digits"))
    })
}

/// The 160 bits of an entity tag as hex digits: three hashes of the bytes,
/// taken eight at a time (a listing of 200,000 elements makes 200,000 of
/// these).
fn tag_hex(bytes: &[u8]) -> [u8; 40] {
    const K: [u64; 3] = [0x9E37_79B9_7F4A_7C15, 0xC2B2_AE3D_27D4_EB4F, 0x1656_67B1_9E37_79F9];
    let mut h = [0xcbf2_9ce4_8422_2325u64, 0x8422_2325_cbf2_9ce4, 0x9e37_79b9_7f4a_7c15];
    let mut mix = |w: u64| {
        for (x, k) in h.iter_mut().zip(K) {
            *x = (*x ^ w).wrapping_mul(k);
            *x ^= *x >> 29;
        }
    };
    let (words, rest) = bytes.as_chunks::<8>();
    for w in words {
        mix(u64::from_le_bytes(*w));
    }
    let mut last = [0u8; 8];
    last[..rest.len()].copy_from_slice(rest);
    mix(u64::from_le_bytes(last));
    mix(bytes.len() as u64);
    let mut out = [0u8; 40];
    for (i, o) in out.iter_mut().enumerate() {
        let nibble = (h[i / 16] >> (60 - 4 * (i % 16))) & 15;
        *o = b"0123456789abcdef"[nibble as usize];
    }
    out
}

/// OData key segment for context URLs: quotes doubled, URL-special
/// characters percent-encoded (the reference server encodes e.g. `}` as `%7D`).
pub(crate) fn key(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    out.push_str("('");
    for c in name.chars() {
        match c {
            '\'' => out.push_str("''"),
            '{' | '}' | ' ' | '/' | '#' | '?' | '%' | '"' | '&' => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push_str("')");
    out
}

/// An entity's path within its set, `Set('name')` (see [`key`]): what
/// its `@odata.id`, its `Location` and its context are written with.
pub(crate) fn entity(set: &str, name: &str) -> String {
    format!("{set}{}", key(name))
}

pub(crate) fn cube_node(model: &Model, c: &Arc<Cube>) -> Node {
    Node::Cube(c.clone(), model.cube_rules(c).map(|r| Arc::from(r.text.as_str())))
}

/// Adds a cube's or a dimension's attributes (`}CubeAttributes`,
/// `}DimensionAttributes`) to its `Attributes`, after `Caption`.
fn object_attributes(model: &Model, node: &Node, props: &mut Map<String, Value>) {
    use saltydb_core::security::{CUBES, CUBE_ATTRIBUTES, DIMENSIONS, DIMENSION_ATTRIBUTES};
    let (objects, attrs, name) = match node {
        Node::Cube(c, _) => (CUBES, CUBE_ATTRIBUTES, c.name()),
        Node::Dimension(d) => (DIMENSIONS, DIMENSION_ATTRIBUTES, d.name()),
        _ => return,
    };
    let Some(Value::Object(out)) = props.get_mut("Attributes") else { return };
    let (Ok(cube), Ok(od), Ok(ad)) = (model.cube(attrs), model.dimension(objects), model.dimension(attrs)) else {
        return;
    };
    let (Some(oh), Some(ah)) = (od.default_hierarchy(), ad.default_hierarchy()) else { return };
    let Some(obj) = od.try_lookup_in(oh, name) else { return };
    for i in 0..ah.len() {
        let Some(a) = ah.member_at(i) else { continue };
        let value = match model.read_cell(cube, &[obj, a]) {
            Ok(CellValue::Number(x)) => json!(x),
            Ok(CellValue::String(t)) => json!(t),
            _ => Value::Null,
        };
        out.insert(ad.element_name(a).to_string(), value);
    }
}

/// Properties worked out from the model: a cube's drill rules, a cell's
/// drill-through.
fn model_props(model: &Model, node: &Node, props: &mut Map<String, Value>) {
    match node {
        Node::Cube(c, _) if props.contains_key("DrillthroughRules") => {
            props.insert(
                "DrillthroughRules".into(),
                saltydb_core::drill::rules(model, c.name()).map_or(Value::Null, Value::String),
            );
        }
        Node::Cell(cs, i) if props.contains_key("HasDrillthrough") => {
            let cells = cs.cells.read();
            let has = cells.view(*i).is_some_and(|c| has_drillthrough(model, cs, cells.coords(*i), c.hidden));
            drop(cells);
            props.insert("HasDrillthrough".into(), has.into());
        }
        _ => {}
    }
}

/// Whether a cell of a cellset has a drill whose process exists and is allowed.
fn has_drillthrough(model: &Model, cs: &crate::cellset::Cellset, coords: Option<&[ElementId]>, hidden: bool) -> bool {
    match (&cs.database, coords, model.cube(&cs.cube)) {
        (None, Some(coords), Ok(cube)) if cs.addresses(model, cube, coords) => {
            crate::drill::has_allowed_scripts(model, cube, coords, hidden)
        }
        _ => false,
    }
}

fn caption(name: &str) -> Value {
    json!({ "Caption": name })
}

fn hier<'a>(d: &'a Dimension, h: &str) -> &'a saltydb_core::Hierarchy {
    d.hierarchy(h).expect("hierarchy resolved during navigation")
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// The dimension of a cube that one of its properties names
/// (`MEASURES_DIMENSION`, `TIME_DIMENSION`), where its reader may read
/// it; none if the property is empty or names no dimension of the cube.
fn cube_dimension(model: &Model, c: &Cube, property: &str) -> Option<Arc<Dimension>> {
    use saltydb_core::security::{CUBES, CUBE_PROPERTIES};
    let props = model.cube(CUBE_PROPERTIES).ok()?;
    let at = [model.control_id(CUBES, c.name())?, model.control_id(CUBE_PROPERTIES, property)?];
    let named = match model.read_cell(props, &at) {
        Ok(CellValue::String(s)) if !s.trim().is_empty() => c.dimensions().iter().find(|d| names_equal(d, &s))?,
        _ => return None,
    };
    let d = model.dimension(named).ok()?;
    principal().dimension_level(model, d.name()).can_read().then(|| d.clone())
}

/// A cube's last dimension, where its reader may read it.
fn last_dimension(model: &Model, c: &Cube) -> Option<Arc<Dimension>> {
    let d = model.dimension(c.dimensions().last()?).ok()?;
    principal().dimension_level(model, d.name()).can_read().then(|| d.clone())
}

fn collection_items(model: &Model, parent: &Option<Node>, name: &str) -> Vec<Node> {
    match parent {
        None => root_nav(model, name).map(|(_, v)| v).unwrap_or_default(),
        Some(p) => match p.nav(model, name) {
            Some(Nav::Many(v)) => v,
            _ => Vec::new(),
        },
    }
}

/// A collection's entities: a hierarchy's elements made as they are taken
/// (all of them were listed for a page of a few, about 100 bytes an
/// element: peak memory audit 20), others listed.
enum Entities<'a> {
    Listed(Vec<Node>),
    Made(Box<dyn Iterator<Item = Node> + 'a>),
}

impl Entities<'_> {
    /// `pick_items` of them.
    fn pick(self, model: &Model, opts: &QueryOptions, limit: Option<usize>, count_all: bool) -> R<(Vec<Node>, usize)> {
        match self {
            Entities::Listed(list) => pick_list(model, list, opts, limit, count_all),
            Entities::Made(made) => pick_items(model, made, opts, limit, count_all),
        }
    }

    fn first(self) -> Option<Node> {
        match self {
            Entities::Listed(list) => list.into_iter().next(),
            Entities::Made(mut made) => made.next(),
        }
    }
}

fn collection_iter<'a>(model: &'a Model, parent: &'a Option<Node>, name: &str) -> Entities<'a> {
    if let Some(Node::Hierarchy(d, h)) = parent {
        if name.eq_ignore_ascii_case("elements") {
            let shared: Arc<str> = h.as_str().into();
            return Entities::Made(Box::new(
                readable_members(model, d, h).map(move |id| Node::Element(d.clone(), shared.clone(), id)),
            ));
        }
    }
    Entities::Listed(collection_items(model, parent, name))
}

/// The members of a hierarchy the caller may read: none of a dimension
/// they may not read (see `Node::nav`).
fn readable_members<'a>(model: &'a Model, d: &'a Dimension, h: &str) -> impl Iterator<Item = ElementId> + 'a {
    let p = principal();
    let members = match p.dimension_level(model, d.name()).can_read() {
        true => hier(d, h).members(),
        false => Default::default(),
    };
    members.filter(move |id| p.element_allows(model, d.name(), *id, saltydb_core::security::Level::Read))
}

fn collection_context_path(parent: &Option<Node>, name: &str) -> String {
    match parent {
        None => root_function(name).map_or(name, |(_, of)| of).to_string(),
        Some(p) => p.nav_collection_path(name),
    }
}

/// Answers a request. One that names what a node of a cluster does not know
/// (or names as new what it still holds) is answered again where its
/// catalog was behind: a cube made through another node a moment before was
/// not found here until the change came, an edge to an element made so was
/// refused, and so was a view of a name freed so as taken. Where the catalog
/// is still behind the others' after that wait, the refusal is no answer: the
/// request is answered 503, nothing of it done, to be sent again. (It was
/// told that a view was there which another node had deleted, while the
/// catalog's group was without a leader for longer than the wait.)
pub fn dispatch(db: &mut dyn Backend, svc: &Services, req: &Request) -> Reply {
    // (A node alone has nothing to be behind; a transaction goes on with
    // the model it began with. A request not found has changed nothing.)
    let behind = match (&svc.cluster, db.database()) {
        (Some(cluster), Some(own)) => Some((cluster.clone(), own.clone(), own.visible_catalog())),
        _ => None,
    };
    let reply = dispatch_once(db, svc, req);
    // A refusal of what the user's rights do not allow is written to the
    // audit log (an access trail lists denials as well as sign-ins).
    if reply.denied {
        if let Some(own) = db.database() {
            crate::auth::audit_refusal(own, &svc.identity.user, svc.means.acting(), req.method, req.path);
        }
    }
    match behind {
        Some((cluster, own, from)) if not_found(&reply, req) => {
            if let Err(e) = cluster.catch_up_catalog(&own) {
                let why = match e {
                    Error::Cluster { message, .. } => message,
                    e => e.to_string(),
                };
                return Reply::error(
                    503,
                    "503",
                    format!("This node's model is behind the other nodes' ({why}): what the request names may be there, or gone, by now. Nothing was done; send it again."),
                );
            }
            if own.visible_catalog() == from {
                return reply;
            }
            dispatch_once(db, svc, req)
        }
        _ => reply,
    }
}

/// Whether a request named something that is not there, or was refused for
/// what the model holds (a query says so of its cube and members as of any
/// other mistake in it). One that ran code is never answered again: a
/// process or chore that failed (a name it made taken by then, one it named
/// not found) may have committed, written files or run commands first.
fn not_found(reply: &Reply, req: &Request) -> bool {
    match reply.retry {
        Retry::Never => false,
        Retry::IfBehind => true,
        Retry::ByStatus => {
            reply.status == 404
                || reply.status == 400 && req.path.trim_matches('/').to_ascii_lowercase().starts_with("executemdx")
        }
    }
}

/// Told of an error met on the way to an answer that shows nothing in its
/// place: one of the cluster (a node that does not answer) is the answer then.
/// (Any other is the model's: a subset whose expression is wrong is empty.)
///
/// Kept while `noting_not_read` runs alone: a body written once its request is
/// answered, on whichever thread, has nobody to tell.
fn not_read(e: Error) {
    if e.of_the_cluster() {
        NOT_READ.with(|n| {
            if let Some(why) = n.borrow_mut().as_mut() {
                *why = Some(e);
            }
        });
    }
}

/// Runs `f`, and gives what it told `not_read` last. (Over with it, also
/// where it panics: it stayed on the thread for the next request.)
pub(crate) fn noting_not_read<T>(f: impl FnOnce() -> T) -> (T, Option<Error>) {
    let _noting = saltydb_core::ScopedRef::set(&NOT_READ, Some(None));
    let out = f();
    (out, NOT_READ.take().flatten())
}

fn dispatch_once(db: &mut dyn Backend, svc: &Services, req: &Request) -> Reply {
    // (A request of a change set has none to say: rights are asked as its
    // transaction reads, with the changes before it: see `batch::run_group`.)
    let home = db.database().cloned();
    let as_of = |identity: &crate::auth::Identity, db: &Option<Arc<Database>>| {
        std::rc::Rc::new(match db {
            Some(db) => identity.principal_in(db),
            None => identity.principal(),
        })
    };
    let principal = as_of(&svc.identity, &home);
    // A cellset of another database's cube is read there.
    let elsewhere = match cellset_elsewhere(&*db, svc, req) {
        Ok(e) => e,
        Err(reply) => return reply,
    };
    let (scoped, attributes, identity, home) = match &elsewhere {
        Some((target, identity)) => {
            let there = Some(target.clone());
            let attributes = attributes_of(target.model(), there.clone());
            (as_of(identity, &there), attributes, identity.clone(), there)
        }
        None => (principal.clone(), attributes_of(db.model(), db.database().cloned()), svc.identity.clone(), home),
    };
    let scope = RequestScope::enter(scoped, svc.sessions.clone(), attributes.clone());
    let fresh = signed_in_lately(&*db, svc);
    let mut secured = Secured { inner: db, principal, fresh, svc: Some(svc) };
    // The session's own subsets are part of the model the request sees.
    let mine = svc.session_subsets.of(&svc.session_key());
    let there = elsewhere.map(|(target, _)| target.model());
    let run = |b: &mut dyn Backend| match (&there, mine.is_empty()) {
        (Some(model), _) => dispatch_secured(&mut Elsewhere { inner: b, model: model.clone() }, svc, req),
        (None, true) => dispatch_secured(b, svc, req),
        (None, false) => {
            dispatch_secured(&mut InSession { inner: b, subsets: mine.clone(), seen: Default::default() }, svc, req)
        }
    };
    // Changes are logged for the request's user.
    let user = secured.principal.user.clone();
    let (mut reply, not_read) = noting_not_read(|| {
        saltydb_core::audit::act_for(&user, svc.means.acting(), || match sandbox_of(&secured, req) {
            Ok(None) => run(&mut secured),
            Ok(Some((owner, name))) => run(&mut Sandboxed { inner: &mut secured, owner, name }),
            Err(reply) => reply,
        })
    });
    if let Some(e) = not_read.filter(|_| req.method == "GET" && reply.status < 400) {
        reply = Reply::from(e);
    }
    drop(scope);
    // A streamed body is written later, on another thread: as this request.
    if let Body::Stream(f) = &reply.body {
        let (f, sessions) = (f.clone(), svc.sessions.clone());
        reply.body = Body::Stream(Arc::new(move |w| {
            let _scope = RequestScope::enter(as_of(&identity, &home), sessions.clone(), attributes.clone());
            f(w)
        }));
    }
    reply
}

/// The sandbox a request works in (`!sandbox=<name>` in its query), as
/// (owner, name): the caller's own, or one shared with them.
fn sandbox_of(db: &dyn Backend, req: &Request) -> Result<Option<(String, String)>, Reply> {
    let named = QueryOptions::parse_query(req.query).ok().and_then(|(_, p)| p.get("!sandbox").cloned());
    let Some(name) = named.filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("[Base]")) else { return Ok(None) };
    // Requests about the sandboxes themselves work on the base data, and
    // so do chores. (A process run inside a sandbox reads and writes its
    // cells there: see `process::run`.)
    let path = req.path.trim_matches('/').to_ascii_lowercase();
    if ["sandboxes", "compileprocess", "chores"].iter().any(|p| path.starts_with(p)) {
        return Ok(None);
    }
    match db.model().sandbox(&principal().user, &name) {
        Some(s) => Ok(Some((s.owner.clone(), s.name.clone()))),
        // (A bad request, as the reference server answers it, not a missing resource.)
        None => Err(Reply::error(400, "248", format!("Sandbox \"{name}\" not found.")).retried_if_behind()),
    }
}

fn dispatch_secured(db: &mut dyn Backend, svc: &Services, req: &Request) -> Reply {
    let format = QueryOptions::parse_query(req.query)
        .ok()
        .and_then(|(_, p)| p.get("$format").map(|f| f.to_ascii_lowercase().replace(' ', "")));
    let metadata_none = format.as_deref().map_or(req.conditions.plain, |f| f.contains("odata.metadata=none"));
    let compact = format
        .as_deref()
        .map_or(req.conditions.compact, |f| f.contains(&format!("{}.compact=v0", crate::compat::SCHEMA_ALIAS)));
    let _written = saltydb_core::Scoped::set(&COMPACT_WRITTEN, false);
    let answer = || {
        #[cfg(feature = "test-support")]
        crate::testkit::on_request(req.path);
        dispatch_if(db, svc, req)
    };
    let mut reply = match with_compact(compact, || with_plain(metadata_none || compact, answer)) {
        Ok(r) | Err(r) => r,
    };
    // A single entity's tag is a header too.
    if reply.status < 300
        && !metadata_none
        && !compact
        && !reply.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("ETag"))
    {
        if let Some(tag) = tag_of(&reply) {
            reply.headers.push(("ETag", tag));
        }
    }
    // The compact format: values without their names.
    if compact && reply.status < 400 {
        // Large cell responses are written compact as they are streamed.
        if COMPACT_WRITTEN.with(|c| c.replace(false)) {
            if let Body::Stream(f) = &reply.body {
                let f = f.clone();
                reply.body = Body::Stream(Arc::new(move |w| with_compact(true, || with_plain(true, || f(w)))));
            }
            return reply;
        }
        // (The tree taken, not copied: peak memory audit 15.)
        let v = match std::mem::replace(&mut reply.body, Body::Empty) {
            Body::Json(v) => Some(v),
            Body::Stream(f) => match serde_json::from_slice(&with_plain(true, || Body::Stream(f.clone()).into_bytes()))
            {
                Ok(v) => Some(v),
                Err(_) => {
                    reply.body = Body::Stream(f);
                    None
                }
            },
            body => {
                reply.body = body;
                None
            }
        };
        if let Some(mut v) = v {
            strip_etags(&mut v);
            reply.body = Body::Json(compact_body(v));
        }
        return reply;
    }
    // `odata.metadata=none`: The reference server drops entity tags and ids but keeps
    // the context.
    if metadata_none {
        if reply.status < 400 && matches!(reply.body, Body::Json(_) | Body::Stream(_)) {
            reply.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Type"));
            reply.headers.push(("Content-Type", PLAIN_JSON.into()));
        }
        match &mut reply.body {
            Body::Json(v) => strip_etags(v),
            Body::Stream(f) => {
                let f = f.clone();
                reply.body = Body::Stream(Arc::new(move |w| with_plain(true, || f(w))));
            }
            _ => {}
        }
    }
    reply
}

/// A response in the compact format: an entity is the array of its values
/// in the order of its properties (an expanded entity or collection is an
/// array inside it), and the response is `{"@odata.context", "value"}`.
/// Of an element's attributes the format carries the caption alone.
fn compact_body(v: Value) -> Value {
    let Value::Object(mut m) = v else { return v };
    let mut out = Map::new();
    if let Some(ctx) = m.shift_remove("@odata.context") {
        out.insert("@odata.context".into(), ctx);
    }
    // A collection is `{"value": [...]}` and nothing else.
    let collection = m.keys().filter(|k| !k.contains('@')).eq(["value"]) && m.get("value").is_some_and(Value::is_array);
    let value = match collection {
        true => compact_value(m.remove("value").unwrap_or_default()),
        false => compact_value(Value::Object(m)),
    };
    out.insert("value".into(), value);
    Value::Object(out)
}

/// An entity (or a collection, or a value) in the compact format (see
/// `compact_body`).
pub(super) fn compact_value(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Array(
            m.into_iter()
                .filter(|(k, _)| !k.contains('@'))
                .map(|(k, v)| match (k.as_str(), v) {
                    ("Attributes", Value::Object(mut a)) => {
                        Value::Array(vec![a.remove("Caption").unwrap_or(Value::Null)])
                    }
                    (_, v) => compact_value(v),
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(compact_value).collect()),
        other => other,
    }
}

pub(crate) fn strip_etags(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.shift_remove("@odata.etag");
            m.values_mut().for_each(strip_etags);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_etags),
        _ => {}
    }
}

fn dispatch_inner(db: &mut dyn Backend, svc: &Services, req: &Request) -> R<Reply> {
    let mut reply = dispatch_resource(db, svc, req)?;
    // The number of a collection that was answered whole.
    if req.method == "GET" && req.path.ends_with("/$count") {
        if let Body::Json(v) = &reply.body {
            if let Some(items) = v.get("value").and_then(Value::as_array) {
                reply = Reply::new(200, Body::Text(items.len().to_string()));
            }
        }
    }
    Ok(reply)
}

fn dispatch_resource(db: &mut dyn Backend, svc: &Services, req: &Request) -> R<Reply> {
    let (opts, params) = QueryOptions::parse_query(req.query)?;
    // (A path with an empty segment, a double or a trailing slash, names
    // nothing, as on the reference server.)
    let inner = req.path.strip_prefix('/').unwrap_or(req.path);
    if inner.starts_with('/') || inner.contains("//") || (inner.ends_with('/') && inner.len() > 1) {
        return Err(bad_request(format!("The path '{}' is not valid.", req.path)));
    }
    if !address::document_content(req.path) {
        req.conditions.accept(!params.contains_key("$format") && address::answers_with_json(req.path))?;
    }
    let mut path = req.path.trim_matches('/').to_string();
    if path.is_empty() {
        return Ok(Reply::json(200, service_document()));
    }
    if path == "$metadata" {
        return Ok(Reply::new(200, Body::Xml(crate::metadata::csdl())));
    }
    let count_only = path.ends_with("/$count");
    if count_only {
        path.truncate(path.len() - "/$count".len());
    }
    // Bound functions: `Elements/<alias>.subList()` and
    // `Cellsets('id')/<alias>.GetPartition(Begin=b,End=e)`.
    if let Some((head, last)) = path.rsplit_once('/') {
        let function = crate::compat::unqualify(last).filter(|f| f == "sublist()" || f.starts_with("getpartition("));
        if let Some(f) = function {
            let segs = parse_path(head)?;
            let model = db.model();
            let target = resolve(&model, svc, &segs)?;
            return bound_function(&model, target, &f, req, &opts, &context_prefix(segs.len() + 1));
        }
    }
    let segs = parse_path(&path)?;
    let prefix = context_prefix(segs.len());
    let call = Call {
        svc,
        method: req.method,
        segs: &segs,
        opts: &opts,
        body: req.body,
        upload: req.upload,
        prefix: &prefix,
        count_only,
        query: req.query,
    };
    // The cellsets the user holds (each is read by its id: its axes and
    // cells are not listed here).
    if let ("GET", [Segment { name, key: None }]) = (req.method, &segs[..]) {
        if name == "Cellsets" {
            let ids = svc.cellsets.ids_of(&svc.owner());
            if count_only {
                return Ok(Reply::new(200, Body::Text(ids.len().to_string())));
            }
            let value: Vec<Value> = ids.iter().map(|id| json!({ "ID": id })).collect();
            return Ok(Reply::json(
                200,
                json!({ "@odata.context": format!("{prefix}$metadata#Cellsets"), "value": value }),
            ));
        }
    }
    if let Some((_, route)) = ROUTES.iter().find(|(handles, _)| handles(&segs, req.method)) {
        return route(db, &call);
    }
    let model = db.model();
    // `.../Elements('e')/$ref`: the entity's id, as on the reference server.
    if req.method == "GET" && segs.len() > 1 && segs.last().is_some_and(|s| s.name == "$ref" && s.key.is_none()) {
        let target = resolve(&model, svc, &segs[..segs.len() - 1])?;
        if let Target2::Entity(
            node @ (Node::Element(..) | Node::Subset(..) | Node::Hierarchy(..) | Node::Dimension(_) | Node::Cube(..)),
        ) = target
        {
            return Ok(Reply::json(
                200,
                json!({ "@odata.context": format!("{}$metadata#$ref", context_prefix(segs.len())), "@odata.id": node.entity_path() }),
            ));
        }
    }
    if req.method == "DELETE" {
        if let Some(reply) = writes::delete_listed_element(db, svc, &model, &segs)? {
            return Ok(reply);
        }
    }
    // `DELETE Users('u')/Groups?$id=Groups('g')`: the user taken out of the group.
    if let ("DELETE", Some(id), [user, Segment { name, key: None }]) = (req.method, params.get("$id"), &segs[..]) {
        if name.eq_ignore_ascii_case("Groups") {
            if let Target2::Entity(user @ Node::User(..)) = resolve(&model, svc, std::slice::from_ref(user))? {
                return writes::leave_group(db, svc, &model, &user, id);
            }
        }
    }
    // `PUT .../Subsets('s')/Elements/$ref`: the subset's elements replaced
    // by the ones referred to.
    if req.method == "PUT" && segs.len() > 2 && segs.last().is_some_and(|s| s.name == "$ref" && s.key.is_none()) {
        if let Target2::Collection { parent: Some(subset @ Node::Subset(..)), name } =
            resolve(&model, svc, &segs[..segs.len() - 1])?
        {
            if name == "Elements" {
                return writes::replace_subset_elements(db, &subset, &parse_body(req.body)?);
            }
        }
    }
    let target = resolve(&model, svc, &segs)?;

    match (req.method, target) {
        ("GET", Target2::Collection { parent, name }) => get_collection(&model, parent, &name, &call),
        ("GET", Target2::ViewAxis { view: ref view @ Node::View(ref c, ref v, _), axis }) if !count_only => {
            get_view_axis(&model, view, c, v, axis, &call)
        }
        ("GET", Target2::Property { of, path, value, raw }) if !count_only => Ok(match (value, raw) {
            (Value::Null, _) => Reply::no_content(),
            (Value::String(t), true) => Reply::new(200, Body::Text(t)),
            (value, true) => Reply::new(200, Body::Text(value.to_string())),
            (Value::Object(mut m), false) => {
                let mut v = Map::new();
                v.insert("@odata.context".into(), format!("{prefix}$metadata#{}/{path}", of.entity_path()).into());
                v.append(&mut m);
                Reply::json(200, Value::Object(v))
            }
            (value, false) => Reply::json(
                200,
                json!({ "@odata.context": format!("{prefix}$metadata#{}/{path}", of.entity_path()), "value": value }),
            ),
        }),
        ("GET", Target2::Entity(node)) if !count_only => get_entity(&model, node, &call),
        ("POST", Target2::Collection { parent, name }) => post_create(db, parent, &name, &call),
        // Cell updates: read as they come, not as a tree of the whole body.
        ("POST", Target2::Action { parent: Node::Cellset(cs), name })
            if crate::compat::unqualify(&name).as_deref() == Some("updatecells") =>
        {
            crate::mdx::update_cellset(db, svc, &cs, req.body)
        }
        ("POST", Target2::Action { parent: Node::Cube(cube, _), name }) if updates_cells(&name) => {
            update_cells(db, &model, &cube, &name, req.body)
        }
        // A bulk load of cells: a binary body, not JSON.
        ("POST", Target2::Action { parent: Node::Cube(cube, _), name })
            if name.eq_ignore_ascii_case("saltydb.LoadCells") =>
        {
            load_cells(db, &model, &cube, req.body)
        }
        // Elements and edges added to a hierarchy in bulk (a port creates a
        // dimension too large for one request in parts): `{"Elements":
        // [...], "Edges": [...]}` as in a hierarchy's definition.
        ("POST", Target2::Action { parent: Node::Hierarchy(d, h), name })
            if name.eq_ignore_ascii_case("saltydb.AddElements") =>
        {
            let body = parse_body(req.body)?;
            let mut ops = Vec::new();
            member_ops(d.name(), &h, &body, &mut ops)?;
            db.execute(ops)?;
            Ok(Reply::no_content())
        }
        // A user's application tokens: listed (no secrets), made (the token
        // shown once), revoked. The user's own, or anyone's for security admins.
        ("GET", Target2::Action { parent: Node::User(u, ..), name })
            if name.eq_ignore_ascii_case("saltydb.ApiTokens") =>
        {
            api_tokens(&u, &call)
        }
        ("POST", Target2::Action { parent: Node::User(u, ..), name })
            if name.eq_ignore_ascii_case("saltydb.CreateApiToken") =>
        {
            create_api_token(db, &u, &call)
        }
        ("POST", Target2::Action { parent: Node::User(u, ..), name })
            if name.eq_ignore_ascii_case("saltydb.RevokeApiToken") =>
        {
            revoke_api_token(db, &u, &call)
        }
        // A user's sessions ended, by who runs the server's work.
        ("POST", Target2::Action { parent: Node::User(u, ..), name })
            if crate::compat::unqualify(&name).as_deref() == Some("disconnect") =>
        {
            if !principal().can_operate() {
                return Err(Reply::error(403, "63", "ObjectSecurityNoAdminRights"));
            }
            let sessions = svc.sessions.as_ref().ok_or_else(|| bad_request("sessions are not available"))?;
            for s in sessions.list().iter().filter(|s| names_equal(&s.user, &u.name)) {
                if sessions.close_number(s.number) {
                    if let Some(database) = db.database() {
                        database.audit_event(
                            &svc.identity.user,
                            "User",
                            &s.user,
                            format!("Session {} closed", s.number),
                        );
                    }
                }
            }
            Ok(Reply::no_content())
        }
        ("POST", Target2::Action { parent, name }) => {
            let body = parse_body(req.body)?;
            action(db, svc, &model, &parent, &name, &body, &opts)
        }
        ("POST", Target2::RootAction(name)) if name.starts_with("saltydb.") => cluster_action(db, &name, &call),
        ("POST", Target2::RootAction(name)) => {
            let mut body = parse_body(req.body)?;
            crate::mdx::root_action(db, svc, &name, &mut body, &opts)
        }
        ("DELETE", Target2::Entity(Node::Cellset(cs))) => {
            svc.cellsets.remove(&cs.id);
            Ok(Reply::no_content())
        }
        ("DELETE", Target2::Entity(Node::Subset(d, h, s, SubsetOwner::Session))) => {
            svc.session_subsets.remove(&svc.session_key(), d.name(), hier(&d, &h).name(), &s.name);
            Ok(Reply::no_content())
        }
        ("DELETE", Target2::Entity(node)) => {
            // A public subset a view uses stays (the reference server's code 75).
            if let Node::Subset(d, h, s, SubsetOwner::Public) = &node {
                let used = |v: &saltydb_core::view::View| match &v.kind {
                    saltydb_core::view::ViewKind::Native(n) => n.axes().any(|a| {
                        names_equal(&a.dimension, d.name())
                            && names_equal(&a.hierarchy, hier(d, h).name())
                            && matches!(&a.subset, saltydb_core::view::SubsetRef::Named(x) if names_equal(x, &s.name))
                    }),
                    _ => false,
                };
                if model.cubes().any(|c| model.views(c).iter().any(|v| used(v))) {
                    return Err(Reply::error(400, "75", format!("Subset \"{}\" is used by a view.", s.name)));
                }
            }
            // (A deleted user's sessions end with the user, on the server
            // asked: see `ended`.)
            db.execute(vec![delete_op(&model, &node)?])?;
            Ok(Reply::no_content())
        }
        // `[{"Ordinal": n, "Value": v}, ...]`
        ("PATCH", Target2::Collection { parent: Some(Node::Cellset(cs)), name }) if name == "Cells" => {
            crate::mdx::patch_cellset(db, svc, &cs, crate::mdx::CellsetUpdates::Patch(req.body))
        }
        // One cell by its ordinal: `{"Value": v}`.
        ("PATCH", Target2::Entity(Node::Cell(cs, i))) => {
            let body = parse_body(req.body)?;
            let fields = body.as_object().ok_or_else(|| bad_request("a cell is patched with an object"))?;
            if fields.keys().any(|k| !matches!(k.as_str(), "Value" | "Ordinal" | "@odata.etag")) {
                return Err(bad_request("Invalid CellsetCell property encountered in payload."));
            }
            if fields.get("Ordinal").is_some_and(|o| o.as_u64() != Some(i as u64)) {
                return Err(bad_request("Invalid use of 'Ordinal' property."));
            }
            // (No value, or null, empties the cell.)
            let v = fields.get("Value").cloned().unwrap_or(Value::Null);
            crate::mdx::patch_cellset(
                db,
                svc,
                &cs,
                crate::mdx::CellsetUpdates::One(json!({ "Ordinal": i, "Value": v })),
            )
        }
        ("PATCH", Target2::Entity(node @ Node::Hierarchy(..))) => patch_hierarchy(db, &model, node, &call),
        ("PATCH", Target2::Entity(node)) => patch_entity(db, &model, node, &call),
        ("PUT", Target2::Collection { .. }) => {
            Err(bad_request("PUT cannot replace a collection: add or delete its members one at a time."))
        }
        // (A bad request on the reference server, not a method not allowed.)
        ("DELETE", Target2::Collection { .. }) => Err(bad_request("DELETE not allowed on a collection.")),
        ("GET", Target2::Action { name, .. }) => {
            Err(bad_request(format!("'{name}' is an action: it is called with POST.")))
        }
        (m, _) => Err(Reply::not_allowed(m)),
    }
}

/// A collection read: counted, streamed, or a page of it.
fn get_collection(model: &Arc<Model>, parent: Option<Node>, name: &str, call: &Call<'_>) -> R<Reply> {
    let Call { opts, prefix, count_only, .. } = *call;
    check_names(entity_node_type(&parent, name), opts, true)?;
    if count_only {
        // A hierarchy's elements are counted without listing them.
        if let (Some(Node::Hierarchy(d, h)), None) = (&parent, &opts.filter) {
            if name.eq_ignore_ascii_case("elements") {
                let n = readable_members(model, d, h).count();
                return Ok(Reply::new(200, Body::Text(n.to_string())));
            }
        }
        let (_, n) = collection_iter(model, &parent, name).pick(model, opts, Some(0), true)?;
        return Ok(Reply::new(200, Body::Text(n.to_string())));
    }
    let ctx = format!(
        "{prefix}$metadata#{}{}",
        collection_context_path(&parent, name),
        select_expand_context(collection_type(&parent, name), opts, 0)
    );
    if let Some(Node::Cellset(cs)) = &parent {
        if let Some(reply) = stream_cell_collection(model, cs, opts, ctx.clone()) {
            return Ok(reply);
        }
    }
    // (Of the rights as they were before the first was read: one written
    // while the listing is made leaves it with a tag of before, and it is
    // given again.)
    let tag = parent.as_ref().and_then(|p| tags::listing_tag(model, p, name, call));
    let count = if parent.is_some() { wants_count(opts) } else { wants_root_count(opts) };
    // A first page of a hierarchy's elements, as they are: only
    // that page's elements are listed.
    let page = match (&parent, opts.top) {
        (Some(Node::Hierarchy(d, h)), Some(top))
            if name.eq_ignore_ascii_case("elements") && !count && opts.filter.is_none() && opts.orderby.is_empty() =>
        {
            let shared: Arc<str> = h.as_str().into();
            Some(
                readable_members(model, d, h)
                    .take(opts.skip.unwrap_or(0).saturating_add(top))
                    .map(|id| Node::Element(d.clone(), shared.clone(), id))
                    .collect::<Vec<_>>(),
            )
        }
        _ => None,
    };
    let (items, total) = match page {
        Some(items) => {
            let n = items.len();
            (items, n)
        }
        // (Only the page is kept; without a count, it stops the filter
        // once it is full.)
        None => collection_iter(model, &parent, name).pick(model, opts, page_end(opts), count)?,
    };
    // A selected property is checked against the kind of entity listed: on
    // the first of what is answered (listing the whole collection for its
    // first made a page of a large hierarchy cost the hierarchy), and on
    // the collection's first where a filter leaves nothing.
    if opts.select.is_some() {
        match items.first() {
            Some(first) => check_select(model, first, opts)?,
            None => {
                if let Some(first) = collection_iter(model, &parent, name).first() {
                    check_select(model, &first, opts)?;
                }
            }
        }
    }
    let mut out = Map::new();
    out.insert("@odata.context".into(), ctx.into());
    if count {
        out.insert("@odata.count".into(), total.into());
    }
    let shown = items.len().saturating_sub(opts.skip.unwrap_or(0)).min(opts.top.unwrap_or(usize::MAX));
    let reply = if written_as_sent(model, &items, shown, opts) || list_written_as_sent(&items, opts) {
        stream_items(model, items, opts, Value::Object(out))?
    } else {
        out.insert("value".into(), Value::Array(render_filtered(model, &items, opts)?));
        Reply::json(200, Value::Object(out))
    };
    Ok(match tag {
        Some(tag) => reply.with_header("ETag", tag),
        None => reply,
    })
}

/// A native view's axis, with its subsets or selections expanded.
fn get_view_axis(
    model: &Arc<Model>,
    view: &Node,
    c: &Arc<Cube>,
    v: &saltydb_core::view::View,
    axis: &'static str,
    call: &Call<'_>,
) -> R<Reply> {
    let Call { opts, prefix, .. } = *call;
    let saltydb_core::view::ViewKind::Native(n) = &v.kind else {
        return Err(unresolved(axis, "MDXView"));
    };
    let mut navs = Vec::new();
    for item in &opts.expand {
        let nav = match item.property.to_ascii_lowercase().as_str() {
            "subset" => "Subset",
            "selected" if axis == "Titles" => "Selected",
            _ => return Err(bad_request(format!("'{}' is not a navigation property", item.property))),
        };
        navs.push(AxisExpand { axis, nav, options: item.options.clone(), typed: false });
    }
    let navs: Vec<&AxisExpand> = navs.iter().collect();
    let values = axis_entries(model, c, v, n, axis, &navs)?;
    Ok(Reply::json(
        200,
        json!({
            "@odata.context": format!("{prefix}$metadata#{}/{axis}", view.entity_path()),
            "value": values,
        }),
    ))
}

/// A selected property that the entity does not have is an error, as on the
/// reference server (asked of the entities of the model's own kinds).
fn check_select(model: &Model, node: &Node, opts: &QueryOptions) -> R<()> {
    let Some(select) = &opts.select else { return Ok(()) };
    if !matches!(
        node,
        Node::Dimension(_)
            | Node::Hierarchy(..)
            | Node::Element(..)
            | Node::Edge(..)
            | Node::ElementAttribute(..)
            | Node::Subset(..)
            | Node::Cube(..)
    ) {
        return Ok(());
    }
    let props = node.tag_props(model);
    for s in select {
        let head = s.split('/').next().unwrap_or(s);
        if head == "*" || head.starts_with('@') || head.contains('.') || head == "$ref" {
            continue;
        }
        // (A subset's alias is not kept: selected, it reads empty.)
        if matches!(node, Node::Subset(..)) && head.eq_ignore_ascii_case("Alias") {
            continue;
        }
        let known = props.keys().any(|k| k.eq_ignore_ascii_case(head))
            || node.nav_props().iter().any(|n| n.eq_ignore_ascii_case(head));
        if !known {
            return Err(bad_request(format!("\"{head}\" is not a valid property of type \"{}\".", node.type_name())));
        }
    }
    Ok(())
}

/// An entity read.
fn get_entity(model: &Arc<Model>, node: Node, call: &Call<'_>) -> R<Reply> {
    let Call { opts, prefix, .. } = *call;
    check_select(model, &node, opts)?;
    check_names(node.type_name(), opts, false)?;
    let ctx_type = match &node {
        Node::View(..) => "NativeView",
        n => n.type_name(),
    };
    let ctx = format!("{prefix}$metadata#{}{}/$entity", node.context_path(), select_expand_context(ctx_type, opts, 0));
    if let Node::Cellset(cs) = &node {
        if let Some(reply) = stream_cellset(model, cs, opts, ctx.clone(), 200)? {
            return Ok(reply);
        }
    } else if !opts.expand.is_empty() {
        // (Written as it is sent, after its tag is worked out.)
        if let Some(reply) = stream_entity(model, &node, opts, ctx.clone())? {
            return with_etag(model, &node, || Ok(reply));
        }
    }
    with_etag(model, &node, || {
        let mut v = render_entity(model, &node, opts)?;
        prepend_context(&mut v, ctx);
        Ok(Reply::json(200, v))
    })
}

/// An entity created in a collection, answered with what was made.
fn post_create(db: &mut dyn Backend, parent: Option<Node>, name: &str, call: &Call<'_>) -> R<Reply> {
    let Call { prefix, body, .. } = *call;
    let body = parse_body(body)?;
    // Elements, edges or attributes posted as a list are all made, or none is.
    if let (Some(items), Some(p @ Node::Hierarchy(..)), "Elements" | "Edges" | "ElementAttributes") =
        (body.as_array(), &parent, name)
    {
        let created = writes::create_listed(db, p, name, items)?;
        let model = db.model();
        let p = refresh(&model, p)?;
        let mut value = Vec::with_capacity(created.len());
        for key in &created {
            let node = p.nav_key(&model, name, &created_key(name, key))?;
            value.push(render_entity(&model, &node, &QueryOptions::default())?);
        }
        let context = format!("{prefix}$metadata#{}/{name}", p.context_path());
        return Ok(Reply::json(201, json!({ "@odata.context": context, "value": value })));
    }
    let created = create(db, parent.as_ref(), name, &body)?;
    let model = db.model();
    let node = match &parent {
        None => root_key(&model, name, &Key::Single(created))?,
        Some(p) => refresh(&model, p)?.nav_key(&model, name, &created_key(name, &created))?,
    };
    let reply = with_etag(&model, &node, || {
        let mut v = render_entity(&model, &node, &QueryOptions::default())?;
        prepend_context(&mut v, format!("{prefix}$metadata#{}/$entity", node.context_path()));
        Ok(Reply::json(201, v))
    })?;
    Ok(reply.with_header("Location", format!("{prefix}{}", node.entity_path())))
}

/// A hierarchy changed.
fn patch_hierarchy(db: &mut dyn Backend, model: &Arc<Model>, node: Node, call: &Call<'_>) -> R<Reply> {
    let Call { svc, prefix, body, .. } = *call;
    // The reference server answers with the hierarchy as it was before the change,
    // with Structure 0.
    let body = parse_body(body)?;
    let mut v = render_entity(model, &node, &QueryOptions::default())?;
    if let Some(m) = v.as_object_mut() {
        if m.contains_key("Structure") {
            m.insert("Structure".into(), 0.into());
        }
    }
    db.execute(patch_ops(&*db, svc, model, &node, &body, earlier_kept(&*db))?)?;
    prepend_context(&mut v, format!("{prefix}$metadata#{}/$entity", node.context_path()));
    Ok(Reply::json(200, v))
}

/// An entity changed, answered with the entity as it now is.
fn patch_entity(db: &mut dyn Backend, model: &Arc<Model>, node: Node, call: &Call<'_>) -> R<Reply> {
    let Call { svc, segs, prefix, body, .. } = *call;
    let mut body = parse_body(body)?;
    // (Never a property of the user: taken out before the change.)
    let current = body.as_object_mut().and_then(|m| m.remove("CurrentPassword"));
    if let (Node::User(u, ..), Some(pw)) = (&node, body.get("Password").and_then(Value::as_str)) {
        // (Whose password it is not theirs to set is told that, before
        // anything that looks at the password: that it is one of the last
        // ones told a guess from the administrator's password.)
        let set = Op::UpdateUser {
            name: u.name.clone(),
            friendly_name: None,
            password_hash: Some(String::new()),
            enabled: None,
            earlier_kept: 0,
        };
        credentials::may_change(&*db, svc, model, &set)?;
        credentials::first_password_is_given(&*db, svc, &u.name)?;
        // (An application token of theirs alone sets none: who found one
        // had the user by it, for good.)
        credentials::ask_current(&*db, svc, u, current.as_ref(), svc.means.own_token(), "change it")?;
        // (Hashed once, by the change itself.)
        password_allowed(&*db, Some(u), pw)?;
    }
    db.execute(patch_ops(&*db, svc, model, &node, &body, earlier_kept(&*db))?)?;
    // The reference server answers a PATCH with the updated entity.
    let model = db.model();
    // (A user's other sessions end with a change of their password; the
    // session that changed it goes on.)
    if let (Node::User(u, ..), Some(_), Some(token)) = (&node, body.get("Password"), &svc.session) {
        if u.name.eq_ignore_ascii_case(&svc.identity.user) {
            let (token, model) = (token.clone(), model.clone());
            ended::once_committed(move |sessions| sessions.pin_password(&token, &model));
        }
    }
    let node = match (&segs[..segs.len() - 1], segs.last()) {
        (parent_segs, Some(Segment { name, key: Some(k) })) if !parent_segs.is_empty() => {
            match resolve(&model, svc, parent_segs)? {
                Target2::Entity(p) => p.nav_key(&model, name, k)?,
                _ => node,
            }
        }
        _ => refresh(&model, &node)?,
    };
    let mut v = render_entity(&model, &node, &QueryOptions::default())?;
    prepend_context(&mut v, format!("{prefix}$metadata#{}/$entity", node.context_path()));
    Ok(Reply::json(200, v))
}

/// The functions bound to a collection of elements and to a cellset.
fn bound_function(
    model: &Model,
    target: Target2,
    f: &str,
    req: &Request,
    opts: &QueryOptions,
    prefix: &str,
) -> R<Reply> {
    match target {
        // `{"Keys": [...]}`: the named elements in that order; one that is
        // not there (or may not be read) is a null in its place.
        Target2::Collection { parent: Some(parent @ Node::Hierarchy(..)), name }
            if f == "sublist()" && name == "Elements" =>
        {
            let body = parse_body(req.body)?;
            let keys = body.get("Keys").and_then(Value::as_array).ok_or_else(|| bad_request("'Keys' is required"))?;
            let mut value = Vec::with_capacity(keys.len());
            for k in keys {
                let node = k.as_str().and_then(|k| parent.nav_key(model, "Elements", &Key::Single(k.to_string())).ok());
                value.push(match node {
                    Some(n) => render_entity(model, &n, opts)?,
                    None => Value::Null,
                });
            }
            let ctx = format!(
                "{prefix}$metadata#{}{}",
                parent.nav_collection_path("Elements"),
                select_expand_context("Element", opts, 0)
            );
            Ok(Reply::json(200, json!({ "@odata.context": ctx, "value": value })))
        }
        // The cells of the box between two cells (its corners), in the
        // order of their ordinals.
        Target2::Entity(Node::Cellset(cs)) if f.starts_with("getpartition(") => {
            let args = f.strip_prefix("getpartition(").and_then(|a| a.strip_suffix(')')).unwrap_or_default();
            let arg = |name: &str| {
                args.split(',')
                    .filter_map(|a| a.split_once('='))
                    .find(|(k, _)| k.trim() == name)
                    .and_then(|(_, v)| v.trim().parse::<usize>().ok())
            };
            let (Some(begin), Some(end)) = (arg("begin"), arg("end")) else {
                return Err(bad_request("GetPartition takes the ordinals of two cells: Begin and End."));
            };
            let sizes: Vec<usize> = cs.axes.iter().map(|a| a.tuples.len().max(1)).collect();
            let total = cs.cells.read().len();
            if begin >= total || end >= total {
                return Err(bad_request("GetPartition: Begin and End must be ordinals of cells of the cellset."));
            }
            let cells = cells::CellBox::between(&sizes, begin, end);
            let ctx =
                format!("{prefix}$metadata#Cellsets{}/Cells{}", key(&cs.id), select_expand_context("Cell", opts, 0));
            cells::partition(model, &cs, opts, cells, ctx)
        }
        _ => Err(bad_request(format!("'{f}' is not a function of this resource."))),
    }
}

pub(crate) fn prepend_context(v: &mut Value, ctx: String) {
    if let Value::Object(m) = v {
        prepend_context_map(m, ctx);
    }
}

/// Puts `@odata.context` first among an entity's properties.
pub(crate) fn prepend_context_map(m: &mut Map<String, Value>, ctx: String) {
    let old = std::mem::take(m);
    m.insert("@odata.context".into(), ctx.into());
    m.extend(old);
}

/// An entity's properties as `$select` wants them (all of them without
/// one, or with `*`): annotations stay, and `id`, when given, is the
/// entity's `@odata.id` where its key (`Name`) is not selected.
pub(crate) fn select_props(m: Map<String, Value>, select: Option<&[String]>, id: Option<String>) -> Map<String, Value> {
    let Some(sel) = select.filter(|s| !s.iter().any(|x| x == "*")) else { return m };
    let mut out = Map::new();
    if let Some(id) = id.filter(|_| !sel.iter().any(|s| s.eq_ignore_ascii_case("Name"))) {
        out.insert("@odata.id".into(), id.into());
    }
    for (k, v) in m {
        if k.starts_with('@') || sel.iter().any(|s| s.eq_ignore_ascii_case(&k)) {
            out.insert(k, v);
        }
    }
    out
}

/// Milliseconds since the Unix epoch.
pub(crate) use saltydb_core::time::now_ms;

/// Key used to re-find an entity created under a parent. Edges encode the
/// pair as `parent\u{0}child`.
fn created_key(name: &str, created: &str) -> Key {
    if name.eq_ignore_ascii_case("edges") {
        let (p, c) = created.split_once('\u{0}').unwrap_or((created, ""));
        Key::Named(vec![("ParentName".into(), p.into()), ("ComponentName".into(), c.into())])
    } else {
        Key::Single(created.to_string())
    }
}

/// Re-resolves a node against a newer model snapshot.
fn refresh(model: &Model, node: &Node) -> R<Node> {
    Ok(match node {
        Node::Dimension(d) => Node::Dimension(model.dimension(d.name())?.clone()),
        Node::Hierarchy(d, h) => Node::Hierarchy(model.dimension(d.name())?.clone(), h.clone()),
        Node::Cube(c, _) => cube_node(model, model.cube(c.name())?),
        Node::View(c, v, private) => {
            let c = model.cube(c.name())?.clone();
            let v =
                if *private { model.private_view(&principal().user, &c, &v.name)? } else { model.view(&c, &v.name)? };
            Node::View(c, v, *private)
        }
        Node::User(u, ..) => {
            user_node(model, &u.name).ok_or_else(|| Reply::from(Error::not_found("User", u.name.clone())))?
        }
        other => other.clone(),
    })
}

fn service_document() -> Value {
    crate::metadata::service_document()
}

pub(crate) fn str_field<'a>(v: &'a Value, name: &str) -> R<&'a str> {
    v.get(name).and_then(Value::as_str).ok_or_else(|| bad_request(format!("'{name}' is required")))
}

#[cfg(test)]
mod tests;
