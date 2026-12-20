//! Requests that reach another hosted database: a query of its cube, and
//! a cellset of it read again, run there.

use super::*;

/// Where a request's attributes come from: the rules of `model`'s attribute
/// cubes (none: the values stored with the elements).
pub(super) fn attributes_of(model: Arc<Model>, db: Option<Arc<Database>>) -> Option<Attributes> {
    model.has_attribute_rules().then(|| Attributes { db, model })
}

/// Runs `f` in another database (a query of its cube, or a cellset of
/// it read again): as the caller's identity there, with its attribute
/// rules. (What a member shows of an element of the other database was
/// read with the caller's database's rules, at the element's id there.)
pub(crate) fn in_database<T>(target: &Arc<Database>, identity: &crate::auth::Identity, f: impl FnOnce() -> T) -> T {
    let _scope = RequestScope::enter(
        std::rc::Rc::new(identity.principal()),
        SESSIONS.with(|s| s.borrow().clone()),
        attributes_of(target.model(), Some(target.clone())),
    );
    f()
}

/// A reply of another database's cellset whose body is written later, on
/// another thread: written in that database too (see `in_database`).
pub(crate) fn streamed_in(mut reply: Reply, target: &Arc<Database>, identity: &crate::auth::Identity) -> Reply {
    if let Body::Stream(f) = &reply.body {
        let (f, target, identity) = (f.clone(), target.clone(), identity.clone());
        reply.body = Body::Stream(Arc::new(move |w| in_database(&target, &identity, || f(w))));
    }
    reply
}

/// The database of the cube of the cellset a request is about
/// (`Cellsets('id')` and below), when it is another one than the
/// request's, and the caller's identity there: such a request reads the
/// cellset there (its members' rights, attributes and picklists are that
/// database's; they were the caller's database's, at the element ids of
/// the other one).
pub(super) fn cellset_elsewhere(
    db: &dyn Backend,
    svc: &Services,
    req: &Request,
) -> Result<Option<(Arc<Database>, crate::auth::Identity)>, Reply> {
    // (A cellset is deleted without either.)
    if req.method == "DELETE" {
        return Ok(None);
    }
    let first = req.path.trim_matches('/').split('/').next().unwrap_or_default();
    if !first.get(..9).is_some_and(|p| p.eq_ignore_ascii_case("Cellsets(")) {
        return Ok(None);
    }
    let Ok(segs) = parse_path(first) else { return Ok(None) };
    let Some(cs) = segs.first().and_then(|s| s.key_text()).and_then(|id| svc.cellsets.get(id, &svc.identity.user))
    else {
        return Ok(None);
    };
    let Some(d) = &cs.database else { return Ok(None) };
    let target = (svc.resolve)(d).ok_or_else(|| Reply::from(Error::not_found("Database", d.clone())))?;
    let identity = identity_in(db, svc, &target)?;
    Ok(Some((target, identity)))
}

/// A request about another database's cellset: it reads that database's
/// model (its own database's session subsets and sandbox are not there).
pub(super) struct Elsewhere<'a> {
    pub(super) inner: &'a mut dyn Backend,
    pub(super) model: Arc<Model>,
}

impl Backend for Elsewhere<'_> {
    fn model(&self) -> Arc<Model> {
        self.model.clone()
    }
    fn execute(&mut self, ops: Vec<Op>) -> saltydb_core::Result<()> {
        self.inner.execute(ops)
    }
    fn database(&self) -> Option<&Arc<Database>> {
        self.inner.database()
    }
}
