//! Protocol names that existing REST clients and migrated models send
//! verbatim: the OData type namespace and the schema alias used by bound
//! actions (`<alias>.UpdateCells`), and the headers and cookie it reads.
//! They are kept unchanged for compatibility, and the server's code names
//! them only through this module.
//!
//! (What a model itself is written in is not here: the names of MDX
//! functions and of data-source kinds are where the engine matches them,
//! and the installer and the port tool name the product they bring a
//! model from in what they tell their user.)

/// Namespace of qualified OData type names (`<namespace>.NativeView`).
pub const TYPE_NAMESPACE: &str = "ibm.tm1.api.v1";

/// Schema alias of bound actions and type casts (`<alias>.UpdateCells`).
pub const SCHEMA_ALIAS: &str = "tm1";

/// The request header that names the sandbox a request works in (the query
/// parameter `!sandbox` does the same).
pub const SANDBOX_HEADER: &str = "TM1-Sandbox";

/// The request header an administrator names another user in, to make the
/// request (and the session it opens) as that user.
pub const IMPERSONATE_HEADER: &str = "TM1-Impersonate";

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualified_names() {
        assert_eq!(unqualify(&format!("{SCHEMA_ALIAS}.UpdateCells")).as_deref(), Some("updatecells"));
        assert_eq!(unqualify(&type_name("NativeView")).as_deref(), Some("nativeview"));
        assert_eq!(unqualify("other.Thing"), None);
    }
}
