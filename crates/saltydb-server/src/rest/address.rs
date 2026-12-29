//! What the address of a request names, and what it says before the
//! request does anything: whether it is answered with JSON, and whether it
//! names what is there.

use super::*;

/// Whether what an address names is answered with JSON (or with nothing):
/// all but the service's metadata, a number of entities, a value alone and
/// a document's or a log's content. A request for the rest whose `Accept`
/// leaves JSON out is refused before it does anything, as on the
/// reference server (a run asked for with `text/plain` did not run).
pub(super) fn answers_with_json(path: &str) -> bool {
    let last = path.trim_matches('/').rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    !["$metadata", "$count", "$value", "content"].contains(&last.as_str())
}

/// Whether an address names a document's own content, which is given
/// whatever kind of content `Accept` asks for.
pub(super) fn document_content(path: &str) -> bool {
    let path = path.trim_matches('/').to_ascii_lowercase();
    path.starts_with("contents") && path.ends_with("/content")
}

/// Whether the address of something to delete names, in the model as it is
/// now, what is not there: such a request is answered at once, whatever it
/// prefers, as on the reference server. Only what is found by its name is
/// looked up, since this is asked before the request has a thread of its
/// own: not an address with a step that has no key or that is found by
/// listing, nor what a subset holds (its set may have to be worked out).
pub(crate) fn names_nothing(db: &Arc<Database>, svc: &Services, path: &str) -> bool {
    let Ok(segs) = parse_path(path.trim_matches('/')) else { return false };
    let of_the_model = segs.first().is_some_and(|s| ["Dimensions", "Cubes"].contains(&s.name.as_str()));
    let last = segs.len().saturating_sub(1);
    let by_name = |(i, s): (usize, &Segment)| {
        let kind = s.name.to_ascii_lowercase();
        s.key.is_some()
            && match kind.as_str() {
                "dimensions" | "hierarchies" | "elements" | "elementattributes" | "edges" => true,
                "cubes" | "views" | "privateviews" => true,
                "subsets" | "privatesubsets" | "sessionsubsets" => i == last,
                _ => false,
            }
    };
    if !of_the_model || !segs.iter().enumerate().all(by_name) || crate::annotations::handles(&segs) {
        return false;
    }
    let principal = std::rc::Rc::new(svc.identity.principal_in(db));
    let _scope = RequestScope::enter(principal, svc.sessions.clone(), attributes_of(db.model(), Some(db.clone())));
    resolve(&db.model(), svc, &segs).is_err_and(|reply| reply.status == 404)
}

/// What an address names.
pub(super) enum Target2 {
    Collection {
        parent: Option<Node>,
        name: String,
    },
    Entity(Node),
    Action {
        parent: Node,
        name: String,
    },
    /// Unbound action at the service root (`ExecuteMDX`, ...).
    RootAction(String),
    /// A native view's `Columns`, `Rows` or `Titles` property.
    ViewAxis {
        view: Node,
        axis: &'static str,
    },
    /// A property of an entity (its path in the entity, its value), or the
    /// value alone (`/$value`).
    Property {
        of: Node,
        path: String,
        value: Value,
        raw: bool,
    },
}

/// Finds what an address names, step by step.
pub(super) fn resolve(model: &Model, svc: &Services, segs: &[Segment]) -> R<Target2> {
    let mut cur: Option<Target2> = None;
    for seg in segs {
        let next = match (&cur, &seg.key) {
            (None, None)
                if [
                    "executemdx",
                    "executemdxsetexpression",
                    "saltydb.addnode",
                    "saltydb.removenode",
                    "saltydb.declarenodelost",
                    "saltydb.rebalance",
                    "saltydb.backup",
                    "saltydb.purgedeleted",
                    "saltydb.forgetuser",
                    "saltydb.clusterstatus",
                    "saltydb.accessreview",
                ]
                .contains(&seg.name.to_ascii_lowercase().as_str()) =>
            {
                Target2::RootAction(seg.name.to_ascii_lowercase())
            }
            (None, None) if seg.name.eq_ignore_ascii_case("ActiveUser") => {
                let p = principal();
                match user_node(model, &p.user) {
                    Some(n) => Target2::Entity(n),
                    None => Target2::Entity(Node::User(
                        Box::new(saltydb_core::security::UserInfo {
                            name: p.user.clone(),
                            friendly_name: p.user.clone(),
                            enabled: true,
                            password_hash: None,
                            tokens: Vec::new(),
                            password_set_ms: None,
                            earlier_passwords: Vec::new(),
                            last_active_ms: 0,
                        }),
                        p.groups.clone(),
                        p.admin,
                    )),
                }
            }
            (None, None) if seg.name.eq_ignore_ascii_case("ActiveSession") => Target2::Entity(Node::Session),
            (None, None) => {
                // (Named as the service names it: `dimensions` is none.)
                let Some(canonical) = root_collection(&seg.name).filter(|c| *c == seg.name) else {
                    return Err(unresolved(&seg.name, "EntityContainer"));
                };
                Target2::Collection { parent: None, name: canonical.to_string() }
            }
            (None, Some(k)) if seg.name.eq_ignore_ascii_case("Cellsets") => {
                let Key::Single(id) = k else {
                    return Err(bad_request("expected a cellset id"));
                };
                Target2::Entity(Node::Cellset(
                    svc.cellsets
                        .get(id, &svc.owner())
                        .ok_or_else(|| Reply::from(Error::not_found("Cellset", id.clone())))?,
                ))
            }
            (None, Some(Key::Named(none))) if none.is_empty() => match root_function(&seg.name) {
                Some((function, _)) => Target2::Collection { parent: None, name: function.to_string() },
                None => return Err(unresolved(&seg.name, "EntityContainer")),
            },
            (None, Some(_)) if root_collection(&seg.name).is_some_and(|c| c != seg.name) => {
                return Err(unresolved(&seg.name, "EntityContainer"));
            }
            (None, Some(k)) => Target2::Entity(root_key(model, &seg.name, k)?),
            (Some(Target2::Entity(n @ Node::View(..))), None) if view_type_cast(&seg.name).is_some() => {
                Target2::Entity(n.clone())
            }
            (Some(Target2::Entity(n @ Node::View(_, v, _))), None)
                if matches!(v.kind, saltydb_core::view::ViewKind::Native(_)) && axis_name(&seg.name).is_some() =>
            {
                Target2::ViewAxis { view: n.clone(), axis: axis_name(&seg.name).unwrap_or_default() }
            }
            (Some(Target2::Entity(n)), None) if seg.name.contains('.') => {
                Target2::Action { parent: n.clone(), name: seg.name.clone() }
            }
            // The dimension a cube's measures are in: its last, unless its
            // properties name another of its dimensions.
            (Some(Target2::Entity(Node::Cube(c, _))), None) if seg.name.eq_ignore_ascii_case("MeasuresDimension") => {
                match cube_dimension(model, c, "MEASURES_DIMENSION").or_else(|| last_dimension(model, c)) {
                    Some(d) => Target2::Entity(Node::Dimension(d)),
                    None => return Err(Error::not_found("Dimension", seg.name.clone()).into()),
                }
            }
            // The dimension its properties name as its time dimension: none
            // (no content) unless they name one of its dimensions.
            (Some(Target2::Entity(Node::Cube(c, _))), None)
                if seg.name.eq_ignore_ascii_case("TimeDimension")
                    && segs.last().is_some_and(|l| std::ptr::eq(l, seg)) =>
            {
                match cube_dimension(model, c, "TIME_DIMENSION") {
                    Some(d) => Target2::Entity(Node::Dimension(d)),
                    // (The answer itself: there is nothing to resolve further.)
                    None => return Err(Reply::no_content()),
                }
            }
            (Some(Target2::Entity(n)), None) => {
                let Some(canonical) = n.nav_props().iter().find(|p| p.eq_ignore_ascii_case(&seg.name)) else {
                    let props = n.props_for(model, Some(std::slice::from_ref(&seg.name)));
                    let Some((path, value)) = props.into_iter().find(|(p, _)| *p == seg.name && !p.contains('@'))
                    else {
                        return Err(unresolved(&seg.name, n.type_name()));
                    };
                    cur = Some(Target2::Property { of: n.clone(), path, value, raw: false });
                    continue;
                };
                // The collections that can be huge are known to be
                // collections without listing them. (A cellset's cells
                // were: a node and a share in the cellset for each of a
                // million cells, 84 MB, for any request of a page of them.)
                let large = matches!(
                    (n, canonical.to_ascii_lowercase().as_str()),
                    (Node::Hierarchy(..), "elements" | "edges")
                        | (Node::Level(..) | Node::Hierarchy(..), "members")
                        | (Node::Element(..), "components")
                        | (Node::Cellset(..), "cells")
                );
                if large {
                    cur = Some(Target2::Collection { parent: Some(n.clone()), name: canonical.to_string() });
                    continue;
                }
                match n.nav(model, canonical) {
                    Some(Nav::One(one)) => Target2::Entity(one),
                    Some(Nav::Null(kind)) => return Err(Error::not_found(kind, seg.name.clone()).into()),
                    Some(Nav::Many(_)) => Target2::Collection { parent: Some(n.clone()), name: canonical.to_string() },
                    None => return Err(unresolved(&seg.name, n.type_name())),
                }
            }
            (Some(Target2::Entity(n)), Some(k)) => Target2::Entity(n.nav_key(model, &seg.name, k)?),
            (Some(Target2::Property { of, path, value, raw: false }), None) if seg.name == "$value" => {
                Target2::Property { of: of.clone(), path: path.clone(), value: value.clone(), raw: true }
            }
            // A property of a property: an attribute.
            (Some(Target2::Property { of, path, value: Value::Object(m), raw: false }), None) => {
                // (One that is there without a value is null.)
                let unset = match of {
                    Node::Element(d, ..) => d.attribute(&seg.name).is_some(),
                    _ => false,
                };
                let value = match m.get(&seg.name) {
                    Some(v) => v.clone(),
                    None if unset => Value::Null,
                    None => return Err(unresolved(&seg.name, path)),
                };
                Target2::Property { of: of.clone(), path: format!("{path}/{}", seg.name), value, raw: false }
            }
            (Some(_), _) => return Err(bad_request(format!("unexpected path segment '{}'", seg.name))),
        };
        cur = Some(next);
    }
    cur.ok_or_else(|| unresolved("", "EntityContainer"))
}
