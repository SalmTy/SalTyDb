//! A kept result of an asynchronous request as it is fetched with
//! `odata.metadata=none`: without entity tags.

use super::Kept;

/// How an entity's tag is named in JSON as the server writes it.
const TAG: &[u8] = b"\"@odata.etag\":";

/// A kept JSON result without its entity tags, in its headers and in its
/// text (the text itself where there is none in it: it is not copied).
pub(super) fn without_tags(kept: &Kept) -> Kept {
    let named = |k: &str, name: &str| k.eq_ignore_ascii_case(name);
    let mut headers: Vec<(&'static str, String)> =
        kept.headers.iter().filter(|(k, _)| !named(k, "ETag")).cloned().collect();
    // (The type the same request has when it is answered at once.)
    if kept.status < 400 {
        headers.retain(|(k, _)| !named(k, "Content-Type"));
        headers.push(("Content-Type", crate::rest::PLAIN_JSON.into()));
    }
    let bytes = match text_without_tags(&kept.bytes) {
        Some(text) => text.into(),
        None => kept.bytes.clone(),
    };
    Kept { status: kept.status, headers, content_type: kept.content_type, json: true, streamed: kept.streamed, bytes }
}

/// JSON text without the entity tags of its objects, each with the comma
/// that parted it from the next property (`None`: it has none). The text is
/// gone over once and not read into a tree, which holds several times it: a
/// result kept may be hundreds of megabytes.
///
/// (The name is found by its bytes: a quote inside a text is written with
/// a backslash before it, so what stands here between two quotes and
/// before a colon, after `{` or `,`, is a property's name.)
fn text_without_tags(text: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    let mut from = 0;
    let mut at = 0;
    while let Some(quote) = text[at..].iter().position(|b| *b == b'"').map(|n| at + n) {
        // (To the end of this text, over what is escaped in it.)
        let end = end_of_text(text, quote)?;
        at = end;
        if !text[quote..].starts_with(TAG) {
            continue;
        }
        let value = quote + TAG.len();
        if text.get(value) != Some(&b'"') {
            continue;
        }
        let mut end = end_of_text(text, value)?;
        let mut start = quote;
        match text.get(end) {
            Some(b',') => end += 1,
            // (The last property: the comma before it.)
            _ if start > from && text[start - 1] == b',' => start -= 1,
            _ => {}
        }
        let out = out.get_or_insert_with(|| Vec::with_capacity(text.len()));
        out.extend_from_slice(&text[from..start]);
        from = end;
        at = end;
    }
    let mut out = out?;
    out.extend_from_slice(&text[from..]);
    Some(out)
}

/// The place after the closing quote of the text that opens at `quote`.
fn end_of_text(text: &[u8], quote: usize) -> Option<usize> {
    let mut at = quote + 1;
    loop {
        match text.get(at)? {
            b'\\' => at += 2,
            b'"' => return Some(at + 1),
            _ => at += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::text_without_tags;

    /// The tags go wherever they stand among the properties; what only
    /// looks like one, in a text, stays.
    #[test]
    fn tags_go_and_texts_that_look_like_them_stay() {
        let without = |t: &str| text_without_tags(t.as_bytes()).map(|b| String::from_utf8(b).unwrap());
        for (text, expected) in [
            (r#"{"@odata.etag":"W/\"a\"","Name":"x"}"#, r#"{"Name":"x"}"#),
            (r#"{"Name":"x","@odata.etag":"W/\"a\""}"#, r#"{"Name":"x"}"#),
            (r#"{"@odata.etag":"W/\"a\""}"#, "{}"),
            (
                r#"{"a":1,"@odata.etag":"t","b":[{"@odata.etag":"u"},{"@odata.etag":"\\","c":2}]}"#,
                r#"{"a":1,"b":[{},{"c":2}]}"#,
            ),
        ] {
            assert_eq!(without(text).as_deref(), Some(expected), "{text}");
            assert!(serde_json::from_str::<serde_json::Value>(expected).is_ok());
        }
        for text in [
            r#"{"Name":"\"@odata.etag\":\"x\"","v":"@odata.etag"}"#,
            r#"["@odata.etag","x"]"#,
            r#"{"@odata.etagged":"x"}"#,
            "[]",
            "",
        ] {
            assert_eq!(without(text), None, "{text}");
        }
    }
}
