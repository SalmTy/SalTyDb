//! Users, groups and object security (the reference server model).
//!
//! * Users are the elements of `}Clients`, groups the elements of
//!   `}Groups`; membership is the `}ClientGroups` cube (a cell holding the
//!   group name). These control objects are created when the first user or
//!   group is defined, together with `}Cubes` and `}Dimensions`, which list
//!   the database's cubes and dimensions and are kept in step with them (so
//!   security cubes keep their cells when objects are added or removed).
//! * Members of `ADMIN` may do anything. Everyone else needs rights from
//!   the security cubes, as in the reference server:
//!   - `}CubeSecurity` (`}Cubes` x `}Groups`), `}DimensionSecurity`
//!     (`}Dimensions` x `}Groups`), `}ElementSecurity_<dim>` (`<dim>` x
//!     `}Groups`) with `NONE`, `READ`, `WRITE`, `RESERVE`, `LOCK`, `ADMIN`;
//!   - while a security cube does not exist, the objects it would govern
//!     are fully accessible; once it exists, objects without an entry for
//!     any of the user's groups are `NONE`.
//! * `DataAdmin` reads and writes every cube but the security cubes and
//!   the attributes of users and groups (which it reads), every element
//!   and every cell, whatever the security cubes say; `SecurityAdmin`
//!   writes the security cubes, sees every element and lists every other
//!   cube, whose values it is shown empty and read-only whatever its other
//!   groups have on the cube, `DataAdmin` too (as on the reference server).
//! * The built-in groups' rights are fixed: their cells in the cubes of
//!   group rights take no value (see `fixed_group_right`).
//! * While there is no `}ElementSecurity_}Clients`, an ordinary user (one
//!   in `OperationsAdmin` too) sees of the users themselves alone, with
//!   `WRITE`; once there is one, what it gives, as any other dimension's.
//!   The groups are found over REST by these administrators alone, and are
//!   named to all by queries.
//! * The security cubes themselves: `SecurityAdmin` writes them; with
//!   `Security.SecurityCubesByRights` (the default) `DataAdmin` reads them
//!   and everyone else has what `}CubeSecurity` gives, as on the reference
//!   server; without it nobody else sees them.
//! * Model changes need `ADMIN` (or `DataAdmin`); user and group management
//!   needs `ADMIN` or `SecurityAdmin`.

use crate::name::names_equal;
use std::cell::RefCell;
use std::collections::HashMap;

use crate::cube::Cube;
use crate::dimension::{Dimension, ElementId, Hierarchy};
use crate::model::Model;
use crate::name::NameKey;
use crate::value::CellValue;

mod memberships;
mod passwords;
mod shape;
pub mod work;
pub(crate) use memberships::KeptMemberships;
pub use memberships::Memberships;
pub use passwords::common_password;
pub(crate) use shape::warn_of_misshapen;
pub use shape::{keep_shape, misshapen_cubes};

pub const CLIENTS: &str = "}Clients";
pub const GROUPS: &str = "}Groups";
pub const CLIENT_GROUPS: &str = "}ClientGroups";
pub const CUBES: &str = "}Cubes";
pub const DIMENSIONS: &str = "}Dimensions";
/// Property control cubes (`}Cubes` / `}Dimensions` x their property
/// dimension, string cells), as on the reference server.
pub const CUBE_PROPERTIES: &str = "}CubeProperties";
pub const DIMENSION_PROPERTIES: &str = "}DimensionProperties";
/// The properties, in the reference server's order.
pub const CUBE_PROPERTY_NAMES: &[&str] = &[
    "REPSTATUS",
    "SYNCVIEWS",
    "SYNCRULE",
    "DEMANDLOAD",
    "TIME_DIMENSION",
    "MEASURES_DIMENSION",
    "LOCK",
    "VMT",
    "VMM",
    "REPSRCNAME",
    "REPLICATION",
    "LOGGING",
    "VIRTUALCUBE",
    "PROVIDER",
    "LOCATION",
    "DATASOURCE",
    "CATALOG",
    "USERID",
    "PASSWORD",
    "SAPCLIENTID",
    "SAPCLIENTLANG",
    "PROVIDERSTRING",
    "SAPVARIABLESCLAUSE",
    "SLICERMEMBERS",
    "DATARESERVATIONMODE",
    "CALCULATIONTHRESHOLD",
    "ALLOW_PERSISTENT_HOLDS",
    "RULE_STATS",
    "MAINTAIN_DETAILED_FEEDER_MEMORY_STATS",
];
/// User properties: `}Clients` x `}ClientProperties`.
pub const CLIENT_PROPERTIES: &str = "}ClientProperties";
/// The properties (numeric when `true`), in the reference server's order.
pub const CLIENT_PROPERTY_NAMES: &[(&str, bool)] = &[
    ("ReadOnlyUser", true),
    ("MaximumPorts", true),
    ("PasswordLastTimeUpdated", false),
    ("PasswordExpirationDays", false),
    ("PASSWORD", false),
    ("STATUS", false),
    ("UniqueID", false),
    ("GroupAssociations", false),
    ("IsDisabled", true),
];
/// Hierarchy properties: `}Dimensions` x `}Hierarchies` x `}HierarchyProperties`.
pub const HIERARCHY_PROPERTIES: &str = "}HierarchyProperties";
pub const HIERARCHIES: &str = "}Hierarchies";
/// Levels with a name in `}HierarchyProperties` (`level000` ... `level020`).
pub const HIERARCHY_LEVELS: usize = 21;
pub const DIMENSION_PROPERTY_NAMES: &[&str] = &[
    "REPLICATION",
    "REPSRCNAME",
    "LOCK",
    "DEFAULT_HIERARCHY",
    "DEMANDLOAD",
    "SORTELEMENTSTYPE",
    "SORTCOMPONENTSTYPE",
    "SORTELEMENTSSENSE",
    "SORTCOMPONENTSSENSE",
    "LAST_TIME_UPDATED",
    "SYNCATTRIBUTES",
    "SYNCSUBSETS",
    "REPSTATUS",
    "LASTREPSYNCCHANGEDTIME",
    "VISIBILITY",
    "ALLLEAVESHIERARCHYNAME",
];
/// Cube and dimension attributes: `}Cubes` / `}Dimensions` x these.
pub const CUBE_ATTRIBUTES: &str = "}CubeAttributes";
pub const DIMENSION_ATTRIBUTES: &str = "}DimensionAttributes";
/// Capability security: `}Features` x `}Permissions` x `}Groups`, cells
/// `GRANT` or `DENY` (empty: granted), as on the reference server.
pub const CAPABILITIES: &str = "}Capabilities";
pub const FEATURES: &str = "}Features";
pub const PERMISSIONS: &str = "}Permissions";
pub const FEATURE_NAMES: &[&str] = &[
    "RunServerExplorer",
    "UsePersonalWorkspaceWritebackMode",
    "UseSandbox",
    "ManageDataReservation",
    "DataReservationOverride",
    "Consolidation TypeIn Spreading",
    "Allow Spreading",
    "Allow Export as Text",
];
pub const PERMISSION_NAMES: &[&str] = &["READ", "WRITE", "EXECUTE", "SET POLICY", "TRAVERSE"];
/// Application security: `}ApplicationEntries` x `}Groups`.
pub const APPLICATION_SECURITY: &str = "}ApplicationSecurity";
pub const APPLICATION_ENTRIES: &str = "}ApplicationEntries";
pub const CUBE_SECURITY: &str = "}CubeSecurity";
pub const DIMENSION_SECURITY: &str = "}DimensionSecurity";
pub const ELEMENT_SECURITY_PREFIX: &str = "}ElementSecurity_";

/// Whether elements of a dimension may be hidden from an ordinary user:
/// those of one with element security, and the users in any case (see
/// `Principal::themselves_alone`).
pub fn secures_elements(model: &Model, dimension: &str) -> bool {
    names_equal(dimension, CLIENTS) || model.cube(&format!("{ELEMENT_SECURITY_PREFIX}{dimension}")).is_ok()
}
pub const PROCESSES: &str = "}Processes";
pub const PROCESS_SECURITY: &str = "}ProcessSecurity";
pub const CHORES: &str = "}Chores";
pub const CELL_SECURITY_PREFIX: &str = "}CellSecurity_";
pub const OVERLAY_PREFIX: &str = "}SecurityOverlayGlobal_";
pub const OVERLAY_DIMENSION: &str = "}SecurityOverlay";
pub const OVERLAY_ELEMENT: &str = "OverlayData";
pub const CHORE_SECURITY: &str = "}ChoreSecurity";
pub const ADMIN: &str = "ADMIN";
pub const DATA_ADMIN: &str = "DataAdmin";
pub const SECURITY_ADMIN: &str = "SecurityAdmin";
pub const OPERATIONS_ADMIN: &str = "OperationsAdmin";
/// Groups every security model starts with.
pub const DEFAULT_GROUPS: &[&str] = &[ADMIN, DATA_ADMIN, SECURITY_ADMIN, OPERATIONS_ADMIN];

/// Whether a group is one of the built-in ones (compared as names are).
pub fn is_builtin_group(name: &str) -> bool {
    DEFAULT_GROUPS.iter().any(|g| crate::name::names_equal(g, name))
}

/// The built-in group a name means in a model, if it means one: by the
/// name itself, or as the model finds the element of `}Groups` (an alias
/// of it too). A group is named in a request as its writer spells it,
/// and found by the model whatever the case and the spaces: what decides
/// on the name decides as the model finds it.
pub fn builtin_group_named(model: &Model, name: &str) -> Option<&'static str> {
    let own = |n: &str| DEFAULT_GROUPS.iter().copied().find(|g| crate::name::names_equal(g, n));
    own(name).or_else(|| {
        let groups = model.dimension(GROUPS).ok()?;
        own(groups.element_name(groups.lookup_default(name)?))
    })
}

/// The group of this name as a model has it, whatever the case and the
/// spaces, and never by an alias (whoever writes the attributes of
/// `}Groups` names an alias): for names that come from outside, as an
/// identity provider's groups do.
pub fn group_named<'m>(model: &'m Model, name: &str) -> Option<&'m str> {
    Some(model.dimension(GROUPS).ok()?.element_name(group_id(model, name)?))
}

/// The same group, as an element of `}Groups`.
pub fn group_id(model: &Model, name: &str) -> Option<ElementId> {
    let groups = model.dimension(GROUPS).ok()?;
    let id = groups.try_lookup_in(groups.default_hierarchy()?, name)?;
    Some(id).filter(|id| crate::name::names_equal(groups.element_name(*id), name))
}

/// Whether a name means the group `ADMIN` in a model (see
/// [`builtin_group_named`]).
pub fn is_admin_group(model: &Model, name: &str) -> bool {
    builtin_group_named(model, name) == Some(ADMIN)
}

/// Whether a control cube holds the security model: memberships, users'
/// properties, and the rights of groups on objects, elements and cells
/// (compared as names are: case and spaces ignored).
pub fn is_security_cube(cube: &str) -> bool {
    crate::name::with_key(cube, |k| {
        [
            CLIENT_GROUPS,
            CLIENT_PROPERTIES,
            CUBE_SECURITY,
            DIMENSION_SECURITY,
            PROCESS_SECURITY,
            CHORE_SECURITY,
            APPLICATION_SECURITY,
            CAPABILITIES,
        ]
        .iter()
        .any(|c| crate::name::names_equal(k, c))
            || [ELEMENT_SECURITY_PREFIX, CELL_SECURITY_PREFIX, OVERLAY_PREFIX]
                .iter()
                .any(|p| crate::name::with_key(p, |p| k.starts_with(p)))
    })
}

/// Whether a dimension is that of the users or of the groups (`}Clients`,
/// `}Groups`), or a cube is one of their attribute cubes (an alias of a
/// user is a name it signs in by).
fn is_security_dimension(dimension: &str) -> bool {
    [CLIENTS, GROUPS].iter().any(|d| crate::name::names_equal(d, dimension))
}

/// Whether a dimension's elements are what the security cubes know users
/// by: the capabilities, the properties of users, the overlays. (An element
/// taken out of one takes the cells over it: what they denied is lifted.)
fn is_dimension_of_rights(dimension: &str) -> bool {
    [CLIENT_PROPERTIES, FEATURES, PERMISSIONS, OVERLAY_DIMENSION, APPLICATION_ENTRIES]
        .iter()
        .any(|d| crate::name::names_equal(d, dimension))
}

/// Whether a cube holds the attributes of the users or of the groups.
pub fn is_security_attribute_cube(cube: &str) -> bool {
    crate::name::with_key(cube, |k| {
        crate::name::with_key(crate::cube::ATTRIBUTES_PREFIX, |p| k.strip_prefix(p)).is_some_and(is_security_dimension)
    })
}

/// Whether an operation changes who may do what: users, groups and their
/// memberships (the elements, hierarchies and attributes of `}Clients` and
/// `}Groups` included), application tokens, and the security cubes (their
/// cells, rules, the cubes themselves). What a process without security
/// access (`HasSecurityAccess`) may not do, by whichever function. (An
/// element taken out of a dimension of rights counts too, and one made a
/// total: the cells over it go.) Names are compared as the model resolves them (case and spaces ignored).
pub fn touches_security(op: &crate::Op) -> bool {
    use crate::Op;
    match op {
        Op::DeleteDimension { name: dimension }
        | Op::DeleteHierarchy { dimension, .. }
        | Op::DeleteElement { dimension, .. }
        | Op::DetachElement { dimension, .. }
        | Op::ReleaseElements { dimension }
        | Op::ReplaceHierarchy { dimension, .. }
        | Op::AddEdge { dimension, .. }
            if is_dimension_of_rights(dimension) =>
        {
            true
        }
        Op::CreateUser { .. }
        | Op::UpdateUser { .. }
        | Op::DeleteUser { .. }
        | Op::SetUserGroups { .. }
        | Op::CreateGroup { .. }
        | Op::DeleteGroup { .. }
        | Op::CreateApiToken { .. }
        | Op::DeleteApiToken { .. } => true,
        Op::WriteCells { cube, .. }
        | Op::SandboxWrite { cube, .. }
        | Op::IncrementCells { cube, .. }
        | Op::ClearCube { cube }
        | Op::SetRules { cube, .. }
        | Op::CreateCube { name: cube, .. }
        | Op::DeleteCube { name: cube } => is_security_cube(cube) || is_security_attribute_cube(cube),
        Op::DeleteDimension { name: dimension }
        | Op::CreateHierarchy { dimension, .. }
        | Op::DeleteHierarchy { dimension, .. }
        | Op::AddElement { dimension, .. }
        | Op::DeleteElement { dimension, .. }
        | Op::DetachElement { dimension, .. }
        | Op::ReleaseElements { dimension }
        | Op::SetHierarchyProperties { dimension, .. }
        | Op::SortDimension { dimension, .. }
        | Op::ReorderElements { dimension, .. }
        | Op::PlaceElements { dimension, .. }
        | Op::ReplaceHierarchy { dimension, .. }
        | Op::AddEdge { dimension, .. }
        | Op::DeleteEdge { dimension, .. }
        | Op::UpdateEdge { dimension, .. }
        | Op::AddAttribute { dimension, .. }
        | Op::PlaceAttribute { dimension, .. }
        | Op::DeleteAttribute { dimension, .. }
        | Op::SetAttribute { dimension, .. } => is_security_dimension(dimension),
        Op::Addressed { op, .. } => touches_security(op),
        _ => false,
    }
}

/// Whether a change of the model is a change of the users, the groups or
/// the security cubes, which data administrators (who change the model) do
/// not make: the elements and hierarchies of `}Clients` and `}Groups`, an
/// element taken out of the dimensions of rights, a security cube made
/// (until rights are written in it, it hides what it is for from
/// everybody), its rules, its clearing and its deletion, and the attributes
/// of `}Clients` and `}Groups`, by their definitions or by the rules of
/// their cube. (Cells are asked about as cells are.) Whoever manages
/// security too (`manages_security`) may make a security cube, change the
/// rules of one or delete it, but not change those of the two that say who
/// is an administrator and who may sign in, nor delete them; and defines
/// attributes of users and groups.
pub fn is_administrators_change(op: &crate::Op, manages_security: bool) -> bool {
    use crate::Op;
    match op {
        Op::SetRules { cube, .. } | Op::ClearCube { cube } | Op::DeleteCube { name: cube } => {
            let who = [CLIENT_GROUPS, CLIENT_PROPERTIES].iter().any(|c| crate::name::names_equal(c, cube));
            (is_security_cube(cube) && (who || !manages_security))
                || (is_security_attribute_cube(cube) && !manages_security)
        }
        Op::AddAttribute { .. }
        | Op::PlaceAttribute { .. }
        | Op::DeleteAttribute { .. }
        | Op::SetAttribute { .. }
        | Op::CreateCube { .. } => touches_security(op) && !manages_security,
        Op::Addressed { op, .. } => is_administrators_change(op, manages_security),
        op => touches_security(op),
    }
}

/// The users whose account cells of `}ClientProperties` enable or disable
/// (`IsDisabled`): the name, and whether the user is enabled then.
pub fn enabled_by(model: &Model, cube: &str, cells: &[crate::ops::CellWrite]) -> Vec<(String, bool)> {
    if !crate::name::names_equal(cube, CLIENT_PROPERTIES) {
        return Vec::new();
    }
    let (Ok(clients), Ok(props)) = (model.dimension(CLIENTS), model.dimension(CLIENT_PROPERTIES)) else {
        return Vec::new();
    };
    let Some(disabled) = props.lookup_default("IsDisabled") else { return Vec::new() };
    cells
        .iter()
        .filter(|c| c.coords.len() == 2 && c.coords[1] == disabled && clients.element(c.coords[0]).is_some())
        .map(|c| (clients.element_name(c.coords[0]).to_string(), c.value.as_number().unwrap_or(0.0) == 0.0))
        .collect()
}

/// The properties of users that clearing `}ClientProperties` leaves as they
/// are: what the server keeps with the user itself and shows here (whether
/// they are disabled, when their password was set), and what it refuses
/// them by this cell alone (`ReadOnlyUser`). Cleared, the first two were not
/// as the user is, and the third let a read-only user write.
const KEPT_WHEN_CLEARED: [&str; 3] = ["ReadOnlyUser", "PasswordLastTimeUpdated", "IsDisabled"];

/// Whether a cell is one that a clear leaves as it is (see
/// `KEPT_WHEN_CLEARED`): asked of many cells of one cube, so worked out
/// once. `None`: every cell of the cube is cleared.
pub fn kept_when_cleared(model: &Model, cube: &str) -> Option<impl Fn(&[ElementId]) -> bool> {
    if !names_equal(cube, CLIENT_PROPERTIES) {
        return None;
    }
    let kept: Vec<ElementId> =
        KEPT_WHEN_CLEARED.iter().filter_map(|p| model.control_id(CLIENT_PROPERTIES, p)).collect();
    Some(move |cell: &[ElementId]| cell.get(1).is_some_and(|p| kept.contains(p)))
}

/// The cells of `}ClientProperties` to write again after a clear of it
/// (see `KEPT_WHEN_CLEARED`): of a disabled user `IsDisabled` whatever the
/// cell said, so that no clear enables one, but where the transaction has
/// written the cell (`written`), whose users follow as it commits. (One a
/// rule gives is not written: it is as it was. Nor is one at a total of
/// users, whose value is that of the users under it: written, it was
/// refused, and the clear with it.)
pub(crate) fn cells_kept(
    model: &Model,
    written: impl Fn(&[ElementId]) -> bool,
) -> crate::Result<Vec<crate::ops::CellWrite>> {
    let cube = model.cube(CLIENT_PROPERTIES)?;
    let clients = model.dimension(CLIENTS)?;
    let mut out = Vec::new();
    let totals = |u: &ElementId| clients.element_type(*u) == crate::ElementType::Consolidated;
    for u in clients.default_hierarchy().into_iter().flat_map(|h| h.members()).filter(|u| !totals(u)) {
        let disabled = model.user(clients.element_name(u)).map(|user| !user.enabled);
        for property in KEPT_WHEN_CLEARED {
            let Some(p) = model.control_id(CLIENT_PROPERTIES, property) else { continue };
            let coords = vec![u, p];
            if model.rule_applies(cube, &coords)? {
                continue;
            }
            let value = match (model.read_cell(cube, &coords)?, property) {
                (CellValue::Number(n), "IsDisabled")
                    if disabled.is_some_and(|d| d != (n != 0.0)) && !written(&coords) =>
                {
                    CellValue::Number(f64::from(n == 0.0))
                }
                (value, _) => value,
            };
            let empty = matches!(&value, CellValue::Number(n) if *n == 0.0)
                || matches!(&value, CellValue::String(t) if t.is_empty());
            if !empty {
                out.push(crate::ops::CellWrite { coords, value });
            }
        }
    }
    Ok(out)
}

/// Refuses an operation that would take a built-in group out of the groups
/// or the configured administrator out of the users as an element of
/// `}Groups` or `}Clients` (deleted, taken out, left out of what replaces
/// the hierarchy, or deleted with the dimension), whoever asks and by
/// whatever function: nobody signs in as an administrator afterwards. Out of another hierarchy than
/// the dimension's own an element is taken as any.
///
/// Asked where an operation comes in, not where the log or a cluster's
/// entries are applied: what was committed is applied whatever the
/// configured administrator is called now.
pub fn keep_administrators(model: &Model, op: &crate::Op) -> crate::Result<()> {
    use crate::Op;
    let (dimension, hierarchy) = match op {
        Op::DeleteElement { dimension, hierarchy, .. }
        | Op::DetachElement { dimension, hierarchy, .. }
        | Op::ReplaceHierarchy { dimension, hierarchy, elements: Some(_), .. } => (dimension, hierarchy.as_str()),
        Op::DeleteDimension { name } => (name, ""),
        _ => return Ok(()),
    };
    if !is_security_dimension(dimension) {
        return Ok(());
    }
    let Ok(d) = model.dimension(dimension) else { return Ok(()) };
    let hierarchy = if hierarchy.is_empty() { d.name() } else { hierarchy };
    let own = crate::name::names_equal(hierarchy, d.name()) || crate::dimension::is_leaves_name(hierarchy);
    let Some(h) = d.default_hierarchy().filter(|_| own) else { return Ok(()) };
    let groups = crate::name::names_equal(d.name(), GROUPS);
    let kept = |&id: &ElementId| match groups {
        true => is_builtin_group(d.element_name(id)),
        false => model.is_admin_user(d.element_name(id)),
    };
    let lost = match op {
        Op::DeleteElement { name, .. } | Op::DetachElement { name, .. } => d.lookup(hierarchy, name).ok().filter(kept),
        Op::ReplaceHierarchy { elements: Some(list), .. } => h.members().filter(kept).find(|&id| {
            let stays =
                |(n, t): &(String, _)| crate::name::names_equal(n, d.element_name(id)) && *t == d.element_type(id);
            !list.iter().any(stays)
        }),
        Op::DeleteDimension { .. } => h.members().find(kept),
        _ => None,
    };
    match lost.map(|id| d.element_name(id)) {
        None => Ok(()),
        Some(name) if groups => Err(crate::Error::invalid(format!("the built-in group '{name}' cannot be deleted"))),
        Some(name) => Err(crate::Error::invalid(format!("the administrator '{name}' cannot be deleted"))),
    }
}

/// Whether a cell of a cube of group rights (`}CubeSecurity`,
/// `}ProcessSecurity`, `}ElementSecurity_<dim>`) is the right of one of the
/// built-in groups (`ADMIN`, `DataAdmin`, `SecurityAdmin`,
/// `OperationsAdmin`): their rights are fixed, and such a cell takes no
/// value, not even from an administrator, as on the reference server.
pub fn fixed_group_right(model: &Model, cube: &str, coords: &[ElementId]) -> bool {
    if !is_group_rights_cube(cube) {
        return false;
    }
    let (Ok(groups), Some(&g)) = (model.dimension(GROUPS), coords.last()) else { return false };
    groups.element(g).is_some() && is_builtin_group(groups.element_name(g))
}

/// Whether a cube holds groups' rights on objects or elements, a right a
/// cell (see `fixed_group_right`).
pub fn is_group_rights_cube(cube: &str) -> bool {
    crate::name::with_key(cube, |k| {
        [CUBE_SECURITY, PROCESS_SECURITY].iter().any(|c| crate::name::names_equal(k, c))
            || crate::name::with_key(ELEMENT_SECURITY_PREFIX, |p| k.starts_with(p))
    })
}

/// Access rights, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    None,
    Read,
    Write,
    Reserve,
    Lock,
    Admin,
}

impl Level {
    pub fn parse(s: &str) -> Level {
        match s.trim().to_ascii_uppercase().as_str() {
            "READ" => Level::Read,
            "WRITE" => Level::Write,
            "RESERVE" => Level::Reserve,
            "LOCK" => Level::Lock,
            "ADMIN" => Level::Admin,
            _ => Level::None,
        }
    }

    /// The level's name as `parse` reads it; `None` for no right.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Level::None => None,
            Level::Read => Some("READ"),
            Level::Write => Some("WRITE"),
            Level::Reserve => Some("RESERVE"),
            Level::Lock => Some("LOCK"),
            Level::Admin => Some("ADMIN"),
        }
    }

    pub fn can_read(self) -> bool {
        self >= Level::Read
    }

    pub fn can_write(self) -> bool {
        self >= Level::Write
    }

    /// Whether the object may be locked (the lock action).
    pub fn can_lock(self) -> bool {
        self >= Level::Lock
    }
}

/// A user's account data (passwords are stored as hashes only).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UserInfo {
    pub name: String,
    pub friendly_name: String,
    pub enabled: bool,
    /// PHC string (Argon2); `None` for users authenticated externally.
    #[serde(deserialize_with = "crate::stored::required")]
    pub password_hash: Option<String>,
    /// Tokens applications sign in with as this user (see [`ApiToken`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<ApiToken>,
    /// When the password was last set (milliseconds since the Unix epoch;
    /// `Security.PasswordMaxAgeDays`).
    #[serde(deserialize_with = "crate::stored::required")]
    pub password_set_ms: Option<u64>,
    /// Hashes of the passwords before the current one, newest first: as
    /// many as `Security.PasswordHistory` asked for when the password was
    /// last set (none without it).
    pub earlier_passwords: Vec<String>,
    /// When the account was last in use (milliseconds since the Unix
    /// epoch): its last sign-in (noted at most once a day), its password
    /// last set, or when it was made or enabled again, whichever came last
    /// (`Security.MaxInactiveDays`).
    pub last_active_ms: u64,
}

impl UserInfo {
    /// Whether `password` is the current password or one of the `earlier`
    /// before it (`Security.PasswordHistory`), `verify` checking a
    /// password against a hash.
    pub fn had_password(&self, password: &str, earlier: usize, verify: impl Fn(&str, &str) -> bool) -> bool {
        self.password_hash.iter().chain(self.earlier_passwords.iter().take(earlier)).any(|h| verify(h, password))
    }
}

/// A token an application signs in with as a user (`Authorization: Bearer
/// <token>`). Only a hash of the token is kept; the token itself is shown
/// once, when it is made. It acts as the user does, with the user's groups
/// as they are at each request, and stops working when it expires, when it
/// is revoked, or when the user is disabled or deleted.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApiToken {
    /// Public identifier (to list and revoke the token).
    pub id: String,
    /// What the token is for, as its maker named it.
    pub name: String,
    /// Hash of the token (hex SHA-256; the token is a long random secret).
    pub hash: String,
    pub created_ms: u64,
    /// When it stops working (milliseconds since the Unix epoch).
    #[serde(deserialize_with = "crate::stored::required")]
    pub expires_ms: Option<u64>,
}

/// The identity a request runs as, with per-request caches.
#[derive(Debug)]
pub struct Principal {
    pub user: String,
    pub groups: Vec<String>,
    /// Those of `groups` that a provider's token gives with this sign-in
    /// alone: they are not among the memberships of the database.
    pub given: Vec<String>,
    /// Bypasses every check (ADMIN group, or security disabled).
    pub admin: bool,
    /// In `DataAdmin` (see `cube_rights`, `cell_security`).
    data_admin: bool,
    /// Every element is the user's: an administrator, `DataAdmin` or
    /// `SecurityAdmin` (element security does not reach them on the
    /// reference server).
    every_element: bool,
    /// Element rights per dimension (see `ElementRights`).
    elements: RefCell<HashMap<NameKey, ElementRights>>,
    /// Rights per cube, and whether its values are masked (see
    /// `masks_values`).
    cubes: RefCell<HashMap<NameKey, (Level, bool)>>,
    /// Whether the cells of a cube are the user's to read (see
    /// `reads_cells`).
    whole: RefCell<HashMap<NameKey, bool>>,
    dimensions: RefCell<HashMap<NameKey, Level>>,
    /// Rights on processes and on chores (see `ListedRights`).
    processes: RefCell<ListedRights>,
    chores: RefCell<ListedRights>,
    /// What the user sees of the hierarchies counted so far, each by its
    /// members' depths, which are made anew when it changes (see `seen_in`).
    counted: RefCell<Vec<(std::sync::Arc<Vec<u32>>, std::sync::Arc<Seen>)>>,
    /// The user's groups as elements of `}Groups`, for the `}Groups`
    /// dimension they were looked up in (by its address).
    group_ids: RefCell<Option<(usize, std::sync::Arc<[ElementId]>)>>,
    /// Who is in which group, and the cube and its version that was read
    /// from (see `memberships`).
    members: RefCell<Option<((u64, u64), std::sync::Arc<Memberships>)>>,
    /// What is known of the user's cell rights per cell security cube (by
    /// its address), between one asker and the next: a query masks cells
    /// by them, the server then marks the cellset's cells by them, a write
    /// checks its cells by them. (Taken out by the asker, put back when it
    /// is done.)
    cell_rights: RefCell<Vec<(std::sync::Arc<Cube>, Box<CellRights>)>>,
    /// The database the rights are asked in, of a cluster (see
    /// `in_database`).
    home: Option<std::sync::Arc<crate::Database>>,
    /// What was asked of it (see `work`).
    asked: work::Asked,
}

/// One user's rights on the processes or on the chores asked about, for as
/// long as the principal lives: whether a cell has a drill-through is asked
/// of every cell of a grid, and the right on the same process with it.
#[derive(Default, Debug)]
struct ListedRights {
    /// What they were read from: the security cube (its address, for a
    /// transaction's own copy; its instance) at its version, and the
    /// version of the dimension that lists the objects.
    at: Option<(usize, u64, u64, u64)>,
    levels: HashMap<NameKey, Level>,
}

/// What a cell of a security cube says.
#[derive(Debug)]
enum Said {
    /// Nothing is written there.
    Nothing,
    Text(String),
    /// It cannot be told (logged): never taken as a cell without a right.
    Failed,
}

/// Reads a cell of a security cube, and whether a rule gives it. `None`
/// where it cannot be told, which is logged: its read fails, or its rule
/// goes round in a circle or reads a cell that has no value, itself or
/// beneath a total it reads (the text it gives then is as if that cell were
/// empty).
fn read_right(model: &Model, cube: &Cube, key: &[ElementId]) -> Option<(CellValue, bool)> {
    const UNDEFINED: &str = "its rule is circular or reads a cell that has no value, itself or beneath a total";
    let (before, _) = crate::rules::undefined_read();
    let read = crate::rules::for_a_right(|| model.read_cell_ex(cube, key));
    match read {
        Err(crate::Error::Cancelled) => None,
        Err(e) => {
            tell_failed(model, cube, key, &e.to_string());
            None
        }
        Ok((CellValue::Number(n), _)) if !n.is_finite() => {
            tell_failed(model, cube, key, UNDEFINED);
            None
        }
        Ok(_) if crate::rules::undefined_read().0 != before => {
            tell_failed(model, cube, key, UNDEFINED);
            None
        }
        Ok(read) => Some(read),
    }
}

/// What many cells of a security cube say, read together: one by one after
/// that where some of them, not told which, cannot be told (what was read of
/// other nodes for the batch is remembered: run in `routed_together`).
/// `None`: the request was cancelled.
fn said_together(model: &Model, cube: &Cube, keys: &[&[ElementId]]) -> Option<Vec<Said>> {
    let (_, before) = crate::rules::undefined_read();
    let read = crate::rules::for_a_right(|| model.read_many(cube, keys));
    if matches!(read, Err(crate::Error::Cancelled)) {
        return None;
    }
    // (Counted on every thread: another's only costs the longer way.)
    if let Some(values) = read.ok().filter(|_| crate::rules::undefined_read().1 == before) {
        let all: Option<Vec<Said>> = values
            .iter()
            .map(|v| match v {
                CellValue::String(v) if v.trim().is_empty() => Some(Said::Nothing),
                CellValue::String(v) => Some(Said::Text(v.clone())),
                CellValue::Number(_) => None,
            })
            .collect();
        if all.is_some() {
            return all;
        }
    }
    Some(keys.iter().map(|k| said(model, cube, k)).collect())
}

fn said(model: &Model, cube: &Cube, key: &[ElementId]) -> Said {
    match read_right(model, cube, key) {
        None => Said::Failed,
        Some((CellValue::String(v), _)) if v.trim().is_empty() => Said::Nothing,
        Some((CellValue::String(v), _)) => Said::Text(v),
        Some((CellValue::Number(0.0), false)) => Said::Nothing,
        Some((CellValue::Number(_), _)) => {
            tell_failed(model, cube, key, "a number is no right");
            Said::Failed
        }
    }
}

/// The text of a right as it is written or as a rule gives it: `NONE` where
/// it cannot be told, `None` where there is none.
pub fn right_text(model: &Model, cube: &Cube, key: &[ElementId]) -> Option<String> {
    match said(model, cube, key) {
        Said::Nothing => None,
        Said::Text(text) => Some(text),
        Said::Failed => Some("NONE".into()),
    }
}

/// Logs that a cell of a security cube cannot be told: once a minute a
/// cube (a query asks about a million cells).
fn tell_failed(model: &Model, cube: &Cube, key: &[ElementId], why: &str) {
    use std::time::{Duration, Instant};
    static TOLD: std::sync::LazyLock<parking_lot::Mutex<HashMap<u64, Instant>>> =
        std::sync::LazyLock::new(Default::default);
    {
        let mut told = TOLD.lock();
        let now = Instant::now();
        let lately = |at: &Instant| now.duration_since(*at) < Duration::from_secs(60);
        if told.get(&cube.instance()).is_some_and(lately) {
            return;
        }
        told.retain(|_, at| lately(at));
        told.insert(cube.instance(), now);
    }
    let dims = model.cube_dimensions(cube).unwrap_or_default();
    let cell: Vec<&str> =
        dims.iter().zip(key).filter(|(d, e)| d.element(**e).is_some()).map(|(d, e)| d.element_name(*e)).collect();
    tracing::warn!(cube = cube.name(), cell = cell.join(", "), why, "a right cannot be worked out: taken as none");
}

/// Whether nothing can be told of a security cube: its rules do not
/// compile (logged).
fn untold(model: &Model, cube: &Cube) -> bool {
    let broken = model.rules_broken(cube);
    if broken {
        tell_failed(model, cube, &[], "the cube's rules do not compile");
    }
    broken
}

/// What a user sees of a hierarchy with elements hidden from them (see
/// `Principal::seen_in`).
#[derive(Default, Debug)]
pub struct Seen {
    /// The members they read, each counted once per place under parents
    /// they read (once where they read none of its parents).
    pub places: usize,
    /// How many of them each level has, down to the deepest that has one.
    pub levels: Vec<usize>,
}

/// One user's rights on the elements of one dimension, worked out as they
/// are asked for.
#[derive(Default, Debug)]
struct ElementRights {
    /// `}ElementSecurity_<dim>` (`None`: the elements are not secured).
    cube: Option<std::sync::Arc<Cube>>,
    /// The cube's data version before any of them was read.
    version: u64,
    /// Of the users: that they see themselves alone, and which one that is
    /// (see `Principal::themselves_alone`).
    own: Option<Option<ElementId>>,
    /// Elements asked about cell by cell so far.
    asked: usize,
    /// How often any was asked about (for the test).
    #[cfg(test)]
    checked: usize,
    /// Every element's level, from one pass over the security cube's stored
    /// cells (once many elements are asked about, and the cube has no
    /// rules); an element without an entry has `NONE`.
    table: Option<rustc_hash::FxHashMap<ElementId, Level>>,
    /// Levels read cell by cell: the level, and whether it is exact (a check
    /// stops at the first group that gives what it needs: then the level is
    /// only known to be at least that).
    known: rustc_hash::FxHashMap<ElementId, (Level, bool)>,
    /// Rules give the rights, and some cell of them cannot be told: read
    /// cell by cell (`rule_rights` gave none).
    one_by_one: bool,
}

/// Elements asked about cell by cell before the security cube may be read
/// in one pass instead (a listing or a set filter asks about all of them):
/// once the cells read so far come to an eighth of the rights stored.
const ELEMENT_SCAN_AFTER: usize = 64;

/// How often the elements of a hierarchy were gone through to count those a
/// user sees (see `Principal::seen_in`; counted for the tests: not for a
/// page of its elements).
#[doc(hidden)]
pub static HIERARCHIES_COUNTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Principal {
    pub fn new(user: String, groups: Vec<String>, admin: bool) -> Principal {
        let member = |g: &str| groups.iter().any(|m| m.eq_ignore_ascii_case(g));
        let data_admin = member(DATA_ADMIN);
        let every_element = admin || data_admin || member(SECURITY_ADMIN);
        Principal {
            user,
            groups,
            given: Vec::new(),
            admin,
            data_admin,
            every_element,
            elements: RefCell::new(HashMap::new()),
            cubes: RefCell::new(HashMap::new()),
            whole: RefCell::new(HashMap::new()),
            dimensions: RefCell::new(HashMap::new()),
            processes: Default::default(),
            chores: Default::default(),
            counted: RefCell::new(Vec::new()),
            group_ids: RefCell::new(None),
            members: RefCell::new(None),
            cell_rights: RefCell::new(Vec::new()),
            home: None,
            asked: Default::default(),
        }
    }

    /// The same, asked in `db`: where it is a database of a cluster, the
    /// rules of its security cubes read the cubes other nodes lead there,
    /// not this node's copy of them (which may have no cells).
    pub fn in_database(mut self, db: &crate::Database) -> Principal {
        self.home = db.is_clustered().then(|| db.shared()).flatten();
        self
    }

    /// The same, asked in the database `other` is asked in: another user's
    /// rights in a request of `other`'s.
    pub fn beside(mut self, other: &Principal) -> Principal {
        self.home = other.home.clone();
        self
    }

    /// As `routed`, for a batch of reads: what their rules read of other
    /// nodes is asked for in one round trip a cube.
    fn routed_together<R>(&self, f: impl FnOnce() -> R) -> R {
        match &self.home {
            Some(db) => db.routed(|| crate::rules::with_remote_memo(f)),
            None => f(),
        }
    }

    /// Runs reads of security cubes in the principal's database.
    fn routed<R>(&self, f: impl FnOnce() -> R) -> R {
        match &self.home {
            Some(db) => db.routed(f),
            None => f(),
        }
    }

    /// The groups of a user, from `}ClientGroups`: the user of that name,
    /// whatever the case and the spaces, and nobody by an alias. (Whoever
    /// came with a name that is another user's alias, from an identity
    /// provider or from a database whose users are trusted, was that user.)
    pub fn for_user(model: &Model, user: &str) -> Option<Principal> {
        let (id, name) = Self::found(model, user)?;
        Some(Self::member(model, name, memberships::groups_of(model, id)))
    }

    /// The same of a user among those asked about: the groups from
    /// `members`, who is in which.
    pub fn among(model: &Model, user: &str, members: &Memberships) -> Option<Principal> {
        let (id, name) = Self::found(model, user)?;
        Some(Self::member(model, name, members.groups_of(id).collect()))
    }

    /// Who is in which group, for a request that asks about many users: gone
    /// through once for each version of the memberships it finds.
    pub fn memberships(&self, model: &Model) -> std::sync::Arc<Memberships> {
        let Ok(cube) = model.cube(CLIENT_GROUPS) else { return Default::default() };
        // (Before they are read: they are as new as that at least.)
        let at = (cube.instance(), cube.read_version());
        if let Some((of, members)) = &*self.members.borrow() {
            if *of == at {
                return members.clone();
            }
        }
        let members = Memberships::of(model);
        *self.members.borrow_mut() = Some((at, members.clone()));
        members
    }

    /// The user of a name among `}Clients`, and the name as it is there.
    fn found(model: &Model, user: &str) -> Option<(ElementId, String)> {
        let clients = model.dimension(CLIENTS).ok()?;
        let uid = clients.lookup_default(user)?;
        let name = clients.element_name(uid).to_string();
        crate::name::names_equal(&name, user).then_some((uid, name))
    }

    /// A user in the groups of these ids: those the model has, in its order.
    fn member(model: &Model, name: String, mut ids: Vec<ElementId>) -> Principal {
        let mut groups = Vec::new();
        if let Ok(gdim) = model.dimension(GROUPS) {
            if let Some(gh) = gdim.default_hierarchy() {
                ids.sort_by_key(|g| gh.index_of(*g).unwrap_or(usize::MAX));
            }
            groups.extend(
                ids.into_iter().filter(|g| gdim.element(*g).is_some()).map(|g| gdim.element_name(g).to_string()),
            );
        }
        // The configured administrator is one whatever its groups, as the
        // reference server's built-in `Admin` is outside `ADMIN` (a
        // writer of `}ClientGroups` may empty `ADMIN`).
        let admin = groups.iter().any(|g| crate::name::names_equal(g, ADMIN)) || model.is_admin_user(&name);
        Principal::new(name, groups, admin)
    }

    pub fn in_group(&self, group: &str) -> bool {
        self.groups.iter().any(|g| g.eq_ignore_ascii_case(group))
    }

    /// May change the model (dimensions, cubes, rules, views...).
    pub fn can_change_model(&self) -> bool {
        self.admin || self.data_admin
    }

    /// May manage users, groups and security cubes.
    pub fn can_manage_security(&self) -> bool {
        self.admin || self.in_group(SECURITY_ADMIN)
    }

    /// Whether a cell of `cube` is a membership of `ADMIN` that the user
    /// may read but not write: a security administrator's (whatever its
    /// other groups may write), as on the reference server, where the
    /// `ADMIN` column of `}ClientGroups` is read-only to `SecurityAdmin`.
    /// (Any other writer of `}ClientGroups` writes it.)
    pub fn admin_membership_read_only(&self, model: &Model, cube: &str, coords: &[ElementId]) -> bool {
        if self.admin || !self.in_group(SECURITY_ADMIN) || !cube.eq_ignore_ascii_case(CLIENT_GROUPS) {
            return false;
        }
        let (Ok(groups), Some(&g)) = (model.dimension(GROUPS), coords.get(1)) else { return false };
        groups.element(g).is_some() && groups.element_name(g).eq_ignore_ascii_case(ADMIN)
    }

    /// May run the server: see and cancel everyone's threads and sessions,
    /// read the logs, set the loggers and the configuration that can change.
    pub fn can_operate(&self) -> bool {
        self.admin || self.in_group(OPERATIONS_ADMIN)
    }

    /// Whether a capability (`}Capabilities`, permission `EXECUTE`) is the
    /// user's: a group's `GRANT` gives it, else a group's `DENY` takes it
    /// away; with neither (or no `}Capabilities` cube) it is granted.
    pub fn capability(&self, model: &Model, feature: &str) -> bool {
        if self.admin {
            return true;
        }
        let Ok(cube) = model.cube(CAPABILITIES) else { return true };
        let (Some(f), Some(p)) = (model.control_id(FEATURES, feature), model.control_id(PERMISSIONS, "EXECUTE")) else {
            return true;
        };
        // (What cannot be told may be a `DENY`.)
        if untold(model, cube) {
            return false;
        }
        let mut denied = false;
        for &gid in self.group_ids(model).iter() {
            match self.routed(|| said(model, cube, &[f, p, gid])) {
                Said::Text(v) => match v.trim().to_ascii_uppercase().as_str() {
                    "GRANT" => return true,
                    "DENY" => denied = true,
                    _ => {}
                },
                Said::Failed => denied = true,
                Said::Nothing => {}
            }
        }
        !denied
    }

    /// The user's groups as elements of `}Groups`, looked up once.
    fn group_ids(&self, model: &Model) -> std::sync::Arc<[ElementId]> {
        let Ok(gdim) = model.dimension(GROUPS) else { return std::sync::Arc::from([]) };
        let at = std::sync::Arc::as_ptr(gdim) as usize;
        if let Some((d, ids)) = &*self.group_ids.borrow() {
            if *d == at {
                return ids.clone();
            }
        }
        let ids: std::sync::Arc<[ElementId]> = match gdim.default_hierarchy() {
            Some(gh) => self.groups.iter().filter_map(|g| gdim.try_lookup_in(gh, g)).collect(),
            None => std::sync::Arc::from([]),
        };
        *self.group_ids.borrow_mut() = Some((at, ids.clone()));
        ids
    }

    /// Highest right of the user's groups in a security cube cell row,
    /// read group by group until one gives `enough` (`Level::Admin`: the
    /// exact level).
    fn level_in(&self, model: &Model, cube: &Cube, object: ElementId, enough: Level) -> Level {
        let mut best = Level::None;
        let mut read = 0;
        for &gid in self.group_ids(model).iter() {
            read += 1;
            if let Said::Text(v) = self.routed(|| said(model, cube, &[object, gid])) {
                best = best.max(Level::parse(&v));
                if best >= enough {
                    break;
                }
            }
        }
        work::Asked::count(&self.asked.reads, read);
        best
    }

    /// Rights on a cube.
    pub fn cube_level(&self, model: &Model, cube: &str) -> Level {
        self.cube_rights(model, cube).0
    }

    /// Whether the user may read cells of a cube at all: the cube, and each
    /// of its dimensions. A cube over a dimension hidden from them is
    /// listed by its own right, and answers no query, no view and no cell,
    /// as on the reference server: any cell of it is at an element they may
    /// not know of. (Element security does not reach the administrators,
    /// nor does this.)
    pub fn reads_cells(&self, model: &Model, cube: &Cube) -> bool {
        if self.admin {
            return true;
        }
        if let Some(whole) = crate::name::with_key(cube.name(), |k| self.whole.borrow().get(k).copied()) {
            return whole;
        }
        let whole = self.cube_level(model, cube.name()).can_read()
            && (self.every_element || cube.dimensions().iter().all(|d| self.dimension_level(model, d).can_read()));
        self.whole.borrow_mut().insert(NameKey::new(cube.name()), whole);
        whole
    }

    /// Whether a cube the user lists and reads shows them no values: any
    /// cube but the security cubes, to a security administrator, whatever
    /// its other groups have on it in `}CubeSecurity` (cells shown empty
    /// and read-only, writes refused, as on the reference server).
    pub fn masks_values(&self, model: &Model, cube: &str) -> bool {
        self.cube_rights(model, cube).1
    }

    /// Whether element security leaves every element to the user: an
    /// administrator, `DataAdmin` or `SecurityAdmin`, as on the reference
    /// server (where an element right written for those groups is no
    /// right at all).
    pub fn sees_every_element(&self) -> bool {
        self.every_element
    }

    /// Whether element security may hide an element of `model` from the
    /// user: never where nothing says who sees what (no element security
    /// cube); the other users, hidden without one, are asked about by their
    /// dimension (see `restricts_dimension`). Asked
    /// of the very model the elements are asked about: a transaction's has
    /// the cube it made. (Everybody but administrators was taken to be
    /// kept from some elements, and a query that wants the first few of a
    /// set made all of it.)
    pub fn restricts_elements(&self, model: &Model) -> bool {
        !self.every_element && model.secures_elements()
    }

    /// Whether elements of one dimension may be hidden from the user: of
    /// one with element security, and of the users in any case (see
    /// `themselves_alone`).
    pub fn restricts_dimension(&self, model: &Model, dimension: &str) -> bool {
        !self.every_element && secures_elements(model, dimension)
    }

    fn cube_rights(&self, model: &Model, cube: &str) -> (Level, bool) {
        if self.admin {
            return (Level::Admin, false);
        }
        if let Some(l) = self.cubes.borrow().get(&NameKey::new(cube)) {
            return *l;
        }
        let rights = self.rights_on(model, cube);
        self.cubes.borrow_mut().insert(NameKey::new(cube), rights);
        rights
    }

    /// A cube's rights as the reference server works them out (see the
    /// module's notes), and whether its values are masked.
    fn rights_on(&self, model: &Model, cube: &str) -> (Level, bool) {
        // The user's entry in `}CubeSecurity` (`None`: there is no such cube).
        let entry = match (model.cube(CUBE_SECURITY), model.dimension(CUBES)) {
            (Ok(sec), Ok(cubes)) => Some(match cubes.lookup_default(cube) {
                Some(id) => self.level_in(model, sec, id, Level::Admin),
                None => Level::None,
            }),
            _ => None,
        };
        let security_admin = self.in_group(SECURITY_ADMIN);
        if is_security_cube(cube) {
            // Who is in which group and who may do what: the security
            // administrators', whatever else says; then, with
            // `Security.SecurityCubesByRights`, `DataAdmin` reads them (an
            // entry of another of its groups changes nothing, as on the
            // reference server) and everyone else has their entry (none
            // without `}CubeSecurity`). Without it nobody else sees them
            // (security L1).
            let level = if security_admin {
                entry.unwrap_or(Level::None).max(Level::Write)
            } else if model.security_cubes_hidden {
                Level::None
            } else if self.data_admin {
                Level::Read
            } else {
                entry.unwrap_or(Level::None)
            };
            return (level, false);
        }
        // The attributes of the users and of the groups: read-only to
        // `DataAdmin`, as who they are is not its to change, whatever an
        // entry of another of its groups gives.
        if self.data_admin && !security_admin && is_security_attribute_cube(cube) {
            return (Level::Read, false);
        }
        match entry {
            // `SecurityAdmin`: listed and read with no values, whatever its
            // other groups have on the cube (`READ`, `WRITE`), `DataAdmin`
            // among them, as on the reference server.
            Some(_) if security_admin => (Level::Read, true),
            // `DataAdmin`: every other cube, an entry of `NONE` or `READ`
            // notwithstanding.
            _ if self.data_admin => (entry.unwrap_or(Level::None).max(Level::Write), false),
            Some(e) => (e, false),
            // (No cube security: every cube is written but the control
            // cubes, read by all and written by their administrators.)
            None if cube.starts_with('}') => (Level::Read, false),
            None => (Level::Write, false),
        }
    }

    /// Rights on a process: `READ` in `}ProcessSecurity` for one of the
    /// user's groups lets it be seen and run. Without that cube, only
    /// administrators see processes (as in the reference server).
    pub fn process_level(&self, model: &Model, process: &str) -> Level {
        self.listed_level(model, &self.processes, PROCESS_SECURITY, PROCESSES, process)
    }

    /// Whether the user may read a cell: the cube and its dimensions, each
    /// element of the cell, then cell security (an administrator every cell).
    pub fn cell_access(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<(), CellDenial> {
        if self.admin {
            return Ok(());
        }
        if !self.reads_cells(model, cube) {
            return Err(CellDenial::Cube);
        }
        let dims = model.cube_dimensions(cube).map_err(|_| CellDenial::Arity)?;
        if dims.len() != coords.len() {
            return Err(CellDenial::Arity);
        }
        if let Some(at) =
            dims.iter().zip(coords).position(|(d, &e)| !self.element_allows(model, d.name(), e, Level::Read))
        {
            return Err(CellDenial::Element(at));
        }
        match self.cell_level(model, cube, coords) {
            Some(l) if !l.can_read() => Err(CellDenial::Cell),
            _ => Ok(()),
        }
    }

    /// Cell security on a cell: the most permissive level the user's groups
    /// have in `}CellSecurity_<cube>` (whose dimensions are some of the
    /// cube's, then `}Groups`), or `None` when no group has one (no
    /// restriction). Entries apply to exactly their cells (an entry on a
    /// consolidation does not reach its children).
    pub fn cell_level(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Option<Level> {
        self.cell_security(model, cube)?.level(coords)
    }

    /// Cell security on a cube for this user, worked out once for many
    /// cells (see `cell_level`): `None` when it restricts no cell (an
    /// administrator, a control cube, no `}CellSecurity_<cube>`). Asked per
    /// cell, the security cube's name was put together and looked up, its
    /// dimensions matched to the cube's by name and the groups looked up,
    /// for every cell: 90 ms for a million cells without a security cube,
    /// 0.5 s with one.
    ///
    /// What it learns is kept with the principal when it is dropped, for
    /// the next asker of the request.
    pub fn cell_security<'m>(&'m self, model: &'m Model, cube: &Cube) -> Option<CellSecurity<'m>> {
        // (Cell security does not reach `DataAdmin` on the reference
        // server, its own entries included.)
        if self.admin || self.data_admin || cube.is_control() {
            return None;
        }
        let sec = model.cube(&format!("{CELL_SECURITY_PREFIX}{}", cube.name())).ok()?.clone();
        let sdims = sec.dimensions();
        let (last, picked) = sdims.split_last()?;
        if !names_equal(last, GROUPS) {
            return None;
        }
        let positions = picked.iter().map(|d| cube.dimension_position(d)).collect::<Option<Vec<usize>>>()?;
        // (The user's groups as elements: looked up once a request.)
        let groups = self.group_ids(model);
        let version = sec.read_version();
        let kept = {
            let mut all = self.cell_rights.borrow_mut();
            all.iter()
                .position(|(k, r)| std::sync::Arc::ptr_eq(k, &sec) && r.version == version)
                .map(|i| all.swap_remove(i).1)
        };
        let rights = kept.unwrap_or_else(|| {
            let untold = untold(model, &sec);
            let stored = !untold && !model.calculates(&sec);
            Box::new(CellRights {
                version,
                stored,
                untold,
                table: if stored { shared_table(&sec, version, &groups) } else { None },
                asked: 0,
                seen: Default::default(),
                last: None,
                key: Vec::new(),
            })
        });
        Some(CellSecurity { principal: self, model, sec, positions, groups, rights: RefCell::new(Some(rights)) })
    }

    /// The security overlay of a cube for this user, resolved once for many
    /// cells: a cell is locked against this user's writes by a non-zero
    /// value in `}SecurityOverlayGlobal_<cube>` at exactly that cell (its
    /// dimensions are some of the cube's, then `}SecurityOverlay`). `None`
    /// when it locks nothing (no overlay cube, or an administrator:
    /// administrators are not held back, as on the reference server).
    pub fn overlay<'m>(&'m self, model: &'m Model, cube: &Cube) -> Option<Overlay<'m>> {
        if self.admin {
            return None;
        }
        let ov = model.cube(&format!("{OVERLAY_PREFIX}{}", cube.name())).ok()?;
        let (last, picked) = ov.dimensions().split_last()?;
        let odim = model.dimension(last).ok()?;
        let data = odim.lookup_default(OVERLAY_ELEMENT)?;
        let positions = picked.iter().map(|d| cube.dimension_position(d)).collect::<Option<Vec<usize>>>()?;
        Some(Overlay { principal: self, model, cube: ov, positions, data, untold: untold(model, ov) })
    }

    /// Rights on a chore (`}ChoreSecurity`, like processes).
    pub fn chore_level(&self, model: &Model, chore: &str) -> Level {
        self.listed_level(model, &self.chores, CHORE_SECURITY, CHORES, chore)
    }

    /// Rights on an object listed in a control dimension and governed by a
    /// security cube that, while missing, grants nothing; read once and
    /// `known` from then on.
    fn listed_level(
        &self,
        model: &Model,
        known: &RefCell<ListedRights>,
        security: &str,
        list: &str,
        object: &str,
    ) -> Level {
        if self.admin {
            return Level::Admin;
        }
        let (Ok(sec), Ok(dim)) = (model.cube(security), model.dimension(list)) else { return Level::None };
        let at = Some((std::sync::Arc::as_ptr(sec) as usize, sec.instance(), sec.read_version(), dim.version()));
        let mut known = known.borrow_mut();
        if known.at != at {
            *known = ListedRights { at, levels: HashMap::new() };
        }
        if let Some(level) = crate::name::with_key(object, |k| known.levels.get(k).copied()) {
            return level;
        }
        let level = match dim.lookup_default(object) {
            Some(id) => self.level_in(model, sec, id, Level::Admin),
            None => Level::None,
        };
        known.levels.insert(NameKey::new(object), level);
        level
    }

    /// Rights on a dimension. A dimension of attributes
    /// (`}ElementAttributes_<dim>`), which no right can be written for, is
    /// hidden with the dimension its elements are the attributes of.
    pub fn dimension_level(&self, model: &Model, dim: &str) -> Level {
        if self.admin {
            return Level::Admin;
        }
        if let Some(l) = crate::name::with_key(dim, |k| self.dimensions.borrow().get(k).copied()) {
            return l;
        }
        let level = match (model.cube(DIMENSION_SECURITY), model.dimension(DIMENSIONS)) {
            (Ok(sec), Ok(dims)) => match dims.lookup_default(dim) {
                Some(id) => self.level_in(model, sec, id, Level::Admin),
                None if dim.starts_with('}') => match crate::cube::is_attribute_object_name(dim) {
                    true if !self.every_element
                        && !self.dimension_level(model, &dim[crate::cube::ATTRIBUTES_PREFIX.len()..]).can_read() =>
                    {
                        Level::None
                    }
                    _ => Level::Read,
                },
                None => Level::None,
            },
            _ => Level::Write,
        };
        self.dimensions.borrow_mut().insert(NameKey::new(dim), level);
        level
    }

    /// The counts of a hierarchy as the user sees it: none of a dimension
    /// they may not read, without the elements hidden from them elsewhere.
    /// `None`: nothing of it is hidden (nor is anything counted then).
    /// Counted once a request, from the rights as they are read for a
    /// listing of the elements.
    pub fn seen_in(&self, model: &Model, d: &Dimension, h: &Hierarchy) -> Option<std::sync::Arc<Seen>> {
        if self.every_element {
            return None;
        }
        if !self.dimension_level(model, d.name()).can_read() {
            return Some(Default::default());
        }
        if !secures_elements(model, d.name()) {
            return None;
        }
        let depths = h.depth_table();
        if let Some((_, seen)) = self.counted.borrow().iter().find(|(k, _)| std::sync::Arc::ptr_eq(k, &depths)) {
            return Some(seen.clone());
        }
        HIERARCHIES_COUNTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // (A hierarchy as a kept cellset has it: each element as the one of
        // its name now.)
        let now = model.dimension(d.name()).ok().filter(|now| now.version() != d.version());
        let readable: rustc_hash::FxHashSet<ElementId> = match self.themselves_alone(model, d.name()) {
            Some(own) if now.is_none() => own.filter(|e| h.index_of(*e).is_some()).into_iter().collect(),
            _ => h
                .members()
                .filter(|&e| {
                    let id = now.map_or(Some(e), |now| d.element_in(e, now));
                    id.is_some_and(|id| self.element_allows(model, d.name(), id, Level::Read))
                })
                .collect(),
        };
        let mut levels = Vec::new();
        for e in &readable {
            let Some(at) = depths.get(*e as usize).filter(|at| **at != u32::MAX).map(|at| *at as usize) else {
                continue;
            };
            if levels.len() <= at {
                levels.resize(at + 1, 0);
            }
            levels[at] += 1;
        }
        let seen = std::sync::Arc::new(Seen { places: h.places_among(&readable), levels });
        self.counted.borrow_mut().push((depths, seen.clone()));
        Some(seen)
    }

    /// Of the dimension of the users, while no element security is made for
    /// it: the user, the one element an ordinary user sees of it (`None`
    /// within: they are none of the users there). `None` for any other
    /// dimension, and for whoever sees every element.
    fn themselves_alone(&self, model: &Model, dim: &str) -> Option<Option<ElementId>> {
        if self.every_element || !names_equal(dim, CLIENTS) {
            return None;
        }
        if model.cube(&format!("{ELEMENT_SECURITY_PREFIX}{dim}")).is_ok() {
            return None;
        }
        // (Not another user of whom their name is an alias.)
        let clients = model.dimension(CLIENTS).ok()?;
        Some(clients.lookup_default(&self.user).filter(|e| names_equal(clients.element_name(*e), &self.user)))
    }

    /// The first element of a hierarchy the user sees, a root before any
    /// other: what stands for a dimension a query does not name. (Of the
    /// users it is themselves: they are not gone through for it.)
    pub fn first_seen(&self, model: &Model, d: &Dimension, h: &Hierarchy) -> Option<ElementId> {
        if let Some(own) = self.themselves_alone(model, d.name()) {
            return own.filter(|e| h.index_of(*e).is_some());
        }
        let seen = |e: &ElementId| self.element_allows(model, d.name(), *e, Level::Read);
        h.roots().find(seen).or_else(|| h.members().find(seen))
    }

    /// Whether the user finds a dimension over REST: one they may read, but
    /// not that of the groups, nor their attributes, as on the reference
    /// server, where only its queries name the groups to everybody. (No
    /// element security is made for them: its cube would be over
    /// `}Groups` twice.)
    pub fn finds_dimension(&self, model: &Model, dim: &str) -> bool {
        let of = match crate::cube::is_attribute_object_name(dim) {
            true => &dim[crate::cube::ATTRIBUTES_PREFIX.len()..],
            false => dim,
        };
        self.dimension_level(model, dim).can_read() && (self.every_element || !names_equal(of, GROUPS))
    }

    /// Rights on an element of a dimension (shared by its hierarchies).
    pub fn element_level(&self, model: &Model, dim: &str, element: ElementId) -> Level {
        self.element_rights(model, dim, element, Level::Admin)
    }

    /// Whether the user may lock an element. A security administrator sees
    /// every element, but is given the right to lock one as anyone is.
    pub fn may_lock_element(&self, model: &Model, dim: &str, element: ElementId) -> bool {
        if !self.every_element || self.can_change_model() {
            return self.element_level(model, dim, element).can_lock();
        }
        model
            .cube(&format!("{ELEMENT_SECURITY_PREFIX}{dim}"))
            .is_ok_and(|c| self.level_in(model, c, element, Level::Lock).can_lock())
    }

    /// Whether the user has at least `need` on an element: the groups are
    /// read only until one gives it.
    pub fn element_allows(&self, model: &Model, dim: &str, element: ElementId, need: Level) -> bool {
        self.element_rights(model, dim, element, need) >= need
    }

    /// The element security cube of a dimension as the user's rights on its
    /// elements are read from it, and its data version before the first of
    /// them was read: they are as new as that at least, whatever was
    /// written since (`None`: the elements are not secured).
    pub fn element_security(&self, model: &Model, dim: &str) -> Option<(std::sync::Arc<Cube>, u64)> {
        let mut all = self.elements.borrow_mut();
        let rights = self.rights_of(&mut all, model, dim);
        rights.cube.clone().map(|c| (c, rights.version))
    }

    /// An element's level, exact or (when `enough` is lower than
    /// `Level::Admin`) at least `enough` when the user has that much.
    fn element_rights(&self, model: &Model, dim: &str, element: ElementId, enough: Level) -> Level {
        if self.every_element {
            return Level::Admin;
        }
        work::Asked::count(&self.asked.elements, 1);
        let mut all = self.elements.borrow_mut();
        let rights = self.rights_of(&mut all, model, dim);
        #[cfg(test)]
        {
            rights.checked += 1;
        }
        let Some(cube) = rights.cube.clone() else {
            return match rights.own {
                Some(own) if own != Some(element) => Level::None,
                _ => Level::Write,
            };
        };
        if let Some(table) = &rights.table {
            return table.get(&element).copied().unwrap_or(Level::None);
        }
        match rights.known.get(&element) {
            Some((l, true)) => return *l,
            Some((l, false)) if *l >= enough => return *l,
            _ => {}
        }
        rights.asked += 1;
        let read = rights.asked.saturating_mul(self.groups.len().max(1));
        let elements = model.dimension(dim).map_or(usize::MAX, |d| d.id_capacity());
        if rights.asked > ELEMENT_SCAN_AFTER
            && !rights.one_by_one
            && read.saturating_mul(8) >= elements
            && model.calculates(&cube)
        {
            // Rights given by rules: every element's, read in batches a group
            // at a time (an element out once a group gives it ADMIN).
            let groups = self.group_ids(model);
            if let Some(table) = self.routed_together(|| rule_rights(model, &cube, &groups)) {
                let level = table.get(&element).copied().unwrap_or(Level::None);
                rights.table = Some(table);
                rights.known = Default::default();
                return level;
            }
            rights.one_by_one = true;
        }
        if rights.asked > ELEMENT_SCAN_AFTER
            && read.saturating_mul(8) >= cube.stored_cells().1
            && !model.calculates(&cube)
        {
            // Many elements asked about: every element's level from one
            // pass over the stored rights (only the user's groups count).
            let groups: rustc_hash::FxHashSet<ElementId> = self.group_ids(model).iter().copied().collect();
            let mut table: rustc_hash::FxHashMap<ElementId, Level> = rustc_hash::FxHashMap::default();
            cube.with_store(|store| {
                store.for_each_text(|k, v| {
                    if k.len() == 2 && groups.contains(&k[1]) {
                        let l = Level::parse(v);
                        let e = table.entry(k[0]).or_insert(Level::None);
                        *e = (*e).max(l);
                    }
                });
            });
            let level = table.get(&element).copied().unwrap_or(Level::None);
            rights.table = Some(table);
            rights.known = Default::default();
            return level;
        }
        let level = self.level_in(model, &cube, element, enough);
        rights.known.insert(element, (level, enough == Level::Admin || level < enough));
        level
    }

    /// What is known of the user's rights on the elements of a dimension.
    fn rights_of<'a>(
        &self,
        all: &'a mut HashMap<NameKey, ElementRights>,
        model: &Model,
        dim: &str,
    ) -> &'a mut ElementRights {
        match crate::name::with_key(dim, |k| all.contains_key(k)) {
            true => crate::name::with_key(dim, |k| all.get_mut(k).expect("present")),
            false => {
                let cube = model.cube(&format!("{ELEMENT_SECURITY_PREFIX}{dim}")).ok().cloned();
                let version = cube.as_ref().map_or(0, |c| c.data_version());
                let own = self.themselves_alone(model, dim);
                all.entry(NameKey::new(dim)).or_insert(ElementRights { cube, version, own, ..Default::default() })
            }
        }
    }
}

/// Every element's level in an element security cube whose rights rules
/// give, for some groups: the groups no statement names from the stored
/// rights in one pass, the others read in batches, a group at a time.
/// (Where some of a batch cannot be told, which it does not say, each of
/// its rights is asked by itself.)
fn rule_rights(model: &Model, cube: &Cube, groups: &[ElementId]) -> Option<rustc_hash::FxHashMap<ElementId, Level>> {
    let dims = model.cube_dims(cube).ok()?;
    let d = dims.first()?;
    let ruled: Option<Vec<ElementId>> =
        model.compiled_rules(cube).and_then(|c| c.as_ref().as_ref().ok().and_then(|c| c.area_elements(1)));
    let (calculated, stored): (Vec<ElementId>, Vec<ElementId>) = match &ruled {
        Some(named) => groups.iter().partition(|g| named.binary_search(g).is_ok()),
        None => (groups.to_vec(), Vec::new()),
    };
    let mut table: rustc_hash::FxHashMap<ElementId, Level> = rustc_hash::FxHashMap::default();
    if !stored.is_empty() {
        let stored: rustc_hash::FxHashSet<ElementId> = stored.into_iter().collect();
        cube.with_store(|store| {
            store.for_each_text(|k, v| {
                if k.len() == 2 && stored.contains(&k[1]) {
                    let at = table.entry(k[0]).or_insert(Level::None);
                    *at = (*at).max(Level::parse(v));
                }
            });
        });
    }
    let mut open: Vec<ElementId> = (0..d.id_capacity() as ElementId)
        .filter(|e| d.element(*e).is_some() && table.get(e).is_none_or(|l| *l < Level::Admin))
        .collect();
    for &g in &calculated {
        for part in open.chunks(1 << 16) {
            let keys: Vec<[ElementId; 2]> = part.iter().map(|e| [*e, g]).collect();
            let refs: Vec<&[ElementId]> = keys.iter().map(|k| k.as_slice()).collect();
            for (e, said) in part.iter().zip(said_together(model, cube, &refs)?) {
                if let Said::Text(v) = said {
                    let l = Level::parse(&v);
                    let at = table.entry(*e).or_insert(Level::None);
                    *at = (*at).max(l);
                }
            }
        }
        open.retain(|e| table.get(e).is_none_or(|l| *l < Level::Admin));
        if open.is_empty() {
            break;
        }
    }
    Some(table)
}

/// What is known of one user's rights in one cell security cube.
#[derive(Debug)]
struct CellRights {
    /// The security cube's version this was read at.
    version: u64,
    /// The security cube has no rules: its rights are its stored cells.
    stored: bool,
    /// The security cube has rules that do not compile: every cell is
    /// `NONE`.
    untold: bool,
    /// Every entry of the user's groups, from one pass over the stored
    /// rights (once many cells are asked about; shared between requests).
    table: Option<std::sync::Arc<RightsTable>>,
    /// Cells asked about one by one so far.
    asked: usize,
    /// Levels read cell by cell: the level, and whether it is exact (a
    /// check stops at the first group that gives what it needs: then the
    /// level is only known to be at least that).
    seen: rustc_hash::FxHashMap<Box<[ElementId]>, (Option<Level>, bool)>,
    /// The entry asked about last and its level (exact): the cells of a
    /// grid come a row at a time, and a row is often one entry.
    last: Option<(Box<[ElementId]>, Option<Level>)>,
    /// The entry being asked about (kept for its allocation).
    key: Vec<ElementId>,
}

/// The entries of some groups in a cell security cube without rules: the
/// most permissive level at each combination of elements that has one.
#[derive(Debug, Default)]
pub struct RightsTable {
    levels: rustc_hash::FxHashMap<Box<[ElementId]>, Level>,
    /// Per dimension of the security cube (but `}Groups`), the elements
    /// some entry is at, as bits by element id: a cell with an element at
    /// none has no entry, which is most cells of most cubes.
    present: Vec<crate::rules::IdBits>,
    /// The lowest level any entry gives.
    lowest: Option<Level>,
}

impl RightsTable {
    fn read(sec: &Cube, groups: &[ElementId]) -> RightsTable {
        let picked = sec.dimensions().len().saturating_sub(1);
        let mut table = RightsTable { present: vec![Default::default(); picked], ..Default::default() };
        sec.with_store(|store| {
            store.for_each_text(|k, v| {
                if k.len() != picked + 1 || !groups.contains(&k[picked]) || v.trim().is_empty() {
                    return;
                }
                let level = Level::parse(v);
                match table.levels.get_mut(&k[..picked]) {
                    Some(at) => *at = (*at).max(level),
                    None => {
                        table.levels.insert(k[..picked].into(), level);
                    }
                }
            });
        });
        for (key, level) in &table.levels {
            table.lowest = Some(table.lowest.map_or(*level, |l| l.min(*level)));
            for (bits, &e) in table.present.iter_mut().zip(key.iter()) {
                bits.insert(e);
            }
        }
        table
    }

    /// Whether the cell at `coords` may have an entry: an entry is at each
    /// of its elements at the security cube's dimensions (`positions`).
    #[inline]
    fn may_hold(&self, positions: &[usize], coords: &[ElementId]) -> bool {
        self.present.iter().zip(positions).all(|(bits, p)| coords.get(*p).is_some_and(|e| bits.holds(*e)))
    }

    /// The level at an entry (`None`: there is none).
    #[inline]
    fn level(&self, key: &[ElementId]) -> Option<Level> {
        self.levels.get(key).copied()
    }
}

/// Tables read lately, for the requests that come next (most requests of a
/// user ask about the same security cube, unchanged): by the security
/// cube (held weakly: its address is its own while it is kept here), its
/// version and the groups.
type SharedTables = Vec<(std::sync::Weak<Cube>, u64, std::sync::Arc<[ElementId]>, std::sync::Arc<RightsTable>)>;
static TABLES: parking_lot::Mutex<SharedTables> = parking_lot::Mutex::new(Vec::new());

/// The most tables kept, and the most entries of a table that is.
const TABLES_KEPT: usize = 32;
const TABLE_ENTRIES_KEPT: usize = 1 << 20;

fn shared_table(sec: &std::sync::Arc<Cube>, version: u64, groups: &[ElementId]) -> Option<std::sync::Arc<RightsTable>> {
    let at = std::sync::Arc::as_ptr(sec);
    let tables = TABLES.lock();
    tables.iter().find(|(k, v, g, _)| k.as_ptr() == at && *v == version && **g == *groups).map(|t| t.3.clone())
}

fn share_table(
    sec: &std::sync::Arc<Cube>,
    version: u64,
    groups: &std::sync::Arc<[ElementId]>,
    table: &std::sync::Arc<RightsTable>,
) {
    // (A private copy's rights, a transaction's or a sandbox's, are its
    // own: nobody else asks about them. Nor is a table kept that is not
    // the cube's of now, as `version` was: one written meanwhile may be in
    // it, and keeping it would throw out the tables of the cube as it is.)
    if table.levels.len() > TABLE_ENTRIES_KEPT
        || sec.is_private()
        || version != sec.data_version()
        || version != sec.read_version()
    {
        return;
    }
    let at = std::sync::Arc::as_ptr(sec);
    let mut tables = TABLES.lock();
    // (Another version of the cube replaces what is kept of it; what is
    // kept of a cube that is gone goes.)
    tables.retain(|(k, v, g, _)| k.strong_count() > 0 && !(k.as_ptr() == at && (*v != version || **g == **groups)));
    if tables.len() >= TABLES_KEPT {
        tables.remove(0);
    }
    tables.push((std::sync::Arc::downgrade(sec), version, groups.clone(), table.clone()));
}

/// Cells asked about one by one before the security cube's stored rights
/// may be read in one pass instead: once the cells read so far come to an
/// eighth of the rights stored.
const CELL_SCAN_AFTER: usize = 64;

/// A security cube of at most this many stored rights is read in one pass
/// when first asked whether it hides anything (it usually hides nothing
/// from the user, and a query then need not ask about each cell).
const CELL_SCAN_AT_ONCE: usize = 1 << 16;

/// A user's cell security on one cube, resolved once (see
/// `Principal::cell_security`). The level of a cell depends on its
/// elements at the security cube's dimensions only: it is worked out once
/// per combination of those.
pub struct CellSecurity<'m> {
    principal: &'m Principal,
    model: &'m Model,
    sec: std::sync::Arc<Cube>,
    /// The cube's positions of the security cube's dimensions but the last.
    positions: Vec<usize>,
    /// The user's groups, as elements of `}Groups`.
    groups: std::sync::Arc<[ElementId]>,
    /// (Always there until dropped.)
    rights: RefCell<Option<Box<CellRights>>>,
}

impl Drop for CellSecurity<'_> {
    fn drop(&mut self) {
        // What was learnt, for the request's next asker.
        let Some(rights) = self.rights.get_mut().take() else { return };
        if let Ok(mut all) = self.principal.cell_rights.try_borrow_mut() {
            all.retain(|(k, _)| !std::sync::Arc::ptr_eq(k, &self.sec));
            all.push((self.sec.clone(), rights));
        }
    }
}

impl CellSecurity<'_> {
    /// The most permissive level the user's groups have at a cell, or
    /// `None` when no group has one (no restriction).
    pub fn level(&self, coords: &[ElementId]) -> Option<Level> {
        self.ask(coords, Level::Admin)
    }

    /// Whether the user's groups give `need` at a cell, or nothing at all
    /// (no restriction). Read group by group until one gives that much: a
    /// user of many groups is usually let through by the first.
    pub fn allows(&self, coords: &[ElementId], need: Level) -> bool {
        self.ask(coords, need).is_none_or(|l| l >= need)
    }

    /// Whether any cell may be below `need` for the user. Where the stored
    /// rights are few they are read to tell (see `CELL_SCAN_AT_ONCE`).
    pub fn restricts(&self, need: Level) -> bool {
        let mut slot = self.rights.borrow_mut();
        let rights = slot.as_mut().expect("rights");
        if rights.table.is_none() && rights.stored && self.sec.stored_cells().1 <= CELL_SCAN_AT_ONCE {
            self.read_table(rights);
        }
        match &rights.table {
            Some(table) => table.lowest.is_some_and(|l| l < need),
            None => true,
        }
    }

    /// Whether a right at a cell may take a round trip to another node: many
    /// are better asked for together (see `read_ahead`).
    pub fn asks_elsewhere(&self) -> bool {
        let slot = self.rights.borrow();
        let rights = slot.as_ref().expect("rights");
        self.principal.home.is_some() && !rights.stored && !rights.untold && !self.groups.is_empty()
    }

    /// Works out the rights at many cells together, before each is asked
    /// about, where rules give them on a cluster: one that reads a cube
    /// another node leads was a round trip a cell.
    pub fn read_ahead<'k>(&self, cells: impl Iterator<Item = &'k [ElementId]>) {
        if !self.asks_elsewhere() {
            return;
        }
        let mut slot = self.rights.borrow_mut();
        let rights = &mut **slot.as_mut().expect("rights");
        let picked = self.positions.len();
        let mut keys: rustc_hash::FxHashSet<Box<[ElementId]>> = Default::default();
        for cell in cells {
            let key: Option<Box<[ElementId]>> = self.positions.iter().map(|p| cell.get(*p).copied()).collect();
            keys.extend(key.filter(|k| !rights.seen.contains_key(k)));
        }
        let keys: Vec<Box<[ElementId]>> = keys.into_iter().collect();
        for part in keys.chunks(((1 << 16) / self.groups.len()).max(1)) {
            let asked: Vec<Vec<ElementId>> =
                part.iter().flat_map(|k| self.groups.iter().map(move |g| [k, &[*g][..]].concat())).collect();
            debug_assert!(asked.iter().all(|k| k.len() == picked + 1));
            let refs: Vec<&[ElementId]> = asked.iter().map(Vec::as_slice).collect();
            let Some(all) = self.principal.routed_together(|| said_together(self.model, &self.sec, &refs)) else {
                return;
            };
            for (key, all) in part.iter().zip(all.chunks(self.groups.len())) {
                // (One that cannot be told is none: see `ask_key`.)
                let level = all.iter().filter_map(|said| match said {
                    Said::Nothing => None,
                    Said::Text(v) => Some(Level::parse(v)),
                    Said::Failed => Some(Level::None),
                });
                rights.seen.insert(key.clone(), (level.max(), true));
            }
        }
    }

    fn read_table(&self, rights: &mut CellRights) {
        let table = std::sync::Arc::new(RightsTable::read(&self.sec, &self.groups));
        share_table(&self.sec, rights.version, &self.groups, &table);
        rights.table = Some(table);
        rights.seen = Default::default();
        rights.last = None;
    }

    /// The level at a cell: exact, or (when `enough` is lower than
    /// `Level::Admin`) at least `enough` when the user has that much.
    fn ask(&self, coords: &[ElementId], enough: Level) -> Option<Level> {
        let mut slot = self.rights.borrow_mut();
        let rights = &mut **slot.as_mut().expect("rights");
        // (Most cells of most cubes have no entry: told from the cell's
        // elements alone, before anything is put together.)
        if rights.table.as_ref().is_some_and(|t| !t.may_hold(&self.positions, coords)) {
            return None;
        }
        let mut key = std::mem::take(&mut rights.key);
        key.clear();
        for p in &self.positions {
            match coords.get(*p) {
                Some(e) => key.push(*e),
                None => {
                    rights.key = key;
                    return None;
                }
            }
        }
        let level = self.ask_key(rights, &mut key, enough);
        rights.key = key;
        level
    }

    fn ask_key(&self, rights: &mut CellRights, key: &mut Vec<ElementId>, enough: Level) -> Option<Level> {
        if rights.untold {
            return Some(Level::None);
        }
        if let Some(table) = &rights.table {
            return table.level(key);
        }
        if let Some((last, level)) = &rights.last {
            if **last == **key {
                return *level;
            }
        }
        match rights.seen.get(key.as_slice()) {
            Some((l, true)) => return *l,
            Some((Some(l), false)) if *l >= enough => return Some(*l),
            _ => {}
        }
        rights.asked += 1;
        // Many cells asked about: every entry of the user's groups from one
        // pass over the stored rights.
        if rights.stored
            && rights.asked > CELL_SCAN_AFTER
            && rights.asked.saturating_mul(self.groups.len().max(1)).saturating_mul(8) >= self.sec.stored_cells().1
        {
            self.read_table(rights);
            return rights.table.as_ref().and_then(|t| t.level(key));
        }
        let picked = key.len();
        let mut best: Option<Level> = None;
        let mut exact = true;
        key.push(0);
        for (i, g) in self.groups.iter().enumerate() {
            key[picked] = *g;
            // (A right that cannot be told is none: taken as no entry, it
            // left the cell open.)
            let l = match self.principal.routed(|| said(self.model, &self.sec, key)) {
                Said::Nothing => continue,
                Said::Text(v) => Level::parse(&v),
                Said::Failed => Level::None,
            };
            best = Some(best.map_or(l, |b| b.max(l)));
            // (Nothing gives more, or nothing more is asked.)
            if l >= enough {
                exact = l == Level::Admin || i + 1 == self.groups.len();
                break;
            }
        }
        key.truncate(picked);
        rights.seen.insert(key.as_slice().into(), (best, exact));
        if exact {
            rights.last = Some((key.as_slice().into(), best));
        }
        best
    }
}

/// A cube's security overlay, resolved once (see `Principal::overlay`).
pub struct Overlay<'m> {
    principal: &'m Principal,
    model: &'m Model,
    cube: &'m std::sync::Arc<Cube>,
    positions: Vec<usize>,
    data: ElementId,
    /// The overlay's rules do not compile: every cell is locked.
    untold: bool,
}

impl Overlay<'_> {
    /// Whether the overlay locks a cell (a non-zero value at exactly it, or
    /// one that cannot be told).
    pub fn locked(&self, coords: &[ElementId]) -> bool {
        if self.untold {
            return true;
        }
        let mut key: Vec<ElementId> = Vec::with_capacity(self.positions.len() + 1);
        for p in &self.positions {
            let Some(e) = coords.get(*p) else { return false };
            key.push(*e);
        }
        key.push(self.data);
        match self.principal.routed(|| read_right(self.model, self.cube, &key)) {
            Some((CellValue::Number(n), _)) => n != 0.0,
            Some((CellValue::String(s), _)) => !s.trim().is_empty() && s.trim() != "0",
            None => true,
        }
    }
}

/// Why a user may not read a cell (see [`Principal::cell_access`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellDenial {
    /// The cube.
    Cube,
    /// The cell names as many elements as the cube has dimensions.
    Arity,
    /// The element at that place of the cell.
    Element(usize),
    /// Cell security.
    Cell,
}

/// MDX member filter enforcing element security.
pub struct ElementFilter<'a> {
    model: &'a Model,
    principal: &'a Principal,
    /// The user's cell security per cube asked about (by the cube's
    /// address), worked out once.
    cells: RefCell<Vec<(usize, Option<CellSecurity<'a>>)>>,
    /// Whether cells of a cube asked about may be hidden (by its address).
    hides: RefCell<Vec<(usize, bool)>>,
    /// The thread the filter was made on (see `this_thread`), checked on
    /// every call.
    owner: usize,
}

/// What tells the running thread from every other that is alive: where
/// its own copy of a thread-local lies (a load; the thread's id is a
/// shared count taken and given back).
#[inline]
fn this_thread() -> usize {
    thread_local! {
        static HERE: u8 = const { 0 };
    }
    HERE.with(|here| std::ptr::from_ref(here) as usize)
}

impl<'a> ElementFilter<'a> {
    pub fn new(model: &'a Model, principal: &'a Principal) -> Self {
        ElementFilter {
            model,
            principal,
            cells: RefCell::new(Vec::new()),
            hides: RefCell::new(Vec::new()),
            owner: this_thread(),
        }
    }

    /// Asks the user's cell security on `cube` (`None`: no cell is restricted).
    fn cell_security<R>(&self, cube: &Cube, ask: impl FnOnce(Option<&CellSecurity<'a>>) -> R) -> R {
        self.on_its_thread_when_asked();
        let key = std::ptr::from_ref(cube) as usize;
        let mut cells = self.cells.borrow_mut();
        let at = match cells.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                self.on_its_thread();
                cells.push((key, self.principal.cell_security(self.model, cube)));
                cells.len() - 1
            }
        };
        ask(cells[at].1.as_ref())
    }

    /// The principal's caches are not synchronized: the filter may only be
    /// asked on the thread it was made on (see the `Sync` below).
    /// (In every build, wherever the filter fills what it keeps: asked
    /// elsewhere, that would be written by two threads at once with
    /// nothing to say so. Security audit I1.)
    ///
    /// The questions asked for every cell of a secured grid check in debug
    /// builds only (`on_its_thread_when_asked`): checked in every build, a
    /// grid of a million secured cells took a tenth longer.
    #[inline]
    fn on_its_thread(&self) {
        assert!(this_thread() == self.owner, "the member filter was asked on another thread than its request's");
    }

    /// See `on_its_thread`.
    #[inline]
    fn on_its_thread_when_asked(&self) {
        #[cfg(debug_assertions)]
        self.on_its_thread();
    }
}

// SAFETY: the evaluator must be `Sync` to hand its grids to worker threads,
// and it holds the filter; but only the request's own thread resolves sets
// and members (the workers compute cells), so the principal's per-request
// caches (`RefCell`s) are only ever touched by that one thread. Debug
// builds check this on every call; every build checks it where the filter
// writes what it keeps about a cube (`on_its_thread`): another thread
// asking about a cube first ends in a panic, not in a race.
unsafe impl Sync for ElementFilter<'_> {}
unsafe impl Send for ElementFilter<'_> {}

impl crate::mdx::MemberFilter for ElementFilter<'_> {
    fn user(&self) -> &str {
        &self.principal.user
    }

    fn visible(&self, dimension: &str, _hierarchy: &str, element: ElementId) -> bool {
        self.on_its_thread_when_asked();
        self.principal.element_allows(self.model, dimension, element, Level::Read)
    }

    fn private_subset(
        &self,
        dimension: &str,
        hierarchy: &str,
        name: &str,
    ) -> Option<std::sync::Arc<crate::dimension::Subset>> {
        self.on_its_thread();
        self.model.private_subset(&self.principal.user, dimension, hierarchy, name).cloned()
    }

    fn restricts_elements(&self) -> bool {
        self.principal.restricts_elements(self.model)
    }

    fn restricts_dimension(&self, dimension: &str) -> bool {
        self.principal.restricts_dimension(self.model, dimension)
    }

    fn first_visible(&self, d: &Dimension, h: &Hierarchy) -> Option<ElementId> {
        self.on_its_thread_when_asked();
        self.principal.first_seen(self.model, d, h)
    }

    fn cube_readable(&self, cube: &Cube) -> bool {
        self.on_its_thread_when_asked();
        self.principal.reads_cells(self.model, cube)
    }

    fn dimension_readable(&self, dimension: &str) -> bool {
        self.on_its_thread_when_asked();
        self.principal.dimension_level(self.model, dimension).can_read()
    }

    fn deepest_level(&self, d: &Dimension, h: &Hierarchy) -> Option<u32> {
        self.on_its_thread_when_asked();
        self.principal.seen_in(self.model, d, h).map(|s| s.levels.len() as u32)
    }

    fn cube_masked(&self, cube: &Cube) -> bool {
        self.on_its_thread_when_asked();
        self.principal.masks_values(self.model, cube.name())
    }

    fn hides_cells(&self, cube: &Cube) -> bool {
        self.on_its_thread_when_asked();
        let key = std::ptr::from_ref(cube) as usize;
        if let Some((_, hides)) = self.hides.borrow().iter().find(|(k, _)| *k == key) {
            return *hides;
        }
        self.on_its_thread();
        // (A security cube that gives the user's groups READ or more
        // wherever it gives them anything hides nothing; a cube whose
        // values are masked hides every cell.)
        let hides = self.principal.masks_values(self.model, cube.name())
            || self.cell_security(cube, |s| s.is_some_and(|s| s.restricts(Level::Read)));
        self.hides.borrow_mut().push((key, hides));
        hides
    }

    fn cell_hidden(&self, cube: &Cube, coords: &[ElementId]) -> bool {
        self.principal.masks_values(self.model, cube.name())
            || self.cell_security(cube, |s| s.is_some_and(|s| !s.allows(coords, Level::Read)))
    }

    fn ask_ahead(&self, cube: &Cube, cells: &mut dyn Iterator<Item = &[ElementId]>) {
        if !self.principal.masks_values(self.model, cube.name()) {
            self.cell_security(cube, |s| {
                if let Some(s) = s {
                    s.read_ahead(cells);
                }
            });
        }
    }
}

#[cfg(test)]
mod users_tests {
    use super::*;
    use crate::{Database, DatabaseConfig, ElementType, Op};

    const USERS: usize = 400;

    /// What a query of a cube of each user's settings asks of the users
    /// does not grow with them, for the last of them as for the first.
    #[test]
    fn a_query_that_names_no_user_asks_about_oneself_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = DatabaseConfig::in_dir("db", dir.path());
        c.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(c).unwrap();
        let user = |n: usize| Op::CreateUser {
            name: format!("u{n}"),
            friendly_name: None,
            password_hash: None,
            enabled: true,
        };
        let mut ops: Vec<Op> = (0..USERS).map(user).collect();
        for d in ["Gauge", "Pier"] {
            ops.push(Op::CreateDimension { name: d.into() });
            ops.push(Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name: "Depth".into(),
                element_type: ElementType::Numeric,
            });
        }
        ops.push(Op::CreateCube { name: "Harbor".into(), dimensions: vec!["Pier".into(), "Gauge".into()] });
        ops.push(Op::CreateCube { name: "Settings".into(), dimensions: vec![CLIENTS.into(), "Gauge".into()] });
        db.execute(ops).unwrap();
        let model = db.model();
        let cube = model.cube("Settings").unwrap();
        let cells = (0..USERS)
            .map(|n| crate::CellWrite {
                coords: model.resolve(cube, &[format!("u{n}").as_str().into(), "Depth".into()]).unwrap(),
                value: CellValue::Number(n as f64 + 1.0),
            })
            .collect();
        db.execute(vec![Op::WriteCells { cube: "Settings".into(), cells }]).unwrap();
        let model = db.model();
        let queries = [
            "SELECT {[Gauge].[Gauge].[Depth]} ON 0 FROM [Settings]",
            "WITH MEMBER [Gauge].[Gauge].[f] AS [Settings].(
                    StrToMember('[}Clients].[}Clients].[' + USERNAME + ']'), [Gauge].[Gauge].[Depth])
                SELECT {[Gauge].[Gauge].[f]} ON 0 FROM [Harbor]",
            "WITH MEMBER [Gauge].[Gauge].[f] AS [Settings].([Gauge].[Gauge].[Depth])
                SELECT {[Gauge].[Gauge].[f]} ON 0 FROM [Harbor]",
        ];
        for n in [0, USERS - 1] {
            for (i, query) in queries.into_iter().enumerate() {
                let who = Principal::for_user(&model, &format!("u{n}")).unwrap();
                let filter = ElementFilter::new(&model, &who);
                let parsed = crate::mdx::parse_query(query).unwrap();
                let r = crate::mdx::execute(&model, &parsed, crate::mdx::MdxOptions::default(), &filter).unwrap();
                // (A formula that names no user reads everybody's default
                // member, u0: nothing to anybody else.)
                let cell = r.cells.get(0).unwrap();
                assert_eq!(cell.is_null, i == 2 && n > 0, "{query}");
                if !cell.is_null {
                    assert_eq!(cell.value, CellValue::Number(n as f64 + 1.0), "{query}");
                }
                let asked = who.elements.borrow().get(&NameKey::new(CLIENTS)).map_or(0, |e| e.checked);
                assert!(asked < 10, "{asked} users asked about: {query}");
            }
        }
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::Op;

    /// The cubes and dimensions of security are known by any spelling the
    /// model resolves to them (case and spaces ignored): a spaced name
    /// passed the gate and named the cube all the same.
    #[test]
    fn security_objects_are_known_by_any_spelling() {
        for cube in ["}CubeSecurity", "}Cube Security", "} cubesecurity", "}Client Groups", "} CellSecurity_Sales"] {
            assert!(is_security_cube(cube), "{cube}");
            assert!(touches_security(&Op::DeleteCube { name: cube.into() }), "{cube}");
            assert!(touches_security(&Op::ClearCube { cube: cube.into() }), "{cube}");
        }
        for cube in ["}Cube Security", "}Element Security_Region"] {
            assert!(is_group_rights_cube(cube), "{cube}");
        }
        for dimension in ["}Clients", "} clients", "}Gro ups"] {
            assert!(touches_security(&Op::DeleteDimension { name: dimension.into() }), "{dimension}");
            assert!(
                touches_security(&Op::AddAttribute {
                    dimension: dimension.into(),
                    name: "Nick".into(),
                    kind: crate::AttributeKind::Alias,
                }),
                "{dimension}"
            );
        }
        for cube in ["}ElementAttributes_}Clients", "}Element Attributes_} Groups"] {
            assert!(touches_security(&Op::ClearCube { cube: cube.into() }), "{cube}");
        }
        for other in ["Sales", "}Cubes", "}ElementAttributes_Region", "}CubesSecurity"] {
            assert!(!is_security_cube(other) && !touches_security(&Op::DeleteCube { name: other.into() }), "{other}");
        }
        assert!(!touches_security(&Op::DeleteDimension { name: "Clients".into() }));
    }
}

#[cfg(test)]
mod shared_table_tests {
    use super::*;
    use crate::{CellWrite, Database, DatabaseConfig, ElementType, Op};
    use std::sync::Arc;

    /// Moat over Pier (p0, p1) and Gauge, a group Wardens, and Moat's cell
    /// security over Pier.
    fn moat(dir: &std::path::Path) -> Arc<Database> {
        let mut c = DatabaseConfig::in_dir("H", dir);
        c.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(c).unwrap();
        let mut ops = vec![Op::CreateDimension { name: "Pier".into() }, Op::CreateDimension { name: "Gauge".into() }];
        for (dimension, name) in [("Pier", "p0"), ("Pier", "p1"), ("Gauge", "Depth")] {
            ops.push(Op::AddElement {
                dimension: dimension.into(),
                hierarchy: String::new(),
                name: name.into(),
                element_type: ElementType::Numeric,
            });
        }
        ops.push(Op::CreateCube { name: "Moat".into(), dimensions: vec!["Pier".into(), "Gauge".into()] });
        ops.push(Op::CreateGroup { name: "Wardens".into() });
        ops.push(Op::CreateCube { name: "}CellSecurity_Moat".into(), dimensions: vec!["Pier".into(), GROUPS.into()] });
        db.execute(ops).unwrap();
        db
    }

    fn right(model: &Model, pier: &str, level: &str) -> Op {
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        let coords = model.resolve(sec, &[pier.into(), "Wardens".into()]).unwrap();
        Op::WriteCells {
            cube: "}CellSecurity_Moat".into(),
            cells: vec![CellWrite { coords, value: CellValue::String(level.into()) }],
        }
    }

    fn warden() -> Principal {
        Principal::new("kim".into(), vec!["Wardens".into()], false)
    }

    /// The versions of the tables kept of a cube.
    fn kept(sec: &Arc<Cube>) -> Vec<u64> {
        TABLES.lock().iter().filter(|(k, ..)| k.as_ptr() == Arc::as_ptr(sec)).map(|(_, v, ..)| *v).collect()
    }

    /// A right written between a request's first question about a cube's
    /// cell security and its pass over the stored rights: the table is not
    /// filed under the version before the write, and does not throw out the
    /// table of the cube as it is, which another request filed meanwhile.
    #[test]
    fn a_table_is_kept_only_of_the_cube_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        let model = db.model();
        db.execute(vec![right(&model, "p0", "READ")]).unwrap();
        let (moat, sec) = (model.cube("Moat").unwrap(), model.cube("}CellSecurity_Moat").unwrap());
        let (first, second, late) = (warden(), warden(), warden());
        let first = first.cell_security(&model, moat).unwrap();
        let second = second.cell_security(&model, moat).unwrap();
        db.execute(vec![right(&model, "p0", "NONE")]).unwrap();
        assert!(first.restricts(Level::Read), "the request's own table is of the rights as they are");
        assert_eq!(kept(sec), Vec::<u64>::new(), "filed under the version before the write");
        assert!(late.cell_security(&model, moat).unwrap().restricts(Level::Read));
        assert_eq!(kept(sec), [sec.data_version()]);
        assert!(second.restricts(Level::Read));
        assert_eq!(kept(sec), [sec.data_version()], "the table of the cube as it is went");
    }

    /// A transaction's own copy of the rights is asked about by nobody
    /// else: its table takes no place among those kept.
    #[test]
    fn no_table_of_a_private_copy_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = moat(dir.path());
        let mut tx = db.begin();
        tx.execute(vec![right(&db.model(), "p1", "NONE")]).unwrap();
        let model = tx.model();
        let sec = model.cube("}CellSecurity_Moat").unwrap();
        assert!(sec.is_private());
        assert!(warden().cell_security(&model, model.cube("Moat").unwrap()).unwrap().restricts(Level::Read));
        assert_eq!(kept(sec), Vec::<u64>::new());
    }
}
