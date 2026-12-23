//! Protocol names that existing REST clients and migrated models send
//! verbatim: the OData type namespace and the schema alias used by bound
//! actions (`<alias>.UpdateCells`), and the headers and cookie it reads.
//! They are kept unchanged for compatibility, and the server's code names
//! them only through this module.
//!
//! (What a model itself is written in is not here: the names of MDX
//! functions and of data-source kinds are in `saltydb_core::compat` and
//! `saltydb_ti::compat`, and the installer and the port tool name the product they bring a
//! model from in what they tell their user.)

/// The namespace, the alias and the sandbox header as literals, for
/// `concat!` (tests write requests with them).
#[macro_export]
macro_rules! type_namespace {
    () => {
        "ibm.tm1.api.v1"
    };
}

/// See `type_namespace!`.
#[macro_export]
macro_rules! schema_alias {
    () => {
        "tm1"
    };
}

/// See `type_namespace!`.
#[macro_export]
macro_rules! sandbox_header {
    () => {
        "TM1-Sandbox"
    };
}

/// Namespace of qualified OData type names (`<namespace>.NativeView`).
pub const TYPE_NAMESPACE: &str = type_namespace!();

/// Schema alias of bound actions and type casts (`<alias>.UpdateCells`).
pub const SCHEMA_ALIAS: &str = schema_alias!();

/// The request header that names the sandbox a request works in (the query
/// parameter `!sandbox` does the same).
pub const SANDBOX_HEADER: &str = sandbox_header!();

/// The request header an administrator names another user in, to make the
/// request (and the session it opens) as that user.
pub const IMPERSONATE_HEADER: &str = "TM1-Impersonate";

/// The request header a client names itself in when it signs in: kept as
/// the `Context` of the session the request opens.
pub const SESSION_CONTEXT_HEADER: &str = "TM1-SessionContext";

/// The name of the session cookie under `Server.ReferenceClients`. Clients
/// written for the reference server look for their session under this name
/// only: one that finds no cookie of this name signs in again with every
/// request and cannot say which session it is in.
pub const REFERENCE_SESSION_COOKIE: &str = "TM1SessionId";

/// What `Configuration/ProductVersion` reads under
/// `Server.ReferenceClients`: the level of the reference server's REST API
/// that this build is validated against, written as the reference server
/// writes a version. Clients written for it read digits out of fixed places
/// of this text to decide which requests to send, and fail on a text of
/// another form. It is the build's, not a setting. It is below 12: the requests of that later API are not
/// served. The last part is 0: the text names no build of the reference
/// server. The server's own version is `Configuration/SalTyDBVersion`.
pub const API_LEVEL: &str = "11.8.02900.0";

/// A fully qualified type name: `<namespace>.<name>`.
pub fn type_name(name: &str) -> String {
    format!("{TYPE_NAMESPACE}.{name}")
}

/// The unqualified, lowercased name of an action or type cast written with
/// the namespace or the alias (`tm1.UpdateCells` → `updatecells`).
pub fn unqualify(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let namespace = format!("{}.", TYPE_NAMESPACE.to_ascii_lowercase());
    let alias = format!("{}.", SCHEMA_ALIAS.to_ascii_lowercase());
    lower.strip_prefix(&namespace).or_else(|| lower.strip_prefix(&alias)).map(str::to_string)
}

/// The name of an action or type cast, unqualified and lowercased, with or
/// without the namespace or the alias (`tm1.UpdateCells` and `UpdateCells`
/// → `updatecells`).
pub fn action_name(name: &str) -> String {
    unqualify(name).unwrap_or_else(|| name.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The level reads as clients parse it: the first `n` characters
    /// without their dots are a number, for every length a client compares
    /// at, and that number is at least the 11.8 line's and below 12's.
    #[test]
    fn the_api_level_parses_as_clients_read_it() {
        let digits = |text: &str, n: usize| -> u64 {
            let cut: String = text.chars().take(n).filter(|c| *c != '.').collect();
            format!("{cut:0<width$}", width = n).parse().expect("digits only")
        };
        for required in ["11", "11.3", "11.4", "11.6", "11.7", "11.8", "11.8.0", "11.8.018", "11.8.023"] {
            let n = required.len();
            assert!(digits(API_LEVEL, n) >= digits(required, n), "{required}");
        }
        for later in ["12", "12.0", "12.0.0"] {
            let n = later.len();
            assert!(digits(API_LEVEL, n) < digits(later, n), "{later}");
        }
        assert_eq!(API_LEVEL[..2].parse::<u32>(), Ok(11));
        assert!(API_LEVEL.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())));
        assert_eq!(API_LEVEL.split('.').map(str::len).collect::<Vec<_>>(), [2, 1, 5, 1]);
    }

    /// The cookie's name is the one those clients look for (the server's
    /// tests name it through the constant: this is where the text is held).
    #[test]
    fn the_reference_session_cookie_has_the_name_clients_look_for() {
        assert_eq!(REFERENCE_SESSION_COOKIE.to_ascii_lowercase(), concat!(schema_alias!(), "sessionid"));
        assert_eq!(&REFERENCE_SESSION_COOKIE[..3], "TM1");
        assert_eq!(&REFERENCE_SESSION_COOKIE[3..], "SessionId");
        assert_ne!(REFERENCE_SESSION_COOKIE, crate::auth::SESSION_COOKIE);
    }

    #[test]
    fn qualified_names() {
        assert_eq!(unqualify(&format!("{SCHEMA_ALIAS}.UpdateCells")).as_deref(), Some("updatecells"));
        assert_eq!(unqualify(&type_name("NativeView")).as_deref(), Some("nativeview"));
        assert_eq!(unqualify("other.Thing"), None);
        assert_eq!(action_name("UpdateCells"), action_name(&format!("{SCHEMA_ALIAS}.updateCells")));
    }
}
