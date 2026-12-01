//! The CSDL `$metadata` document and the service document, made from the
//! service's schema (`schema.rs`).

use std::fmt::Write;

use crate::schema::{self, ComplexType, EntityType, Navigation, Operation, Property};

/// A type as the document names it: one of the schema's own (`@Name`, also
/// inside `Collection(...)`) with the schema's alias.
fn type_name(edm: &str, alias: &str) -> String {
    edm.replace('@', &format!("{alias}."))
}

fn properties(out: &mut String, key: &[&str], list: &[Property], alias: &str) {
    for p in list {
        let required = if key.contains(&p.name) { " Nullable=\"false\"" } else { "" };
        let _ = writeln!(out, "        <Property Name=\"{}\" Type=\"{}\"{required}/>", p.name, type_name(p.edm, alias));
    }
}

fn navigation(out: &mut String, list: &[Navigation], alias: &str) {
    for n in list {
        let target = format!("{alias}.{}", n.target);
        let of = if n.many { format!("Collection({target})") } else { target };
        let contained = if n.contained { " ContainsTarget=\"true\"" } else { "" };
        let _ = writeln!(out, "        <NavigationProperty Name=\"{}\" Type=\"{of}\"{contained}/>", n.name);
    }
}

fn entity(out: &mut String, e: &EntityType, alias: &str) {
    let base = if e.base.is_empty() { String::new() } else { format!(" BaseType=\"{alias}.{}\"", e.base) };
    let open = if e.open { " OpenType=\"true\"" } else { "" };
    let _ = writeln!(out, "      <EntityType Name=\"{}\"{base}{open}>", e.name);
    if !e.key.is_empty() {
        let refs: String = e.key.iter().map(|k| format!("<PropertyRef Name=\"{k}\"/>")).collect();
        let _ = writeln!(out, "        <Key>{refs}</Key>");
    }
    properties(out, e.key, e.properties, alias);
    navigation(out, e.navigation, alias);
    out.push_str("      </EntityType>\n");
}

fn complex(out: &mut String, c: &ComplexType, alias: &str) {
    let open = if c.open { " OpenType=\"true\"" } else { "" };
    let _ = writeln!(out, "      <ComplexType Name=\"{}\"{open}>", c.name);
    properties(out, &[], c.properties, alias);
    navigation(out, c.navigation, alias);
    out.push_str("      </ComplexType>\n");
}

fn operation(out: &mut String, o: &Operation, alias: &str) {
    let tag = if o.action { "Action" } else { "Function" };
    let bound = if o.bound { " IsBound=\"true\"" } else { "" };
    let _ = writeln!(out, "      <{tag} Name=\"{}\"{bound}>", o.name);
    for p in o.parameters {
        let _ = writeln!(out, "        <Parameter Name=\"{}\" Type=\"{}\"/>", p.name, type_name(p.edm, alias));
    }
    if !o.returns.is_empty() {
        let _ = writeln!(out, "        <ReturnType Type=\"{}\"/>", type_name(o.returns, alias));
    }
    let _ = writeln!(out, "      </{tag}>");
}

/// The `$metadata` document, with the schema alias clients expect.
pub fn csdl() -> String {
    let alias = crate::compat::SCHEMA_ALIAS;
    let mut out = String::with_capacity(32 * 1024);
    out.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    out.push_str("<edmx:Edmx Version=\"4.01\" xmlns:edmx=\"http://docs.oasis-open.org/odata/ns/edmx\">\n");
    out.push_str("  <edmx:DataServices>\n");
    let _ = writeln!(out, "    <Schema Namespace=\"{alias}\" xmlns=\"http://docs.oasis-open.org/odata/ns/edm\">");
    for e in schema::ENUMS {
        let _ = writeln!(out, "      <EnumType Name=\"{}\">", e.name);
        for (member, value) in e.members {
            let _ = writeln!(out, "        <Member Name=\"{member}\" Value=\"{value}\"/>");
        }
        out.push_str("      </EnumType>\n");
    }
    for c in schema::COMPLEX {
        complex(&mut out, c, alias);
    }
    for e in schema::ENTITIES {
        entity(&mut out, e, alias);
    }
    for sections in schema::SECTIONS {
        let _ = writeln!(out, "      <EntityType Name=\"{sections}\" OpenType=\"true\"/>");
    }
    for o in schema::OPERATIONS {
        operation(&mut out, o, alias);
    }
    out.push_str("      <EntityContainer Name=\"API\">\n");
    for (set, of) in schema::SETS {
        let _ = writeln!(out, "        <EntitySet Name=\"{set}\" EntityType=\"{alias}.{of}\"/>");
    }
    for (single, of) in schema::SINGLETONS {
        let _ = writeln!(out, "        <Singleton Name=\"{single}\" Type=\"{alias}.{of}\"/>");
    }
    for o in schema::OPERATIONS.iter().filter(|o| !o.bound) {
        let (tag, kind) = if o.action { ("ActionImport", "Action") } else { ("FunctionImport", "Function") };
        let set = if o.entity_set.is_empty() { String::new() } else { format!(" EntitySet=\"{}\"", o.entity_set) };
        let _ = writeln!(out, "        <{tag} Name=\"{}\" {kind}=\"{alias}.{}\"{set}/>", o.name, o.name);
    }
    out.push_str("      </EntityContainer>\n    </Schema>\n  </edmx:DataServices>\n</edmx:Edmx>\n");
    out
}

/// The service document: the entity sets and singletons of the schema.
pub fn service_document() -> serde_json::Value {
    let sets = schema::SETS.iter().map(|(name, _)| (*name, "EntitySet"));
    let singles = schema::SINGLETONS.iter().map(|(name, _)| (*name, "Singleton"));
    let value: Vec<serde_json::Value> = sets
        .chain(singles)
        .map(|(name, kind)| serde_json::json!({ "name": name, "kind": kind, "url": name }))
        .collect();
    serde_json::json!({ "@odata.context": "$metadata", "value": value })
}

#[cfg(test)]
mod tests {
    /// The document is well formed as far as its tags go, names every set
    /// and singleton, and no type it names is missing.
    #[test]
    fn the_document_names_what_it_declares() {
        let doc = super::csdl();
        for tag in ["EntityType", "ComplexType", "EnumType", "Action", "Function", "Schema", "EntityContainer"] {
            let opened = doc.matches(&format!("<{tag} ")).count();
            let closed = doc.matches(&format!("</{tag}>")).count();
            let self_closed = doc
                .lines()
                .filter(|l| l.trim_start().starts_with(&format!("<{tag} ")) && l.trim_end().ends_with("/>"))
                .count();
            assert_eq!(opened, closed + self_closed, "{tag}");
        }
        let alias = crate::compat::SCHEMA_ALIAS;
        let declared: std::collections::HashSet<String> = doc
            .lines()
            .filter_map(|l| {
                let l = l.trim_start();
                ["<EntityType Name=\"", "<ComplexType Name=\"", "<EnumType Name=\""]
                    .iter()
                    .find_map(|p| l.strip_prefix(p))
                    .and_then(|rest| rest.split('"').next())
                    .map(str::to_string)
            })
            .collect();
        for used in doc.split(&format!("{alias}.")).skip(1) {
            let name: String = used.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            let operation = crate::schema::OPERATIONS.iter().any(|o| o.name == name);
            assert!(declared.contains(&name) || operation, "{name} is named and not declared");
        }
        assert!(!doc.contains('@'), "a type without the alias");
        for (name, _) in crate::schema::SETS.iter().chain(crate::schema::SINGLETONS) {
            assert!(doc.contains(&format!("Name=\"{name}\"")), "{name}");
        }
    }
}
