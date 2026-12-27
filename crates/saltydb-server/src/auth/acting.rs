//! Administrators acting as another user: who may, and how long.

use super::*;

/// An administrator who acts as another user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acting {
    pub by: String,
    /// The groups a provider's token gives them (see `Principal::given`).
    pub(super) given: Vec<String>,
    /// Their password as it was when they gave it (see `password_print`;
    /// `None`: they signed in with an application token, which outlives a
    /// change of the password).
    pub(super) password: Option<u64>,
    /// What the groups of both were last found good by.
    pub(super) found: Found,
}

/// What the groups of who acts, and of the user, were read from when they
/// were last found to allow it, and whether either was the configured
/// administrator: shared by the requests of a session, whose memberships
/// are read (all users' are gone through for it) only once some have
/// changed. No part of who acts.
#[derive(Debug, Clone, Default)]
pub(super) struct Found(Arc<Mutex<Option<(Stamp, [bool; 2])>>>);

impl PartialEq for Found {
    fn eq(&self, _: &Found) -> bool {
        true
    }
}

impl Eq for Found {}

impl Acting {
    /// Who acts, with the groups the database has them in now.
    fn principal(&self, model: &saltydb_core::Model) -> Option<Principal> {
        let p = principal_of(model, &self.by)?;
        if self.given.is_empty() {
            return Some(p);
        }
        let groups = [p.groups, self.given.clone()].concat();
        let admin = p.admin || groups.iter().any(|g| g.eq_ignore_ascii_case(ADMIN));
        Some(Principal::new(p.user, groups, admin))
    }

    /// Whether who acts manages security themselves.
    pub fn manages_security(&self, model: &saltydb_core::Model) -> bool {
        self.principal(model).is_some_and(|p| p.can_manage_security())
    }

    /// Whether they may still act as `user`: they are neither deleted nor
    /// disabled, have the password they gave, and are still an
    /// administrator who may act as the user, as the user is now (one made
    /// an administrator since is nobody's to act as).
    pub(super) fn holds(&self, model: &saltydb_core::Model, user: &str) -> bool {
        if !model.user(&self.by).is_some_and(|u| u.enabled)
            || self.password.is_some_and(|known| known != password_print(model, &self.by))
        {
            return false;
        }
        let Ok(clients) = model.dimension(saltydb_core::security::CLIENTS) else { return false };
        // (Taken before the groups are read: a change meanwhile is seen by
        // the next request.)
        let now = (Stamp::of(model, clients), [&self.by, user].map(|u| model.is_admin_user(u)));
        if self.found.0.lock().as_ref().is_some_and(|(at, admins)| at.same(&now.0) && *admins == now.1) {
            return true;
        }
        let may = self.principal(model).zip(principal_of(model, user)).is_some_and(|(by, user)| may_act_as(&by, &user));
        if may {
            *self.found.0.lock() = Some(now);
        }
        may
    }
}

/// Whether `by` may act as `user`: administrators and data administrators
/// may, never as an administrator, and a data administrator not as a
/// security administrator (rights it does not have).
fn may_act_as(by: &Principal, user: &Principal) -> bool {
    by.can_change_model() && !user.admin && (by.admin || !user.in_group(SECURITY_ADMIN))
}

/// The user an administrator acts as (the impersonation header: see
/// `compat::IMPERSONATE_HEADER`), or why not, as the reference server
/// decides (see `may_act_as`).
pub(super) fn impersonate(
    db: &Arc<Database>,
    caller: &Identity,
    headers: &HeaderMap,
) -> Result<Option<Identity>, Reply> {
    let Some(target) = headers.get(crate::compat::IMPERSONATE_HEADER).and_then(|v| v.to_str().ok()).map(str::trim)
    else {
        return Ok(None);
    };
    if target.is_empty() {
        return Ok(None);
    }
    let text = |status: u16, text: &str| Reply::new(status, Body::Text(text.to_string()));
    let caller = caller.principal();
    if !caller.can_change_model() {
        return Err(text(
            403,
            "Error: Forbidden\nYou need to be a (data-)administrator to be able to impersonate another user.\n",
        ));
    }
    let model = db.model();
    let Some(user) = model.user(target) else {
        return Err(text(400, "Error: Bad Request\nThe user specified in the impersonation request does not exist.\n"));
    };
    let Some(p) = principal_of(&model, &user.name) else {
        return Err(text(400, "Error: Bad Request\nThe user specified in the impersonation request does not exist.\n"));
    };
    if !user.enabled || !may_act_as(&caller, &p) {
        return Err(text(403, "Error: Forbidden\nYou have insufficient rights to impersonate the user specified!\n"));
    }
    tracing::info!(database = db.name(), administrator = caller.user, user = user.name, "acting as another user");
    Ok(Some(Identity::from_principal(&p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The requests of a session of an administrator who acts as a user go
    /// through the memberships (all users' are) once for who acts and once
    /// for the user, and again only once some have changed, whatever the
    /// requests ask for; a token's requests share what is known.
    #[test]
    fn a_session_acting_as_a_user_reads_the_memberships_when_they_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::config::DatabaseConfig::in_dir("acting", dir.path().join("db"));
        cfg.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        cfg.security.mode = crate::config::SecurityMode::Basic;
        let db = Arc::new(Database::open(cfg.engine()).unwrap());
        let made = |name: &str| Op::CreateUser {
            name: name.into(),
            friendly_name: None,
            password_hash: Some(hash_password("pw")),
            enabled: true,
        };
        let groups = |user: &str, groups: &[&str]| {
            let groups = groups.iter().map(|g| g.to_string()).collect();
            db.execute(vec![Op::SetUserGroups { user: user.into(), groups }]).unwrap();
        };
        db.execute(vec![made("boss"), made("kim"), made("lee"), Op::CreateGroup { name: "Tide".into() }]).unwrap();
        groups("boss", &[ADMIN]);
        let (secret, token) = new_api_token("web", None);
        db.execute(vec![Op::CreateApiToken { user: "boss".into(), token }]).unwrap();
        let (sessions, jwks) = (Sessions::new(60), Jwks::default());
        // What a request is let in with, asked twice more as a request does
        // for its changes, and the passes it took.
        let ask = |with: &[(&'static str, String)]| {
            let mut headers = HeaderMap::new();
            for (name, value) in with {
                headers.insert(*name, value.parse().unwrap());
            }
            let before = MEMBERSHIPS_READ.with(|n| n.get());
            let opened = match authenticate(&db, &sessions, &jwks, &headers, None) {
                Outcome::Allowed { identity, means, new_session } => {
                    assert_eq!(identity.user, "kim");
                    assert!(means.holds(&db.model(), "kim") && means.holds(&db.model(), "kim"));
                    Some(new_session)
                }
                Outcome::Denied(_) => None,
            };
            (opened, MEMBERSHIPS_READ.with(|n| n.get()) - before)
        };
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("boss:pw"));
        let act = |by: String| [("authorization", by), (crate::compat::IMPERSONATE_HEADER, "kim".to_string())];
        let opened = ask(&act(basic)).0.flatten().unwrap();
        let cookie = [("cookie", format!("{}={opened}", sessions.cookie()))];
        ask(&cookie);
        for _ in 0..3 {
            assert_eq!(ask(&cookie), (Some(None), 0));
        }
        // (Whoever's have changed: the session's own user's, and the two.)
        groups("lee", &["Tide"]);
        assert_eq!((ask(&cookie), ask(&cookie)), ((Some(None), 3), (Some(None), 0)));
        // A token's requests: the sign-in's own two, and none beside them.
        let bearer = act(format!("Bearer {secret}"));
        ask(&bearer);
        assert_eq!(ask(&bearer).1, 2);
        // What is known is of the rights as they were, and a request let in
        // before, asked again and again, is not taken for one that may.
        let held = sessions.means_of(&opened).unwrap();
        groups("boss", &["Tide"]);
        assert!(!held.holds(&db.model(), "kim") && !held.holds(&db.model(), "kim"));
        assert_eq!((ask(&cookie).0, ask(&bearer).0), (None, None));
    }
}
