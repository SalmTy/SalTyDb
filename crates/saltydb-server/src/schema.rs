//! The service's schema, written once: the entity types with their
//! properties and navigation properties, the entity sets and singletons,
//! and the operations. The `$metadata` document and the service document
//! are made from it (`metadata.rs`), and so are the navigation properties
//! the REST graph expands (`rest/render.rs`), so what is declared and what
//! is served cannot drift apart there. A test reads live entities of every
//! set and fails on a property that is not declared here
//! (`regress_server::schema`).
//!
//! A type prefixed `@` is one of this schema's own (written with the
//! schema's alias in the document).

use std::collections::HashMap;
use std::sync::OnceLock;

pub struct Property {
    pub name: &'static str,
    pub edm: &'static str,
}

pub struct Navigation {
    pub name: &'static str,
    /// The entity type it leads to (its name here).
    pub target: &'static str,
    pub many: bool,
    /// The target lives in this entity (`ContainsTarget`).
    pub contained: bool,
}

pub struct EntityType {
    pub name: &'static str,
    /// What the REST graph calls its entities of this type (`Node::type_name`;
    /// empty: the type is served outside the graph).
    pub node: &'static str,
    pub base: &'static str,
    pub key: &'static [&'static str],
    /// Entities may hold properties not declared (`OpenType`).
    pub open: bool,
    pub properties: &'static [Property],
    pub navigation: &'static [Navigation],
}

pub struct EnumType {
    pub name: &'static str,
    pub members: &'static [(&'static str, i32)],
}

pub struct ComplexType {
    pub name: &'static str,
    pub open: bool,
    pub properties: &'static [Property],
    pub navigation: &'static [Navigation],
}

pub struct Operation {
    pub name: &'static str,
    /// An action (it changes something) or a function.
    pub action: bool,
    /// The parameters; the first is what a bound operation is bound to.
    pub parameters: &'static [Property],
    pub bound: bool,
    pub returns: &'static str,
    /// For an operation of the service itself: the set its result is of.
    pub entity_set: &'static str,
}

const fn p(name: &'static str, edm: &'static str) -> Property {
    Property { name, edm }
}
const fn one(name: &'static str, target: &'static str) -> Navigation {
    Navigation { name, target, many: false, contained: false }
}
const fn many(name: &'static str, target: &'static str) -> Navigation {
    Navigation { name, target, many: true, contained: false }
}
const fn owned(name: &'static str, target: &'static str) -> Navigation {
    Navigation { name, target, many: true, contained: true }
}
const fn entity(
    name: &'static str,
    node: &'static str,
    key: &'static [&'static str],
    properties: &'static [Property],
    navigation: &'static [Navigation],
) -> EntityType {
    EntityType { name, node, base: "", key, open: false, properties, navigation }
}
const fn open(mut e: EntityType) -> EntityType {
    e.open = true;
    e
}

const STR: &str = "Edm.String";
const BOOL: &str = "Edm.Boolean";
const INT: &str = "Edm.Int32";
const LONG: &str = "Edm.Int64";
const NUM: &str = "Edm.Double";
const TIME: &str = "Edm.DateTimeOffset";
const ANY: &str = "Edm.Untyped";
const VALUE: &str = "Edm.PrimitiveType";

pub const ENUMS: &[EnumType] = &[
    EnumType { name: "ElementType", members: &[("Numeric", 1), ("String", 2), ("Consolidated", 3)] },
    EnumType { name: "AttributeType", members: &[("Numeric", 0), ("String", 1), ("Alias", 2)] },
    EnumType {
        name: "MemberType",
        members: &[("Unknown", 0), ("Regular", 1), ("All", 2), ("Measure", 3), ("Formula", 4)],
    },
    EnumType { name: "CellStatus", members: &[("Null", 0), ("Data", 1), ("Error", 2)] },
];

pub const COMPLEX: &[ComplexType] = &[
    ComplexType {
        name: "CellsetUpdate",
        open: false,
        properties: &[p("Ordinal", LONG), p("Value", VALUE)],
        navigation: &[],
    },
    ComplexType {
        name: "CubeUpdate",
        open: false,
        properties: &[p("Value", VALUE)],
        navigation: &[many("Tuple", "Element")],
    },
    // The configuration as its file's sections hold it.
    ComplexType { name: "ConfigurationSections", open: true, properties: &[], navigation: &[] },
];

pub const ENTITIES: &[EntityType] = &[
    entity(
        "Dimension",
        "Dimension",
        &["Name"],
        &[p("Name", STR), p("UniqueName", STR), p("AllLeavesHierarchyName", STR), p("Attributes", ANY)],
        &[owned("Hierarchies", "Hierarchy"), one("DefaultHierarchy", "Hierarchy")],
    ),
    entity(
        "Hierarchy",
        "Hierarchy",
        &["Name"],
        &[
            p("Name", STR),
            p("UniqueName", STR),
            p("Cardinality", LONG),
            p("Structure", INT),
            p("Visible", BOOL),
            p("Attributes", ANY),
        ],
        &[
            one("Dimension", "Dimension"),
            owned("Elements", "Element"),
            owned("Edges", "Edge"),
            owned("ElementAttributes", "ElementAttribute"),
            owned("Subsets", "Subset"),
            owned("PrivateSubsets", "Subset"),
            owned("SessionSubsets", "Subset"),
            one("DefaultMember", "Member"),
            owned("Levels", "Level"),
            owned("Members", "Member"),
            many("LocalizedAttributes", "LocalizedAttributes"),
        ],
    ),
    entity(
        "Level",
        "Level",
        &["Number"],
        &[p("Number", INT), p("UniqueName", STR), p("Name", STR), p("Cardinality", LONG), p("Type", INT)],
        &[one("Hierarchy", "Hierarchy"), many("Members", "Member")],
    ),
    entity(
        "Subset",
        "Subset",
        &["Name"],
        &[p("Name", STR), p("UniqueName", STR), p("Expression", STR), p("Attributes", ANY)],
        &[one("Hierarchy", "Hierarchy"), many("Elements", "Element")],
    ),
    entity(
        "User",
        "User",
        &["Name"],
        &[
            p("Name", STR),
            p("FriendlyName", STR),
            p("Password", STR),
            p("Type", STR),
            p("IsActive", BOOL),
            p("Enabled", BOOL),
        ],
        &[many("Groups", "Group")],
    ),
    entity("Group", "Group", &["Name"], &[p("Name", STR)], &[many("Users", "User")]),
    entity(
        "Element",
        "Element",
        &["Name"],
        &[
            p("Name", STR),
            p("UniqueName", STR),
            p("Type", "@ElementType"),
            p("Level", INT),
            p("Index", INT),
            p("Attributes", ANY),
        ],
        &[
            one("Hierarchy", "Hierarchy"),
            many("Parents", "Element"),
            many("Components", "Element"),
            many("Edges", "Edge"),
            many("LocalizedAttributes", "LocalizedAttributes"),
        ],
    ),
    entity(
        "Edge",
        "Edge",
        &["ParentName", "ComponentName"],
        &[p("ParentName", STR), p("ComponentName", STR), p("Weight", NUM)],
        &[one("Parent", "Element"), one("Component", "Element")],
    ),
    entity("ElementAttribute", "ElementAttribute", &["Name"], &[p("Name", STR), p("Type", "@AttributeType")], &[]),
    // An element's (a view's) attributes: one entry, of the attributes' own
    // values (values per language are not kept).
    entity(
        "LocalizedAttributes",
        "LocalizedAttributes",
        &["LocaleID"],
        &[p("LocaleID", STR), p("Attributes", ANY)],
        &[],
    ),
    // (An MDX view has `MDX`; a native one its axes and what it suppresses.)
    entity(
        "View",
        "View",
        &["Name"],
        &[
            p("Name", STR),
            p("Attributes", ANY),
            p("MDX", STR),
            p("Columns", "Collection(Edm.Untyped)"),
            p("Rows", "Collection(Edm.Untyped)"),
            p("Titles", "Collection(Edm.Untyped)"),
            p("SuppressEmptyColumns", BOOL),
            p("SuppressEmptyRows", BOOL),
            p("FormatString", STR),
        ],
        &[one("Cube", "Cube")],
    ),
    entity(
        "Cube",
        "Cube",
        &["Name"],
        &[
            p("Name", STR),
            p("Rules", STR),
            p("DrillthroughRules", STR),
            p("LastSchemaUpdate", TIME),
            p("LastDataUpdate", TIME),
            p("Attributes", ANY),
        ],
        &[
            many("Dimensions", "Dimension"),
            owned("Views", "View"),
            owned("PrivateViews", "View"),
            many("ViewAttributes", "LocalizedAttributes"),
            many("LocalizedAttributes", "LocalizedAttributes"),
        ],
    ),
    entity(
        "Cellset",
        "Cellset",
        &["ID"],
        &[p("ID", STR)],
        &[one("Cube", "Cube"), owned("Axes", "CellsetAxis"), owned("Cells", "CellsetCell")],
    ),
    entity(
        "CellsetAxis",
        "CellsetAxis",
        &["Ordinal"],
        &[p("Ordinal", INT), p("Cardinality", INT)],
        &[many("Hierarchies", "Hierarchy"), owned("Tuples", "CellsetAxisTuple")],
    ),
    entity("CellsetAxisTuple", "Tuple", &["Ordinal"], &[p("Ordinal", INT)], &[many("Members", "TupleMember")]),
    entity(
        "CellsetCell",
        "Cell",
        &["Ordinal"],
        &[
            p("Ordinal", LONG),
            p("Status", "@CellStatus"),
            p("Value", VALUE),
            p("FormatString", STR),
            p("FormattedValue", STR),
            p("Updateable", INT),
            p("RuleDerived", BOOL),
            p("Annotated", BOOL),
            p("Consolidated", BOOL),
            p("NullIntersected", BOOL),
            p("Language", INT),
            p("HasPicklist", BOOL),
            p("PicklistValues", "Collection(Edm.String)"),
            p("HasDrillthrough", BOOL),
        ],
        &[many("Members", "Member")],
    ),
    entity(
        "Member",
        "Member",
        &["Name"],
        &[
            p("Name", STR),
            p("UniqueName", STR),
            p("Type", "@MemberType"),
            p("Ordinal", INT),
            p("IsPlaceholder", BOOL),
            p("Weight", NUM),
            p("Attributes", ANY),
        ],
        &[
            one("Hierarchy", "Hierarchy"),
            one("Element", "Element"),
            one("Parent", "Member"),
            many("Children", "Member"),
            one("Level", "Level"),
        ],
    ),
    // A member in a tuple of an axis.
    EntityType {
        name: "TupleMember",
        node: "",
        base: "Member",
        key: &[],
        open: false,
        properties: &[p("DisplayInfo", INT), p("DisplayInfoAbove", INT)],
        navigation: &[],
    },
    entity(
        "Process",
        "",
        &["Name"],
        &[
            p("Name", STR),
            p("HasSecurityAccess", BOOL),
            p("PrologProcedure", STR),
            p("MetadataProcedure", STR),
            p("DataProcedure", STR),
            p("EpilogProcedure", STR),
            p("DataSource", ANY),
            p("Parameters", "Collection(Edm.Untyped)"),
            p("Variables", "Collection(Edm.Untyped)"),
            p("Attributes", ANY),
        ],
        &[],
    ),
    entity(
        "Chore",
        "",
        &["Name"],
        &[
            p("Name", STR),
            p("StartTime", TIME),
            p("DSTSensitive", BOOL),
            p("Active", BOOL),
            p("ExecutionMode", STR),
            p("Frequency", "Edm.Duration"),
            p("Attributes", ANY),
        ],
        &[owned("Tasks", "ChoreTask")],
    ),
    entity(
        "ChoreTask",
        "",
        &["Step"],
        &[p("Step", INT), p("Parameters", "Collection(Edm.Untyped)")],
        &[one("Process", "Process")],
    ),
    entity(
        "Sandbox",
        "",
        &["Name"],
        &[
            p("Name", STR),
            p("IsLoaded", BOOL),
            p("IsActive", BOOL),
            p("IsQueued", BOOL),
            p("IncludeInSandboxDimension", BOOL),
            // (On request, with `$select`.)
            p("Owner", STR),
            p("SharedWith", "Collection(Edm.String)"),
            p("ChangedCells", LONG),
        ],
        &[],
    ),
    entity(
        "Session",
        "",
        &["ID"],
        &[p("ID", LONG), p("Context", STR), p("Active", BOOL), p("LastActivityDuration", "Edm.Duration")],
        &[one("User", "User"), many("Threads", "Thread")],
    ),
    entity(
        "Thread",
        "",
        &["ID"],
        &[
            p("ID", LONG),
            p("Type", STR),
            p("Name", STR),
            p("Context", STR),
            p("State", STR),
            p("Function", STR),
            p("ObjectType", STR),
            p("ObjectName", STR),
            p("RLocks", INT),
            p("IXLocks", INT),
            p("WLocks", INT),
            p("ElapsedTime", "Edm.Duration"),
            p("WaitTime", "Edm.Duration"),
            p("Info", STR),
        ],
        &[one("Session", "Session")],
    ),
    open(entity(
        "Annotation",
        "",
        &["ID"],
        &[
            p("ID", STR),
            p("Text", STR),
            p("Creator", STR),
            p("Created", TIME),
            p("LastUpdatedBy", STR),
            p("LastUpdated", TIME),
        ],
        &[many("ApplicationContext", "ApplicationContextFacetValue"), many("DimensionalContext", "Member")],
    )),
    entity(
        "ApplicationContextFacet",
        "",
        &["Name"],
        &[p("Name", STR)],
        &[owned("Values", "ApplicationContextFacetValue")],
    ),
    entity("ApplicationContextFacetValue", "", &["Value"], &[p("Value", STR)], &[]),
    entity(
        "Document",
        "",
        &["ID"],
        &[p("ID", STR), p("Name", STR), p("Attributes", ANY)],
        &[owned("Contents", "Document")],
    ),
    open(entity("ProcessDebugContext", "", &["ID"], &[p("ID", STR)], &[])),
    open(entity(
        "MessageLogEntry",
        "",
        &["ID"],
        &[
            p("ID", LONG),
            p("ThreadID", LONG),
            p("SessionID", LONG),
            p("Level", STR),
            p("TimeStamp", TIME),
            p("Logger", STR),
            p("Message", STR),
        ],
        &[],
    )),
    // The cell changes still in the write-ahead logs: what was written
    // (`NewValue`) or added (`Increment`).
    entity(
        "TransactionLogEntry",
        "",
        &["LSN"],
        &[
            p("LSN", LONG),
            p("Shard", INT),
            p("TimeStamp", TIME),
            p("Cube", STR),
            p("Tuple", "Collection(Edm.String)"),
            p("NewValue", VALUE),
            p("Increment", NUM),
            p("User", STR),
        ],
        &[],
    ),
    entity(
        "AuditLogEntry",
        "",
        &["ID"],
        &[
            p("ID", LONG),
            p("TimeStamp", TIME),
            p("UserName", STR),
            p("Description", STR),
            p("ObjectType", STR),
            p("ObjectName", STR),
        ],
        &[],
    ),
    open(entity("ErrorLogFile", "", &["Filename"], &[p("Filename", STR)], &[])),
    entity("Logger", "", &["Name"], &[p("Name", STR), p("Level", STR)], &[]),
    entity(
        "Configuration",
        "",
        &["ServerName"],
        &[
            p("ServerName", STR),
            p("ProductVersion", STR),
            p("SalTyDBVersion", STR),
            p("HTTPPortNumber", INT),
            p("UsingSSL", BOOL),
            p("SecurityMode", STR),
            p("Clustered", BOOL),
            p("AdminHost", STR),
            p("DataBaseDirectory", STR),
        ],
        &[],
    ),
];

/// The entity sets of the service: name and entity type.
pub const SETS: &[(&str, &str)] = &[
    ("Dimensions", "Dimension"),
    ("Cubes", "Cube"),
    ("Cellsets", "Cellset"),
    ("Processes", "Process"),
    ("Chores", "Chore"),
    ("Sandboxes", "Sandbox"),
    ("Users", "User"),
    ("Groups", "Group"),
    ("Sessions", "Session"),
    ("Threads", "Thread"),
    ("Annotations", "Annotation"),
    ("ApplicationContextFacets", "ApplicationContextFacet"),
    ("Contents", "Document"),
    ("ProcessDebugContexts", "ProcessDebugContext"),
    ("MessageLogEntries", "MessageLogEntry"),
    ("TransactionLogEntries", "TransactionLogEntry"),
    ("AuditLogEntries", "AuditLogEntry"),
    ("ErrorLogFiles", "ErrorLogFile"),
    ("Loggers", "Logger"),
];

/// The singletons: name and type (`@`: a complex type's entity, declared
/// open).
pub const SINGLETONS: &[(&str, &str)] = &[
    ("Configuration", "Configuration"),
    ("Server", "Configuration"),
    ("ActiveConfiguration", "ActiveConfigurationSections"),
    ("StaticConfiguration", "StaticConfigurationSections"),
    ("ActiveUser", "User"),
    ("ActiveSession", "Session"),
];

/// The entity types of the two configurations (open: the sections of the
/// configuration file).
pub const SECTIONS: &[&str] = &["ActiveConfigurationSections", "StaticConfigurationSections"];

pub const OPERATIONS: &[Operation] = &[
    Operation {
        name: "ExecuteMDX",
        action: true,
        parameters: &[p("MDX", STR)],
        bound: false,
        returns: "@Cellset",
        entity_set: "Cellsets",
    },
    Operation {
        name: "ExecuteMDXSetExpression",
        action: true,
        parameters: &[p("MDX", STR)],
        bound: false,
        returns: "@CellsetAxis",
        entity_set: "",
    },
    Operation {
        name: "UpdateCells",
        action: true,
        parameters: &[p("Cellset", "@Cellset"), p("Updates", "Collection(@CellsetUpdate)")],
        bound: true,
        returns: "",
        entity_set: "",
    },
    Operation {
        name: "UpdateCells",
        action: true,
        parameters: &[p("Cube", "@Cube"), p("Updates", "Collection(@CubeUpdate)")],
        bound: true,
        returns: "",
        entity_set: "",
    },
    Operation {
        name: "Update",
        action: true,
        parameters: &[p("Cube", "@Cube"), p("Cells", "Collection(Edm.Untyped)"), p("Value", STR)],
        bound: true,
        returns: "",
        entity_set: "",
    },
    Operation {
        name: "ModelCubes",
        action: false,
        parameters: &[],
        bound: false,
        returns: "Collection(@Cube)",
        entity_set: "Cubes",
    },
    Operation {
        name: "ControlCubes",
        action: false,
        parameters: &[],
        bound: false,
        returns: "Collection(@Cube)",
        entity_set: "Cubes",
    },
    Operation {
        name: "ModelDimensions",
        action: false,
        parameters: &[],
        bound: false,
        returns: "Collection(@Dimension)",
        entity_set: "Dimensions",
    },
    Operation {
        name: "ControlDimensions",
        action: false,
        parameters: &[],
        bound: false,
        returns: "Collection(@Dimension)",
        entity_set: "Dimensions",
    },
];

/// An entity type by its name.
pub fn entity_type(name: &str) -> Option<&'static EntityType> {
    ENTITIES.iter().find(|e| e.name == name)
}

/// The entity type of what the REST graph calls `node` (a set of members
/// by itself is an axis without a cellset).
pub fn of_node(node: &str) -> Option<&'static EntityType> {
    let node = if node == "MemberSet" { "CellsetAxis" } else { node };
    ENTITIES.iter().find(|e| !e.node.is_empty() && e.node == node)
}

/// The navigation properties of a node's type, in their order here.
pub fn navigation_names(node: &str) -> &'static [&'static str] {
    static NAMES: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        ENTITIES
            .iter()
            .filter(|e| !e.node.is_empty())
            .map(|e| (e.node, e.navigation.iter().map(|n| n.name).collect()))
            .collect()
    });
    let node = if node == "MemberSet" { "CellsetAxis" } else { node };
    names.get(node).map_or(&[], Vec::as_slice)
}

/// The name of a node type's single-valued navigation property `name`
/// (any case), if it has one.
pub fn single_navigation(node: &str, name: &str) -> Option<&'static str> {
    static ONES: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    let ones = ONES.get_or_init(|| {
        ENTITIES
            .iter()
            .filter(|e| !e.node.is_empty())
            .map(|e| (e.node, e.navigation.iter().filter(|n| !n.many).map(|n| n.name).collect()))
            .collect()
    });
    let node = if node == "MemberSet" { "CellsetAxis" } else { node };
    ones.get(node)?.iter().find(|n| n.eq_ignore_ascii_case(name)).copied()
}

/// What the REST graph calls the entities a navigation property of a
/// node's type leads to (empty: no such property).
pub fn navigation_node(node: &str, property: &str) -> &'static str {
    let target = of_node(node).and_then(|e| e.navigation.iter().find(|n| n.name == property)).map(|n| n.target);
    match target {
        // (A member of a tuple is a member to the graph.)
        Some("TupleMember") => "Member",
        Some(t) => entity_type(t).map_or("", |e| e.node),
        None => "",
    }
}

/// Whether a property of a node's type holds integers (an `Edm.Int32`, an
/// `Edm.Int64` or an enum): `div` of two integers gives the whole part.
pub fn integral(node: &str, property: &str) -> bool {
    of_node(node)
        .and_then(|e| e.properties.iter().find(|p| p.name.eq_ignore_ascii_case(property)))
        .is_some_and(|p| matches!(p.edm, INT | LONG) || p.edm.starts_with('@'))
}

/// Every property and navigation property an entity of a type may hold,
/// those of its base type included (`None`: no such type).
pub fn declared(name: &str) -> Option<(Vec<&'static str>, bool)> {
    let e = entity_type(name)?;
    let mut names: Vec<&'static str> = e.properties.iter().map(|p| p.name).collect();
    names.extend(e.navigation.iter().map(|n| n.name));
    let mut open = e.open;
    if !e.base.is_empty() {
        let (base, base_open) = declared(e.base)?;
        names.extend(base);
        open |= base_open;
    }
    Some((names, open))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table holds together: every navigation property, set, singleton
    /// and base type names an entity type that is there, keys are
    /// properties, and no name is there twice.
    #[test]
    fn the_schema_holds_together() {
        let mut seen = std::collections::HashSet::new();
        for e in ENTITIES {
            assert!(seen.insert(e.name), "{} twice", e.name);
            for n in e.navigation {
                assert!(entity_type(n.target).is_some(), "{}.{} leads to {}", e.name, n.name, n.target);
            }
            assert!(e.base.is_empty() || entity_type(e.base).is_some(), "{} of {}", e.name, e.base);
            let (names, _) = declared(e.name).unwrap();
            for k in e.key {
                assert!(names.contains(k), "{} has no {k}", e.name);
            }
            let unique: std::collections::HashSet<_> = names.iter().collect();
            assert_eq!(unique.len(), names.len(), "{} names a property twice", e.name);
        }
        for (set, of) in SETS {
            assert!(entity_type(of).is_some(), "{set} of {of}");
        }
        for (single, of) in SINGLETONS {
            assert!(entity_type(of).is_some() || SECTIONS.contains(of), "{single} of {of}");
        }
        for c in COMPLEX {
            for n in c.navigation {
                assert!(entity_type(n.target).is_some(), "{}.{}", c.name, n.name);
            }
        }
    }
}
