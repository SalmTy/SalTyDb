//! What of the administrators is out of a security administrator's reach.

use std::cell::RefCell;
use std::collections::HashMap;

use saltydb_core::ops::CellWrite;
use saltydb_core::security::{
    builtin_group_named, enabled_by, Level, Principal, ADMIN, CHORES, CHORE_SECURITY, CLIENTS, CLIENT_GROUPS, CUBES,
    CUBE_SECURITY, DATA_ADMIN, ELEMENT_SECURITY_PREFIX, GROUPS, PROCESSES, PROCESS_SECURITY,
};
use saltydb_ti::calls::SecurityRuns;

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
/// So is whatever leads there, which goes for whoever writes the security
/// cubes and is no administrator (they gave it to a group, and joined that):
/// a right to write the memberships, and who comes into a group that has it,
/// as who is in one is an administrator whenever they like; and the right to
/// run what changes security. What an administrator has given holds.
///
/// Whether they manage security at all is asked before.
pub(crate) struct Reach<'a> {
    model: &'a Model,
    /// Who asks: the request's user or, where somebody acts as them, who
    /// acts.
    by: &'a Principal,
    /// The processes and chores that change security, as they are asked about.
    runs: RefCell<Option<SecurityRuns<'a>>>,
}

/// Why a cell of the memberships is not a security administrator's to write
/// (see `Principal::membership_read_only`).
pub(super) const MEMBERSHIPS: &str =
    "Only an administrator (ADMIN) puts a user into ADMIN, DataAdmin or a group that writes }ClientGroups, or takes one out of ADMIN.";

/// Why a right is not given by anybody but an administrator (see
/// `Reach::rights`).
const WRITES_MEMBERSHIPS: &str =
    "Only an administrator (ADMIN) gives a right of WRITE or more on }ClientGroups: whoever writes it makes administrators.";
const WRITES_USERS: &str =
    "Only an administrator (ADMIN) gives a right of WRITE or more on users while a group writes }ClientGroups: it makes administrators of them.";
const RUNS_PROCESS: &str =
    "Only an administrator (ADMIN) gives READ on a process with HasSecurityAccess, on one that calls such a process or may, or on a name without a process: whoever runs it changes security.";
const RUNS_CHORE: &str =
    "Only an administrator (ADMIN) gives READ on a chore with a process that has HasSecurityAccess, or that calls such a process or may, or on a name without a chore: whoever runs it changes security.";

/// The rights in a security cube that lead to the administrators.
enum Leads {
    /// `}CubeSecurity`, at the memberships (their element of `}Cubes`).
    Memberships(ElementId),
    /// `}ElementSecurity_}Clients`.
    Users,
    Processes,
    Chores,
}

impl Leads {
    fn of(model: &Model, cube: &str) -> Option<Leads> {
        let is = |name: &str| names_equal(cube, name);
        if is(CUBE_SECURITY) {
            // (By its own name, as the rights are read. Out of the list's own
            // hierarchy it may be in another, and put back.)
            let cubes = model.dimension(CUBES).ok()?;
            let own = || cubes.hierarchies().find_map(|h| cubes.find_in(h, CLIENT_GROUPS));
            return cubes.own_default(CLIENT_GROUPS).or_else(own).map(Leads::Memberships);
        }
        if is(PROCESS_SECURITY) {
            return Some(Leads::Processes);
        }
        if is(CHORE_SECURITY) {
            return Some(Leads::Chores);
        }
        is_users_rights(cube).then_some(Leads::Users)
    }
}

/// Whether a cube is `}ElementSecurity_}Clients`.
fn is_users_rights(cube: &str) -> bool {
    names_equal(cube, &format!("{ELEMENT_SECURITY_PREFIX}{CLIENTS}"))
}

impl<'a> Reach<'a> {
    pub(crate) fn of(model: &'a Model, by: &'a Principal) -> Reach<'a> {
        Reach { model, by, runs: RefCell::new(None) }
    }

    /// A user as the memberships have them. (Of as many users as the
    /// request names, by one look at who is in which group.)
    fn user(&self, user: &str) -> Option<Principal> {
        Principal::among(self.model, user, &self.by.memberships(self.model))
    }

    pub(crate) fn is_admin(&self, user: &str) -> bool {
        self.user(user).is_some_and(|u| u.admin)
    }

    /// Whether a user is in `DataAdmin` or in a group that writes the
    /// memberships, and no administrator: who signs in as one is an
    /// administrator, or makes themselves one.
    fn is_near(&self, user: &str) -> bool {
        self.user(user).is_some_and(|u| !u.admin && (u.is_data_admin() || u.groups.iter().any(|g| self.opens(g))))
    }

    /// Whether the members of a group write the memberships.
    fn opens(&self, group: &str) -> bool {
        self.model.control_id(GROUPS, group).is_some_and(|g| self.by.makes_administrators(self.model, g))
    }

    fn is_in(&self, user: &str, group: &str) -> bool {
        let Some(group) = self.model.control_id(GROUPS, group) else { return false };
        self.user(user).is_some_and(|u| u.groups.iter().any(|g| self.model.control_id(GROUPS, g) == Some(group)))
    }

    fn own(&self, user: &str) -> bool {
        user.eq_ignore_ascii_case(&self.by.user)
    }

    /// Whether an object of `}Processes` or `}Chores` changes security for
    /// whoever may run it, or may come to: an element without its process or
    /// chore holds the rights on whatever an administrator makes of its name.
    fn runs_security(&self, list: &str, object: ElementId) -> bool {
        let Some(name) = self.model.dimension(list).ok().filter(|d| d.element(object).is_some()) else { return false };
        let name = name.element_name(object);
        let mut runs = self.runs.borrow_mut();
        let runs = runs.get_or_insert_with(|| SecurityRuns::of(self.model));
        match names_equal(list, CHORES) {
            true => self.model.chore(name).map_or(true, |c| runs.chore(c)),
            false => self.model.process(name).is_err() || runs.process(name),
        }
    }

    /// Refuses the rights among some cells that lead to the administrators:
    /// `WRITE` or more on the memberships, on users while a group writes the
    /// memberships, and `READ` on what changes security for whoever runs it.
    /// Not one that is there already (a cube written back as it was read), and
    /// none that takes away.
    fn rights(&self, cube: &str, cells: &[CellWrite]) -> saltydb_core::Result<()> {
        let model = self.model;
        let Some(leads) = Leads::of(model, cube) else { return Ok(()) };
        // (Of a load of every right of a model: by the number of the object
        // first, or by the text; what is asked about it is asked once.)
        let need = match &leads {
            Leads::Memberships(_) | Leads::Users => Level::Write,
            Leads::Processes | Leads::Chores => Level::Read,
        };
        let mut opened = None;
        let mut runs: HashMap<ElementId, bool> = HashMap::new();
        for c in cells {
            let &[object, _] = c.coords.as_slice() else { continue };
            if matches!(&leads, Leads::Memberships(id) if *id != object) {
                continue;
            }
            let CellValue::String(text) = &c.value else { continue };
            let given = Level::parse(text);
            if given < need {
                continue;
            }
            let leading = match &leads {
                Leads::Memberships(_) => true,
                Leads::Users => *opened.get_or_insert_with(|| self.by.any_makes_administrators(model)),
                Leads::Processes | Leads::Chores => {
                    let list = if matches!(leads, Leads::Chores) { CHORES } else { PROCESSES };
                    *runs.entry(object).or_insert_with(|| self.runs_security(list, object))
                }
            };
            if leading && self.by.right_at(model, model.cube(cube)?, &c.coords) < given {
                let why = match leads {
                    Leads::Memberships(_) => WRITES_MEMBERSHIPS,
                    Leads::Users => WRITES_USERS,
                    Leads::Processes => RUNS_PROCESS,
                    Leads::Chores => RUNS_CHORE,
                };
                return Err(Error::denied_as(Denial::StringCell, why));
            }
        }
        Ok(())
    }

    /// Whether a cell is shown read-only, being one that nobody but an
    /// administrator writes: a membership, and a right to run what changes
    /// security where it is not given. (A right on the memberships may be
    /// written, up to `READ`.)
    pub(crate) fn read_only(&self, cube: &str, cell: &[ElementId]) -> bool {
        if self.by.admin {
            return false;
        }
        let list = match () {
            () if names_equal(cube, PROCESS_SECURITY) => PROCESSES,
            () if names_equal(cube, CHORE_SECURITY) => CHORES,
            () => return self.by.membership_read_only(self.model, cube, cell),
        };
        cell.first().is_some_and(|object| self.runs_security(list, *object))
            && self.model.cube(cube).is_ok_and(|c| !self.by.right_at(self.model, c, cell).can_read())
    }

    /// Whether a cube has cells `read_only` may speak of.
    pub(crate) fn has_read_only(cube: &str) -> bool {
        [CLIENT_GROUPS, PROCESS_SECURITY, CHORE_SECURITY].iter().any(|c| names_equal(cube, c))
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
        let enables = |user: &str| self.is_near(user) && model.user(user).is_some_and(|u| !u.enabled);
        match op {
            Op::WriteCells { cube, cells } | Op::SandboxWrite { cube, cells, .. } => {
                if names_equal(cube, CLIENT_GROUPS)
                    && cells.iter().any(|c| self.by.membership_read_only(model, cube, &c.coords))
                {
                    return Err(Error::denied_as(Denial::NoAdmin, MEMBERSHIPS));
                }
                self.rights(cube, cells)?;
                // (A sandbox disables and enables nobody until it is published.)
                let written = matches!(op, Op::WriteCells { .. });
                let accounts = written.then(|| enabled_by(model, cube, cells));
                for (user, enabled) in accounts.into_iter().flatten() {
                    if self.is_admin(&user) {
                        return admins_only();
                    }
                    if enabled && enables(&user) {
                        return refused(
                            "enables a user again who is in DataAdmin, or in a group that writes }ClientGroups",
                        );
                    }
                }
            }
            Op::CreateApiToken { user, .. } if !self.own(user) => {
                if self.is_admin(user) {
                    return admins_only();
                }
                if self.is_near(user) {
                    return refused(
                        "makes application tokens for a user who is in DataAdmin, or in a group that writes }ClientGroups",
                    );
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
                if password_hash.is_some() && !self.own(name) && self.is_near(name) {
                    return Err(Error::denied_as(
                        Denial::NoWrite,
                        "Only an administrator (ADMIN) sets the password of a user who is in DataAdmin, or in a group that writes }ClientGroups.",
                    ));
                }
                if *enabled == Some(true) && enables(name) {
                    return refused(
                        "enables a user again who is in DataAdmin, or in a group that writes }ClientGroups",
                    );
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
                if named(DATA_ADMIN) && !self.is_in(user, DATA_ADMIN) {
                    return refused("puts a user into DataAdmin");
                }
                if groups.iter().any(|g| self.opens(g) && !self.is_in(user, g)) {
                    return refused("puts a user into a group that writes }ClientGroups");
                }
            }
            // (Whatever it says, or deleted, a user may come to write at
            // themselves again.)
            Op::SetRules { cube, .. } | Op::DeleteCube { name: cube }
                if is_users_rights(cube) && self.by.any_makes_administrators(model) =>
            {
                return refused(
                    "changes the rules of }ElementSecurity_}Clients or deletes it while a group writes }ClientGroups",
                )
            }
            Op::DeleteGroup { name } if builtin_group_named(model, name) == Some(ADMIN) => return admins_only(),
            _ => {}
        }
        Ok(())
    }
}
