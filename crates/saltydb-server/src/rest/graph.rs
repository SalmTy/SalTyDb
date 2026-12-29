//! The entity graph: what a path names ([`Node`]), its properties and its navigations.

use super::*;

#[derive(Clone)]
pub(crate) enum Node {
    Dimension(Arc<Dimension>),
    Hierarchy(Arc<Dimension>, String),
    Element(Arc<Dimension>, Arc<str>, ElementId),
    Edge(Arc<Dimension>, String, Edge),
    ElementAttribute(Arc<Dimension>, String, String),
    /// A subset (dimension, hierarchy, subset, owner).
    Subset(Arc<Dimension>, String, Arc<saltydb_core::dimension::Subset>, SubsetOwner),
    /// A public cube view.
    /// (cube, view, private)
    View(Arc<Cube>, Arc<saltydb_core::view::View>, bool),
    /// A user, its groups, and whether it is an administrator (in `ADMIN`,
    /// or the configured administrator).
    User(Box<saltydb_core::security::UserInfo>, Vec<String>, bool),
    Group(String),
    /// The request's session (`ActiveSession`).
    Session,
    /// A cube and its rules text.
    Cube(Arc<Cube>, Option<Arc<str>>),
    Cellset(Arc<Cellset>),
    /// A cellset axis; without a cellset it is an `ExecuteMDXSetExpression`
    /// result (`MemberSet`).
    Axis(Option<Arc<Cellset>>, Arc<AxisResult>, usize),
    /// A tuple of an axis; of a cellset's, with the path of the axis's
    /// tuples (`Cellsets('id')/Axes(1)/Tuples`).
    Tuple(Arc<AxisResult>, usize, Option<Arc<str>>),
    /// A member; a tuple's with where it is on its axis, which says its
    /// `DisplayInfo` and `DisplayInfoAbove` to a reader of them.
    Member(Box<AxisMember>, Option<OnAxis>),
    /// A level of a hierarchy, by MDX depth (root = 0).
    Level(Arc<Dimension>, String, u32),
    Cell(Arc<Cellset>, usize),
    /// An element's attributes in a language (`None`: as they are without).
    Locale(Arc<Dimension>, Arc<str>, ElementId, Option<String>, Arc<Vec<(String, CellValue)>>),
}

/// A place in a tuple of an axis.
#[derive(Clone)]
pub(crate) struct OnAxis {
    axis: Arc<AxisResult>,
    tuple: usize,
    member: usize,
}

impl OnAxis {
    fn member(&self) -> saltydb_core::mdx::TupleMember<'_> {
        self.axis.tuples.at(self.tuple).get(self.member).expect("a member of the tuple")
    }
}

/// Where a subset lives.
#[derive(Clone, PartialEq)]
pub(crate) enum SubsetOwner {
    Public,
    Private,
    /// Of the request's session.
    Session,
    /// An unnamed subset of a native view's axis (cube, view).
    View(String, String),
}

pub(super) enum Nav {
    One(Node),
    /// A single-valued navigation property without a target (null).
    Null(&'static str),
    Many(Vec<Node>),
}

impl Node {
    pub(super) fn type_name(&self) -> &'static str {
        match self {
            Node::Dimension(_) => "Dimension",
            Node::Hierarchy(..) => "Hierarchy",
            Node::Element(..) => "Element",
            Node::Edge(..) => "Edge",
            Node::ElementAttribute(..) => "ElementAttribute",
            Node::Subset(..) => "Subset",
            Node::View(..) => "View",
            Node::User(..) => "User",
            Node::Group(_) => "Group",
            Node::Session => "Session",
            Node::Cube(..) => "Cube",
            Node::Cellset(_) => "Cellset",
            Node::Axis(Some(_), ..) => "CellsetAxis",
            Node::Axis(None, ..) => "MemberSet",
            Node::Tuple(..) => "Tuple",
            Node::Member(..) => "Member",
            Node::Level(..) => "Level",
            Node::Cell(..) => "Cell",
            Node::Locale(..) => "LocalizedAttributes",
        }
    }

    /// Navigation properties in metadata order.
    pub(super) fn nav_props(&self) -> &'static [&'static str] {
        nav_props_for(self.type_name())
    }

    fn name(&self) -> String {
        match self {
            Node::Dimension(d) => d.name().to_string(),
            Node::Hierarchy(d, h) => hier(d, h).name().to_string(),
            Node::Element(d, _, id) => d.element_name(*id).to_string(),
            Node::Edge(d, _, e) => {
                format!("{}->{}", d.element_name(e.parent), d.element_name(e.child))
            }
            Node::ElementAttribute(_, _, a) => a.clone(),
            Node::Subset(_, _, s, _) => s.name.clone(),
            Node::View(_, v, _) => v.name.clone(),
            Node::User(u, ..) => u.name.clone(),
            Node::Group(g) => g.clone(),
            Node::Session => String::new(),
            Node::Cube(c, _) => c.name().to_string(),
            Node::Cellset(c) => c.id.clone(),
            Node::Axis(_, _, i) | Node::Tuple(_, i, _) | Node::Cell(_, i) => i.to_string(),
            Node::Member(m, _) => m.name.to_string(),
            Node::Level(_, _, n) => n.to_string(),
            Node::Locale(_, _, _, culture, _) => culture.clone().unwrap_or_else(|| "Default".into()),
        }
    }

    /// Canonical path of the collection that contains this entity.
    pub(super) fn collection_path(&self) -> String {
        match self {
            Node::Dimension(_) => "Dimensions".into(),
            Node::Hierarchy(d, _) => format!("Dimensions{}/Hierarchies", key(d.name())),
            Node::Element(d, h, _) => {
                format!("Dimensions{}/Hierarchies{}/Elements", key(d.name()), key(hier(d, h).name()))
            }
            Node::Edge(d, h, _) => format!("Dimensions{}/Hierarchies{}/Edges", key(d.name()), key(hier(d, h).name())),
            Node::ElementAttribute(d, h, _) => {
                format!("Dimensions{}/Hierarchies{}/ElementAttributes", key(d.name()), key(hier(d, h).name()))
            }
            Node::Subset(d, h, _, owner) => format!(
                "Dimensions{}/Hierarchies{}/{}",
                key(d.name()),
                key(hier(d, h).name()),
                match owner {
                    SubsetOwner::Public => "Subsets",
                    SubsetOwner::Private => "PrivateSubsets",
                    SubsetOwner::Session => "SessionSubsets",
                    SubsetOwner::View(..) => "ViewPrivateSubsets",
                }
            ),
            Node::View(c, _, private) => {
                format!("Cubes{}/{}", key(c.name()), if *private { "PrivateViews" } else { "Views" })
            }
            Node::User(..) => "Users".into(),
            Node::Group(_) => "Groups".into(),
            Node::Session => "ActiveSession".into(),
            Node::Cube(..) => "Cubes".into(),
            Node::Cellset(_) => "Cellsets".into(),
            Node::Axis(Some(cs), ..) => format!("Cellsets{}/Axes", key(&cs.id)),
            Node::Axis(None, ..) => "MemberSets".into(),
            Node::Tuple(_, _, Some(path)) => path.to_string(),
            Node::Tuple(..) => "Tuples".into(),
            Node::Member(m, _) => {
                format!("Dimensions{}/Hierarchies{}/Members", key(m.dimension.name()), key(&m.hierarchy))
            }
            Node::Level(d, h, _) => format!("Dimensions{}/Hierarchies{}/Levels", key(d.name()), key(hier(d, h).name())),
            Node::Cell(cs, _) => format!("Cellsets{}/Cells", key(&cs.id)),
            Node::Locale(d, h, id, ..) => {
                format!("{}/LocalizedAttributes", Node::Element(d.clone(), h.clone(), *id).entity_path())
            }
        }
    }

    /// The key property of the kinds of entity that show an `@odata.id`
    /// when it is not selected (see `odata_id`, which builds the id).
    pub(super) fn key_prop(&self) -> Option<&'static str> {
        match self {
            Node::Cell(..) | Node::Axis(Some(_), ..) => Some("Ordinal"),
            Node::Member(..) | Node::Subset(..) | Node::Element(..) => Some("Name"),
            // (And `ParentName`: see `key_selected`.)
            Node::Edge(..) => Some("ComponentName"),
            _ => None,
        }
    }

    /// Whether a selection holds the whole key of the entity (an edge's is
    /// its parent's name and its component's).
    pub(super) fn key_selected(&self, select: &[String]) -> bool {
        let has = |k: &str| select.iter().any(|s| s.eq_ignore_ascii_case(k));
        match self {
            Node::Edge(..) => has("ParentName") && has("ComponentName"),
            _ => self.key_prop().is_none_or(has),
        }
    }

    /// `@odata.id` used when the key property is not selected (the reference server does
    /// this for cells and members).
    pub(super) fn odata_id(&self) -> Option<(&'static str, String)> {
        match self {
            Node::Cell(cs, i) => Some(("Ordinal", format!("Cellsets{}/Cells({i})", key(&cs.id)))),
            Node::Member(m, _) => Some(("Name", format!("{}{}", self.collection_path(), key(&m.name)))),
            Node::Edge(d, h, e) => Some((
                "ComponentName",
                format!(
                    "Dimensions{}/Hierarchies{}/Edges(ParentName={},ComponentName={})",
                    key(d.name()),
                    key(hier(d, h).name()),
                    quoted(d.element_name(e.parent)),
                    quoted(d.element_name(e.child))
                ),
            )),
            Node::Axis(Some(cs), _, i) => Some(("Ordinal", format!("Cellsets{}/Axes({i})", key(&cs.id)))),
            Node::Subset(_, _, s, owner) => Some((
                "Name",
                match owner {
                    // The reference server keys an unnamed view subset by its view's path.
                    SubsetOwner::View(c, v) => format!(
                        "{}('Cubes(''{}'')/Views(''{}'')')",
                        self.collection_path(),
                        c.replace('\'', "''''"),
                        v.replace('\'', "''''")
                    ),
                    _ => format!("{}{}", self.collection_path(), key(&s.name)),
                },
            )),
            // The reference server percent-encodes quotes in element ids instead of doubling them.
            Node::Element(d, _, id) => {
                let k = key(d.element_name(*id));
                let inner = k[2..k.len() - 2].replace("''", "%27");
                Some(("Name", format!("{}('{inner}')", self.collection_path())))
            }
            _ => None,
        }
    }

    /// Collection part of an entity's context URL (views add their type).
    pub(super) fn context_path(&self) -> String {
        match self {
            Node::View(_, v, _) => format!(
                "{}/{}.{}",
                self.collection_path(),
                crate::compat::TYPE_NAMESPACE,
                match v.kind {
                    saltydb_core::view::ViewKind::Mdx { .. } => "MDXView",
                    saltydb_core::view::ViewKind::Native(_) => "NativeView",
                }
            ),
            _ => self.collection_path(),
        }
    }

    /// Canonical path of the entity itself (used for `Location`).
    pub(super) fn entity_path(&self) -> String {
        let k = match self {
            Node::Edge(d, _, e) => format!(
                "(ParentName={},ComponentName={})",
                &key(d.element_name(e.parent))[1..key(d.element_name(e.parent)).len() - 1],
                &key(d.element_name(e.child))[1..key(d.element_name(e.child)).len() - 1]
            ),
            Node::Level(_, _, n) => format!("({n})"),
            other => key(&other.name()),
        };
        format!("{}{k}", self.collection_path())
    }

    /// Canonical collection path for a collection navigation property.
    pub(super) fn nav_collection_path(&self, nav: &str) -> String {
        match (self, nav) {
            (Node::Element(..) | Node::Hierarchy(..) | Node::Cube(..), "LocalizedAttributes" | "ViewAttributes") => {
                format!("{}/{nav}", self.entity_path())
            }
            (Node::Dimension(d), _) => format!("Dimensions{}/Hierarchies", key(d.name())),
            (Node::Axis(Some(cs), _, i), _) => format!("Cellsets{}/Axes({i})/Tuples", key(&cs.id)),
            (Node::Hierarchy(d, h), "Elements") => {
                format!("Dimensions{}/Hierarchies{}/Elements", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Hierarchy(d, h), "Edges") => {
                format!("Dimensions{}/Hierarchies{}/Edges", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Hierarchy(d, h), "Subsets") => {
                format!("Dimensions{}/Hierarchies{}/Subsets", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Hierarchy(d, h), "Members") => {
                format!("Dimensions{}/Hierarchies{}/Members", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Hierarchy(d, h), "Levels") => {
                format!("Dimensions{}/Hierarchies{}/Levels", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Level(d, h, _), _) => {
                format!("Dimensions{}/Hierarchies{}/Members", key(d.name()), key(hier(d, h).name()))
            }
            // (A member's children are members of its hierarchy.)
            (Node::Member(m, _), "Children") => {
                format!("Dimensions{}/Hierarchies{}/Members", key(m.dimension.name()), key(&m.hierarchy))
            }
            (Node::Hierarchy(d, h), "SessionSubsets") => {
                format!("Dimensions{}/Hierarchies{}/SessionSubsets", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Hierarchy(d, h), "PrivateSubsets") => {
                format!("Dimensions{}/Hierarchies{}/PrivateSubsets", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Hierarchy(d, h), _) => {
                format!("Dimensions{}/Hierarchies{}/ElementAttributes", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Subset(d, h, ..), "Elements") => {
                format!("Dimensions{}/Hierarchies{}/Elements", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Element(d, h, _), "Edges") => {
                format!("Dimensions{}/Hierarchies{}/Edges", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Element(d, h, _), _) => {
                format!("Dimensions{}/Hierarchies{}/Elements", key(d.name()), key(hier(d, h).name()))
            }
            (Node::Cube(c, _), "Views") => format!("Cubes{}/Views", key(c.name())),
            (Node::Cube(c, _), "PrivateViews") => format!("Cubes{}/PrivateViews", key(c.name())),
            (Node::Cube(..), _) => "Dimensions".into(),
            (Node::Cellset(cs), "Axes") => format!("Cellsets{}/Axes", key(&cs.id)),
            (Node::Cellset(cs), _) => format!("Cellsets{}/Cells", key(&cs.id)),
            _ => String::new(),
        }
    }

    pub(super) fn props(&self, model: &Model) -> Map<String, Value> {
        self.props_for(model, None)
    }

    /// All the properties, as the entity's tag is of them: a hierarchy's
    /// `Cardinality` is that of all of its members, whoever asks. (What a
    /// user sees of them is counted where it is shown alone: with the tag
    /// of every page of a large dimension's elements, all of them were.)
    pub(super) fn tag_props(&self, model: &Model) -> Map<String, Value> {
        match self {
            Node::Hierarchy(d, h) => hierarchy_props(d, hier(d, h), |_| true, |h| h.instances()),
            _ => self.props(model),
        }
    }

    /// The properties, for a request that selects `select` of them (`None`:
    /// all). Properties that cost something to work out and that nothing
    /// else needs (a member's attributes: a read per attribute, for every
    /// member of every tuple of an axis) are left out when not selected.
    pub(super) fn props_for(&self, model: &Model, select: Option<&[String]>) -> Map<String, Value> {
        let wants = |name: &str| {
            select.is_none_or(|s| {
                s.iter().any(|x| {
                    x == "*"
                        || x.eq_ignore_ascii_case(name)
                        || (x.len() > name.len()
                            && x.as_bytes()[name.len()] == b'/'
                            && x[..name.len()].eq_ignore_ascii_case(name))
                })
            })
        };
        // An entity that shows a tag has it of all its properties: all of
        // them are worked out then. Without metadata (and for the entities
        // without a tag) only what is selected is.
        let tagged = matches!(
            self,
            Node::Dimension(_)
                | Node::Hierarchy(..)
                | Node::Element(..)
                | Node::Subset(..)
                | Node::View(..)
                | Node::Cube(..)
        );
        let all = tagged && !plain_metadata();
        let keep = |name: &str| all || wants(name);
        let mut m = Map::new();
        match self {
            Node::Dimension(d) => {
                if keep("Name") {
                    m.insert("Name".into(), d.name().into());
                }
                if keep("UniqueName") {
                    m.insert("UniqueName".into(), format!("[{}]", d.name()).into());
                }
                if keep("AllLeavesHierarchyName") {
                    m.insert("AllLeavesHierarchyName".into(), d.all_leaves_hierarchy_name().into());
                }
                if keep("Attributes") {
                    m.insert("Attributes".into(), caption(d.name()));
                }
            }
            Node::Hierarchy(d, h) => {
                return hierarchy_props(d, hier(d, h), keep, |h| match wants("Cardinality") {
                    true => principal().seen_in(model, d, h).map_or_else(|| h.instances(), |s| s.places),
                    // (For the tag alone: see `tag_props`.)
                    false => h.instances(),
                });
            }
            Node::Element(d, h, id) => {
                let h = hier(d, h);
                let name = d.element_name(*id);
                if keep("Name") {
                    m.insert("Name".into(), name.into());
                }
                if keep("UniqueName") {
                    m.insert("UniqueName".into(), format!("[{}].[{}].[{}]", d.name(), h.name(), name).into());
                }
                if keep("Type") {
                    m.insert("Type".into(), d.element_type(*id).as_str().into());
                }
                if keep("Level") {
                    m.insert("Level".into(), d.element_level(h, *id).into());
                }
                if keep("Index") {
                    m.insert("Index".into(), (h.index_of(*id).unwrap_or(0) + 1).into());
                }
                if keep("Attributes") {
                    m.insert("Attributes".into(), element_attributes(d, *id));
                }
            }
            Node::Level(d, h, n) => {
                let hh = hier(d, h);
                let name = hh.level_name(*n);
                if keep("Number") {
                    m.insert("Number".into(), (*n).into());
                }
                if keep("UniqueName") {
                    m.insert("UniqueName".into(), format!("[{}].[{}].[{}]", d.name(), hh.name(), name).into());
                }
                if keep("Name") {
                    m.insert("Name".into(), name.into());
                }
                if wants("Cardinality") {
                    let count = match principal().seen_in(model, d, hh) {
                        Some(seen) => seen.levels.get(*n as usize).copied().unwrap_or(0),
                        None => hh.depth_table().iter().filter(|x| **x == *n).count(),
                    };
                    m.insert("Cardinality".into(), count.into());
                }
                if keep("Type") {
                    m.insert("Type".into(), 1.into());
                }
            }
            Node::Locale(.., values) => {
                if keep("LocaleID") {
                    m.insert("LocaleID".into(), self.name().into());
                }
                if keep("Attributes") {
                    let json = |v: &CellValue| match v {
                        CellValue::String(t) => Value::from(t.clone()),
                        CellValue::Number(n) => num(*n),
                    };
                    let attrs: Map<String, Value> = values.iter().map(|(a, v)| (a.clone(), json(v))).collect();
                    m.insert("Attributes".into(), Value::Object(attrs));
                }
            }
            Node::Edge(d, _, e) => {
                if keep("ParentName") {
                    m.insert("ParentName".into(), d.element_name(e.parent).into());
                }
                if keep("ComponentName") {
                    m.insert("ComponentName".into(), d.element_name(e.child).into());
                }
                if keep("Weight") {
                    m.insert("Weight".into(), num(e.weight));
                }
            }
            Node::ElementAttribute(d, _, a) => {
                let def = d.attribute(a).expect("attribute resolved during navigation");
                if keep("Name") {
                    m.insert("Name".into(), def.name.clone().into());
                }
                if keep("Type") {
                    m.insert("Type".into(), def.kind.as_str().into());
                }
            }
            Node::User(u, stored, administrator) => {
                let who = principal();
                let groups = &groups_shown(&who, u, stored);
                let administrator = &(*administrator
                    || own(&who, u) && who.given.iter().any(|g| g.eq_ignore_ascii_case(saltydb_core::security::ADMIN)));
                if keep("Name") {
                    m.insert("Name".into(), u.name.clone().into());
                }
                if keep("FriendlyName") {
                    m.insert("FriendlyName".into(), u.friendly_name.clone().into());
                }
                if keep("Password") {
                    m.insert("Password".into(), Value::Null);
                }
                if keep("Type") {
                    m.insert("Type".into(), user_type(groups, *administrator).into());
                }
                if keep("IsActive") {
                    m.insert("IsActive".into(), user_active(&u.name).into());
                }
                if keep("Enabled") {
                    m.insert("Enabled".into(), u.enabled.into());
                }
            }
            Node::Group(g) => {
                if keep("Name") {
                    m.insert("Name".into(), g.clone().into());
                }
            }
            Node::Session => {}
            Node::View(_, v, _) => {
                use saltydb_core::view::ViewKind;
                m.insert(
                    "@odata.type".into(),
                    match &v.kind {
                        ViewKind::Mdx { .. } => format!("#{}", crate::compat::type_name("MDXView")),
                        ViewKind::Native(_) => format!("#{}", crate::compat::type_name("NativeView")),
                    }
                    .into(),
                );
                if keep("Name") {
                    m.insert("Name".into(), v.name.clone().into());
                }
                if keep("Attributes") {
                    m.insert("Attributes".into(), caption(&v.name));
                }
                match &v.kind {
                    ViewKind::Mdx { mdx, .. } => {
                        if keep("MDX") {
                            m.insert("MDX".into(), mdx.clone().into());
                        }
                    }
                    ViewKind::Native(n) => {
                        let empties = |k: usize| Value::Array((0..k).map(|_| json!({})).collect());
                        if keep("Columns") {
                            m.insert("Columns".into(), empties(n.columns.len()));
                        }
                        if keep("Rows") {
                            m.insert("Rows".into(), empties(n.rows.len()));
                        }
                        if keep("Titles") {
                            m.insert("Titles".into(), empties(n.titles.len()));
                        }
                        if keep("SuppressEmptyColumns") {
                            m.insert("SuppressEmptyColumns".into(), n.suppress_empty_columns.into());
                        }
                        if keep("SuppressEmptyRows") {
                            m.insert("SuppressEmptyRows".into(), n.suppress_empty_rows.into());
                        }
                        if keep("FormatString") {
                            m.insert("FormatString".into(), n.format_string.clone().into());
                        }
                    }
                }
            }
            Node::Subset(d, h, sub, _) => {
                let hh = hier(d, h);
                if keep("Name") {
                    m.insert("Name".into(), sub.name.clone().into());
                }
                let unique = if sub.name.is_empty() {
                    String::new()
                } else {
                    format!("[{}].[{}].[{}]", d.name(), hh.name(), sub.name)
                };
                if keep("UniqueName") {
                    m.insert("UniqueName".into(), unique.into());
                }
                if keep("Expression") {
                    m.insert("Expression".into(), sub.expression.clone().map_or(Value::Null, Value::String));
                }
                if keep("Attributes") {
                    m.insert("Attributes".into(), caption(&sub.name));
                }
            }
            Node::Cube(c, rules) => {
                if keep("Name") {
                    m.insert("Name".into(), c.name().into());
                }
                if keep("Rules") {
                    m.insert("Rules".into(), rules.as_ref().map_or(Value::Null, |r| Value::String(r.to_string())));
                }
                if keep("DrillthroughRules") {
                    m.insert("DrillthroughRules".into(), Value::Null);
                }
                if keep("LastSchemaUpdate") {
                    m.insert("LastSchemaUpdate".into(), iso_ms(c.created_ms()).into());
                }
                if keep("LastDataUpdate") {
                    m.insert("LastDataUpdate".into(), iso_ms(c.data_updated_ms()).into());
                }
                if keep("Attributes") {
                    m.insert("Attributes".into(), caption(c.name()));
                }
            }
            Node::Cellset(cs) => {
                if keep("ID") {
                    m.insert("ID".into(), cs.id.clone().into());
                }
            }
            Node::Axis(_, a, ordinal) => {
                if keep("Ordinal") {
                    m.insert("Ordinal".into(), (*ordinal).into());
                }
                if keep("Cardinality") {
                    m.insert("Cardinality".into(), a.tuples.len().into());
                }
            }
            Node::Tuple(_, i, _) => {
                if keep("Ordinal") {
                    m.insert("Ordinal".into(), (*i).into());
                }
            }
            Node::Member(mem, display) => {
                if keep("Name") {
                    m.insert("Name".into(), (&*mem.name).into());
                }
                if keep("UniqueName") {
                    m.insert("UniqueName".into(), (&*mem.unique_name).into());
                }
                if keep("Type") {
                    m.insert("Type".into(), if mem.element.is_some() { "Regular" } else { "Formula" }.into());
                }
                if keep("Ordinal") {
                    m.insert("Ordinal".into(), mem.ordinal.into());
                }
                if keep("IsPlaceholder") {
                    m.insert("IsPlaceholder".into(), false.into());
                }
                if keep("Weight") {
                    m.insert("Weight".into(), num(mem.weight));
                }
                if wants("Attributes") {
                    m.insert("Attributes".into(), member_attributes(mem));
                }
                if let Some(place) = display {
                    if keep("DisplayInfo") {
                        m.insert("DisplayInfo".into(), place.member().display_info().into());
                    }
                    if keep("DisplayInfoAbove") {
                        m.insert("DisplayInfoAbove".into(), place.member().display_info_above().into());
                    }
                }
            }
            Node::Cell(cs, i) => {
                // Only what is selected: a cell is put together from the
                // cellset's columns, its value formatted and its picklist
                // copied, for each property that is not shown otherwise
                // (and `HasDrillthrough` asks the model, see `model_props`).
                let cells = cs.cells.read();
                let Some(c) = cells.view(*i) else { return m };
                for name in CELL_PROPERTIES {
                    if wants(name) {
                        m.insert(name.into(), cell_property(&c, *i, name));
                    }
                }
            }
        }
        m
    }

    pub(super) fn etag(&self, props: &Map<String, Value>) -> Option<String> {
        match self {
            Node::Dimension(_) | Node::Element(..) | Node::Cube(..) => Some(etag(&self.collection_path(), props)),
            // What the properties do not show is part of the tag too: one
            // changed since it was read must not have the tag it had.
            Node::Hierarchy(d, h) => {
                let h = hier(d, h);
                let seed = format!("{}:{:x}", self.collection_path(), d.fingerprint(h));
                // (See `tag_props`.)
                let all = Value::from(h.instances());
                if props.get("Cardinality").is_none_or(|shown| *shown == all) {
                    return Some(etag(&seed, props));
                }
                let mut props = props.clone();
                props.insert("Cardinality".into(), all);
                Some(etag(&seed, &props))
            }
            Node::Subset(_, _, s, _) => Some(etag(&format!("{}:{:?}", self.collection_path(), s.elements), props)),
            Node::View(_, v, _) => match &v.kind {
                saltydb_core::view::ViewKind::Mdx { .. } => Some(etag(&self.collection_path(), props)),
                saltydb_core::view::ViewKind::Native(n) => {
                    Some(etag(&format!("{}:{n:?}", self.collection_path()), props))
                }
            },
            _ => None,
        }
    }

    pub(super) fn nav(&self, model: &Model, prop: &str) -> Option<Nav> {
        let p = prop.to_ascii_lowercase();
        // Element security hides an element wherever it would show.
        let who = principal();
        // (A kept cellset's members are of its dimensions as its query had
        // them: in one edited or made again since, where element security
        // judges them, each is judged as the element of its name now, and
        // hidden where there is none; the element now at its id may be
        // another one.)
        let now = std::cell::OnceCell::new();
        let readable = |d: &Dimension, id: ElementId| {
            let now = now.get_or_init(|| {
                let secured = !who.admin && saltydb_core::security::secures_elements(model, d.name());
                model.dimension(d.name()).ok().filter(|_| secured).cloned()
            });
            let id = match now {
                Some(now) if now.version() != d.version() => match d.element_in(id, now) {
                    Some(id) => id,
                    None => return false,
                },
                _ => id,
            };
            who.element_allows(model, d.name(), id, saltydb_core::security::Level::Read)
        };
        // A dimension the caller may not read, reached through a cube or a
        // cellset that uses it, shows its name and no more (security M6).
        if let Node::Dimension(d) | Node::Hierarchy(d, _) = self {
            if !who.finds_dimension(model, d.name()) {
                return Some(match p.as_str() {
                    "dimension" => Nav::One(Node::Dimension(d.clone())),
                    "defaulthierarchy" => Nav::Null("Hierarchy"),
                    "defaultmember" => Nav::Null("Member"),
                    "hierarchies" | "levels" | "members" | "edges" | "elementattributes" | "subsets"
                    | "privatesubsets" | "sessionsubsets" | "elements" => Nav::Many(Vec::new()),
                    _ => return None,
                });
            }
        }
        // Nor from a member of it, on to the others, nor from a subset of it
        // (a view's, whose rows, columns or titles are of such a dimension).
        let of = match self {
            Node::Level(d, ..) | Node::Element(d, ..) | Node::Subset(d, ..) => Some(d),
            Node::Member(m, _) => Some(&m.dimension),
            _ => None,
        };
        if of.is_some_and(|d| !who.dimension_level(model, d.name()).can_read()) {
            match p.as_str() {
                "members" | "children" | "components" | "parents" | "edges" | "elements" => {
                    return Some(Nav::Many(Vec::new()))
                }
                "parent" => return Some(Nav::Null("Member")),
                _ => {}
            }
        }
        Some(match (self, p.as_str()) {
            (Node::Dimension(d), "hierarchies") => {
                Nav::Many(d.hierarchies().map(|h| Node::Hierarchy(d.clone(), h.name().to_string())).collect())
            }
            (Node::Dimension(d), "defaulthierarchy") => match d.default_hierarchy() {
                Some(h) => Nav::One(Node::Hierarchy(d.clone(), h.name().to_string())),
                None => Nav::Null("Hierarchy"),
            },
            (Node::Hierarchy(d, _), "dimension") => Nav::One(Node::Dimension(d.clone())),
            (Node::Hierarchy(d, h), "levels") => {
                let levels = levels_seen(model, d, hier(d, h));
                Nav::Many((0..levels).map(|n| Node::Level(d.clone(), h.clone(), n)).collect())
            }
            (Node::Hierarchy(d, h), "defaultmember") => {
                let hh = hier(d, h);
                let e = hh
                    .default_member_name()
                    .and_then(|n| d.find_in(hh, n))
                    .filter(|e| readable(d, *e))
                    .or_else(|| hh.roots().find(|e| readable(d, *e)))
                    .or_else(|| hh.members().find(|e| readable(d, *e)));
                match e {
                    Some(e) => Nav::One(Node::Member(Box::new(plain_member(model, d, h, e)), None)),
                    None => Nav::Null("Member"),
                }
            }
            // The hierarchy's members in its order: each parent before its
            // children, a member under each of its parents, as on the
            // reference server (one met again under another parent named
            // `[parent^member]`). Where that would be more than
            // `MEMBER_OCCURRENCES` (members shared under many parents, many
            // levels deep), each member once.
            (Node::Hierarchy(d, h), "members") => {
                let hh = hier(d, h);
                let tables = hh.member_tables();
                let total = hh.members().map(|e| tables.ordinal(e)).max().unwrap_or(0);
                let every = total <= MEMBER_OCCURRENCES;
                let mut seen = std::collections::HashSet::new();
                // (To a reader some elements are hidden from: under each
                // parent they read, once where they read none, as they are
                // counted. Once more would be a hidden parent.)
                let several = !who.sees_every_element() && !tables.is_single();
                let mut order: Vec<(ElementId, Option<ElementId>)> = Vec::with_capacity(hh.len());
                let mut stack: Vec<(ElementId, Option<ElementId>)> = hh.roots().map(|r| (r, None)).collect();
                stack.reverse();
                while let Some((e, p)) = stack.pop() {
                    let hidden_parent = several && p.is_some_and(|p| !readable(d, p));
                    if hidden_parent && hh.parents(e).iter().any(|p| readable(d, *p)) && readable(d, e) {
                        continue;
                    }
                    let first = seen.insert(e);
                    if !first && several && (hidden_parent || !readable(d, e)) {
                        continue;
                    }
                    if !first && !every {
                        continue;
                    }
                    order.push((e, p));
                    stack.extend(hh.children(e).iter().rev().map(|(c, _)| (*c, Some(e))));
                }
                let mut weights = std::collections::HashMap::new();
                let firsts = tables;
                Nav::Many(
                    order
                        .into_iter()
                        .filter(|(e, _)| readable(d, *e))
                        .map(|(e, p)| {
                            let mut m = plain_member_with(model, d, h, e, &mut weights);
                            // (Under a parent other than the one it is first met under.)
                            // (A parent the reader may not know of is not
                            // named.)
                            if let Some(p) = p.filter(|p| firsts.parent(e) != Some(*p) && readable(d, *p)) {
                                m.unique_name = format!(
                                    "[{}].[{}].[{}^{}]",
                                    d.name(),
                                    hh.name(),
                                    d.element_name(p),
                                    d.element_name(e)
                                )
                                .into();
                                m.weight = hh.children(p).iter().find(|(c, _)| *c == e).map_or(0.0, |(_, w)| *w);
                            }
                            Node::Member(Box::new(m), None)
                        })
                        .collect(),
                )
            }
            (Node::Level(d, h, _), "hierarchy") => Nav::One(Node::Hierarchy(d.clone(), h.clone())),
            (Node::Level(d, h, n), "members") => {
                let hh = hier(d, h);
                let depths = hh.depth_table();
                let mut weights = std::collections::HashMap::new();
                Nav::Many(
                    hh.members()
                        .filter(|e| depths.get(*e as usize) == Some(n) && readable(d, *e))
                        .map(|e| Node::Member(Box::new(plain_member_with(model, d, h, e, &mut weights)), None))
                        .collect(),
                )
            }
            (Node::Hierarchy(d, h), "edges") => {
                let edges = hier(d, h).edges().map(|e| Node::Edge(d.clone(), h.clone(), e));
                // (Unfiltered where nothing is hidden: the list is made at
                // its size, not grown edge by edge.)
                let hidden = !who.admin && saltydb_core::security::secures_elements(model, d.name());
                Nav::Many(match hidden {
                    false => edges.collect(),
                    true => edges
                        .filter(|n| matches!(n, Node::Edge(_, _, e) if readable(d, e.parent) && readable(d, e.child)))
                        .collect(),
                })
            }
            (Node::Hierarchy(d, h), "elementattributes") => Nav::Many(
                d.attributes().map(|a| Node::ElementAttribute(d.clone(), h.clone(), a.name.clone())).collect(),
            ),
            (Node::Hierarchy(d, h), "subsets") => Nav::Many(
                hier(d, h)
                    .subsets()
                    .map(|s| Node::Subset(d.clone(), h.clone(), Arc::new(s.clone()), SubsetOwner::Public))
                    .collect(),
            ),
            (Node::Hierarchy(d, h), "privatesubsets") => Nav::Many(
                model
                    .private_subsets(&principal().user, d.name(), hier(d, h).name())
                    .into_iter()
                    .map(|s| Node::Subset(d.clone(), h.clone(), s.clone(), SubsetOwner::Private))
                    .collect(),
            ),
            (Node::Hierarchy(d, h), "sessionsubsets") => Nav::Many(
                model
                    .session_subsets(d.name(), hier(d, h).name())
                    .into_iter()
                    .map(|s| Node::Subset(d.clone(), h.clone(), s.clone(), SubsetOwner::Session))
                    .collect(),
            ),
            (Node::Subset(d, h, ..), "hierarchy") => Nav::One(Node::Hierarchy(d.clone(), h.clone())),
            (Node::Subset(d, h, s, _), "elements") => {
                let hh = hier(d, h);
                let elements = match &s.expression {
                    None => s.elements.clone(),
                    // Dynamic subsets list their current members, worked
                    // out as the caller may see them (a top count or a
                    // filter over hidden members would shape the list).
                    // (Cells it goes by may be on other nodes.)
                    Some(expr) => principal()
                        .routed(|| {
                            saltydb_core::mdx::execute_set(
                                model,
                                expr,
                                saltydb_core::mdx::MdxOptions::default(),
                                &saltydb_core::security::ElementFilter::new(model, &principal()),
                            )
                        })
                        .map(|a| a.tuples.iter().filter_map(|t| t.first().map(|m| m.name.to_string())).collect())
                        .unwrap_or_else(|e| {
                            super::not_read(e);
                            Vec::new()
                        }),
                };
                let shared: Arc<str> = h.as_str().into();
                Nav::Many(
                    elements
                        .iter()
                        .filter_map(|e| d.try_lookup_in(hh, e))
                        .filter(|id| readable(d, *id))
                        .map(|id| Node::Element(d.clone(), shared.clone(), id))
                        .collect(),
                )
            }
            (Node::Element(d, h, _), "hierarchy") => Nav::One(Node::Hierarchy(d.clone(), h.to_string())),
            (Node::Element(d, h, id), "parents") => Nav::Many(
                hier(d, h)
                    .parents(*id)
                    .iter()
                    .filter(|p| readable(d, **p))
                    .map(|p| Node::Element(d.clone(), h.clone(), *p))
                    .collect(),
            ),
            (Node::Element(d, h, id), "components") => Nav::Many(
                hier(d, h)
                    .children(*id)
                    .iter()
                    .filter(|(c, _)| readable(d, *c))
                    .map(|(c, _)| Node::Element(d.clone(), h.clone(), *c))
                    .collect(),
            ),
            (Node::Element(d, h, id), "edges") => Nav::Many(
                hier(d, h)
                    .children(*id)
                    .iter()
                    .filter(|(c, _)| readable(d, *c))
                    .map(|&(c, w)| Node::Edge(d.clone(), h.to_string(), Edge { parent: *id, child: c, weight: w }))
                    .collect(),
            ),
            (Node::Element(d, h, id), "localizedattributes") => {
                let own = d
                    .attributes()
                    .filter_map(|a| {
                        let value = match model.attribute(d, &a.name, *id).ok().flatten()?.into_owned() {
                            AttrValue::Text(t) => CellValue::String(t),
                            AttrValue::Number(n) => CellValue::Number(n),
                        };
                        Some((a.name.clone(), value))
                    })
                    .collect();
                let locale = |culture: Option<String>, values: Vec<(String, CellValue)>| {
                    Node::Locale(d.clone(), h.clone(), *id, culture, Arc::new(values))
                };
                // (The attributes' own values only: values per language
                // are not kept.)
                Nav::Many(vec![locale(None, own)])
            }
            (Node::Hierarchy(..) | Node::Cube(..), "localizedattributes") | (Node::Cube(..), "viewattributes") => {
                Nav::Many(Vec::new())
            }
            (Node::Edge(d, h, e), "parent" | "component") => {
                let id = if p == "parent" { e.parent } else { e.child };
                Nav::One(Node::Element(d.clone(), h.as_str().into(), id))
            }
            (Node::View(c, ..), "cube") => Nav::One(cube_node(model, c)),
            (Node::Member(m, _), "level") => match m.element {
                Some(e) => {
                    let hh = hier(&m.dimension, &m.hierarchy);
                    Nav::One(Node::Level(
                        m.dimension.clone(),
                        m.hierarchy.to_string(),
                        // (The depth where it is first met, walking from the roots.)
                        hh.member_tables().depth(e).unwrap_or(0),
                    ))
                }
                None => Nav::Null("Level"),
            },
            (Node::User(u, groups, _), "groups") => {
                Nav::Many(groups_shown(&who, u, groups).into_iter().map(Node::Group).collect())
            }
            // (The users a group has, as `Users` lists them: all of them to
            // those who manage security, oneself to everybody else.)
            (Node::Group(g), "users") => Nav::Many(users_of(model, &who, g)),
            (Node::Hierarchy(d, h), "elements") => {
                let shared: Arc<str> = h.as_str().into();
                Nav::Many(
                    hier(d, h)
                        .members()
                        .filter(|id| readable(d, *id))
                        .map(|id| Node::Element(d.clone(), shared.clone(), id))
                        .collect(),
                )
            }
            (Node::Cube(c, _), "views") => {
                // The reference server lists native views by name, then MDX views by name.
                let mut views = model.views(c);
                views.sort_by_cached_key(|v| {
                    (matches!(v.kind, saltydb_core::view::ViewKind::Mdx { .. }), v.name.to_lowercase())
                });
                Nav::Many(views.into_iter().map(|v| Node::View(c.clone(), v, false)).collect())
            }
            (Node::Cube(c, _), "privateviews") => Nav::Many(
                model
                    .private_views(&principal().user, c)
                    .into_iter()
                    .rev()
                    .map(|v| Node::View(c.clone(), v, true))
                    .collect(),
            ),
            (Node::Cube(c, _), "dimensions") => Nav::Many(
                c.dimensions()
                    .iter()
                    .filter_map(|d| model.dimension(d).ok())
                    .filter(|d| who.finds_dimension(model, d.name()))
                    .map(|d| Node::Dimension(d.clone()))
                    .collect(),
            ),
            (Node::Cellset(cs), "cube") => match (&cs.database, model.cube(&cs.cube)) {
                // (The cube is as it is now, and so is the right to read it.)
                (None, Ok(c)) if who.cube_level(model, c.name()).can_read() => Nav::One(cube_node(model, c)),
                _ => Nav::Null("Cube"),
            },
            (Node::Cellset(cs), "axes") => {
                Nav::Many(cs.axes.iter().enumerate().map(|(i, a)| Node::Axis(Some(cs.clone()), a.clone(), i)).collect())
            }
            (Node::Cellset(cs), "cells") => {
                Nav::Many((0..cs.cells.read().len()).map(|i| Node::Cell(cs.clone(), i)).collect())
            }
            (Node::Axis(_, a, _), "hierarchies") => {
                Nav::Many(a.hierarchies.iter().map(|(d, h)| Node::Hierarchy(d.clone(), h.clone())).collect())
            }
            (Node::Axis(cs, a, n), "tuples") => {
                let path = tuples_path(cs.as_ref(), *n);
                Nav::Many((0..a.tuples.len()).map(|i| Node::Tuple(a.clone(), i, path.clone())).collect())
            }
            (Node::Cell(cs, i), "members") => {
                // The members of the cell's tuples, the last axis first.
                let mut o = *i;
                let mut tuples = Vec::new();
                for a in &cs.axes {
                    let n = a.tuples.len().max(1);
                    tuples.push(a.tuples.get(o % n).map(|t| (a, o % n, t.len())));
                    o /= n;
                }
                Nav::Many(
                    tuples
                        .into_iter()
                        .rev()
                        .flatten()
                        .flat_map(|(a, tuple, len)| (0..len).map(move |n| tuple_member(a, tuple, n)))
                        .collect(),
                )
            }
            (Node::Tuple(a, i, _), "members") => {
                Nav::Many((0..a.tuples.at(*i).len()).map(|n| tuple_member(a, *i, n)).collect())
            }
            (Node::Member(m, _), "hierarchy") => {
                Nav::One(Node::Hierarchy(m.dimension.clone(), m.hierarchy.to_string()))
            }
            (Node::Member(m, _), "element") => match m.element.filter(|e| readable(&m.dimension, *e)) {
                Some(e) => Nav::One(Node::Element(m.dimension.clone(), (&*m.hierarchy).into(), e)),
                None => Nav::Null("Element"),
            },
            (Node::Member(m, _), "parent") => {
                let hh = hier(&m.dimension, &m.hierarchy);
                // (A member listed under another parent names it: `[parent^member]`.)
                let named = m
                    .unique_name
                    .rsplit_once('^')
                    .and_then(|(head, _)| head.rsplit_once('[').map(|(_, p)| p.to_string()))
                    .and_then(|p| m.dimension.try_lookup_in(hh, &p));
                let parent = m
                    .element
                    .and_then(|e| named.or_else(|| hh.parents(e).first().copied()))
                    .filter(|p| readable(&m.dimension, *p));
                match parent {
                    Some(p) => {
                        Nav::One(Node::Member(Box::new(plain_member(model, &m.dimension, &m.hierarchy, p)), None))
                    }
                    None => Nav::Null("Member"),
                }
            }
            (Node::Member(m, _), "children") => Nav::Many(match m.element {
                Some(e) => {
                    let mut weights = std::collections::HashMap::new();
                    hier(&m.dimension, &m.hierarchy)
                        .children(e)
                        .iter()
                        .filter(|(c, _)| readable(&m.dimension, *c))
                        .map(|(c, _)| {
                            Node::Member(
                                Box::new(plain_member_with(model, &m.dimension, &m.hierarchy, *c, &mut weights)),
                                None,
                            )
                        })
                        .collect()
                }
                None => Vec::new(),
            }),
            _ => return None,
        })
    }

    /// Finds an entity in a navigation collection by key.
    pub(super) fn nav_key(&self, model: &Model, prop: &str, k: &Key) -> R<Node> {
        let p = prop.to_ascii_lowercase();
        if let Node::Dimension(d) | Node::Hierarchy(d, _) | Node::Level(d, ..) | Node::Element(d, ..) = self {
            if !principal().finds_dimension(model, d.name()) {
                return Err(Error::not_found("Dimension", d.name().to_string()).into());
            }
        }
        let named = by_name(k);
        let k = named.as_ref().unwrap_or(k);
        match (self, p.as_str(), k) {
            (Node::Cube(c, _), "views", Key::Single(name)) => Ok(Node::View(c.clone(), model.view(c, name)?, false)),
            (Node::Cube(c, _), "privateviews", Key::Single(name)) => {
                Ok(Node::View(c.clone(), model.private_view(&principal().user, c, name)?, true))
            }
            (Node::Dimension(d), "hierarchies", Key::Single(name)) => {
                let h = d.hierarchy_or_err(name)?;
                Ok(Node::Hierarchy(d.clone(), h.name().to_string()))
            }
            (Node::Hierarchy(d, h), "elements", Key::Single(name)) => {
                let id = d.lookup_in(hier(d, h), name)?;
                if !principal().element_allows(model, d.name(), id, saltydb_core::security::Level::Read) {
                    return Err(Error::not_found("Element", name.clone()).into());
                }
                Ok(Node::Element(d.clone(), h.as_str().into(), id))
            }
            (Node::Hierarchy(d, h), "edges", Key::Named(_)) => {
                edge_named(model, d, h, k).ok_or_else(|| Error::not_found("Edge", "").into())
            }
            // An element's edge by the same key (its parent is the element).
            (Node::Element(d, h, id), "edges", Key::Named(_)) => edge_named(model, d, h, k)
                .filter(|e| matches!(e, Node::Edge(_, _, edge) if edge.parent == *id))
                .ok_or_else(|| Error::not_found("Edge", "").into()),
            (Node::Hierarchy(d, h), "levels", Key::Single(n)) => {
                let n: u32 = n
                    .trim()
                    .parse()
                    .map_err(|_| bad_request("Invalid level number specified. Non negative integer value expected."))?;
                if n >= levels_seen(model, d, hier(d, h)) {
                    return Err(Error::not_found("Level", n.to_string()).into());
                }
                Ok(Node::Level(d.clone(), h.clone(), n))
            }
            (Node::Hierarchy(d, h), "subsets", Key::Single(name)) => match hier(d, h).subset(name) {
                Some(s) => Ok(Node::Subset(d.clone(), h.clone(), Arc::new(s.clone()), SubsetOwner::Public)),
                None => Err(Error::not_found("Subset", name.clone()).into()),
            },
            (Node::Hierarchy(d, h), "privatesubsets", Key::Single(name)) => {
                match model.private_subset(&principal().user, d.name(), hier(d, h).name(), name) {
                    Some(s) => Ok(Node::Subset(d.clone(), h.clone(), s.clone(), SubsetOwner::Private)),
                    None => Err(Error::not_found("Subset", name.clone()).into()),
                }
            }
            (Node::Hierarchy(d, h), "sessionsubsets", Key::Single(name)) => {
                match model.session_subset(d.name(), hier(d, h).name(), name) {
                    Some(s) => Ok(Node::Subset(d.clone(), h.clone(), s.clone(), SubsetOwner::Session)),
                    None => Err(Error::not_found("Subset", name.clone()).into()),
                }
            }
            (Node::Hierarchy(d, h), "elementattributes", Key::Single(name)) => match d.attribute(name) {
                Some(a) => Ok(Node::ElementAttribute(d.clone(), h.clone(), a.name.clone())),
                None => Err(Error::not_found("ElementAttribute", name.clone()).into()),
            },
            (Node::Cellset(cs), "axes" | "cells", Key::Single(i)) => {
                let n: usize = i.parse().map_err(|_| bad_request(format!("invalid index '{i}'")))?;
                if p == "axes" {
                    cs.axes.get(n).map(|a| Node::Axis(Some(cs.clone()), a.clone(), n))
                } else {
                    (n < cs.cells.read().len()).then(|| Node::Cell(cs.clone(), n))
                }
                .ok_or_else(|| {
                    Error::not_found(if p == "axes" { "CellsetAxis" } else { "CellsetCell" }, i.clone()).into()
                })
            }
            (Node::Axis(cs, a, axis), "tuples", Key::Single(i)) => {
                let n: usize = i.parse().map_err(|_| bad_request(format!("invalid index '{i}'")))?;
                (n < a.tuples.len())
                    .then(|| Node::Tuple(a.clone(), n, tuples_path(cs.as_ref(), *axis)))
                    .ok_or_else(|| Error::not_found("Tuple", i.clone()).into())
            }
            (_, _, Key::Single(name)) => match self.nav(model, prop) {
                Some(Nav::Many(items)) => {
                    let k = NameKey::new(name);
                    let kind = items.first().map(Node::type_name).unwrap_or("Entity");
                    items
                        .into_iter()
                        .find(|n| NameKey::new(&n.name()) == k)
                        .ok_or_else(|| Error::not_found(kind, name.clone()).into())
                }
                _ => Err(unresolved(prop, self.type_name())),
            },
            _ => Err(bad_request(format!("unsupported key for {prop}"))),
        }
    }
}

/// Member `member` of a tuple of `axis`.
fn tuple_member(axis: &Arc<AxisResult>, tuple: usize, member: usize) -> Node {
    let place = OnAxis { axis: axis.clone(), tuple, member };
    Node::Member(Box::new(place.member().member.clone()), Some(place))
}

/// A member of a hierarchy outside any axis (no display info).
pub(crate) fn plain_member(model: &Model, d: &Arc<Dimension>, h: &str, e: ElementId) -> AxisMember {
    plain_member_with(model, d, h, e, &mut std::collections::HashMap::new())
}

/// How many levels of a hierarchy the caller sees: down to the deepest with
/// a member they may read.
fn levels_seen(model: &Model, d: &Dimension, h: &saltydb_core::Hierarchy) -> u32 {
    principal().seen_in(model, d, h).map_or_else(|| h.level_count(), |s| s.levels.len() as u32)
}

/// [`plain_member`] for many members: each parent's children are indexed
/// once in `weights` (a flat parent is asked for by every child).
/// Most members a hierarchy lists under each of their parents (see the
/// `Members` navigation).
const MEMBER_OCCURRENCES: u64 = 1 << 20;

fn plain_member_with(
    model: &Model,
    d: &Arc<Dimension>,
    h: &str,
    e: ElementId,
    weights: &mut std::collections::HashMap<ElementId, std::collections::HashMap<ElementId, f64>>,
) -> AxisMember {
    let hh = hier(d, h);
    let who = principal();
    let seen = |e: ElementId| who.element_allows(model, d.name(), e, saltydb_core::security::Level::Read);
    // (Under a parent the reader may know of.)
    let weight = hh
        .parents(e)
        .first()
        .filter(|p| seen(**p))
        .and_then(|p| {
            weights
                .entry(*p)
                .or_insert_with(|| {
                    let mut by_child = std::collections::HashMap::new();
                    for (c, w) in hh.children(*p) {
                        by_child.entry(*c).or_insert(*w);
                    }
                    by_child
                })
                .get(&e)
                .copied()
        })
        .unwrap_or(0.0);
    AxisMember {
        dimension: d.clone(),
        hierarchy: hh.name().into(),
        element: Some(e),
        name: d.element_name(e).into(),
        unique_name: Evaluator::unique_name_of(d, hh, e, &seen).into(),
        ordinal: hh.member_tables().ordinal(e) as i64,
        weight,
        attributes_only: None,
    }
}

/// An element's attributes written as `element_attributes` gives them,
/// byte for byte (an entity tag is taken over them), without the map: a
/// name and a text copied per attribute of every element shown were most of
/// a listing of a dimension with attributes (3 µs an element of 4). Where
/// rules give the dimension's attributes they are made the general way.
pub(super) fn write_element_attributes(
    w: &mut dyn std::io::Write,
    d: &Dimension,
    id: ElementId,
) -> std::io::Result<()> {
    if ATTRIBUTES.with(|a| a.borrow().as_ref().is_some_and(|a| a.model.has_rules_of_attributes(d))) {
        return serde_json::to_writer(w, &element_attributes(d, id)).map_err(Into::into);
    }
    let name = d.element_name(id);
    w.write_all(b"{\"Caption\":")?;
    match d.attribute_value("Caption", id) {
        Some(AttrValue::Text(t)) => serde_json::to_writer(&mut *w, t)?,
        _ => serde_json::to_writer(&mut *w, name)?,
    }
    for (def, value) in d.element_attributes(id) {
        if saltydb_core::name::with_key(&def.name, |k| k == "caption") {
            continue;
        }
        let text = match (def.kind, value) {
            (AttributeKind::Numeric, Some(AttrValue::Number(n))) => {
                w.write_all(b",")?;
                serde_json::to_writer(&mut *w, &def.name)?;
                w.write_all(b":")?;
                serde_json::to_writer(&mut *w, &num(*n))?;
                continue;
            }
            (AttributeKind::Numeric, _) | (AttributeKind::String, None | Some(AttrValue::Number(_))) => continue,
            (AttributeKind::Alias | AttributeKind::String, Some(AttrValue::Text(t))) => t.as_str(),
            (AttributeKind::Alias, _) => name,
        };
        w.write_all(b",")?;
        serde_json::to_writer(&mut *w, &def.name)?;
        w.write_all(b":")?;
        serde_json::to_writer(&mut *w, text)?;
    }
    w.write_all(b"}")
}

/// `Attributes` object of an element, as the reference server renders it:
/// `Caption` first (the element name unless a `Caption` attribute is set),
/// then attributes in definition order. Numeric values appear when
/// non-zero, strings when set, aliases always (defaulting to the element
/// name).
pub(super) fn element_attributes(d: &Dimension, id: ElementId) -> Value {
    let read = ElementAttributes::new(d, id);
    let mut attrs = Map::new();
    attrs.insert("Caption".into(), read.caption());
    for (def, value) in d.element_attributes(id) {
        if ElementAttributes::is_caption(&def.name) {
            continue;
        }
        if let Some(v) = read.value(def, value) {
            attrs.insert(def.name.clone(), v);
        }
    }
    Value::Object(attrs)
}

/// One of an element's attributes, as `element_attributes` has it under
/// the key `key` (`None`: not there, as an attribute not set that has no
/// default). A filter or an order by one attribute read every attribute of
/// every element.
pub(super) fn element_attribute(d: &Dimension, id: ElementId, key: &str) -> Option<Value> {
    let read = ElementAttributes::new(d, id);
    if key == "Caption" {
        return Some(read.caption());
    }
    let def = d.attribute(key).filter(|def| def.name == key && !ElementAttributes::is_caption(&def.name))?;
    read.value(def, d.attribute_value(&def.name, id))
}

/// How an element's attributes are read: from its dimension, or as the
/// request's attribute rules give them.
struct ElementAttributes<'a> {
    d: &'a Dimension,
    id: ElementId,
    given: Option<super::Attributes>,
}

impl<'a> ElementAttributes<'a> {
    fn new(d: &'a Dimension, id: ElementId) -> Self {
        let given = ATTRIBUTES.with(|a| a.borrow().clone()).filter(|a| a.model.has_rules_of_attributes(d));
        ElementAttributes { d, id, given }
    }

    /// (Compared as written: a key was made, and let go, per attribute of
    /// every member shown with its attributes.)
    fn is_caption(name: &str) -> bool {
        saltydb_core::name::with_key(name, |k| k == "caption")
    }

    fn of(&self, attribute: &str, stored: Option<&AttrValue>) -> Option<AttrValue> {
        match &self.given {
            Some(a) => a.value(self.d, attribute, self.id),
            None => stored.cloned(),
        }
    }

    /// The caption: the element's name where none is set.
    fn caption(&self) -> Value {
        match self.of("Caption", self.d.attribute_value("Caption", self.id)) {
            Some(AttrValue::Text(t)) => t.into(),
            _ => self.d.element_name(self.id).into(),
        }
    }

    /// An attribute other than the caption (`stored`: its value in the
    /// dimension); an alias not set is the element's name.
    fn value(&self, def: &saltydb_core::dimension::AttributeDef, stored: Option<&AttrValue>) -> Option<Value> {
        match (def.kind, self.of(&def.name, stored).as_ref()) {
            (AttributeKind::Numeric, Some(AttrValue::Number(n))) => Some(num(*n)),
            (AttributeKind::Numeric, _) => None,
            (AttributeKind::Alias, Some(AttrValue::Text(t))) => Some(t.clone().into()),
            (AttributeKind::Alias, _) => Some(self.d.element_name(self.id).into()),
            (AttributeKind::String, Some(AttrValue::Text(t))) => Some(t.clone().into()),
            (AttributeKind::String, _) => None,
        }
    }
}

/// The properties of a cell, in the order they are listed.
pub(super) const CELL_PROPERTIES: [&str; 14] = [
    "Ordinal",
    "Status",
    "Value",
    "FormatString",
    "FormattedValue",
    "Updateable",
    "RuleDerived",
    "Annotated",
    "Consolidated",
    "NullIntersected",
    "Language",
    "HasPicklist",
    "PicklistValues",
    "HasDrillthrough",
];

/// Property `name` (one of `CELL_PROPERTIES`, as written there) of cell
/// `i`, read from its view: what every reader of one property of a cell
/// shows. `HasDrillthrough` asks the model (`has_drillthrough`): false
/// here. The properties worked out only when asked for
/// (`Cellset::LAZY_PROPERTIES`) are as the cellset has them: its reader
/// completes them first.
pub(super) fn cell_property(c: &crate::cellset::CellView<'_>, i: usize, name: &str) -> Value {
    match name {
        "Ordinal" => i.into(),
        "Status" => if c.is_null { "Null" } else { "Data" }.into(),
        "Value" => match &c.value {
            _ if c.is_null => Value::Null,
            crate::cellset::ValueView::Number(n) => num(*n),
            crate::cellset::ValueView::String(s) => (*s).into(),
        },
        "FormatString" => c.format_string.into(),
        "FormattedValue" => c.formatted().into(),
        "Updateable" => crate::cellset::updateable(c).into(),
        "RuleDerived" => (c.calculated || c.rule_derived).into(),
        "Annotated" => c.annotated.into(),
        "Consolidated" => c.consolidated.into(),
        "NullIntersected" => false.into(),
        "Language" => 1033.into(),
        "HasPicklist" => c.shown_picklist().is_some().into(),
        "PicklistValues" => {
            Value::Array(c.shown_picklist().iter().flat_map(|p| p.iter()).map(|v| Value::String(v.clone())).collect())
        }
        "HasDrillthrough" => false.into(),
        _ => unreachable!("not a cell property: {name}"),
    }
}

pub(super) struct FilterNode<'a> {
    model: &'a Model,
    pub(super) node: Node,
    /// The cells of the cellset whose cells are filtered or ordered, read
    /// once for the whole pass by the caller (`pick_items`): a cell of it
    /// reads its properties there and never takes the cells' lock again
    /// (the lock is not reentrant: a second read on the same thread waits
    /// behind a writer that waits for the first).
    cells: Option<(&'a Cellset, &'a crate::cellset::Cells)>,
    /// The node's properties, built when the first of them is read: a
    /// filter or an order over several properties builds them once.
    props: std::cell::OnceCell<Map<String, Value>>,
    /// An entry of a native view's axis, standing on its subset: all a
    /// filter reads of one is its `Subset`.
    entry: bool,
}

impl<'a> FilterNode<'a> {
    pub(super) fn new(model: &'a Model, node: Node) -> Self {
        FilterNode { model, node, cells: None, props: std::cell::OnceCell::new(), entry: false }
    }

    pub(super) fn with_cells(
        model: &'a Model,
        node: Node,
        cells: Option<(&'a Cellset, &'a crate::cellset::Cells)>,
    ) -> Self {
        FilterNode { model, node, cells, props: std::cell::OnceCell::new(), entry: false }
    }

    /// A property of a cell, as the cell is rendered (`cell_property`;
    /// `HasDrillthrough` asked of the model, as `model_props` does for the
    /// rendered cell): from the cells held for the pass where the cell is
    /// of that cellset (the caller worked out first what the pass reads of
    /// what the query left out: `render::cell_needs`), else, with no lock
    /// of the cells held, what this property needs worked out and the
    /// property read under the cells' lock alone.
    fn cell_val(&self, cs: &Cellset, i: usize, name: &str) -> Option<filter::Val> {
        let name = *CELL_PROPERTIES.iter().find(|p| p.eq_ignore_ascii_case(name))?;
        match self.cells {
            Some((held, cells)) if std::ptr::eq(held, cs) => cell_filter_val(self.model, cs, cells, i, name),
            _ => {
                if let Err(e) = cs.complete_flags(self.model, crate::cellset::Need::of(name)) {
                    super::not_read(e);
                    return None;
                }
                cell_filter_val(self.model, cs, &cs.cells.read(), i, name)
            }
        }
    }
}

/// Cell property `name` (as written in `CELL_PROPERTIES`) of cell `i` as
/// a filter value: what `cell_property` shows (a value read straight,
/// with no JSON made of it).
fn cell_filter_val(
    model: &Model,
    cs: &Cellset,
    cells: &crate::cellset::Cells,
    i: usize,
    name: &str,
) -> Option<filter::Val> {
    let c = cells.view(i)?;
    Some(match name {
        "Value" => match c.value {
            _ if c.is_null => filter::Val::Null,
            crate::cellset::ValueView::Number(n) if n.is_finite() => filter::Val::Num(n),
            crate::cellset::ValueView::Number(_) => filter::Val::Null,
            crate::cellset::ValueView::String(s) => filter::Val::Str(s.to_string()),
        },
        // (A list is no filter value.)
        "PicklistValues" => filter::Val::Null,
        "HasDrillthrough" => filter::Val::Bool(super::has_drillthrough(model, cs, cells.coords(i), c.hidden)),
        _ => filter::Val::from_json(&cell_property(&c, i, name)),
    })
}

impl Target for FilterNode<'_> {
    fn property_val(&self, path: &[String]) -> Option<filter::Val> {
        if let Node::Cell(cs, i) = &self.node {
            // (A cell's properties are plain values: a path into one names
            // nothing.)
            let [name] = path else { return None };
            return self.cell_val(cs, *i, name);
        }
        self.property(path).map(|v| filter::Val::from_json(&v))
    }

    fn property(&self, path: &[String]) -> Option<Value> {
        if self.entry {
            return None;
        }
        // A cell's properties are read where the filter reads them (see
        // `property_val`), never through `Node::props`: that takes the
        // cells' lock the pass already holds, and says no cell has a drill.
        if let Node::Cell(..) = &self.node {
            return self.property_val(path).map(|v| match v {
                filter::Val::Null => Value::Null,
                filter::Val::Bool(b) => b.into(),
                filter::Val::Num(n) => num(n),
                filter::Val::Str(s) => s.into(),
            });
        }
        // Enum properties compare by their numeric value in the reference server's filters
        // (`Type eq 3` matches consolidated elements, `Type eq 'Consolidated'`
        // matches nothing).
        if path.len() == 1 && path[0].eq_ignore_ascii_case("Type") {
            match &self.node {
                Node::Element(d, _, id) => return Some(d.element_type(*id).code().into()),
                Node::ElementAttribute(d, _, a) => {
                    let code = match d.attribute(a).map(|a| a.kind) {
                        Some(AttributeKind::Numeric) => 0,
                        Some(AttributeKind::String) => 1,
                        _ => 2,
                    };
                    return Some(code.into());
                }
                _ => {}
            }
        }
        // An element's plain properties are read where they are kept: a
        // filter or an order by name or level over a large dimension built
        // every element's properties, attributes and all, to read one.
        if let (Node::Element(d, h, id), [name], None) = (&self.node, path, self.props.get()) {
            let is = |p: &str| name.eq_ignore_ascii_case(p);
            if is("Name") {
                return Some(d.element_name(*id).into());
            } else if is("Level") {
                return Some(d.element_level(hier(d, h), *id).into());
            } else if is("Index") {
                return Some((hier(d, h).index_of(*id).unwrap_or(0) + 1).into());
            }
        }
        // An element's attribute is read alone (every attribute of every
        // element was, to read one).
        if let (Node::Element(d, _, id), [attributes, key, rest @ ..], None) = (&self.node, path, self.props.get()) {
            if attributes.eq_ignore_ascii_case("Attributes") {
                // (Unset attributes compare as null rather than failing.)
                let mut v = element_attribute(d, *id, key).unwrap_or(Value::Null);
                for p in rest {
                    v = match v {
                        Value::Object(m) => m.get(p).cloned().unwrap_or(Value::Null),
                        _ => return None,
                    };
                }
                return Some(v);
            }
        }
        // A member's level: `Level/Number` (its depth), `Level/Name`.
        if let (Node::Member(..), [level, part]) = (&self.node, path) {
            if level.eq_ignore_ascii_case("Level") {
                if let Some(Nav::One(l @ Node::Level(..))) = self.node.nav(self.model, "level") {
                    let props = l.props(self.model);
                    return props.iter().find(|(k, _)| k.eq_ignore_ascii_case(part)).map(|(_, v)| v.clone());
                }
            }
        }
        // (A hierarchy's members are counted for its `Cardinality` alone.)
        let uncounted = matches!(self.node, Node::Hierarchy(..)) && !path[0].eq_ignore_ascii_case("Cardinality");
        let props = match uncounted {
            true => &self.node.tag_props(self.model),
            false => self.props.get_or_init(|| self.node.props(self.model)),
        };
        let mut v = props
            .get(&path[0])
            .cloned()
            .or_else(|| props.iter().find(|(k, _)| k.eq_ignore_ascii_case(&path[0])).map(|(_, v)| v.clone()))?;
        for p in &path[1..] {
            v = match v {
                // Unset attributes compare as null rather than failing.
                Value::Object(m) => m.get(p).cloned().unwrap_or(Value::Null),
                _ => return None,
            };
        }
        Some(v)
    }

    fn integral(&self, path: &[String]) -> bool {
        // (By the property's declared type: a double may hold a whole number.)
        matches!(path, [name] if crate::schema::integral(self.node.type_name(), name))
    }

    fn follow(&self, name: &str) -> Option<Option<Self>> {
        if self.entry {
            return name.eq_ignore_ascii_case("Subset").then(|| Some(FilterNode::new(self.model, self.node.clone())));
        }
        let canonical = crate::schema::single_navigation(self.node.type_name(), name)?;
        match self.node.nav(self.model, canonical)? {
            Nav::One(node) => Some(Some(FilterNode::new(self.model, node))),
            Nav::Null(_) => Some(None),
            Nav::Many(_) => None,
        }
    }

    fn is_of(&self, named: &str) -> Option<bool> {
        if self.entry {
            return None;
        }
        Some(match &self.node {
            // (A view is of its kind, and a view.)
            Node::View(_, v, _) => match v.kind {
                saltydb_core::view::ViewKind::Mdx { .. } => matches!(named, "mdxview" | "view"),
                saltydb_core::view::ViewKind::Native(_) => matches!(named, "nativeview" | "view"),
            },
            node => node.type_name().eq_ignore_ascii_case(named),
        })
    }

    fn navigate(&self, name: &str) -> Option<Vec<Self>> {
        if self.entry {
            return None;
        }
        // The entries of a native view's axis (an MDX view has none).
        if let Node::View(c, v, _) = &self.node {
            if let Some(axis) = ["Rows", "Columns", "Titles"].iter().find(|a| a.eq_ignore_ascii_case(name)) {
                let saltydb_core::view::ViewKind::Native(n) = &v.kind else { return Some(Vec::new()) };
                let entries: Vec<&saltydb_core::view::ViewAxis> = match *axis {
                    "Rows" => n.rows.iter().collect(),
                    "Columns" => n.columns.iter().collect(),
                    _ => n.titles.iter().map(|t| &t.axis).collect(),
                };
                return Some(
                    entries
                        .into_iter()
                        .filter_map(|e| super::writes::axis_subset_node(self.model, c, v, e).ok())
                        .map(|node| FilterNode { entry: true, ..FilterNode::new(self.model, node) })
                        .collect(),
                );
            }
        }
        let canonical = self.node.nav_props().iter().find(|p| p.eq_ignore_ascii_case(name))?;
        match self.node.nav(self.model, canonical)? {
            Nav::Many(items) => Some(items.into_iter().map(|node| FilterNode::new(self.model, node)).collect()),
            Nav::One(node) => Some(vec![FilterNode::new(self.model, node)]),
            Nav::Null(_) => Some(Vec::new()),
        }
    }
}

/// Canonical name of a root collection (without listing its entities).
pub(super) fn root_collection(prop: &str) -> Option<&'static str> {
    match prop.to_ascii_lowercase().as_str() {
        "dimensions" => Some("Dimensions"),
        "cubes" => Some("Cubes"),
        "users" => Some("Users"),
        "groups" => Some("Groups"),
        _ => None,
    }
}

/// The functions that list the model's objects without the control objects,
/// or these alone: the collection they list, and which.
pub(super) fn root_function(name: &str) -> Option<(&'static str, &'static str)> {
    match name.to_ascii_lowercase().as_str() {
        "modelcubes" => Some(("ModelCubes", "Cubes")),
        "controlcubes" => Some(("ControlCubes", "Cubes")),
        "modeldimensions" => Some(("ModelDimensions", "Dimensions")),
        "controldimensions" => Some(("ControlDimensions", "Dimensions")),
        _ => None,
    }
}

pub(super) fn root_nav(model: &Model, prop: &str) -> Option<(&'static str, Vec<Node>)> {
    if let Some((function, of)) = root_function(prop) {
        let control = function.starts_with("Control");
        let (_, mut items) = root_nav(model, of)?;
        items.retain(|n| n.name().starts_with('}') == control);
        return Some((of, items));
    }
    let p = principal();
    match prop.to_ascii_lowercase().as_str() {
        "dimensions" => Some((
            "Dimensions",
            model
                .dimensions()
                .filter(|d| p.finds_dimension(model, d.name()))
                .map(|d| Node::Dimension(d.clone()))
                .collect(),
        )),
        "cubes" => Some((
            "Cubes",
            model.cubes().filter(|c| p.cube_level(model, c.name()).can_read()).map(|c| cube_node(model, c)).collect(),
        )),
        "users" => Some((
            "Users",
            match p.can_manage_security() {
                true => {
                    let members = p.memberships(model);
                    model.users().map(|u| user_among(model, u, &members)).collect()
                }
                false => model
                    .users()
                    .filter(|u| u.name.eq_ignore_ascii_case(&p.user))
                    .filter_map(|u| user_node(model, &u.name))
                    .collect(),
            },
        )),
        "groups" => Some(("Groups", group_names(model).into_iter().map(Node::Group).collect())),
        _ => None,
    }
}

/// The groups defined in `}Groups`: to those who manage security, as
/// `Users` lists the users; to everybody else those they are in.
fn group_names(model: &Model) -> Vec<String> {
    let p = principal();
    if !p.can_manage_security() {
        return match user_node(model, &p.user) {
            Some(Node::User(u, groups, _)) => groups_shown(&p, &u, &groups),
            _ => p.groups.clone(),
        };
    }
    match model.dimension(saltydb_core::security::GROUPS) {
        Ok(d) => d
            .default_hierarchy()
            .map(|h| h.members().map(|e| d.element_name(e).to_string()).collect())
            .unwrap_or_default(),
        Err(_) => saltydb_core::security::DEFAULT_GROUPS.iter().map(|g| g.to_string()).collect(),
    }
}

/// An application token as listed (never the token itself).
pub(super) fn api_token_json(user: &str, t: &saltydb_core::security::ApiToken) -> Value {
    let time = |ms: u64| saltydb_core::reservation::timestamp(ms / 1000);
    json!({
        "ID": t.id,
        "Name": t.name,
        "User": user,
        "Created": time(t.created_ms),
        "Expires": t.expires_ms.map(time),
    })
}

/// A user's `Type`: the administrative group it is in (the first of the
/// groups of all rights, of security, of data and of operations), else a
/// plain user. (A member of the data group read `User`: a client that sets
/// the type with the group read back another than it wrote.)
fn user_type(groups: &[String], administrator: bool) -> &'static str {
    use saltydb_core::security::{DATA_ADMIN, OPERATIONS_ADMIN, SECURITY_ADMIN};
    let member = |g: &str| groups.iter().any(|x| x.eq_ignore_ascii_case(g));
    if administrator {
        "Admin"
    } else if member(SECURITY_ADMIN) {
        SECURITY_ADMIN
    } else if member(DATA_ADMIN) {
        DATA_ADMIN
    } else if member(OPERATIONS_ADMIN) {
        OPERATIONS_ADMIN
    } else {
        "User"
    }
}

/// Whether a user is the one who asks.
fn own(who: &saltydb_core::security::Principal, u: &saltydb_core::security::UserInfo) -> bool {
    u.name.eq_ignore_ascii_case(&who.user)
}

/// A user's groups as they are shown: those the database has them in and,
/// to the user themselves, those the provider's token they signed in with
/// gives them, whose rights they have too.
fn groups_shown(
    who: &saltydb_core::security::Principal,
    u: &saltydb_core::security::UserInfo,
    stored: &[String],
) -> Vec<String> {
    let mut groups = stored.to_vec();
    if own(who, u) {
        let new = |g: &&String| !stored.iter().any(|s| s.eq_ignore_ascii_case(g));
        groups.extend(who.given.iter().filter(new).cloned());
    }
    groups
}

/// A user entity with the groups the database has them in.
pub(super) fn user_node(model: &Model, name: &str) -> Option<Node> {
    let info = model.user(name)?.clone();
    let (groups, admin) =
        saltydb_core::security::Principal::for_user(model, &info.name).map(|p| (p.groups, p.admin)).unwrap_or_default();
    Some(Node::User(Box::new(info), groups, admin))
}

/// The same of one of many, with who is in which group.
fn user_among(
    model: &Model,
    info: &saltydb_core::security::UserInfo,
    members: &saltydb_core::security::Memberships,
) -> Node {
    let who = saltydb_core::security::Principal::among(model, &info.name, members);
    let (groups, admin) = who.map(|p| (p.groups, p.admin)).unwrap_or_default();
    Node::User(Box::new(info.clone()), groups, admin)
}

/// The users in a group `who` sees, in the order `Users` lists them: only
/// those who are in it are looked at, whatever the other groups have.
fn users_of(model: &Model, who: &saltydb_core::security::Principal, group: &str) -> Vec<Node> {
    use saltydb_core::security::{group_id, CLIENTS};
    let shown = |n: &Node| {
        matches!(n, Node::User(u, groups, _)
            if groups_shown(who, u, groups).iter().any(|g| g.eq_ignore_ascii_case(group)))
    };
    if !who.can_manage_security() {
        let own = model.users().filter(|u| own(who, u));
        return own.filter_map(|u| user_node(model, &u.name)).filter(shown).collect();
    }
    let members = who.memberships(model);
    let mut places: Vec<usize> = match (group_id(model, group), model.dimension(CLIENTS)) {
        (Some(id), Ok(clients)) => {
            let named = members.users_in(id).filter(|u| clients.element(*u).is_some());
            named.filter_map(|u| model.user_place(clients.element_name(u))).collect()
        }
        // (No element of that name to go by: every user is looked at.)
        _ => (0..model.users().count()).collect(),
    };
    // (Whoever asks is in the groups of their provider's token too.)
    places.extend(model.user_place(&who.user));
    places.sort_unstable();
    places.dedup();
    let users = places.into_iter().filter_map(|at| model.user_at(at));
    users.map(|u| user_among(model, u, &members)).filter(shown).collect()
}

/// The edge a key names by its two elements (`Edges(ParentName='p',
/// ComponentName='c')`), both of which the caller may read.
fn edge_named(model: &Model, d: &Arc<Dimension>, h: &str, k: &Key) -> Option<Node> {
    let hh = hier(d, h);
    let end = |property: &str| {
        let id = d.try_lookup_in(hh, k.named(property)?)?;
        principal().element_allows(model, d.name(), id, saltydb_core::security::Level::Read).then_some(id)
    };
    let (parent, child) = (end("ParentName")?, end("ComponentName")?);
    let (_, weight) = *hh.children(parent).iter().find(|(c, _)| *c == child)?;
    Some(Node::Edge(d.clone(), h.to_string(), Edge { parent, child, weight }))
}

/// A key given by the name of its property (`Cubes(Name='c')`).
fn by_name(k: &Key) -> Option<Key> {
    match k {
        Key::Named(pairs) => match pairs.as_slice() {
            [(property, value)] if property.eq_ignore_ascii_case("Name") => Some(Key::Single(value.clone())),
            _ => None,
        },
        Key::Single(_) => None,
    }
}

pub(super) fn root_key(model: &Model, prop: &str, k: &Key) -> R<Node> {
    let named = by_name(k);
    let Key::Single(name) = named.as_ref().unwrap_or(k) else {
        return Err(bad_request("expected a single key"));
    };
    let p = principal();
    match prop.to_ascii_lowercase().as_str() {
        "dimensions" => {
            let d = model.dimension(name)?;
            if !p.finds_dimension(model, d.name()) {
                return Err(Error::not_found("Dimension", name.clone()).into());
            }
            Ok(Node::Dimension(d.clone()))
        }
        "cubes" => {
            let c = model.cube(name)?;
            if !p.cube_level(model, c.name()).can_read() {
                return Err(Error::not_found("Cube", name.clone()).into());
            }
            Ok(cube_node(model, c))
        }
        "users" => {
            if !p.can_manage_security() && !names_equal(name, &p.user) {
                return Err(Error::not_found("User", name.clone()).into());
            }
            user_node(model, name).ok_or_else(|| Error::not_found("User", name.clone()).into())
        }
        "groups" => group_names(model)
            .into_iter()
            .find(|g| names_equal(g, name))
            .map(Node::Group)
            .ok_or_else(|| Error::not_found("Group", name.clone()).into()),
        _ => Err(unresolved(prop, "EntityContainer")),
    }
}

/// A key value in an OData path: quoted, its quotes doubled.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The path of the tuples of a cellset's axis, as a tuple's context names
/// it (`None`: an axis of no cellset).
fn tuples_path(cs: Option<&Arc<Cellset>>, axis: usize) -> Option<Arc<str>> {
    cs.map(|cs| format!("Cellsets{}/Axes({axis})/Tuples", key(&cs.id)).into())
}

/// A hierarchy's properties, those `keep` names, `count` its members'.
fn hierarchy_props(
    d: &Dimension,
    h: &saltydb_core::Hierarchy,
    keep: impl Fn(&str) -> bool,
    count: impl FnOnce(&saltydb_core::Hierarchy) -> usize,
) -> Map<String, Value> {
    let mut m = Map::new();
    if keep("Name") {
        m.insert("Name".into(), h.name().into());
    }
    if keep("UniqueName") {
        m.insert("UniqueName".into(), format!("[{}].[{}]", d.name(), h.name()).into());
    }
    if keep("Cardinality") {
        m.insert("Cardinality".into(), count(h).into());
    }
    if keep("Structure") {
        m.insert("Structure".into(), h.structure().into());
    }
    if keep("Visible") {
        m.insert("Visible".into(), true.into());
    }
    if keep("Attributes") {
        m.insert("Attributes".into(), caption(h.name()));
    }
    m
}
