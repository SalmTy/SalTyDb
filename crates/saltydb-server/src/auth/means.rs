//! What a session's user signed in with, and how long a session goes on by
//! it.

use super::*;

/// What a request's user signed in with; of a session, what was given last
/// for it. A request with the session's cookie alone is worth what that is
/// worth now: a session outlived the application token it was opened by,
/// and kept the groups its user had that day. It also bounds what may be
/// made of the sign-in that outlasts it (passwords, tokens).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Means {
    /// Whose credential it was: the request's user, or who acts as them.
    pub(super) by: String,
    /// The request is of another user than `by`, who acts as them (the
    /// impersonation header).
    pub(super) acting: bool,
    /// The password of `by` as it was (see `password_print`).
    pub(super) password: u64,
    /// The hash of an application token.
    pub(super) token: Option<String>,
    /// When that token ends (milliseconds since the Unix epoch).
    pub token_ends: Option<u64>,
    /// When an identity provider's token ends (seconds since the Unix
    /// epoch).
    pub(super) until: Option<u64>,
    /// The groups a provider's token names, as it names them, and whether
    /// administrator groups among them count.
    pub(super) groups: Arc<[String]>,
    pub(super) administers: bool,
    pub(super) found: Found,
}

/// What the groups of who acts, and of the user, were read from when they
/// were last found to allow it: shared by the requests of a session, whose
/// memberships are read (all users' are gone through for it) only once some
/// have changed. No part of what was signed in with.
#[derive(Debug, Clone, Default)]
pub(super) struct Found(Arc<Mutex<Option<Stamp>>>);

impl PartialEq for Found {
    fn eq(&self, _: &Found) -> bool {
        true
    }
}

impl Eq for Found {}

/// (Of a request nobody signed in for.)
impl Default for Means {
    fn default() -> Means {
        Means::of_password("", 0)
    }
}

impl Means {
    pub(super) fn of_password(by: &str, password: u64) -> Means {
        Means {
            by: by.into(),
            acting: false,
            password,
            token: None,
            token_ends: None,
            until: None,
            groups: Arc::from([]),
            administers: false,
            found: Found::default(),
        }
    }

    /// The administrator who acts as the request's user, if somebody does.
    pub fn acting(&self) -> Option<&str> {
        self.acting.then_some(self.by.as_str())
    }

    /// Whether it was an application token of the user the request is of:
    /// not their password, whose place in setting another it does not take.
    pub fn own_token(&self) -> bool {
        self.token.is_some() && !self.acting
    }

    /// Whether these are the means a session was opened with (`held`): its
    /// cookie is everybody's who has its token, and would be of the
    /// password, or of another token, once that was given beside it. (A
    /// provider gives another token for one that ends: the same means. Its
    /// users have no password here, so that a password is never beside one
    /// of its tokens' sessions.) Of who acts as another user, the password
    /// is that of then too, whatever they sign in with: see `lasts`; the
    /// session's own user's is looked at by `Sessions::is_of`.
    pub(super) fn those_of(&self, held: &Means) -> bool {
        self.token == held.token
            && (self.acting, &self.by) == (held.acting, &held.by)
            && (!self.acting || self.password == held.password)
    }

    /// Whether the credential still lets its user in: a token neither
    /// revoked nor past its end and, where they act as another user, a user
    /// who is there, enabled and of the password they had: a change of it
    /// ends whatever session they opened, as it ends their own, and an
    /// application token opens another. The session's own user is looked at
    /// by `Sessions::let_in`.
    pub(super) fn lasts(&self, model: &saltydb_core::Model) -> bool {
        if let Some(hash) = &self.token {
            let owner = model.user(&self.by).filter(|u| u.enabled);
            if owner.and_then(|u| u.tokens.iter().find(|t| t.hash == *hash)).is_none_or(token_expired) {
                return false;
            }
        }
        if self.acting && !(may_be_let_in(model, &self.by) && password_print(model, &self.by) == self.password) {
            return false;
        }
        // (As long after its end as a token is taken: see `bearer`.)
        self.until.is_none_or(|end| epoch_ms() / 1000 <= end.saturating_add(TOKEN_LEEWAY))
    }

    /// Whether what a request of `user` signed in with is still good (see
    /// `lasts`), with the right to act as the user where somebody does:
    /// asked again by changes that outlast the request, which may have been
    /// let in before.
    pub fn holds(&self, model: &saltydb_core::Model, user: &str) -> bool {
        self.lasts(model)
            && (!self.acting
                // (Disabled, a user's groups are as they were.)
                || may_be_let_in(model, user)
                    && self.found.0.lock().as_ref().is_some_and(|at| Some(at) == Stamp::of(model).as_ref())
                || self.acted(model, user).is_some())
    }

    /// Who a session of `user` runs as, as the model is now; none where the
    /// one who acts as them may not any more: is no administrator who may,
    /// or the user is one now (nobody's to act as).
    pub(super) fn identity(&self, model: &saltydb_core::Model, user: &str) -> Option<Identity> {
        let p = match self.acting {
            true => self.acted(model, user)?,
            false => principal_with(model, user, &self.groups, self.administers)?,
        };
        Some(Identity::from_principal(&p))
    }

    /// The user acted as, where who acts may still.
    fn acted(&self, model: &saltydb_core::Model, user: &str) -> Option<Principal> {
        let at = Stamp::of(model)?;
        let (by, p) = (self.principal(model)?, principal_of(model, user)?);
        let may = model.user(user).is_some_and(|u| u.enabled) && may_act_as(&by, &p);
        may.then(|| {
            *self.found.0.lock() = Some(at);
            p
        })
    }

    /// Who signed in, with the groups they have now.
    fn principal(&self, model: &saltydb_core::Model) -> Option<Principal> {
        principal_with(model, &self.by, &self.groups, self.administers)
    }

    /// Whether who signed in manages security themselves.
    pub fn manages_security(&self, model: &saltydb_core::Model) -> bool {
        self.principal(model).is_some_and(|p| p.can_manage_security())
    }
}

/// Whether a user is there and not disabled.
pub(super) fn may_be_let_in(model: &saltydb_core::Model, user: &str) -> bool {
    let known = model.dimension(saltydb_core::security::CLIENTS).is_ok_and(|c| c.lookup_default(user).is_some());
    known && model.user(user).is_none_or(|u| u.enabled)
}

/// What the groups of users are read from, as it was when they were read:
/// which cube the memberships are and its version (a cube deleted and made
/// again has the versions of its own beginning), and the versions of the
/// dimensions of users and of groups (each the process's one of them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stamp {
    memberships: Option<(u64, u64)>,
    clients: u64,
    groups: Option<u64>,
}

impl Stamp {
    /// (None where there are no users.)
    pub(super) fn of(model: &saltydb_core::Model) -> Option<Stamp> {
        let memberships = model.cube(saltydb_core::security::CLIENT_GROUPS).ok();
        Some(Stamp {
            clients: model.dimension(saltydb_core::security::CLIENTS).ok()?.version(),
            memberships: memberships.map(|c| (c.instance(), c.data_version())),
            groups: model.dimension(saltydb_core::security::GROUPS).ok().map(|d| d.version()),
        })
    }
}
