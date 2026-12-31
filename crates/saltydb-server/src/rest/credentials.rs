//! What a request may make of its sign-in that outlasts it: a user's
//! password and application tokens, by whom they are set and what is asked
//! for first.

use super::*;
use crate::auth::Means;

/// Whether an operation gives a way to sign in as a user, or says who a
/// user is or who may do what: what an administrator who acts as a user does not do with the
/// user's rights but with their own.
fn is_the_users_own(op: &Op) -> bool {
    use saltydb_core::security::{is_security_attribute_cube, is_security_cube, touches_security};
    match op {
        Op::UpdateUser { password_hash, .. } => password_hash.is_some(),
        Op::CreateApiToken { .. } => true,
        // (Who may do what beside: the user may write a cube of rights or
        // the memberships, and gave them to whoever acts.)
        Op::WriteCells { cube, .. }
        | Op::SandboxWrite { cube, .. }
        | Op::IncrementCells { cube, .. }
        | Op::ClearCube { cube } => is_security_cube(cube) || is_security_attribute_cube(cube),
        Op::AddAttribute { .. } | Op::PlaceAttribute { .. } | Op::DeleteAttribute { .. } | Op::SetAttribute { .. } => {
            touches_security(op)
        }
        Op::Addressed { op, .. } => is_the_users_own(op),
        _ => false,
    }
}

/// Refuses an administrator acting as a user (by `means`) what
/// [`is_the_users_own`], unless they manage security themselves: a data
/// administrator had the password or a token of any user, which outlasted
/// its own rights.
pub(crate) fn check_acting(model: &Model, means: Option<&Means>, ops: &[Op]) -> saltydb_core::Result<()> {
    if !ops.iter().any(is_the_users_own) {
        return Ok(());
    }
    match means.filter(|m| m.acting().is_some()) {
        // (Who does, but is no administrator, no more by a right of the
        // user's than by their own: neither does what is the administrators'
        // alone, see `Reach`.)
        Some(means) if means.manages_security(model) => match means.principal(model).filter(|by| !by.admin) {
            Some(by) => ops.iter().try_for_each(|op| super::reach::Reach::of(model, &by).check(op)),
            None => Ok(()),
        },
        Some(_) => Err(Error::denied_as(
            Denial::NoAdmin,
            "Acting as another user, only a security administrator sets their password, makes tokens for them or writes the security cubes and the attributes of users and groups.",
        )),
        _ => Ok(()),
    }
}

/// Refuses a request let in before the administrator who acts as its user
/// lost the right to: it takes no application token from the user either.
/// (A user gives up their own by whatever they signed in with, see
/// `needs_fresh_sign_in`.)
pub(super) fn check_giving_up(db: &dyn Backend, svc: Option<&Services>, ops: &[Op]) -> saltydb_core::Result<()> {
    fn gives_up(op: &Op) -> bool {
        match op {
            Op::DeleteApiToken { .. } => true,
            Op::Addressed { op, .. } => gives_up(op),
            _ => false,
        }
    }
    let Some(svc) = svc.filter(|svc| svc.means.acting().is_some() && ops.iter().any(gives_up)) else { return Ok(()) };
    match db.settings_of() {
        Some(d) if !svc.means.holds(&d.model(), &svc.identity.user) => {
            Err(Error::sign_in_again("A change to a user's tokens"))
        }
        _ => Ok(()),
    }
}

/// Whether the request is of a user who has no password (a provider's token
/// made them), signed in themselves. (Without security nobody signed in.)
pub(crate) fn without_password(db: &Database, svc: &Services) -> bool {
    crate::config::secured(db)
        && svc.means.acting().is_none()
        && db.model().user(&svc.identity.user).is_some_and(|u| u.password_hash.is_none())
}

/// Refuses a user without a password one of their own making, whatever
/// `Security.PasswordChangeNeedsCurrent` says: they sign in elsewhere, and
/// with a password here went on once their account there was closed (or
/// whoever had a token of theirs did, for good). Somebody else gives them
/// one.
pub(super) fn first_password_is_given(db: &dyn Backend, svc: &Services, user: &str) -> R<()> {
    let own = user.eq_ignore_ascii_case(&svc.identity.user);
    match own && db.settings_of().is_some_and(|db| without_password(db, svc)) {
        true => Err(Reply::error(
            403,
            "278",
            "You have no password here: you sign in through your identity provider. A security administrator can give you one.",
        )),
        false => Ok(()),
    }
}

/// Whether a change of a user's credentials may be made, asked before
/// anything that looks at a password: by the rights, then by a recent
/// sign-in, with a token that is still there (see `signed_in_lately`).
pub(super) fn may_change(db: &dyn Backend, svc: &Services, model: &Model, change: &Op) -> R<()> {
    let change = std::slice::from_ref(change);
    check_ops(model, &principal(), change)?;
    check_acting(model, Some(&svc.means), change)?;
    if needs_fresh_sign_in(&change[0]) && !signed_in_lately(db, svc) {
        return Err(Error::sign_in_again("A change to users, groups, security or tokens").into());
    }
    Ok(())
}

/// Asks for the current password of the request's own user (`given`:
/// `CurrentPassword`) before they do `what`, where
/// `Security.PasswordChangeNeedsCurrent` asks for it, or whatever that says
/// (`always`). A wrong one counts as a wrong sign-in
/// (see `auth::gives_current`); one left out is no guess.
pub(super) fn ask_current(
    db: &dyn Backend,
    svc: &Services,
    user: &saltydb_core::security::UserInfo,
    given: Option<&Value>,
    always: bool,
    what: &str,
) -> R<()> {
    let Some(settings) = db.settings_of() else { return Ok(()) };
    if !(always || crate::config::security(settings).password_change_needs_current)
        || !user.name.eq_ignore_ascii_case(&svc.identity.user)
    {
        return Ok(());
    }
    let by = svc.means.acting();
    // (A change set holds the database: counted once it is over, undone or
    // not.)
    let count = || {
        let Some(database) = db.database().cloned().or_else(|| (svc.resolve)(&svc.database).ok()) else { return };
        let name = user.name.clone();
        ended::once_over(move || crate::auth::wrong_current(&database, &name));
    };
    let right = given
        .and_then(Value::as_str)
        .is_some_and(|password| crate::auth::gives_current(settings, user, password, svc.peer, by, count));
    match right {
        true => Ok(()),
        false => Err(Reply::error(403, "278", format!("Give your current password ('CurrentPassword') to {what}."))),
    }
}
