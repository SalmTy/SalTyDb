//! What a request may make of its sign-in that outlasts it: a user's
//! password and application tokens, by whom they are set and what is asked
//! for first.

use super::*;
use crate::auth::Acting;

/// The administrator who acts as the request's user, if somebody does.
pub(crate) fn acting(svc: &Services) -> Option<Acting> {
    means(svc)?.acting
}

fn means(svc: &Services) -> Option<crate::auth::Means> {
    svc.sessions.as_ref()?.means_of(svc.session.as_deref()?)
}

/// Whether an operation gives a way to sign in as a user, or says who a
/// user is: what an administrator who acts as a user does not do with the
/// user's rights but with their own.
fn is_the_users_own(op: &Op) -> bool {
    use saltydb_core::security::{is_security_attribute_cube, touches_security};
    match op {
        Op::UpdateUser { password_hash, .. } => password_hash.is_some(),
        Op::CreateApiToken { .. } => true,
        Op::WriteCells { cube, .. } => is_security_attribute_cube(cube),
        Op::AddAttribute { .. } | Op::PlaceAttribute { .. } | Op::DeleteAttribute { .. } | Op::SetAttribute { .. } => {
            touches_security(op)
        }
        Op::Addressed { op, .. } => is_the_users_own(op),
        _ => false,
    }
}

/// Refuses an administrator acting as a user (`acting`) what
/// [`is_the_users_own`], unless they manage security themselves: a data
/// administrator had the password or a token of any user, which outlasted
/// its own rights.
/// (Who acts is asked of the session only for such an operation.)
pub(crate) fn check_acting(
    model: &Model,
    acting: impl FnOnce() -> Option<Acting>,
    ops: &[Op],
) -> saltydb_core::Result<()> {
    if !ops.iter().any(is_the_users_own) {
        return Ok(());
    }
    match acting() {
        Some(acting) if !acting.manages_security(model) => Err(Error::denied_as(
            Denial::NoAdmin,
            "Acting as another user, only a security administrator sets their password, makes tokens for them or writes the attributes of users and groups.",
        )),
        _ => Ok(()),
    }
}

/// Whether a change of a user's credentials may be made, asked before
/// anything that looks at a password: by the rights, then by a recent
/// sign-in.
pub(super) fn may_change(db: &dyn Backend, svc: &Services, model: &Model, change: &Op) -> R<()> {
    let change = std::slice::from_ref(change);
    check_ops(model, &principal(), change)?;
    check_acting(model, || acting(svc), change)?;
    if needs_fresh_sign_in(&change[0]) && !signed_in_lately(db, svc) {
        return Err(Error::sign_in_again("A change to users, groups, security or tokens").into());
    }
    Ok(())
}

/// Asks for the current password of the request's own user (`given`:
/// `CurrentPassword`), where `Security.PasswordChangeNeedsCurrent` asks
/// for it: before `what` they do. A wrong one counts as a wrong sign-in
/// (see `auth::gives_current`); one left out is no guess.
pub(super) fn ask_current(
    db: &dyn Backend,
    svc: &Services,
    user: &saltydb_core::security::UserInfo,
    given: Option<&Value>,
    what: &str,
) -> R<()> {
    let Some(settings) = db.settings_of() else { return Ok(()) };
    if !crate::config::security(settings).password_change_needs_current
        || !user.name.eq_ignore_ascii_case(&svc.identity.user)
    {
        return Ok(());
    }
    let acting = acting(svc);
    let by = acting.as_ref().map(|a| a.by.as_str());
    // (A change set holds the database: counted once it is over, undone or
    // not.)
    let count = || {
        let Some(database) = db.database().cloned().or_else(|| (svc.resolve)(&svc.database)) else { return };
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

/// When a token made by the request ends at the latest, where it signed in
/// with an application token that ends: a token cannot make itself last by
/// making another.
pub(super) fn latest_end(db: &dyn Backend, svc: &Services) -> R<Option<u64>> {
    let secured =
        db.settings_of().is_some_and(|d| crate::config::security(d).mode != crate::config::SecurityMode::None);
    if !secured {
        return Ok(None);
    }
    match means(svc) {
        Some(means) => Ok(means.token_ends),
        // (Its session closed meanwhile: what it signed in with is not known.)
        None => Err(Error::sign_in_again("A change to users, groups, security or tokens").into()),
    }
}
