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

    /// As `hold`, for a write: a listing's tag stands for the object listed
    /// (its hierarchy, its subset), as it was then. (The request and who
    /// asked are part of the rest of it, and where rules give attributes or
    /// rights that is never the same twice: no write that named one was
    /// made.)
    pub(super) fn hold_object(&self, tag: Option<&str>) -> bool {
        match self {
            Tags::Any => true,
            Tags::Of(tags) => tag.is_some_and(|t| tags.iter().any(|x| object_of(x) == object_of(t))),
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

/// The part of a tag that is the object's: all of an object's own, that
/// before the hyphen of a listing's (see `listing_tag`).
fn object_of(tag: &str) -> &str {
    tag.split_once('-').map_or(tag.trim_end_matches('"'), |(object, _)| object)
}

/// Adds the entity's `ETag` header (the reference server sends it for
/// single entities): the tag it is shown with (`render_entity`), what the
/// model adds to its properties included. (A cube's and a dimension's
/// attributes were left out of it.) Where the answer shows its tag, that
/// is the one. (Worked out a second time after it, it was the tag of an
/// attribute's value written between the two, beside the value of before:
/// a client was told from then on that what it had was still good.) Where
/// it shows none, it has the tag that is the same before and after it, and
/// none where something was written meanwhile.
pub(super) fn with_etag(model: &Model, node: &Node, answer: impl FnOnce() -> R<Reply>) -> R<Reply> {
    let own = || {
        let mut props = node.tag_props(model);
        object_attributes(model, node, &mut props);
        model_props(model, node, &mut props);
        node.etag(&props)
    };
    let before = if plain_metadata() { own() } else { None };
    let reply = answer()?;
    let shown = match &reply.body {
        Body::Json(v) => v.get("@odata.etag").and_then(Value::as_str).map(String::from),
        _ => None,
    };
    // (Otherwise one written as it is sent, which is not made yet.)
    let tag = match before {
        Some(before) => own().filter(|now| *now == before),
        None => shown.or_else(own),
    };
    Ok(match tag {
        Some(tag) => reply.with_header("ETag", tag),
        None => reply,
    })
}

/// The tag of a listing of a hierarchy's or a subset's elements, or of what
/// is under an element: of what the listing is made from, not of what it
/// holds (a listing of a million elements is written as it is sent): the
/// request, who asks, whether they read the dimension, the dimension's
/// version (its elements, edges, attributes and subsets) and that of its
/// element security. So the same answer may have another tag (after a
/// restart, at another node, after a change of an element it does not
/// show), never another answer the same. Where it hangs on more than that
/// (attributes or rights that rules give, a dynamic subset, what is
/// expanded with the elements, a filter or an order by what lies beyond the
/// dimension) the tag is one no other answer has: such a listing is always
/// given again.
///
/// Before it, and a hyphen, comes the tag of the object listed (the
/// hierarchy, the subset), which a write that names the listing's tag is
/// held to (see `Tags::hold_object`).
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
    let (d, hierarchy, of) = match parent {
        Node::Hierarchy(d, h) if name == "Elements" => (d, h.to_string(), Some(h.to_string())),
        Node::Element(d, h, e) => (d, h.to_string(), Some(format!("{h}\n{e}"))),
        Node::Subset(d, h, s, _) if name == "Elements" => {
            (d, h.to_string(), s.expression.is_none().then(|| format!("{h}\n{}\n{:?}", s.name, s.elements)))
        }
        _ => return None,
    };
    let seed = of
        .and_then(|of| listing_seed(model, d, &of, name, call))
        .unwrap_or_else(|| format!("answer {}", ANSWERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let listing = etag(&format!("{:x}\n{seed}", *STARTED), &Map::new());
    let object = match parent {
        Node::Subset(..) => parent.clone(),
        _ => Node::Hierarchy(d.clone(), hierarchy),
    };
    let object = object.etag(&object.tag_props(model))?;
    Some(format!("{}-{}", object_of(&object), listing.trim_start_matches("W/\"")))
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
    // (No element is listed of a dimension the user may not read, where it
    // is reached by another way than its name: a cellset's member.)
    let _ = write!(seed, "\n{}", who.dimension_level(model, d.name()).can_read());
    if !who.sees_every_element() {
        // (Its version as the rights the listing is made with were read: the
        // path to it may have read them, and one written since is not in
        // the listing.)
        if let Some((rights, version)) = who.element_security(model, d.name()) {
            if model.cube_rules(&rights).is_some() {
                return None;
            }
            let _ = write!(seed, "\n{}\n{version}", rights.instance());
        }
    }
    Some(seed)
}
