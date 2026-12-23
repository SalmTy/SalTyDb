//! Shared helpers for the blackbox suite and the reference server probe.
#![allow(dead_code)]

use serde_json::Value;

/// Percent-encodes characters that are not legal in a URI (as an HTTP client
/// would), leaving existing escapes and URI delimiters intact.
pub fn encode_uri(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn is_timestamp(s: &str) -> bool {
    // 2026-11-07T16:24:03.826Z, 2026-01-01T03:00-05:00
    let b = s.as_bytes();
    let zone = s.ends_with('Z') || (b.len() > 6 && matches!(b[b.len() - 6], b'+' | b'-') && b[b.len() - 3] == b':');
    b.len() >= 17
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && zone
        && b[..4].iter().all(u8::is_ascii_digit)
}

/// Compares an expected body with an actual one. Expected values may use
/// placeholders: `"$any"`, `"$etag"` (a weak entity tag) and `"$timestamp"`
/// (an ISO-8601 UTC timestamp). Object key order is ignored.
pub fn matches(want: &Value, actual: &Value) -> bool {
    match (want, actual) {
        (Value::String(w), _) if w == "$any" => true,
        (Value::String(w), Value::String(a)) if w == "$etag" => a.starts_with("W/\""),
        (Value::String(w), Value::String(a)) if w == "$timestamp" => is_timestamp(a),
        (Value::Object(w), Value::Object(a)) => {
            w.len() == a.len() && w.iter().all(|(k, wv)| a.get(k).is_some_and(|av| matches(wv, av)))
        }
        (Value::Array(w), Value::Array(a)) => w.len() == a.len() && w.iter().zip(a).all(|(x, y)| matches(x, y)),
        (Value::Number(w), Value::Number(a)) => {
            let (w, a) = (w.as_f64().unwrap_or(f64::NAN), a.as_f64().unwrap_or(f64::NAN));
            // The reference server and SalTyDB may differ in the last bits of statistics.
            w == a || (w - a).abs() <= 1e-9 * w.abs().max(a.abs())
        }
        _ => want == actual,
    }
}

/// Where two bodies differ, as "path: expected -> actual" lines (the first
/// 20), to read a mismatch without comparing whole bodies by eye.
pub fn differences(want: &Value, actual: &Value) -> Vec<String> {
    fn walk(path: &str, want: &Value, actual: &Value, out: &mut Vec<String>) {
        if out.len() >= 20 {
            return;
        }
        match (want, actual) {
            (Value::Object(w), Value::Object(a)) => {
                for (k, wv) in w {
                    match a.get(k) {
                        Some(av) => walk(&format!("{path}.{k}"), wv, av, out),
                        None => out.push(format!("{path}.{k}: {wv} -> (missing)")),
                    }
                }
                for k in a.keys().filter(|k| !w.contains_key(*k)) {
                    out.push(format!("{path}.{k}: (missing) -> {}", a[k]));
                }
            }
            (Value::Array(w), Value::Array(a)) => {
                if w.len() != a.len() {
                    out.push(format!("{path}: {} items -> {} items", w.len(), a.len()));
                }
                for (i, (x, y)) in w.iter().zip(a).enumerate() {
                    walk(&format!("{path}[{i}]"), x, y, out);
                }
            }
            _ => {
                if !matches(want, actual) {
                    out.push(format!("{path}: {want} -> {actual}"));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk("$", want, actual, &mut out);
    out
}

/// Replaces volatile values (entity tags, timestamps) with placeholders
/// before an actual response is stored as an expectation.
pub fn placeholderize(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if k == "@odata.etag" || k.eq_ignore_ascii_case("etag") {
                    *x = Value::String("$etag".into());
                } else {
                    placeholderize(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(placeholderize),
        Value::String(s) if is_timestamp(s) => *s = "$timestamp".into(),
        _ => {}
    }
}

/// Replaces `{{name}}` with captured variables.
pub fn substitute(s: &str, vars: &std::collections::HashMap<String, String>) -> String {
    let mut out = s.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

/// Recursively substitutes variables in string values of a JSON body.
pub fn substitute_json(v: &Value, vars: &std::collections::HashMap<String, String>) -> Value {
    match v {
        Value::String(s) => Value::String(substitute(s, vars)),
        Value::Array(a) => Value::Array(a.iter().map(|x| substitute_json(x, vars)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), substitute_json(x, vars))).collect()),
        other => other.clone(),
    }
}

/// Decodes a response body for comparison: JSON is parsed, an embedded HTTP
/// message (`application/http`, as returned for `_async` results) becomes
/// `{"status", "headers", "body"}`, other text stays a string.
pub fn decode_body(content_type: &str, bytes: &[u8]) -> Result<Value, String> {
    let ct = content_type.to_ascii_lowercase();
    if bytes.is_empty() {
        Ok(Value::Null)
    } else if ct.starts_with("application/json") {
        serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON response: {e}"))
    } else if ct.starts_with("application/http") {
        parse_http_message(bytes)
    } else {
        Ok(Value::String(String::from_utf8_lossy(bytes).into_owned()))
    }
}

/// Parses `HTTP/1.1 200 OK\r\nHeader: v\r\n\r\nbody`. Only the headers that
/// matter for compatibility are kept (`content-type`, `etag`, `location`).
pub fn parse_http_message(bytes: &[u8]) -> Result<Value, String> {
    let text = String::from_utf8_lossy(bytes);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("malformed embedded HTTP message")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or("missing status line")?;
    let status: u64 = status_line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or("bad status line")?;
    let mut headers = serde_json::Map::new();
    let mut ctype = String::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if k == "content-type" {
                ctype = v.clone();
            }
            if matches!(k.as_str(), "content-type" | "etag" | "location") {
                headers.insert(k, Value::String(v));
            }
        }
    }
    let body = decode_body(&ctype, body.as_bytes())?;
    Ok(serde_json::json!({ "status": status, "headers": headers, "body": body }))
}

/// Checks expected response headers (`{"Location": "$any", ...}`); names are
/// case-insensitive, values use [`matches`].
pub fn check_headers(want: &Value, actual: &[(String, String)]) -> Result<(), String> {
    let Some(want) = want.as_object() else {
        return Ok(());
    };
    for (name, value) in want {
        match actual.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            // (`"$starts:<text>"`: the header begins so, as a cookie with its name.)
            Some((_, v))
                if value.as_str().and_then(|w| w.strip_prefix("$starts:")).is_some_and(|w| v.starts_with(w)) => {}
            Some((_, v)) if matches(value, &Value::String(v.clone())) => {}
            Some((_, v)) => return Err(format!("header {name}: expected {value}, got {v:?}")),
            None => return Err(format!("header {name} missing")),
        }
    }
    Ok(())
}

/// Resolves a (possibly relative) `Location` against the request path, like
/// an HTTP client would: `../../_async('x')` relative to
/// `/api/v1/A('a')/B('b')/C` becomes `/api/v1/_async('x')`.
pub fn resolve_location(request_path: &str, location: &str) -> String {
    if location.starts_with('/') || location.contains("://") {
        return location.to_string();
    }
    let path = request_path.split('?').next().unwrap_or_default();
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop(); // last segment is replaced
    for seg in location.split('/') {
        match seg {
            ".." => {
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            "." => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Replaces captured variable values inside strings with `{{name}}` so
/// blessed expectations do not hard-code random ids.
pub fn templatize(v: &mut Value, vars: &std::collections::HashMap<String, String>) {
    match v {
        Value::String(s) => {
            for (k, val) in vars {
                if val.len() >= 8 && s.contains(val.as_str()) {
                    *s = s.replace(val.as_str(), &format!("{{{{{k}}}}}"));
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| templatize(x, vars)),
        Value::Object(m) => m.values_mut().for_each(|x| templatize(x, vars)),
        _ => {}
    }
}

/// Strips caret paths from member unique names (`[D].[H].[A^B]` ->
/// `[D].[H].[B]`). SalTyDB always writes the full path; the reference server only for
/// multi-parent members, so the probe compares names without paths.
/// Drops the text of every error in a body, wherever it is (an answer of
/// a `$batch` holds errors of its own): an error is told apart by its code
/// and status, which clients act on, and SalTyDB words its errors its own
/// way.
pub fn drop_error_texts(v: &mut Value) {
    match v {
        Value::Object(o) => {
            if let Some(Value::Object(e)) = o.get_mut("error") {
                e.remove("message");
            }
            o.values_mut().for_each(drop_error_texts);
        }
        Value::Array(a) => a.iter_mut().for_each(drop_error_texts),
        _ => {}
    }
}

pub fn normalize_unique_names(v: &mut Value) {
    match v {
        Value::String(s) if s.starts_with('[') && s.contains('^') => {
            if let Some((head, last)) = s.rsplit_once(".[") {
                let leaf = last.trim_end_matches(']').rsplit('^').next().unwrap_or_default().to_string();
                *s = format!("{head}.[{leaf}]");
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize_unique_names),
        Value::Object(m) => m.values_mut().for_each(normalize_unique_names),
        _ => {}
    }
}

/// Reads a capture source: `header:<Name>` or `body:<Key>[.<Key>...]`.
pub fn capture(source: &str, headers: &[(String, String)], body: &Value) -> Option<String> {
    if let Some(key) = source.strip_prefix("body:") {
        // Dotted paths reach into nested objects (`body:ErrorLogFile.Filename`)
        // and lists (`body:value.0.ID`); a number is captured as its text.
        let mut cur = body;
        for part in key.split('.') {
            cur = match (cur, part.parse::<usize>()) {
                (Value::Array(a), Ok(i)) => a.get(i)?,
                _ => cur.get(part)?,
            };
        }
        return match cur {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
    }
    // The value of the cookie the response sets, without its name and
    // attributes: to send it again under a name of the step's choosing.
    if source == "cookie" {
        let (_, given) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))?;
        let (_, value) = given.split(';').next()?.split_once('=')?;
        return Some(value.to_string());
    }
    let name = source.trim_start_matches("header:");
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
}
