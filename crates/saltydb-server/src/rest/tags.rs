//! Entity tags: those a request names, that of an entity, and that of a
//! listing of elements.

use super::*;

/// The tags an `If-Match` or `If-None-Match` names.
pub(super) enum Tags {
    Any,
    Of(Vec<String>),
}

impl Tags {
    /// (`*`, any entity there is, is taken in `If-Match` only, as on the
    /// reference server.)
    pub(super) fn parse(text: &str, any: bool) -> R<Tags> {
        let malformed = || bad_request("Malformed If-Match/If-None-Match header");
        let mut rest = text.trim();
        if rest == "*" {
            return if any { Ok(Tags::Any) } else { Err(malformed()) };
        }
        let mut tags = Vec::new();
        loop {
            let start = rest.strip_prefix("W/").unwrap_or(rest);
            let end = start.strip_prefix('"').and_then(|t| t.find('"')).ok_or_else(malformed)?;
            let len = rest.len() - start.len() + end + 2;
            tags.push(rest[..len].to_string());
            rest = rest[len..].trim_start();
            if rest.is_empty() {
                return Ok(Tags::Of(tags));
            }
            rest = rest.strip_prefix(',').ok_or_else(malformed)?.trim_start();
        }
    }

    /// Whether an entity's tag is among them (there is none on what has no
    /// tag: a collection, an action, what is not there).
    pub(super) fn hold(&self, tag: Option<&str>) -> bool {
        match self {
            Tags::Any => true,
            Tags::Of(tags) => tag.is_some_and(|t| tags.iter().any(|x| x == t)),
        }
    }
}

/// Adds the entity's `ETag` header (the reference server sends it for
/// single entities): the tag it is shown with (`render_entity`), what the
/// model adds to its properties included. (A cube's and a dimension's
/// attributes were left out of it.)
pub(super) fn with_etag(reply: Reply, model: &Model, node: &Node) -> Reply {
    let mut props = node.props();
    object_attributes(model, node, &mut props);
    model_props(model, node, &mut props);
    match node.etag(&props) {
        Some(tag) => reply.with_header("ETag", tag),
        None => reply,
    }
}

/// The tag of a listing of a hierarchy's or a subset's elements, or of what
/// is under an element: of what the listing is made from, not of what it
/// holds (a listing of a million elements is written as it is sent): the
/// request, who asks, the dimension's version (its elements, edges,
/// attributes and subsets) and that of its element security. So the same
/// answer may have another tag (after a restart, at another node, after a
/// change of an element it does not show), never another answer the same.
/// Where it hangs on more than that (attributes or rights that rules give,
/// a dynamic subset, what is expanded with the elements, a filter or an
/// order by what lies beyond the dimension) the tag is one no other answer
/// has: such a listing is always given again.
///
/// (It was the hierarchy's tag, as on the reference server, which an
/// attribute's value and an element right leave as it was: a client was
/// told that the listing it had was still good after either, and a second
/// user of one browser that the first one's was.)
pub(super) fn listing_tag(model: &Model, parent: &Node, name: &str, call: &Call<'_>) -> Option<String> {
    static ANSWERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    /// (A dimension's version counts from 1 with every start.)
    static STARTED: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
        let mut started = [0u8; 8];
        crate::auth::random_bytes(&mut started);
        u64::from_le_bytes(started)
    });
    let (d, of) = match parent {
        Node::Hierarchy(d, h) if name == "Elements" => (d, Some(h.to_string())),
        Node::Element(d, h, e) => (d, Some(format!("{h}\n{e}"))),
        Node::Subset(d, h, s, _) if name == "Elements" => {
            (d, s.expression.is_none().then(|| format!("{h}\n{}\n{:?}", s.name, s.elements)))
        }
        _ => return None,
    };
    let seed = of
        .and_then(|of| listing_seed(model, d, &of, name, call))
        .unwrap_or_else(|| format!("answer {}", ANSWERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    Some(etag(&format!("{:x}\n{seed}", *STARTED), &Map::new()))
}

/// What a listing under `d` hangs on (see `listing_tag`), `of` telling
/// what is listed; none where that is not all.
fn listing_seed(model: &Model, d: &Dimension, of: &str, name: &str, call: &Call<'_>) -> Option<String> {
    use std::fmt::Write;
    let query = call.query.unwrap_or_default();
    let beyond = query.to_ascii_lowercase().contains("hierarch");
    if !call.opts.expand.is_empty() || beyond || model.has_rules_of_attributes(d) {
        return None;
    }
    let who = principal();
    let mut seed = format!("{}\n{}\n{of}\n{name}\n{query}\n", d.name(), d.version());
    let _ = write!(seed, "{:?}\n{}\n{:?}", who.user, who.admin, who.groups);
    if !who.sees_every_element() {
        let secured = format!("{}{}", saltydb_core::security::ELEMENT_SECURITY_PREFIX, d.name());
        if let Ok(rights) = model.cube(&secured) {
            if model.cube_rules(rights).is_some() {
                return None;
            }
            let _ = write!(seed, "\n{}\n{}", rights.instance(), rights.data_version());
        }
    }
    Some(seed)
}
