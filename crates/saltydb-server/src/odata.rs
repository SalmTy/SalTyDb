//! OData v4 URL parsing: resource paths and system query options.

use std::collections::HashMap;

/// A key predicate: `('x')` or `(Name='x',Other='y')`.
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Single(String),
    Named(Vec<(String, String)>),
}

impl Key {
    pub fn named(&self, name: &str) -> Option<&str> {
        match self {
            Key::Named(kv) => kv.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()),
            Key::Single(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub name: String,
    pub key: Option<Key>,
}

impl Segment {
    /// The segment's key when it is a single value (`Name('key')`).
    pub fn key_text(&self) -> Option<&str> {
        match &self.key {
            Some(Key::Single(k)) => Some(k.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ODataError {
    BadRequest(String),
}

impl std::fmt::Display for ODataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ODataError::BadRequest(m) => f.write_str(m),
        }
    }
}

fn bad(msg: impl Into<String>) -> ODataError {
    ODataError::BadRequest(msg.into())
}

/// Percent-decodes a URL component (a `+` is a plus: RFC 3986 has no
/// `+` for a space, nor has OData's URL grammar).
pub fn percent_decode(s: &str) -> Result<String, ODataError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                // Two hex digits exactly (`from_str_radix` alone takes a sign: `%+A`).
                let hex = bytes.get(i + 1..i + 3).ok_or_else(|| bad("truncated percent escape"))?;
                if !hex.iter().all(u8::is_ascii_hexdigit) {
                    return Err(bad("invalid percent escape"));
                }
                let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
                out.push(digit(hex[0]) << 4 | digit(hex[1]));
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| bad("URL is not valid UTF-8"))
}

/// Splits on `sep` outside of single-quoted string literals and parentheses.
fn split_outside(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut start = 0;
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (pos, c) = chars[i];
        if in_str {
            if c == '\'' {
                if chars.get(i + 1).is_some_and(|(_, n)| *n == '\'') {
                    i += 1; // escaped quote
                } else {
                    in_str = false;
                }
            }
        } else if c == '\'' {
            in_str = true;
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
        } else if c == sep && depth == 0 {
            parts.push(&s[start..pos]);
            start = pos + c.len_utf8();
        }
        i += 1;
    }
    parts.push(&s[start..]);
    parts
}

fn parse_string_literal(s: &str) -> Result<String, ODataError> {
    let s = s.trim();
    let inner = s
        .strip_prefix('\'')
        .and_then(|r| r.strip_suffix('\''))
        .ok_or_else(|| bad(format!("expected a quoted string, got {s}")))?;
    Ok(inner.replace("''", "'"))
}

fn parse_key(s: &str) -> Result<Key, ODataError> {
    // A function without arguments (`ModelCubes()`).
    if s.trim().is_empty() {
        return Ok(Key::Named(Vec::new()));
    }
    let parts = split_outside(s, ',');
    // Numeric keys: `Axes(1)`, `Cells(42)`.
    if parts.len() == 1 && !parts[0].trim().is_empty() && parts[0].trim().chars().all(|c| c.is_ascii_digit()) {
        return Ok(Key::Single(parts[0].trim().to_string()));
    }
    if parts.len() == 1 && !parts[0].contains('=') || parts[0].trim_start().starts_with('\'') {
        return Ok(Key::Single(parse_string_literal(parts[0])?));
    }
    let mut kv = Vec::new();
    for p in parts {
        let (k, v) = p.split_once('=').ok_or_else(|| bad(format!("bad key predicate {p}")))?;
        kv.push((k.trim().to_string(), parse_string_literal(v)?));
    }
    Ok(Key::Named(kv))
}

pub fn parse_segment(s: &str) -> Result<Segment, ODataError> {
    match s.find('(') {
        None => Ok(Segment { name: s.to_string(), key: None }),
        Some(open) => {
            let close =
                s.rfind(')').filter(|c| *c > open).ok_or_else(|| bad(format!("unbalanced parenthesis in {s}")))?;
            if close != s.len() - 1 {
                return Err(bad(format!("unexpected text after key in {s}")));
            }
            Ok(Segment { name: s[..open].to_string(), key: Some(parse_key(&s[open + 1..close])?) })
        }
    }
}

/// Parses an already percent-decoded resource path (relative to the service root).
pub fn parse_path(path: &str) -> Result<Vec<Segment>, ODataError> {
    let path = path.trim_matches('/');
    if path.is_empty() {
        return Ok(Vec::new());
    }
    split_outside(path, '/').into_iter().filter(|s| !s.is_empty()).map(parse_segment).collect()
}

/// The system query options requests may give.
const SYSTEM_OPTIONS: &[&str] = &[
    "$select",
    "$expand",
    "$filter",
    "$orderby",
    "$top",
    "$skip",
    "$count",
    "$format",
    "$search",
    "$apply",
    "$id",
    "$skiptoken",
];

/// System query options relevant to the implemented feature set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueryOptions {
    pub select: Option<Vec<String>>,
    pub filter: Option<crate::filter::Expr>,
    /// `$orderby` keys: expression and descending flag.
    pub orderby: Vec<(crate::filter::Expr, bool)>,
    pub expand: Vec<ExpandItem>,
    pub top: Option<usize>,
    pub skip: Option<usize>,
    pub count: bool,
    /// An expansion of a collection's count alone (`$expand=Components/$count`).
    pub count_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExpandItem {
    pub property: String,
    pub options: QueryOptions,
}

impl QueryOptions {
    /// Parses the raw (still percent-encoded) query string.
    pub fn parse_query(raw: Option<&str>) -> Result<(QueryOptions, HashMap<String, String>), ODataError> {
        let mut params = HashMap::new();
        if let Some(raw) = raw {
            for pair in raw.split('&').filter(|p| !p.is_empty()) {
                let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                // (A `+` is a plus, as RFC 3986 and the reference server read
                // it: a URL's query is not a form.)
                let k = percent_decode(k)?;
                // (A system query option the service does not have, or one
                // written in another case, is refused, as on the reference server.)
                if k.starts_with('$') && !SYSTEM_OPTIONS.contains(&k.as_str()) {
                    return Err(bad(format!("The query parameter '{k}' is not supported.")));
                }
                // (A system option given twice: the first counts, as on the
                // reference server; OData allows it once.)
                let v = percent_decode(v)?;
                if k.starts_with('$') {
                    params.entry(k).or_insert(v);
                } else {
                    params.insert(k, v);
                }
            }
        }
        let opts = Self::from_map(|k| params.get(k).map(String::as_str), 0)?;
        Ok((opts, params))
    }

    /// The options of a request, or of an expansion `depth` levels down.
    fn from_map<'a>(get: impl Fn(&str) -> Option<&'a str>, depth: usize) -> Result<QueryOptions, ODataError> {
        let mut o = QueryOptions::default();
        if let Some(s) = get("$select") {
            o.select = Some(s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect());
        }
        if let Some(e) = get("$expand") {
            o.expand = parse_expand(e, depth)?;
        }
        // Like the reference server, a negative $top is ignored, and a
        // negative $skip skips everything (the count still counts).
        if let Some(t) = get("$top") {
            let n: i64 = t.trim().parse().map_err(|_| bad("$top must be an integer"))?;
            o.top = (n >= 0).then_some(n as usize);
        }
        if let Some(s) = get("$skip") {
            let n: i64 = s.trim().parse().map_err(|_| bad("$skip must be an integer"))?;
            o.skip = Some(usize::try_from(n).unwrap_or(usize::MAX));
        }
        // (An empty one is passed over, as on the reference server.)
        if let Some(f) = get("$filter").filter(|f| !f.trim().is_empty()) {
            o.filter = Some(crate::filter::parse(f).map_err(bad)?);
        }
        if let Some(ob) = get("$orderby") {
            for item in split_outside(ob, ',') {
                let item = item.trim();
                let (expr, desc) = match item.rsplit_once(char::is_whitespace) {
                    Some((e, dir)) if dir.eq_ignore_ascii_case("desc") => (e, true),
                    Some((e, dir)) if dir.eq_ignore_ascii_case("asc") => (e, false),
                    _ => (item, false),
                };
                o.orderby.push((crate::filter::parse(expr.trim()).map_err(bad)?, desc));
            }
        }
        if let Some(c) = get("$count") {
            o.count = match c.trim() {
                // (Named alone, `...&$count`, it is asked for: clients
                // written for the reference server send it so.)
                "true" | "" => true,
                "false" => false,
                _ => return Err(bad("$count must be true or false")),
            };
        }
        for unsupported in ["$search", "$apply"] {
            if get(unsupported).is_some() {
                return Err(bad(format!("{unsupported} is not supported yet")));
            }
        }
        Ok(o)
    }
}

/// The deepest expansions nest (`$expand=A($expand=B(...))`): each level is
/// read, and later rendered, by a call of its own, and a request must not be
/// able to take the thread's stack (which ends the server).
const MAX_EXPAND_DEPTH: usize = 16;

/// `$expand=A,B($select=X;$expand=C($top=2))`
fn parse_expand(s: &str, depth: usize) -> Result<Vec<ExpandItem>, ODataError> {
    if depth >= MAX_EXPAND_DEPTH {
        return Err(bad("$expand is nested too deeply"));
    }
    let mut out = Vec::new();
    for item in split_outside(s, ',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let (prop, nested) = match item.find('(') {
            Some(open) => {
                let close =
                    item.rfind(')').filter(|c| *c == item.len() - 1).ok_or_else(|| bad("unbalanced $expand"))?;
                (&item[..open], Some(&item[open + 1..close]))
            }
            None => (item, None),
        };
        let mut options = QueryOptions::default();
        if let Some(nested) = nested {
            let mut map = HashMap::new();
            for opt in split_outside(nested, ';') {
                if let Some((k, v)) = opt.split_once('=') {
                    // (A system option written in another case is refused, as
                    // at the top and on the reference server; one the service
                    // does not have, `$levels`, is passed over.)
                    let name = k.trim();
                    if !SYSTEM_OPTIONS.contains(&name) && SYSTEM_OPTIONS.iter().any(|o| o.eq_ignore_ascii_case(name)) {
                        return Err(bad(format!("The query option '{name}' in $expand is not supported.")));
                    }
                    // An option given twice (`$expand=A;$expand=B`) adds up.
                    match map.get_mut(k.trim()) {
                        Some(old) if matches!(k.trim(), "$expand" | "$select") => {
                            let old: &mut String = old;
                            old.push(',');
                            old.push_str(v.trim());
                        }
                        _ => {
                            map.insert(k.trim().to_string(), v.trim().to_string());
                        }
                    }
                }
            }
            options = QueryOptions::from_map(|k| map.get(k).map(String::as_str), depth + 1)?;
        }
        if prop.trim() == "*" {
            out.push(ExpandItem { property: "*".into(), options });
        } else {
            out.push(ExpandItem { property: prop.trim().to_string(), options });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn percent_escapes_are_two_hex_digits() {
        assert_eq!(percent_decode("a%20b+c%2Fc%c3%a9").unwrap(), "a b+c/cé");
        for bad in ["%+A", "%-1", "%G0", "%2", "% 2"] {
            assert!(percent_decode(bad).is_err(), "{bad}");
        }
    }

    use super::*;

    #[test]
    fn expansions_nest_so_deep() {
        let nest = |n: usize| format!("{}B{}", "A($expand=".repeat(n), ")".repeat(n));
        assert!(QueryOptions::parse_query(Some(&format!("$expand={}", nest(MAX_EXPAND_DEPTH - 1)))).is_ok());
        let refused = QueryOptions::parse_query(Some(&format!("$expand={}", nest(100_000))));
        assert!(refused.is_err_and(|e| e.to_string().contains("nested too deeply")));
    }

    #[test]
    fn a_segments_single_key() {
        let p = parse_path("Cubes('a''b')/Views(Name='v',Owner='o')/Rows").unwrap();
        assert_eq!(p[0].key_text(), Some("a'b"));
        assert_eq!(p[1].key_text(), None, "a compound key is not one value");
        assert_eq!(p[2].key_text(), None);
    }

    #[test]
    fn paths() {
        let p = parse_path("Dimensions('a/b')/Hierarchies('it''s')/Elements").unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].key, Some(Key::Single("a/b".into())));
        assert_eq!(p[1].key, Some(Key::Single("it's".into())));
        assert_eq!(p[2].key, None);
        let e = parse_segment("Edges(ParentName='P',ComponentName='C')").unwrap();
        assert_eq!(e.key.unwrap().named("componentname"), Some("C"));
    }

    #[test]
    fn query_options() {
        let (o, _) = QueryOptions::parse_query(Some(
            "$select=Name&$expand=Hierarchies($select=Name;$expand=Elements($top=2)),Cubes&$top=5&$count=true",
        ))
        .unwrap();
        assert_eq!(o.select, Some(vec!["Name".to_string()]));
        assert_eq!(o.top, Some(5));
        assert!(o.count);
        assert_eq!(o.expand.len(), 2);
        assert_eq!(o.expand[0].options.expand[0].options.top, Some(2));
        assert!(QueryOptions::parse_query(Some("$filter=Name%20eq%20'x'")).unwrap().0.filter.is_some());
        let (o, _) = QueryOptions::parse_query(Some("$orderby=Level%20desc,Name")).unwrap();
        assert_eq!(o.orderby.len(), 2);
        assert!(o.orderby[0].1 && !o.orderby[1].1);
        assert!(QueryOptions::parse_query(Some("$orderby=Name%20sideways")).is_err());
        assert_eq!(QueryOptions::parse_query(Some("$top=-1")).unwrap().0.top, None);
        assert_eq!(QueryOptions::parse_query(Some("$skip=-1")).unwrap().0.skip, Some(usize::MAX));
    }
}
