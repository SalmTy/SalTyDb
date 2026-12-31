//! What of the administrators is out of a security administrator's reach.

use saltydb_core::security::{builtin_group_named, enabled_by, Principal, ADMIN, DATA_ADMIN};

use super::*;

/// The barrier between a security administrator and the administrators, by
/// whichever operation it comes to them: who is in `ADMIN`, and an
/// administrator's password, tokens and account, are an administrator's to
/// change; and so are who comes into `DataAdmin`, and the password, a token
/// and the enabling again of who is in it. (A security administrator made
/// itself one otherwise, or signed in as one.) What only takes a data
/// administrator's rights away is theirs: out of the group, disabled,
/// deleted, a token revoked.
///
/// Whether they manage security at all is asked before.
pub(super) struct Reach<'a> {
    model: &'a Model,
    /// Who asks: the request's user or, where somebody acts as them, who
    /// acts.
    by: &'a Principal,
}

/// Why a cell of the memberships is not a security administrator's to write
/// (see `Principal::membership_read_only`).
pub(super) const MEMBERSHIPS: &str =
    "Only an administrator (ADMIN) puts a user into ADMIN or DataAdmin, or takes one out of ADMIN.";

impl<'a> Reach<'a> {
    pub(super) fn of(model: &'a Model, by: &'a Principal) -> Reach<'a> {
        Reach { model, by }
    }

    /// A user as the memberships have them. (Of as many users as the
    /// request names, by one look at who is in which group.)
    fn user(&self, user: &str) -> Option<Principal> {
        Principal::among(self.model, user, &self.by.memberships(self.model))
    }

    pub(super) fn is_admin(&self, user: &str) -> bool {
        self.user(user).is_some_and(|u| u.admin)
    }

    /// Whether a user is in `DataAdmin`, and no administrator.
    fn is_data_admin(&self, user: &str) -> bool {
        self.user(user).is_some_and(|u| u.is_data_admin() && !u.admin)
    }

    fn own(&self, user: &str) -> bool {
        user.eq_ignore_ascii_case(&self.by.user)
    }

    pub(super) fn check(&self, op: &Op) -> saltydb_core::Result<()> {
        let model = self.model;
        if self.by.admin {
            return Ok(());
        }
        let admins_only = || Err(Error::denied(Denial::NoAdmin));
        let refused =
            |what: &str| Err(Error::denied_as(Denial::NoAdmin, format!("Only an administrator (ADMIN) {what}.")));
        // (Enabled as they are, nothing is changed: a client sends the user
        // whole.)
        let enables = |user: &str| self.is_data_admin(user) && model.user(user).is_some_and(|u| !u.enabled);
        match op {
            Op::WriteCells { cube, cells } | Op::SandboxWrite { cube, cells, .. } => {
                if cells.iter().any(|c| self.by.membership_read_only(model, cube, &c.coords)) {
                    return Err(Error::denied_as(Denial::NoAdmin, MEMBERSHIPS));
                }
                // (A sandbox disables and enables nobody until it is published.)
                let written = matches!(op, Op::WriteCells { .. });
                let accounts = written.then(|| enabled_by(model, cube, cells));
                for (user, enabled) in accounts.into_iter().flatten() {
                    if self.is_admin(&user) {
                        return admins_only();
                    }
                    if enabled && enables(&user) {
                        return refused("enables a user again who is in DataAdmin");
                    }
                }
            }
            Op::CreateApiToken { user, .. } if !self.own(user) => {
                if self.is_admin(user) {
                    return admins_only();
                }
                if self.is_data_admin(user) {
                    return refused("makes application tokens for a user who is in DataAdmin");
                }
            }
            Op::DeleteApiToken { user, .. } if !self.own(user) && self.is_admin(user) => return admins_only(),
            Op::UpdateUser { name, password_hash, enabled, .. } => {
                // (An administrator's password, in the reference server's words.)
                if self.is_admin(name) {
                    return match password_hash {
                        Some(_) => Err(Error::denied_as(
                            Denial::NoWrite,
                            "You lack the security privileges to change an ADMIN's password.",
                        )),
                        None => admins_only(),
                    };
                }
                if password_hash.is_some() && !self.own(name) && self.is_data_admin(name) {
                    return Err(Error::denied_as(
                        Denial::NoWrite,
                        "Only an administrator (ADMIN) sets the password of a user who is in DataAdmin.",
                    ));
                }
                if *enabled == Some(true) && enables(name) {
                    return refused("enables a user again who is in DataAdmin");
                }
            }
            Op::DeleteUser { name } if self.is_admin(name) => return admins_only(),
            // (The configured administrator is one as it is made.)
            Op::CreateUser { name, .. } if model.is_admin_user(name) => return admins_only(),
            Op::SetUserGroups { user, groups } => {
                let named = |group: &str| groups.iter().any(|g| builtin_group_named(model, g) == Some(group));
                if self.is_admin(user) || named(ADMIN) {
                    return admins_only();
                }
                // (One who is in it stays: the groups are given whole.)
                if named(DATA_ADMIN) && !self.is_data_admin(user) {
                    return refused("puts a user into DataAdmin");
                }
            }
            Op::DeleteGroup { name } if builtin_group_named(model, name) == Some(ADMIN) => return admins_only(),
            _ => {}
        }
        Ok(())
    }
}
