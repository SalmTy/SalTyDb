//! What a change of the users does to the sessions open here.

use super::*;

/// The users whose sessions here these changes end: those deleted, whose
/// sessions close at once, and those disabled or enabled again, whose
/// sessions close at their next request. (A session is looked at when it is
/// used: one of a user disabled and enabled again between two of its
/// requests went on. Closed at once, the user's `IsActive` would read false
/// in the answer to the change, which on the reference server it does not.)
#[derive(Default)]
pub(super) struct Ended {
    deleted: Vec<String>,
    switched: Vec<String>,
}

impl Ended {
    pub(super) fn by(model: &Model, ops: &[Op]) -> Ended {
        let mut ended = Ended::default();
        for op in ops {
            let accounts = match op {
                Op::DeleteUser { name } => {
                    ended.deleted.push(name.clone());
                    continue;
                }
                Op::UpdateUser { name, enabled: Some(enabled), .. } => vec![(name.clone(), *enabled)],
                Op::WriteCells { cube, cells } => saltydb_core::security::enabled_by(model, cube, cells),
                _ => continue,
            };
            let changed = |(user, enabled): &(String, bool)| model.user(user).is_some_and(|u| u.enabled != *enabled);
            ended.switched.extend(accounts.into_iter().filter(changed).map(|(user, _)| user));
        }
        ended
    }

    /// Ends them, the changes made.
    pub(super) fn end(self) {
        if self.deleted.is_empty() && self.switched.is_empty() {
            return;
        }
        once_committed(move |sessions| {
            self.deleted.iter().for_each(|user| sessions.close_user(user));
            self.switched.iter().for_each(|user| sessions.end_when_used(user));
        });
    }
}

thread_local! {
    /// What the requests of a change set do to sessions, kept until it
    /// commits (`None`: outside one).
    static PUT_OFF: std::cell::RefCell<Option<Vec<Box<dyn FnOnce()>>>> = const { std::cell::RefCell::new(None) };
}

/// Does something to the database's sessions that follows from a change
/// just made: at once, or, in a change set, once that has committed. (A
/// change set undone had closed the sessions of the user it did not
/// delete.)
pub(super) fn once_committed(what: impl FnOnce(&crate::auth::Sessions) + 'static) {
    let Some(sessions) = SESSIONS.with(|s| s.borrow().clone()) else { return };
    let put_off = PUT_OFF.with(|list| list.borrow().is_some());
    if put_off {
        let what: Box<dyn FnOnce()> = Box::new(move || what(&sessions));
        PUT_OFF.with(|list| list.borrow_mut().as_mut().map(|l| l.push(what)));
    } else {
        what(&sessions);
    }
}

/// Runs the requests of a change set: what they do to sessions is given
/// back, to be done once it has committed.
pub(crate) fn sessions_put_off<T>(run: impl FnOnce() -> T) -> (T, Vec<Box<dyn FnOnce()>>) {
    struct Reset(Option<Vec<Box<dyn FnOnce()>>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            PUT_OFF.with(|list| *list.borrow_mut() = self.0.take());
        }
    }
    let reset = Reset(PUT_OFF.with(|list| list.borrow_mut().replace(Vec::new())));
    let out = run();
    let done = PUT_OFF.with(|list| list.borrow_mut().take()).unwrap_or_default();
    drop(reset);
    (out, done)
}
