//! Writes: the operations of a POST, PATCH or DELETE.

use super::*;
use saltydb_core::name::names_equal;

fn element_type(v: &Value) -> R<ElementType> {
    match v.get("Type") {
        None | Some(Value::Null) => Ok(ElementType::Numeric),
        Some(Value::String(s)) => {
            ElementType::parse(s).ok_or_else(|| bad_request(format!("unknown element type '{s}'")))
        }
        Some(Value::Number(n)) => ElementType::parse(&n.to_string()).ok_or_else(|| bad_request("unknown element type")),
        _ => Err(bad_request("element Type must be a string")),
    }
}

fn attribute_kind(v: &Value) -> R<AttributeKind> {
    let s = str_field(v, "Type")?;
    AttributeKind::parse(s).ok_or_else(|| bad_request(format!("unknown attribute type '{s}'")))
}

fn weight(v: &Value) -> R<f64> {
    match v.get("Weight") {
        None | Some(Value::Null) => Ok(1.0),
        Some(w) => w.as_f64().ok_or_else(|| bad_request("Weight must be a number")),
    }
}

fn reject_inline_attributes(v: &Value, what: &str) -> R<()> {
    if v.get("Attributes").is_some() {
        return Err(bad_request(format!(
            "Attribute values cannot be changed in {what}: write them to the element attributes cube."
        )));
    }
    Ok(())
}

/// Ops for a hierarchy body `{Name, Elements, Edges}`.
fn hierarchy_ops(dim: &str, body: &Value, create: bool, ops: &mut Vec<Op>) -> R<String> {
    let name = body.get("Name").and_then(Value::as_str).unwrap_or(dim).to_string();
    // A property a hierarchy does not have is refused, as on the reference
    // server (annotations and bindings, with an `@`, are passed over).
    const PROPERTIES: &[&str] = &[
        "Name",
        "UniqueName",
        "Cardinality",
        "Structure",
        "Visible",
        "Attributes",
        "Dimension",
        "Elements",
        "Edges",
        "ElementAttributes",
        "Members",
        "Levels",
        "Subsets",
        "PrivateSubsets",
        "SessionSubsets",
        "DefaultMember",
        "LocalizedAttributes",
    ];
    if let Some(bad) = body
        .as_object()
        .and_then(|o| o.keys().find(|k| !k.contains('@') && !PROPERTIES.iter().any(|p| p.eq_ignore_ascii_case(k))))
    {
        return Err(bad_request(format!("\"{bad}\" is not a valid property of type \"Hierarchy\".")));
    }
    if body.get("ElementAttributes").is_some() {
        return Err(bad_request(
            "A hierarchy definition cannot set ElementAttributes: attributes belong to the dimension.",
        ));
    }
    if create {
        ops.push(Op::CreateHierarchy { dimension: dim.into(), name: name.clone() });
    }
    member_ops(dim, &name, body, ops)?;
    Ok(name)
}

/// The elements and edges of a hierarchy's definition, added.
pub(super) fn member_ops(dim: &str, name: &str, body: &Value, ops: &mut Vec<Op>) -> R<()> {
    let name = name.to_string();
    if let Some(elements) = body.get("Elements").and_then(Value::as_array) {
        for e in elements {
            reject_inline_attributes(e, "Element POST")?;
            ops.push(Op::AddElement {
                dimension: dim.into(),
                hierarchy: name.clone(),
                name: str_field(e, "Name")?.into(),
                element_type: element_type(e)?,
            });
        }
    }
    if let Some(edges) = body.get("Edges").and_then(Value::as_array) {
        for e in edges {
            ops.push(Op::AddEdge {
                dimension: dim.into(),
                hierarchy: name.clone(),
                parent: str_field(e, "ParentName")?.into(),
                child: str_field(e, "ComponentName")?.into(),
                weight: weight(e)?,
            });
        }
    }
    Ok(())
}

/// Refused unless the caller changes the model: asked before what a change
/// names is looked up, so that who may not make it is told nothing of
/// which elements there are.
pub(super) fn may_change_model() -> R<()> {
    match principal().can_change_model() {
        true => Ok(()),
        false => Err(Error::denied(Denial::NoAdmin).into()),
    }
}

/// Executes a POST to a collection; returns the created entity's key.
pub(super) fn create(db: &mut dyn Backend, parent: Option<&Node>, coll: &str, body: &Value) -> R<String> {
    let mut ops = Vec::new();
    let created = match (parent, coll) {
        (None, "Dimensions") => {
            let Some(name) = body.get("Name").and_then(Value::as_str) else {
                return Err(bad_request("A dimension needs a Name."));
            };
            // Like the reference server, a dimension posted without its same-named hierarchy has no
            // hierarchy at all until one is created.
            let hierarchies = body.get("Hierarchies").and_then(Value::as_array);
            let has_default = hierarchies.is_some_and(|hs| {
                hs.iter().any(|h| names_equal(h.get("Name").and_then(Value::as_str).unwrap_or(name), name))
            });
            if has_default {
                ops.push(Op::CreateDimension { name: name.to_string() });
            } else {
                ops.push(Op::CreateEmptyDimension { name: name.to_string() });
            }
            if let Some(hs) = hierarchies {
                for h in hs {
                    let hname = h.get("Name").and_then(Value::as_str).unwrap_or(name);
                    let is_default = names_equal(hname, name);
                    hierarchy_ops(name, h, !is_default, &mut ops)?;
                }
            }
            name.to_string()
        }
        (None, "Cubes") => {
            let name = str_field(body, "Name")?.to_string();
            let dims = cube_dimension_binds(
                body.get("Dimensions@odata.bind").ok_or_else(|| bad_request("'Dimensions@odata.bind' is required"))?,
            )?;
            // (Its rules with it, where they are given: made with them or not at all.)
            let rules = match body.get("Rules") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return Err(bad_request("'Rules' must be a string")),
            };
            // (The reference server's codes: 14 for fewer than two dimensions, 11 for one
            // named twice.)
            if dims.len() < 2 {
                return Err(Reply::error(400, "14", "A cube needs at least two dimensions."));
            }
            if dims.iter().enumerate().any(|(i, d)| dims[..i].iter().any(|e| names_equal(e, d))) {
                return Err(Reply::error(400, "11", format!("A dimension is named twice in cube '{name}'.")));
            }
            ops.push(Op::CreateCube { name: name.clone(), dimensions: dims });
            if rules.is_some() {
                ops.push(Op::SetRules { cube: name.clone(), rules });
            }
            name
        }
        (Some(Node::Dimension(d)), "Hierarchies") => hierarchy_ops(d.name(), body, true, &mut ops)?,
        (Some(Node::Hierarchy(d, h)), "Elements" | "Edges" | "ElementAttributes") => {
            may_change_model()?;
            listed_ops(d, h, coll, body, &mut ops)?
        }
        (None, "Users") => {
            let name = str_field(body, "Name")?.to_string();
            // (The bindings are read before the user is made: a request
            // that cannot be read changes nothing.)
            let groups = group_binds(body)?;
            ops.push(Op::CreateUser {
                name: name.clone(),
                friendly_name: body.get("FriendlyName").and_then(Value::as_str).map(String::from),
                password_hash: body
                    .get("Password")
                    .and_then(Value::as_str)
                    .map(|pw| checked_password(db, None, pw))
                    .transpose()?,
                enabled: body.get("Enabled").and_then(Value::as_bool).unwrap_or(true),
            });
            // (With its groups in one change: a group refused, no user is made.)
            if let Some(groups) = groups {
                ops.push(Op::SetUserGroups { user: name.clone(), groups });
            }
            name
        }
        (None, "Groups") => {
            let name = str_field(body, "Name")?.to_string();
            ops.push(Op::CreateGroup { name: name.clone() });
            name
        }
        (Some(Node::Cube(c, _)), "Views") => {
            // (A name that is taken is told before what is wrong with the view.)
            let name = str_field(body, "Name")?.to_string();
            if db
                .model()
                .views(c)
                .iter()
                .any(|v| saltydb_core::NameKey::new(&v.name) == saltydb_core::NameKey::new(&name))
            {
                return Err(Reply::error(409, "278", format!("View '{name}' already exists.")).retried_if_behind());
            }
            let view = parse_view(&db.model(), c, body)?;
            ops.push(Op::CreateView { cube: c.name().into(), view });
            name
        }
        (Some(Node::Cube(c, _)), "PrivateViews") => {
            let view = parse_view(&db.model(), c, body)?;
            let name = view.name.clone();
            let user = principal().user.clone();
            if db.model().private_view(&user, c, &name).is_ok() {
                return Err(Reply::error(409, "278", format!("View '{name}' already exists.")).retried_if_behind());
            }
            ops.push(Op::CreatePrivateView { user, cube: c.name().into(), view });
            name
        }
        (Some(Node::Hierarchy(d, h)), coll @ ("Subsets" | "PrivateSubsets")) => {
            let name = str_field(body, "Name")?.to_string();
            refuse_signs(&name)?;
            let expression = match body.get("Expression") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return Err(bad_request("'Expression' must be a string")),
            };
            let mut elements = Vec::new();
            if let Some(binds) = body.get("Elements@odata.bind").and_then(Value::as_array) {
                if expression.is_some() && !binds.is_empty() {
                    return Err(bad_request(
                        "Encountered both a list of Elements and an Expression in Subset definition. Subset creation failed.",
                    ));
                }
                for b in binds {
                    let s = b.as_str().ok_or_else(|| bad_request("element bindings must be strings"))?;
                    let segs = bind_path(s)?;
                    match segs.last() {
                        Some(Segment { name, key: Some(Key::Single(e)) }) if name.eq_ignore_ascii_case("Elements") => {
                            elements.push(e.clone())
                        }
                        _ => return Err(bad_request(format!("invalid element binding '{s}'"))),
                    }
                }
            }
            if coll == "PrivateSubsets" {
                ops.push(Op::CreatePrivateSubset {
                    user: principal().user.clone(),
                    dimension: d.name().into(),
                    hierarchy: hier(d, h).name().into(),
                    name: name.clone(),
                    expression,
                    elements,
                });
            } else {
                ops.push(Op::CreateSubset {
                    dimension: d.name().into(),
                    hierarchy: h.clone(),
                    name: name.clone(),
                    expression,
                    elements,
                });
            }
            name
        }
        _ => return Err(Reply::error(405, "278", format!("POST not allowed on '{coll}'."))),
    };
    db.execute(ops).map_err(|e| match e {
        // (An edge to what is not an element of a dimension posted is a bad
        // request, as on the reference server, not a missing resource.)
        Error::NotFound { kind: "Element", .. } if parent.is_none() && coll == "Dimensions" => {
            bad_request(e.to_string()).retried_if_behind()
        }
        e => Reply::from(e),
    })?;
    Ok(created)
}

/// `"Dimensions@odata.bind": ["Dimensions('d')", ...]` -> dimension names.
fn cube_dimension_binds(v: &Value) -> R<Vec<String>> {
    let binds = v.as_array().ok_or_else(|| bad_request("'Dimensions@odata.bind' is required"))?;
    let mut dims = Vec::with_capacity(binds.len());
    for b in binds {
        let s = b.as_str().ok_or_else(|| bad_request("dimension bindings must be strings"))?;
        let segs = bind_path(s)?;
        match segs.as_slice() {
            [Segment { name, key: Some(Key::Single(d)) }] if name.eq_ignore_ascii_case("Dimensions") => {
                dims.push(d.clone())
            }
            _ => return Err(bad_request(format!("invalid dimension binding '{s}'"))),
        }
    }
    Ok(dims)
}

/// The write that names one of a cube's dimensions in a property of the
/// cube (`MEASURES_DIMENSION`, `TIME_DIMENSION`): the dimension a
/// reference (`"Dimensions('d')"`) names, by its own name. A dimension
/// the cube does not have is refused, and so is the change where cubes
/// have no properties (a database whose users do not sign in).
fn cube_dimension_property(model: &Model, c: &Cube, property: &str, bind: &Value) -> R<Op> {
    use saltydb_core::security::{CUBES, CUBE_PROPERTIES};
    let given = cube_dimension_binds(&Value::Array(vec![bind.clone()]))?;
    let named = c
        .dimensions()
        .iter()
        .find(|d| names_equal(d, &given[0]))
        .ok_or_else(|| bad_request(format!("'{}' is not a dimension of the cube.", given[0])))?;
    if model.cube(CUBE_PROPERTIES).is_err() {
        return Err(bad_request(
            "A cube's measures and time dimension are kept in its properties, which cubes have where users sign in",
        ));
    }
    let id = |d: &str, e: &str| model.control_id(d, e).ok_or_else(|| Error::not_found("Element", e));
    let coords = vec![id(CUBES, c.name())?, id(CUBE_PROPERTIES, property)?];
    let value = saltydb_core::CellValue::String(named.as_str().into());
    Ok(Op::WriteCells { cube: CUBE_PROPERTIES.into(), cells: vec![saltydb_core::CellWrite { coords, value }] })
}

/// The change that makes one element, edge or attribute of a hierarchy, and
/// the key of what it makes.
fn listed_ops(d: &Dimension, h: &str, coll: &str, body: &Value, ops: &mut Vec<Op>) -> R<String> {
    Ok(match coll {
        "Elements" => {
            reject_inline_attributes(body, "Element POST")?;
            let name = str_field(body, "Name")?.to_string();
            if name.is_empty() {
                return Err(Reply::error(400, "248", "An element needs a name."));
            }
            ops.push(Op::AddElement {
                dimension: d.name().into(),
                hierarchy: h.to_string(),
                name: name.clone(),
                element_type: element_type(body)?,
            });
            name
        }
        "Edges" => {
            let (p, c) = (str_field(body, "ParentName")?, str_field(body, "ComponentName")?);
            if let Some(n) = [p, c].into_iter().find(|n| d.lookup(h, n).is_err()) {
                return Err(
                    bad_request(format!("Could not find element \"{n}\". Edge creation failed.")).retried_if_behind()
                );
            }
            ops.push(Op::AddEdge {
                dimension: d.name().into(),
                hierarchy: h.to_string(),
                parent: p.into(),
                child: c.into(),
                weight: weight(body)?,
            });
            format!("{p}\u{0}{c}")
        }
        _ => {
            let name = str_field(body, "Name")?.to_string();
            ops.push(Op::AddAttribute { dimension: d.name().into(), name: name.clone(), kind: attribute_kind(body)? });
            name
        }
    })
}

/// Elements, edges or attributes of a hierarchy posted as a list: made in
/// one change (all or none), their keys in the order given.
pub(super) fn create_listed(db: &mut dyn Backend, parent: &Node, coll: &str, items: &[Value]) -> R<Vec<String>> {
    let Node::Hierarchy(d, h) = parent else {
        return Err(Reply::error(405, "278", format!("POST not allowed on '{coll}'.")));
    };
    may_change_model()?;
    let mut ops = Vec::with_capacity(items.len());
    let mut created = Vec::with_capacity(items.len());
    for item in items {
        if !item.is_object() {
            return Err(bad_request(format!("Each entry of a list posted to '{coll}' is an object.")));
        }
        created.push(listed_ops(d, h, coll, item, &mut ops)?);
    }
    db.execute(ops)?;
    Ok(created)
}

/// A value with its context, reduced to the selected properties.
pub(super) fn selected_value(context: String, all: Value, opts: &QueryOptions) -> Value {
    let mut out = Map::new();
    out.insert("@odata.context".into(), context.into());
    let select = opts.select.as_ref().filter(|s| !s.iter().any(|x| x == "*"));
    for (k, v) in all.as_object().into_iter().flatten() {
        if select.is_none_or(|s| s.iter().any(|x| x.eq_ignore_ascii_case(k))) {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// The operations that copy a hierarchy's elements and edges into another.
pub(super) fn copy_hierarchy_ops(
    d: &Dimension,
    h: &saltydb_core::Hierarchy,
    dimension: &str,
    target: &str,
    ops: &mut Vec<Op>,
) {
    for id in h.members() {
        ops.push(Op::AddElement {
            dimension: dimension.into(),
            hierarchy: target.into(),
            name: d.element_name(id).into(),
            element_type: d.element_type(id),
        });
    }
    for e in h.edges() {
        ops.push(Op::AddEdge {
            dimension: dimension.into(),
            hierarchy: target.into(),
            parent: d.element_name(e.parent).into(),
            child: d.element_name(e.child).into(),
            weight: e.weight,
        });
    }
}

/// A binding's path as written, or percent-decoded when it is written so
/// (`Dimensions('Sales%20Measure')`: the reference server decodes it; a
/// `%` that does not decode is taken as it stands).
pub(super) fn bind_text(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains('%') {
        if let Ok(d) = crate::odata::percent_decode(s) {
            return std::borrow::Cow::Owned(d);
        }
    }
    std::borrow::Cow::Borrowed(s)
}

/// The path of a binding (`Dimensions('Sales%20Measure')` or written
/// plainly), decoded as the reference server decodes it, then parsed.
/// Every `...@odata.bind` is read through this: cube creation read its
/// dimensions undecoded and took `Sales%20Measure` for the name.
pub(crate) fn bind_path(s: &str) -> R<Vec<Segment>> {
    Ok(parse_path(&bind_text(s))?)
}

/// The element named by a binding (`.../Elements('e')`).
pub(super) fn bound_element(b: &Value) -> R<String> {
    let s = b.as_str().ok_or_else(|| bad_request("element bindings must be strings"))?;
    let decoded = bind_text(s);
    let s: &str = &decoded;
    let segs = parse_path(s)?;
    match segs.last() {
        Some(Segment { name, key: Some(Key::Single(e)) }) if name.eq_ignore_ascii_case("Elements") => Ok(e.clone()),
        _ => Err(bad_request(format!("invalid element binding '{s}'"))),
    }
}

/// `"Groups@odata.bind": ["Groups('G1')", ...]` -> group names.
fn group_binds(body: &Value) -> R<Option<Vec<String>>> {
    let Some(binds) = body.get("Groups@odata.bind").and_then(Value::as_array) else { return Ok(None) };
    let mut out = Vec::new();
    for b in binds {
        let s = b.as_str().ok_or_else(|| bad_request("group bindings must be strings"))?;
        let segs = bind_path(s)?;
        match segs.last() {
            Some(Segment { name, key: Some(Key::Single(g)) }) if name.eq_ignore_ascii_case("Groups") => {
                out.push(g.clone())
            }
            _ => return Err(bad_request(format!("invalid group binding '{s}'"))),
        }
    }
    Ok(Some(out))
}

/// Native view and MDX view type casts in a path (a segment `compat` takes
/// its qualifier off).
pub(super) fn view_type_cast(seg: &str) -> Option<&'static str> {
    match crate::compat::unqualify(seg)?.as_str() {
        "nativeview" => Some("NativeView"),
        "mdxview" => Some("MDXView"),
        _ => None,
    }
}

pub(super) fn axis_name(s: &str) -> Option<&'static str> {
    ["Columns", "Rows", "Titles"].into_iter().find(|a| a.eq_ignore_ascii_case(s))
}

/// One `$expand` path into a native view's axes, e.g. `Columns/Subset`.
pub(super) struct AxisExpand {
    pub(super) axis: &'static str,
    /// `Subset` or (titles) `Selected`.
    pub(super) nav: &'static str,
    pub(super) options: QueryOptions,
    /// Written with the native view type cast.
    pub(super) typed: bool,
}

/// Splits a view's `$expand` into axis paths and the remaining items.
pub(super) fn view_axis_expands(opts: &QueryOptions) -> R<(Vec<AxisExpand>, QueryOptions)> {
    let mut axes = Vec::new();
    let mut rest = Vec::new();
    for item in &opts.expand {
        let mut path = item.property.as_str();
        let mut typed = false;
        if let Some((head, tail)) = path.split_once('/') {
            if view_type_cast(head) == Some("NativeView") {
                path = tail;
                typed = true;
            }
        }
        let mut parts = path.split('/');
        let first = parts.next().unwrap_or_default();
        let Some(axis) = axis_name(first) else {
            rest.push(item.clone());
            continue;
        };
        let nav = match parts.next() {
            None => return Err(bad_request(
                "Syntax error for $expand query option: Expecting '/' after property of complex type in expand path.",
            )),
            Some(n) if n.eq_ignore_ascii_case("Subset") => "Subset",
            Some(n) if n.eq_ignore_ascii_case("Selected") && axis == "Titles" => "Selected",
            Some(n) => return Err(bad_request(format!("'{n}' is not a navigation property of '{axis}'"))),
        };
        // `.../Subset/$ref`: the subset's id alone.
        let mut options = item.options.clone();
        match parts.next() {
            None => {}
            Some("$ref") if parts.next().is_none() => options.select = Some(vec!["$ref".into()]),
            Some(_) => return Err(bad_request(format!("invalid expand path '{}'", item.property))),
        }
        axes.push(AxisExpand { axis, nav, options, typed });
    }
    Ok((axes, QueryOptions { expand: rest, ..opts.clone() }))
}

/// Whether an expansion asks for the entity's id alone (`/$ref`).
pub(super) fn is_reference(opts: &QueryOptions) -> bool {
    opts.select.as_ref().is_some_and(|s| s.len() == 1 && s[0] == "$ref")
}

/// Options without type-cast axis expansions (for MDX views in a list).
pub(super) fn without_typed_axes(opts: &QueryOptions) -> QueryOptions {
    let mut o = opts.clone();
    o.expand.retain(|item| {
        !item.property.split_once('/').is_some_and(|(head, _)| view_type_cast(head) == Some("NativeView"))
    });
    o
}

/// The subset of one native view axis entry.
pub(super) fn axis_subset_node(
    model: &Model,
    cube: &Cube,
    view: &saltydb_core::view::View,
    entry: &saltydb_core::view::ViewAxis,
) -> R<Node> {
    use saltydb_core::dimension::Subset;
    use saltydb_core::view::SubsetRef;
    let d = model.dimension(&entry.dimension)?.clone();
    let h = d
        .hierarchy(&entry.hierarchy)
        .map(|h| h.name().to_string())
        .ok_or_else(|| Reply::from(Error::not_found("Hierarchy", entry.hierarchy.clone())))?;
    let unnamed = |expression: Option<String>, elements: Vec<String>| {
        let owner = SubsetOwner::View(cube.name().to_string(), view.name.clone());
        Node::Subset(d.clone(), h.clone(), Arc::new(Subset { name: String::new(), expression, elements }), owner)
    };
    Ok(match &entry.subset {
        SubsetRef::Named(name) => match hier(&d, &h).subset(name) {
            Some(s) => Node::Subset(d.clone(), h.clone(), Arc::new(s.clone()), SubsetOwner::Public),
            None => unnamed(None, Vec::new()),
        },
        SubsetRef::Elements(e) => unnamed(None, e.clone()),
        SubsetRef::Expression(x) => unnamed(Some(x.clone()), Vec::new()),
    })
}

/// A native view axis rendered as `ViewAxisSelection` / `ViewTitle` values.
pub(super) fn axis_entries(
    model: &Model,
    cube: &Cube,
    view: &saltydb_core::view::View,
    n: &saltydb_core::view::NativeView,
    axis: &str,
    navs: &[&AxisExpand],
) -> R<Vec<Value>> {
    let entries: Vec<(&saltydb_core::view::ViewAxis, Option<&String>)> = match axis {
        "Columns" => n.columns.iter().map(|a| (a, None)).collect(),
        "Rows" => n.rows.iter().map(|a| (a, None)).collect(),
        _ => n.titles.iter().map(|t| (&t.axis, t.selected.as_ref())).collect(),
    };
    let mut out = Vec::with_capacity(entries.len());
    for (entry, selected) in entries {
        let subset = axis_subset_node(model, cube, view, entry)?;
        let mut m = Map::new();
        for nav in ["Subset", "Selected"] {
            for a in navs.iter().filter(|a| a.nav == nav) {
                let v = if is_reference(&a.options) && nav == "Subset" {
                    json!({ "@odata.id": subset.odata_id().map(|(_, id)| id).unwrap_or_default() })
                } else if nav == "Subset" {
                    render_entity(model, &subset, &a.options)?
                } else {
                    let Node::Subset(d, h, ..) = &subset else { unreachable!() };
                    // (The one selected while the subset has it, else the
                    // first: where the view is run.)
                    // (One hidden from the reader is not the one the view
                    // stands at for them.)
                    let p = principal();
                    let seen = |id: &saltydb_core::ElementId| {
                        p.dimension_level(model, d.name()).can_read()
                            && p.element_allows(model, d.name(), *id, saltydb_core::security::Level::Read)
                    };
                    let selected = selected.and_then(|name| d.try_lookup_in(hier(d, h), name)).filter(seen);
                    let listed = match entry.is_all() && selected.is_some() {
                        true => None,
                        false => subset.nav(model, "Elements"),
                    };
                    let there: Vec<_> = match listed {
                        Some(Nav::Many(items)) => items
                            .into_iter()
                            .filter_map(|e| match e {
                                Node::Element(_, _, id) => Some(id),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let id =
                        selected.filter(|s| entry.is_all() || there.contains(s)).or_else(|| there.first().copied());
                    match id {
                        Some(id) => render_entity(model, &Node::Element(d.clone(), h.as_str().into(), id), &a.options)?,
                        None => Value::Null,
                    }
                };
                m.insert(nav.into(), v);
            }
        }
        out.push(Value::Object(m));
    }
    Ok(out)
}

/// Refuses the elements that a view's definition names and the caller may
/// not read, with those that are not there: both are not found, the first
/// of them told. (What it names of a dimension that is not the cube's is
/// refused for that, whether or not it is there: `NativeView::check`.)
fn refuse_hidden<'v>(
    model: &Model,
    cube: &Cube,
    axes: impl Iterator<Item = &'v saltydb_core::view::ViewAxis>,
    titles: impl Iterator<Item = &'v saltydb_core::view::ViewTitle>,
) -> R<()> {
    let seen = |axis: &saltydb_core::view::ViewAxis, names: &[String]| -> R<()> {
        if cube.dimension_position(&axis.dimension).is_none() {
            return Ok(());
        }
        let Ok(d) = model.dimension(&axis.dimension) else { return Ok(()) };
        let Some(h) = d.hierarchy(&axis.hierarchy) else { return Ok(()) };
        names.iter().try_for_each(|e| element_seen(model, d, h, e).map(drop)).map_err(Reply::from)
    };
    if principal().sees_every_element() {
        return Ok(());
    }
    for a in axes {
        if let saltydb_core::view::SubsetRef::Elements(names) = &a.subset {
            seen(a, names)?;
        }
    }
    for t in titles {
        seen(&t.axis, t.selected.as_slice())?;
    }
    Ok(())
}

/// Parses a reference server view definition (MDXView or NativeView).
fn parse_view(model: &Model, cube: &Cube, body: &Value) -> R<saltydb_core::view::View> {
    use saltydb_core::view::{NativeView, Placed, View, ViewKind};
    let name = str_field(body, "Name")?.to_string();
    // (No view is made of a cube its maker may not query, as on the
    // reference server: what is wrong with one would tell the names of the
    // dimension hidden from them.)
    if !principal().reads_cells(model, cube) {
        return Err(Error::denied(Denial::NoRead).into());
    }
    let ty = body.get("@odata.type").and_then(Value::as_str).unwrap_or("");
    if ty.ends_with("MDXView") || (ty.is_empty() && body.get("MDX").is_some()) {
        let mdx = str_field(body, "MDX")?.to_string();
        check_view_query(cube, &mdx, "92", "Failed to initialize View by Expression.")?;
        return Ok(View { name, kind: ViewKind::mdx(mdx) });
    }
    if !ty.ends_with("NativeView") && !ty.is_empty() {
        return Err(bad_request(format!("unknown view type '{ty}'")));
    }
    let parts = parse_native_parts(body)?;
    let native = NativeView {
        columns: parts.columns.unwrap_or_default(),
        rows: parts.rows.unwrap_or_default(),
        titles: parts.titles.unwrap_or_default(),
        suppress_empty_columns: body.get("SuppressEmptyColumns").and_then(Value::as_bool).unwrap_or(false),
        suppress_empty_rows: body.get("SuppressEmptyRows").and_then(Value::as_bool).unwrap_or(false),
        format_string: body.get("FormatString").and_then(Value::as_str).unwrap_or("").to_string(),
        extract: Default::default(),
    };
    let refused = |code| {
        Err(Reply::error(
            400,
            code,
            "Every dimension of the cube must be on an axis of the view: rows, columns or titles.",
        ))
    };
    // (What is not there is told first, as on the reference server.)
    let titles = native.titles.iter();
    refuse_hidden(
        model,
        cube,
        native.columns.iter().chain(&native.rows).chain(titles.clone().map(|t| &t.axis)),
        titles,
    )?;
    native.check(model, cube)?;
    match native.placed(cube) {
        Placed::Once => Ok(View { name, kind: ViewKind::Native(native) }),
        Placed::NotAll => refused("278"),
        Placed::Twice => refused("190"),
    }
}

/// The axes a native view's definition gives (`None`: not given).
struct NativeParts {
    columns: Option<Vec<saltydb_core::view::ViewAxis>>,
    rows: Option<Vec<saltydb_core::view::ViewAxis>>,
    titles: Option<Vec<saltydb_core::view::ViewTitle>>,
}

fn parse_native_parts(body: &Value) -> R<NativeParts> {
    use saltydb_core::view::{SubsetRef, ViewAxis, ViewTitle};
    let last_key = |path: &str, what: &str| -> R<(String, String, Option<String>)> {
        let segs = bind_path(path)?;
        let mut d = None;
        let mut h = None;
        let mut last = None;
        for s in &segs {
            if let Some(Key::Single(k)) = &s.key {
                match s.name.to_ascii_lowercase().as_str() {
                    "dimensions" => d = Some(k.clone()),
                    "hierarchies" => h = Some(k.clone()),
                    _ => last = Some(k.clone()),
                }
            }
        }
        match (d, h) {
            (Some(d), Some(h)) => Ok((d, h, last)),
            _ => Err(bad_request(format!("invalid {what} binding '{path}'"))),
        }
    };
    let axis = |entry: &Value| -> R<ViewAxis> {
        if let Some(path) = entry.get("Subset@odata.bind").and_then(Value::as_str) {
            let (d, h, s) = last_key(path, "subset")?;
            return Ok(ViewAxis {
                dimension: d,
                hierarchy: h,
                subset: SubsetRef::Named(s.ok_or_else(|| bad_request("subset name missing"))?),
            });
        }
        let sub = entry.get("Subset").ok_or_else(|| bad_request("each view axis needs a Subset"))?;
        let hpath = sub
            .get("Hierarchy@odata.bind")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request("'Hierarchy@odata.bind' is required"))?;
        let (d, h, _) = last_key(hpath, "hierarchy")?;
        let subset = if let Some(expr) = sub.get("Expression").and_then(Value::as_str).filter(|e| !e.trim().is_empty())
        {
            SubsetRef::Expression(expr.to_string())
        } else {
            let mut es = Vec::new();
            for e in sub.get("Elements@odata.bind").and_then(Value::as_array).into_iter().flatten() {
                let (_, _, name) = last_key(e.as_str().unwrap_or_default(), "element")?;
                es.push(name.ok_or_else(|| bad_request("element name missing"))?);
            }
            SubsetRef::Elements(es)
        };
        Ok(ViewAxis { dimension: d, hierarchy: h, subset })
    };
    let list = |k: &str| -> R<Option<Vec<ViewAxis>>> {
        body.get(k).and_then(Value::as_array).map(|a| a.iter().map(&axis).collect()).transpose()
    };
    let titles = match body.get("Titles").and_then(Value::as_array) {
        None => None,
        Some(given) => {
            let mut titles = Vec::new();
            for t in given {
                let selected = match t.get("Selected@odata.bind").and_then(Value::as_str) {
                    Some(p) => last_key(p, "element")?.2,
                    None => None,
                };
                titles.push(ViewTitle { axis: axis(t)?, selected });
            }
            Some(titles)
        }
    };
    Ok(NativeParts { columns: list("Columns")?, rows: list("Rows")?, titles })
}

/// Refuses a view's query that cannot be read or is of another cube. (What
/// it names may be missing: it is looked up when the view is run.)
fn check_view_query(cube: &Cube, mdx: &str, code: &str, what: &str) -> R<()> {
    let query = saltydb_core::mdx::parse_query(mdx).map_err(|e| Reply::error(400, code, format!("{what} {e}")))?;
    // (`FROM [database].[cube]` is a cube of another database.)
    if query.cube.database.is_none()
        && saltydb_core::NameKey::new(cube.name()) != saltydb_core::NameKey::new(&query.cube.cube)
    {
        return Err(Reply::error(400, code, format!("{what} Cube incorrectly referenced.")));
    }
    Ok(())
}

/// The dimension whose attributes a dimension named `}ElementAttributes_<d>` holds.
fn attributes_of(name: &str) -> Option<&str> {
    use saltydb_core::cube::{is_attribute_object_name, ATTRIBUTES_PREFIX};
    is_attribute_object_name(name).then(|| &name[ATTRIBUTES_PREFIX.len()..])
}

/// A user taken out of the group a reference names (`Groups('g')`): the
/// user's other groups stay, with the checks of any change of them.
pub(super) fn leave_group(db: &mut dyn Backend, svc: &Services, model: &Model, user: &Node, id: &str) -> R<Reply> {
    let Node::User(_, groups, _) = user else {
        return Err(bad_request("Only a user is taken out of a group."));
    };
    let segs = bind_path(id)?;
    let group = match segs.as_slice() {
        [Segment { name, key: Some(Key::Single(g)) }] if name.eq_ignore_ascii_case("Groups") => g,
        _ => return Err(bad_request(format!("invalid group reference '{id}'"))),
    };
    // (The group as the model finds it, whatever the spelling: the user's
    // groups are told by their own names.)
    let found = model.dimension(saltydb_core::security::GROUPS).ok();
    let found = found.and_then(|d| Some(d.element_name(d.lookup_default(group)?)));
    let named = found.unwrap_or(group);
    let left: Vec<String> =
        groups.iter().filter(|g| !names_equal(g, named)).map(|g| crate::rest::entity("Groups", g)).collect();
    if left.len() == groups.len() {
        return Err(Error::not_found("Group", group.clone()).into());
    }
    let body = json!({ "Groups@odata.bind": left });
    db.execute(patch_ops(&*db, svc, model, user, &body, earlier_kept(&*db))?)?;
    Ok(Reply::no_content())
}

/// `SaveAs` of a subset, `{"Name", "MakePrivate", "MakeStatic"}`: the
/// subset as it is, kept under `Name` (its own when none is given) among
/// the public subsets or the caller's own; with `MakeStatic` a subset that
/// follows an expression is kept as the list of what the expression gives
/// the caller now. A subset there under that name is replaced. Answered
/// with the subset kept.
pub(super) fn save_subset_as(
    db: &mut dyn Backend,
    svc: &Services,
    model: &Model,
    subset: &Node,
    body: &Value,
    opts: &QueryOptions,
) -> R<Reply> {
    let Node::Subset(d, h, sub, owner @ (SubsetOwner::Public | SubsetOwner::Private)) = subset else {
        return Err(Reply::error(405, "278", "This subset is not saved under another name."));
    };
    let flag = |key: &str| match body.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(bad_request(format!("'{key}' must be true or false"))),
    };
    let (private, fixed) = (flag("MakePrivate")?, flag("MakeStatic")?);
    if let Some(other) = body
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
        .find(|k| !["Name", "MakePrivate", "MakeStatic"].contains(&k.as_str()))
    {
        return Err(bad_request(format!("SaveAs does not take '{other}'")));
    }
    let name = match body.get("Name") {
        None | Some(Value::Null) => sub.name.clone(),
        Some(Value::String(n)) if !n.trim().is_empty() => n.clone(),
        Some(_) => return Err(bad_request("'Name' must be a name")),
    };
    refuse_signs(&name)?;
    let (mut expression, mut elements) = (sub.expression.clone(), sub.elements.clone());
    if let Some(set) = expression.take_if(|_| fixed) {
        let p = principal();
        let own = saltydb_core::security::ElementFilter::new(model, &p);
        // (By whose it will be, not whose it was: the caller's own list
        // holds what the caller sees.)
        let kept = if private { &SubsetOwner::Private } else { owner };
        let filter = listing_filter(kept, &own, model);
        let source = db.database().map(|d| d.as_ref() as &dyn saltydb_core::mdx::CellSource);
        let axis = saltydb_core::mdx::execute_set_with(model, &set, svc.mdx, &filter, source)?;
        elements = axis.tuples.iter().filter_map(|t| t.first().map(|m| m.name.to_string())).collect();
    }
    let hh = hier(d, h);
    if private {
        elements = still_seen(model, d, hh, elements);
    }
    let (dimension, hierarchy) = (d.name().to_string(), hh.name().to_string());
    let kept = saltydb_core::dimension::Subset { name: name.clone(), expression, elements };
    let (expression, elements) = (kept.expression.clone(), kept.elements.clone());
    let (owner, there) = match private {
        true => (SubsetOwner::Private, model.private_subset(&principal().user, d.name(), hh.name(), &name).is_some()),
        false => (SubsetOwner::Public, hh.subset(&name).is_some()),
    };
    let mut ops = subset_made_again(&owner, dimension, hierarchy, name, expression, elements);
    // (None to take away under that name: it is only made.)
    if !there {
        ops.remove(0);
    }
    db.execute(ops)?;
    let node = Node::Subset(d.clone(), h.clone(), Arc::new(kept), owner);
    let mut v = render_entity(model, &node, opts)?;
    prepend_context(&mut v, format!("../../../$metadata#{}/$entity", node.context_path()));
    Ok(Reply::json(201, v))
}

/// The elements of a list kept from before without those that are gone or
/// hidden from the caller since: what a private subset made of it holds.
fn still_seen(model: &Model, d: &Dimension, h: &saltydb_core::Hierarchy, elements: Vec<String>) -> Vec<String> {
    elements.into_iter().filter(|e| element_seen(model, d, h, e).is_ok()).collect()
}

/// The changes that make a subset again with another expression or list:
/// the caller's own (`SubsetOwner::Private`), or a public one.
fn subset_made_again(
    owner: &SubsetOwner,
    dimension: String,
    hierarchy: String,
    name: String,
    expression: Option<String>,
    elements: Vec<String>,
) -> Vec<Op> {
    let (d, h, n) = (dimension.clone(), hierarchy.clone(), name.clone());
    match owner {
        SubsetOwner::Private => {
            let user = principal().user.clone();
            vec![
                Op::DeletePrivateSubset { user: user.clone(), dimension: d, hierarchy: h, name: n },
                Op::CreatePrivateSubset { user, dimension, hierarchy, name, expression, elements },
            ]
        }
        _ => vec![
            Op::DeleteSubset { dimension: d, hierarchy: h, name: n },
            Op::CreateSubset { dimension, hierarchy, name, expression, elements },
        ],
    }
}

/// A subset's elements replaced by the ones a list of references names
/// (`[{"@odata.id": "Dimensions('d')/Hierarchies('h')/Elements('e')"}]`):
/// the subset is then a static one of these, in the order given.
pub(super) fn replace_subset_elements(db: &mut dyn Backend, subset: &Node, body: &Value) -> R<Reply> {
    let Node::Subset(d, h, s, owner) = subset else {
        return Err(bad_request("Only a subset's elements are replaced."));
    };
    let refs = body.as_array().ok_or_else(|| bad_request("A list of references ('@odata.id') is expected."))?;
    let mut elements = Vec::with_capacity(refs.len());
    for r in refs {
        let id = r.get("@odata.id").ok_or_else(|| bad_request("A reference is an object with '@odata.id'."))?;
        elements.push(bound_element(id)?);
    }
    let (dimension, hierarchy, name) = (d.name().to_string(), hier(d, h).name().to_string(), s.name.clone());
    if !matches!(owner, SubsetOwner::Public | SubsetOwner::Private) {
        return Err(Reply::error(405, "278", "This subset's elements are not replaced."));
    }
    db.execute(subset_made_again(owner, dimension, hierarchy, name, None, elements))?;
    Ok(Reply::no_content())
}

pub(super) fn delete_op(model: &Model, node: &Node) -> R<Op> {
    Ok(match node {
        // The configured administrator stays (as the reference server's
        // built-in `Admin`).
        Node::User(u, ..) if model.is_admin_user(&u.name) => {
            return Err(Reply::error(400, "20", format!("May not delete {}.", u.name)));
        }
        Node::Dimension(d) => Op::DeleteDimension { name: d.name().into() },
        Node::Hierarchy(d, h) => Op::DeleteHierarchy { dimension: d.name().into(), name: h.clone() },
        // An element of a dimension's attribute dimension is the attribute:
        // deleting it there deletes the attribute, as on the reference server.
        Node::Element(d, _, id) if attributes_of(d.name()).is_some() => Op::DeleteAttribute {
            dimension: attributes_of(d.name()).unwrap_or_default().into(),
            name: d.element_name(*id).into(),
        },
        Node::Element(d, h, id) => {
            Op::DeleteElement { dimension: d.name().into(), hierarchy: h.to_string(), name: d.element_name(*id).into() }
        }
        Node::Edge(d, h, e) => Op::DeleteEdge {
            dimension: d.name().into(),
            hierarchy: h.clone(),
            parent: d.element_name(e.parent).into(),
            child: d.element_name(e.child).into(),
        },
        Node::ElementAttribute(d, _, a) => Op::DeleteAttribute { dimension: d.name().into(), name: a.clone() },
        Node::Subset(d, h, s, SubsetOwner::Private) => Op::DeletePrivateSubset {
            user: principal().user.clone(),
            dimension: d.name().into(),
            hierarchy: hier(d, h).name().into(),
            name: s.name.clone(),
        },
        Node::Subset(d, h, s, SubsetOwner::Public) => {
            Op::DeleteSubset { dimension: d.name().into(), hierarchy: h.clone(), name: s.name.clone() }
        }
        Node::View(c, v, true) => {
            Op::DeletePrivateView { user: principal().user.clone(), cube: c.name().into(), name: v.name.clone() }
        }
        Node::View(c, v, false) => Op::DeleteView { cube: c.name().into(), name: v.name.clone() },
        Node::User(u, ..) => Op::DeleteUser { name: u.name.clone() },
        Node::Group(g) => Op::DeleteGroup { name: g.clone() },
        Node::Cube(c, _) => Op::DeleteCube { name: c.name().into() },
        _ => return Err(Reply::not_allowed("DELETE")),
    })
}

/// `PATCH Hierarchies('h')`, as on the reference server: `Elements` replaces
/// the element set (types included) and `Edges` the edges; when only
/// `Elements` is given, the hierarchy keeps no edges.
fn hierarchy_patch(d: &Dimension, h: &str, body: &Value) -> R<Vec<Op>> {
    let obj = body.as_object().ok_or_else(|| bad_request("expected a JSON object"))?;
    for (k, v) in obj {
        match k.as_str() {
            "Elements" | "Edges" | "@odata.etag" | "@odata.context" => {}
            "Name" if v.as_str().is_some_and(|n| names_equal(n, h)) => {}
            other => return Err(bad_request(format!("Hierarchy PATCH does not support '{other}'"))),
        }
    }
    let hier = d.hierarchy(h).ok_or_else(|| Reply::from(Error::not_found("Hierarchy", h.to_string())))?;
    let hname = hier.name().to_string();
    let dim = d.name().to_string();
    let existing: Vec<(String, ElementType)> =
        hier.members().map(|id| (d.element_name(id).to_string(), d.element_type(id))).collect();
    let elements = match obj.get("Elements") {
        None => None,
        Some(list) => {
            let list = list.as_array().ok_or_else(|| bad_request("'Elements' must be an array"))?;
            let mut out: Vec<(String, ElementType)> = Vec::with_capacity(list.len());
            for e in list {
                let name =
                    e.get("Name").and_then(Value::as_str).ok_or_else(|| bad_request("an element needs a 'Name'"))?;
                let t = element_type(e)?;
                out.push((name.to_string(), t));
            }
            Some(out)
        }
    };
    let edges = match obj.get("Edges") {
        None => None,
        Some(list) => {
            let list = list.as_array().ok_or_else(|| bad_request("'Edges' must be an array"))?;
            let mut out = Vec::with_capacity(list.len());
            for e in list {
                let p = e.get("ParentName").and_then(Value::as_str).unwrap_or_default().to_string();
                let c = e.get("ComponentName").and_then(Value::as_str).unwrap_or_default().to_string();
                let w = match e.get("Weight") {
                    Some(v) => v.as_f64().ok_or_else(|| bad_request("'Weight' must be a number"))?,
                    None => 1.0,
                };
                out.push((p, c, w));
            }
            Some(out)
        }
    };
    // (A set: an edge per element of a large hierarchy, each looked up.)
    let names: std::collections::HashSet<NameKey> =
        elements.as_ref().unwrap_or(&existing).iter().map(|(e, _)| NameKey::new(e)).collect();
    let known = |n: &str| names.contains(&NameKey::new(n));
    if let Some(edges) = &edges {
        for (p, c, _) in edges {
            for n in [p, c] {
                if !known(n) {
                    return Err(bad_request(format!("Could not find element \"{n}\". Edge creation failed."))
                        .retried_if_behind());
                }
            }
        }
    }
    // (The elements and edges to add and take out are worked out where the
    // change lands, on the hierarchy as it is then: worked out here, from
    // this node's copy, they left elements and edges others added
    // meanwhile and failed on those others took out.)
    Ok(vec![Op::ReplaceHierarchy { dimension: dim, hierarchy: hname, elements, edges }])
}

/// How many of a user's passwords before a new one the user keeps
/// (`Security.PasswordHistory`, less the current one).
pub(super) fn earlier_kept(db: &dyn Backend) -> u32 {
    db.settings_of().map_or(0, |d| d.config().security.password_history.saturating_sub(1))
}

pub(super) fn patch_ops(
    db: &dyn Backend,
    svc: &Services,
    model: &Model,
    node: &Node,
    body: &Value,
    earlier_kept: u32,
) -> R<Vec<Op>> {
    match node {
        Node::Element(..) => {
            if body.get("Attributes").is_some() {
                return Err(bad_request("Attribute values cannot be changed in an element PATCH: write them to the element attributes cube."));
            }
            Err(bad_request("Element PATCH is not supported for the given properties."))
        }
        Node::User(u, current, _) => {
            // The configured administrator is not disabled, nor taken out
            // of `ADMIN` here (a process or a writer of `}ClientGroups`
            // may: it stays an administrator), as the reference server's
            // built-in `Admin`.
            if model.is_admin_user(&u.name) {
                if body.get("Enabled").and_then(Value::as_bool) == Some(false) {
                    return Err(Reply::error(400, "67", "Cannot enable or disable an admin or security admin."));
                }
                let in_admin = |gs: &[String]| gs.iter().any(|g| saltydb_core::security::is_admin_group(model, g));
                if group_binds(body)?.is_some_and(|gs| !in_admin(&gs)) && in_admin(current) {
                    return Err(Reply::error(
                        400,
                        "19",
                        format!("Cannot remove the default {} user from the ADMIN group.", u.name),
                    ));
                }
            }
            let mut ops = vec![Op::UpdateUser {
                name: u.name.clone(),
                friendly_name: body.get("FriendlyName").and_then(Value::as_str).map(String::from),
                password_hash: body.get("Password").and_then(Value::as_str).map(crate::auth::hash_password),
                enabled: body.get("Enabled").and_then(Value::as_bool),
                earlier_kept,
            }];
            if let Some(groups) = group_binds(body)? {
                ops.push(Op::SetUserGroups { user: u.name.clone(), groups });
            }
            Ok(ops)
        }
        Node::Cube(c, _) => {
            let obj = body.as_object().ok_or_else(|| bad_request("expected a JSON object"))?;
            let mut ops = Vec::new();
            for (k, v) in obj {
                match k.as_str() {
                    "Rules" => ops.push(Op::SetRules {
                        cube: c.name().into(),
                        rules: match v {
                            Value::Null => None,
                            Value::String(s) => Some(s.clone()),
                            _ => return Err(bad_request("'Rules' must be a string")),
                        },
                    }),
                    "DrillthroughRules" => {
                        let text = match v {
                            Value::Null => None,
                            Value::String(s) => Some(s.clone()),
                            _ => return Err(bad_request("'DrillthroughRules' must be a string")),
                        };
                        ops.extend(saltydb_core::drill::set_rules_ops(model, c.name(), text)?);
                    }
                    "Name" if v.as_str() == Some(c.name()) => {}
                    "@odata.etag" | "@odata.context" => {}
                    // (The cube's own dimensions, in its order, sent back
                    // with a change of its rules: a cube's dimensions are
                    // not changed.)
                    "Dimensions@odata.bind" => {
                        let given = cube_dimension_binds(v)?;
                        let same = given.len() == c.dimensions().len()
                            && given.iter().zip(c.dimensions()).all(|(g, d)| names_equal(g, d));
                        if !same {
                            return Err(bad_request("A cube's dimensions cannot be changed."));
                        }
                    }
                    // Which of the cube's dimensions holds its measures, or
                    // its time: kept as the cube's property of that name.
                    "MeasuresDimension@odata.bind" | "TimeDimension@odata.bind" => {
                        let property = if k.starts_with('M') { "MEASURES_DIMENSION" } else { "TIME_DIMENSION" };
                        ops.push(cube_dimension_property(model, c, property, v)?);
                    }
                    other => return Err(bad_request(format!("Cube PATCH does not support '{other}'"))),
                }
            }
            Ok(ops)
        }
        Node::Hierarchy(d, h) => hierarchy_patch(d, h, body),
        // As on the reference server, bound elements are added to the
        // subset's elements; an expression replaces the definition.
        Node::Subset(d, h, sub, owner @ (SubsetOwner::Public | SubsetOwner::Private)) => {
            let mut expression = sub.expression.clone();
            let mut elements = match owner {
                SubsetOwner::Private => still_seen(model, d, hier(d, h), sub.elements.clone()),
                _ => sub.elements.clone(),
            };
            // Elements bound to a static subset, its expression untouched:
            // appended to the subset as the catalog holds it when the change
            // lands. (The whole list made here, from this node's copy, put
            // back what others added meanwhile.)
            let appends = sub.expression.is_none() && body.get("Expression").is_none();
            let mut added = Vec::new();
            for (k, v) in body.as_object().into_iter().flatten() {
                match k.as_str() {
                    "Expression" => match v {
                        Value::Null => expression = None,
                        Value::String(t) if t.trim().is_empty() => expression = None,
                        Value::String(t) => {
                            expression = Some(t.clone());
                            elements.clear();
                        }
                        _ => return Err(bad_request("'Expression' must be a string")),
                    },
                    "Elements@odata.bind" => {
                        // (What a dynamic subset holds now stays, in a
                        // static one.)
                        if let Some(set) =
                            expression.take().filter(|_| !body.get("Expression").is_some_and(Value::is_string))
                        {
                            let p = principal();
                            let own = saltydb_core::security::ElementFilter::new(model, &p);
                            let filter = listing_filter(owner, &own, model);
                            let source = db.database().map(|d| d.as_ref() as &dyn saltydb_core::mdx::CellSource);
                            let axis = saltydb_core::mdx::execute_set_with(model, &set, svc.mdx, &filter, source)?;
                            elements =
                                axis.tuples.iter().filter_map(|t| t.first().map(|m| m.name.to_string())).collect();
                        }
                        for b in v.as_array().into_iter().flatten() {
                            added.push(bound_element(b)?);
                        }
                        elements.extend(added.iter().cloned());
                    }
                    "Name" if v.as_str().is_some_and(|n| n.eq_ignore_ascii_case(&sub.name)) => {}
                    "@odata.etag" | "@odata.context" | "Alias" | "Hierarchy@odata.bind" => {}
                    other => return Err(bad_request(format!("Subset PATCH does not support '{other}'"))),
                }
            }
            let (dimension, hierarchy, name) = (d.name().to_string(), hier(d, h).name().to_string(), sub.name.clone());
            // (With nothing bound, too: the same checks, and nothing made
            // again from this node's copy.)
            if appends {
                return Ok(match owner {
                    SubsetOwner::Private => vec![Op::AddPrivateSubsetElements {
                        user: principal().user.clone(),
                        dimension,
                        hierarchy,
                        name,
                        elements: added,
                    }],
                    _ => vec![Op::AddSubsetElements { dimension, hierarchy, name, elements: added, at: None }],
                });
            }
            Ok(subset_made_again(owner, dimension, hierarchy, name, expression, elements))
        }
        Node::Edge(d, h, e) => Ok(vec![Op::UpdateEdge {
            dimension: d.name().into(),
            hierarchy: h.clone(),
            parent: d.element_name(e.parent).into(),
            child: d.element_name(e.child).into(),
            weight: weight(body)?,
        }]),
        Node::View(c, v, private) => {
            // What is given replaces what the view had; the rest is kept
            // (and what a native view does not have is passed over). A view,
            // public or private, gets only what is given, put into the view
            // as the catalog holds it when the change lands (the whole view
            // made here, from this node's copy, put back what others changed
            // meanwhile); it is checked here on this node's copy first, for
            // the replies.
            let mut patch = saltydb_core::view::ViewPatch::default();
            let mut view = (**v).clone();
            if let saltydb_core::view::ViewKind::Native(_) = &view.kind {
                let parsed = parse_native_parts(body)?;
                if !principal().reads_cells(model, c) {
                    return Err(Error::denied(Denial::NoRead).into());
                }
                let titles = parsed.titles.iter().flatten();
                refuse_hidden(
                    model,
                    c,
                    parsed.columns.iter().chain(&parsed.rows).flatten().chain(titles.clone().map(|t| &t.axis)),
                    titles,
                )?;
                patch.columns = parsed.columns;
                patch.rows = parsed.rows;
                patch.titles = parsed.titles;
                patch.suppress_empty_columns = body.get("SuppressEmptyColumns").and_then(Value::as_bool);
                patch.suppress_empty_rows = body.get("SuppressEmptyRows").and_then(Value::as_bool);
                patch.format_string = body.get("FormatString").and_then(Value::as_str).map(String::from);
                let no_axis = || {
                    Reply::error(
                        400,
                        "94",
                        format!("Failed to register object '{}' with parent object '{}'", v.name, c.name()),
                    )
                };
                if ["Columns", "Rows"].iter().any(|k| body.get(k).and_then(Value::as_array).is_some_and(Vec::is_empty))
                {
                    return Err(no_axis());
                }
                patch.apply(&mut view).map_err(|_| no_axis())?;
                if let saltydb_core::view::ViewKind::Native(n) = &view.kind {
                    n.check(model, c)?;
                }
            } else {
                for (k, val) in body.as_object().into_iter().flatten() {
                    match k.as_str() {
                        "MDX" => {
                            let text = val.as_str().ok_or_else(|| bad_request("'MDX' must be a string"))?;
                            check_view_query(c, text, "248", "Error setting MDX View expression.")?;
                            patch.mdx = Some(text.to_string());
                        }
                        "@odata.type" | "Name" if val.as_str().is_some() => {}
                        other => return Err(bad_request(format!("View PATCH does not support '{other}'"))),
                    }
                }
                patch.apply(&mut view)?;
            }
            Ok(vec![if *private {
                let user = principal().user.clone();
                Op::PatchPrivateView { user, cube: c.name().into(), name: v.name.clone(), patch }
            } else {
                Op::PatchView { cube: c.name().into(), name: v.name.clone(), patch }
            }])
        }
        _ => Err(Reply::not_allowed("PATCH")),
    }
}

/// A subset's or a process's name with a quote or a slash is refused, as on
/// the reference server (code 54).
pub(crate) fn refuse_signs(name: &str) -> R<()> {
    if name.contains(['\'', '/', '\\']) {
        return Err(Reply::error(400, "54", "The name is not valid."));
    }
    Ok(())
}

/// How a dynamic subset's expression is evaluated when the subset is made
/// a list of its members (see `listing_filter`).
pub(crate) struct ListingFilter<'f, 'a> {
    own: &'f saltydb_core::security::ElementFilter<'a>,
    model: &'a Model,
    public: bool,
}

/// The filter a dynamic subset's expression is evaluated under when the
/// subset is made a list of its members. A private subset: the caller's
/// own security. A public one is shared: every member of its dimension
/// may be in it (the members the caller cannot see stay in it for those
/// who can; what anyone is sent of it is filtered when it is read), while
/// a cell the expression reads is empty where the caller may not read it,
/// by cube, cell or element security (so the list tells the caller
/// nothing of a cell they cannot read).
pub(crate) fn listing_filter<'f, 'a>(
    owner: &SubsetOwner,
    own: &'f saltydb_core::security::ElementFilter<'a>,
    model: &'a Model,
) -> ListingFilter<'f, 'a> {
    ListingFilter { own, model, public: !matches!(owner, SubsetOwner::Private) }
}

impl ListingFilter<'_, '_> {
    /// Whether one of the cell's elements is hidden from the caller.
    fn hidden_element(&self, cube: &saltydb_core::Cube, coords: &[saltydb_core::ElementId]) -> bool {
        use saltydb_core::mdx::MemberFilter;
        let Ok(dims) = self.model.cube_dimensions(cube) else { return true };
        dims.iter().zip(coords).any(|(d, &e)| !self.own.visible(d.name(), "", e))
    }
}

impl saltydb_core::mdx::MemberFilter for ListingFilter<'_, '_> {
    fn visible(&self, dimension: &str, hierarchy: &str, element: saltydb_core::ElementId) -> bool {
        self.public || self.own.visible(dimension, hierarchy, element)
    }
    fn restricts_elements(&self) -> bool {
        !self.public && self.own.restricts_elements()
    }
    fn restricts_dimension(&self, dimension: &str) -> bool {
        !self.public && self.own.restricts_dimension(dimension)
    }
    fn first_visible(&self, d: &Dimension, h: &saltydb_core::Hierarchy) -> Option<saltydb_core::ElementId> {
        match self.public {
            true => h.roots().next().or_else(|| h.members().next()),
            false => self.own.first_visible(d, h),
        }
    }
    fn private_subset(
        &self,
        dimension: &str,
        hierarchy: &str,
        name: &str,
    ) -> Option<Arc<saltydb_core::dimension::Subset>> {
        self.own.private_subset(dimension, hierarchy, name)
    }
    fn cube_readable(&self, cube: &saltydb_core::Cube) -> bool {
        self.own.cube_readable(cube)
    }
    fn dimension_readable(&self, dimension: &str) -> bool {
        self.own.dimension_readable(dimension)
    }
    fn deepest_level(&self, d: &Dimension, h: &saltydb_core::Hierarchy) -> Option<u32> {
        if self.public {
            return None;
        }
        self.own.deepest_level(d, h)
    }
    fn cube_masked(&self, cube: &saltydb_core::Cube) -> bool {
        self.own.cube_masked(cube)
    }
    fn hides_cells(&self, cube: &saltydb_core::Cube) -> bool {
        self.own.hides_cells(cube)
            || (self.public
                && self
                    .model
                    .cube_dimensions(cube)
                    .map_or(true, |dims| dims.iter().any(|d| self.own.restricts_dimension(d.name()))))
    }
    fn user(&self) -> &str {
        self.own.user()
    }
    fn cell_hidden(&self, cube: &saltydb_core::Cube, coords: &[saltydb_core::ElementId]) -> bool {
        self.own.cell_hidden(cube, coords) || (self.public && self.hidden_element(cube, coords))
    }
    fn ask_ahead(&self, cube: &saltydb_core::Cube, cells: &mut dyn Iterator<Item = &[saltydb_core::ElementId]>) {
        self.own.ask_ahead(cube, cells)
    }
}

/// `DELETE` of the elements a subset lists: `Subsets('s')/Elements('e')`
/// (with `/$ref` or without) takes the element out of the subset, as on
/// the reference server, never out of its dimension; `Elements/$ref` takes
/// out all of them. A subset of an expression
/// is a list of its members from then on. `None`: not such a request.
pub(super) fn delete_listed_element(
    db: &mut dyn Backend,
    svc: &Services,
    model: &Model,
    segs: &[Segment],
) -> R<Option<Reply>> {
    let by_ref = segs.last().is_some_and(|s| s.name == "$ref" && s.key.is_none());
    let segs = &segs[..segs.len() - usize::from(by_ref)];
    let Some((last, parent)) = segs.split_last() else { return Ok(None) };
    if !last.name.eq_ignore_ascii_case("Elements") || parent.is_empty() {
        return Ok(None);
    }
    let Target2::Entity(of) = resolve(model, svc, parent)? else { return Ok(None) };
    let (d, h, s, owner) = match of {
        Node::Subset(d, h, s, owner @ (SubsetOwner::Public | SubsetOwner::Private)) => (d, h, s, owner),
        Node::Hierarchy(..) if !by_ref => return Ok(None),
        // (An element is deleted from its hierarchy alone.)
        _ => return Err(Reply::not_allowed("DELETE")),
    };
    if matches!(owner, SubsetOwner::Public) {
        may_change_model()?;
    }
    let hh = hier(&d, &h);
    let listed: Vec<String> = match &s.expression {
        None => s.elements.clone(),
        Some(e) => {
            let p = principal();
            let own = saltydb_core::security::ElementFilter::new(model, &p);
            let source = db.database().map(|d| d.as_ref() as &dyn saltydb_core::mdx::CellSource);
            saltydb_core::mdx::execute_set_with(model, e, svc.mdx, &listing_filter(&owner, &own, model), source)?
                .tuples
                .iter()
                .filter_map(|t| t.first().map(|m| m.name.to_string()))
                .collect()
        }
    };
    let named = |name: &str| element_seen(model, &d, hh, name).map_err(Reply::from);
    let out = match &last.key {
        Some(Key::Single(name)) => Some(named(name)?),
        Some(_) => return Err(bad_request("an element is named by its name")),
        None if !by_ref => return Ok(None),
        // (`?$id=` too: the reference server takes them all out then.)
        None => None,
    };
    let elements: Vec<String> = match out {
        None => Vec::new(),
        Some(id) => {
            let kept: Vec<String> = listed.iter().filter(|e| d.try_lookup_in(hh, e) != Some(id)).cloned().collect();
            if kept.len() == listed.len() {
                return Err(Error::not_found("Element", d.element_name(id).to_string()).into());
            }
            kept
        }
    };
    let (dimension, hierarchy, name) = (d.name().to_string(), hh.name().to_string(), s.name.clone());
    // A static subset: the element (or all of them) taken out of the subset
    // as the catalog holds it when the change lands. (The list made here,
    // from this node's copy, dropped what others added meanwhile.) A
    // dynamic one becomes the list of what it holds here, less the element.
    if s.expression.is_none() {
        let elements = out.map(|id| vec![d.element_name(id).to_string()]);
        db.execute(vec![match owner {
            SubsetOwner::Private => {
                Op::RemovePrivateSubsetElements { user: principal().user.clone(), dimension, hierarchy, name, elements }
            }
            _ => Op::RemoveSubsetElements { dimension, hierarchy, name, elements, at: None },
        }])?;
        return Ok(Some(Reply::no_content()));
    }
    db.execute(subset_made_again(&owner, dimension, hierarchy, name, None, elements))?;
    Ok(Some(Reply::no_content()))
}

/// A write of cells of a control cube by a user other than an
/// administrator (see `check_ops`).
pub(super) fn check_control_cube_write<'c>(
    model: &Model,
    p: &saltydb_core::security::Principal,
    c: &Cube,
    cells: impl Iterator<Item = &'c [saltydb_core::ElementId]>,
) -> saltydb_core::Result<()> {
    // Control cubes (attributes, picklists, properties, the security cubes):
    // as `Principal::cube_level` gives (`}CubeSecurity`, the rights written
    // when the cube was made among them, the administrators' groups), and the
    // elements of each cell as element security gives, as on the reference
    // server: a cube read masked refuses the write (67), a cell read but not
    // written is a string cell refused (285; a number in a cube read but not
    // written, but for attributes, 144), an element not read is not found.
    if read_only_user(model, &p.user) {
        return Err(Error::denied(Denial::ReadOnlyUser));
    }
    let level = p.cube_level(model, c.name());
    if p.masks_values(model, c.name()) {
        return Err(Error::denied(Denial::NoWrite));
    }
    if !level.can_read() {
        return Err(Error::not_found("Cube", c.name()));
    }
    // (The attributes of a dimension hidden from the user among them.)
    if !p.reads_cells(model, c) {
        return Err(Error::denied(Denial::NoRead));
    }
    // (An element not read is not found before the cube's right is asked
    // about, as on the reference server.)
    use saltydb_core::security::Level;
    let dims = model.cube_dimensions(c)?;
    let mut read_only = !level.can_write();
    let mut a_number = false;
    for cell in cells {
        // A writer of `}ClientGroups` writes memberships of `ADMIN` too, as on
        // the reference server (a user makes itself an administrator), but for
        // a security administrator, to whom they are read-only, and who puts
        // nobody into `DataAdmin` either.
        if p.membership_read_only(model, c.name(), cell) {
            return Err(Error::denied_as(Denial::StringCell, reach::MEMBERSHIPS));
        }
        a_number |= !Cube::is_text(&dims, cell);
        for (d, &e) in dims.iter().zip(cell) {
            if !p.element_allows(model, d.name(), e, Level::Write) {
                if !p.element_allows(model, d.name(), e, Level::Read) {
                    return Err(Error::not_found("Element", d.element_name(e)));
                }
                read_only = true;
            }
        }
    }
    if !level.can_write() && !c.name().starts_with(saltydb_core::cube::ATTRIBUTES_PREFIX) && a_number {
        return Err(Error::denied(Denial::CubeNoWrite));
    }
    if read_only {
        return Err(Error::denied(Denial::StringCell));
    }
    Ok(())
}
