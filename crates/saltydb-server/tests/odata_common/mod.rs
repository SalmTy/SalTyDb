//! One rich, deliberately tricky model for the `odata_predicates` and
//! `odata_queries` test binaries, built through the REST API once per binary
//! (a server shared by every test of the binary through a `OnceLock`; the
//! tests only read it). Each binary includes this file with
//! `#[path = "../odata_common/mod.rs"] mod odata_common;`.
//!
//! Every name here is invented. Security is on (basic sign-in): `get` asks
//! as the administrator, `get_as` as one of the users below (password `pw`).
//!
//! # Dimension `QxItem`, hierarchy `QxItem` (the default)
//!
//! `Index` is the place in the hierarchy (1-based, as created); `Level` as the
//! server reports it (leaves 0, a consolidation one above its highest child,
//! an empty consolidation 1). Weights are on the edges.
//!
//! | Index | Name           | Type | Level | Parents (weight)                   | Components (weight)                   |
//! |-------|----------------|------|-------|------------------------------------|---------------------------------------|
//! | 1     | `Root Sum`     | C    | 4     | -                                  | Kappa (1), Lambda (1), loose (1)      |
//! | 2     | `Kappa`        | C    | 1     | Root Sum (1)                       | k1 (1), k2 (2), Shared (0.5)          |
//! | 3     | `k1`           | N    | 0     | Kappa (1), Offset Pair (1)         | -                                     |
//! | 4     | `k2`           | N    | 0     | Kappa (2)                          | -                                     |
//! | 5     | `Shared`       | N    | 0     | Kappa (0.5), Lambda (1)            | -                                     |
//! | 6     | `Lambda`       | C    | 3     | Root Sum (1)                       | l1 (-1), Shared (1), Deep (1)         |
//! | 7     | `l1`           | N    | 0     | Lambda (-1), Offset Pair (-1)      | -                                     |
//! | 8     | `Deep`         | C    | 2     | Lambda (1)                         | Deeper (1)                            |
//! | 9     | `Deeper`       | C    | 1     | Deep (1)                           | bottom (0)                            |
//! | 10    | `bottom`       | N    | 0     | Deeper (0)                         | -                                     |
//! | 11    | `loose`        | N    | 0     | Root Sum (1)                       | -                                     |
//! | 12    | `Offset Pair`  | C    | 1     | -                                  | k1 (1), l1 (-1)                       |
//! | 13    | `Orphan Total` | C    | 1     | -                                  | - (an empty consolidation)            |
//! | 14    | `O'Brien`      | N    | 0     | -                                  | -                                     |
//! | 15    | `  padded  `   | N    | 0     | -                                  | - (two spaces each side: [`PADDED`])  |
//! | 16    | `Ünïcode-Ω`    | N    | 0     | -                                  | - ([`UNICODE`], written with escapes) |
//! | 17    | `Straße`       | N    | 0     | -                                  | - ([`STRASSE`]; upper case is longer) |
//! | 18    | `kI`           | N    | 0     | -                                  | - (capital i: looks like `k1`)        |
//! | 19    | `k_1`          | N    | 0     | -                                  | -                                     |
//! | 20    | `100`          | N    | 0     | -                                  | - (a name that reads as a number)     |
//! | 21    | `null`         | N    | 0     | -                                  | - (a name that reads as null)         |
//! | 22    | `x or y`       | N    | 0     | -                                  | - (a name holding a keyword)          |
//! | 23    | `R&D`          | N    | 0     | -                                  | - (`&` must be sent as `%26`)         |
//! | 24    | `a+b`          | N    | 0     | -                                  | - (`+` must be sent as `%2B`)         |
//! | 25    | `note`         | S    | 0     | -                                  | -                                     |
//! | 26    | `memo A`       | S    | 0     | -                                  | -                                     |
//!
//! Roots (no parents): Root Sum, Offset Pair, Orphan Total, O'Brien, padded,
//! Ünïcode-Ω, Straße, kI, k_1, 100, null, x or y, R&D, a+b, note, memo A.
//! Multi-parent leaves: k1 (Kappa, Offset Pair), l1 (Lambda, Offset Pair),
//! Shared (Kappa, Lambda). Ragged: bottom sits four edges under Root Sum,
//! loose one. Edge weights: 2 (Kappa>k2), 0.5 (Kappa>Shared), -1 (Lambda>l1,
//! Offset Pair>l1), 0 (Deeper>bottom), every other 1.
//!
//! Element attributes of `QxItem` (unset: as the `Attributes` object shows
//! it: a string or numeric attribute left unset is absent from the object
//! and reads `null` in a filter; an alias left unset reads as the element's
//! name; `Caption` is always there and is the name unless set):
//!
//! | Element   | `Color` (String) | `Score` (Numeric) | `Code` (Alias)  | `Flag` (String) |
//! |-----------|------------------|-------------------|-----------------|-----------------|
//! | k1        | `red`            | 3                 | `K-ONE`         | `Y`             |
//! | k2        | `Red`            | -2                | `K-TWO`         | `N`             |
//! | Shared    | `blue`           | 2.5               | `it's shared`   | `Y`             |
//! | l1        | `RED`            | 10                | `L-ONE`         | unset           |
//! | bottom    | `red ` (space)   | 1000000           | unset           | `N`             |
//! | O'Brien   | `green`          | 7                 | `OB`            | unset           |
//! | Kappa     | `mixed`          | unset             | unset           | `Y`             |
//! | Lambda    | unset            | -0.5              | `LAM`           | unset           |
//! | Ünïcode-Ω | `ÄÖÜ`            | 1                 | unset           | unset           |
//! | every other element | unset  | unset             | unset           | unset           |
//!
//! # Dimension `QxItem`, hierarchy `Alt Path`
//!
//! | Name       | Type | Components (weight)              |
//! |------------|------|----------------------------------|
//! | `Alt Root` | C    | k1 (2), l1 (1), alt only (1)     |
//! | `k1`, `l1` | N    | -                                |
//! | `Shared`   | N    | - (a root here)                  |
//! | `alt only` | N    | -                                |
//!
//! Hierarchy `Void` of `QxItem`: no elements at all.
//!
//! # Dimension `QxWhen` (one hierarchy)
//!
//! `FY` (C) > `H1` (C) > `M01`, `M02`, `M03`; `FY` > `H2` (C) > `M04`, `M05`,
//! `M06` (all weights 1); `Opening` (N) a root. Index order: FY, H1, M01,
//! M02, M03, H2, M04, M05, M06, Opening. Attributes:
//!
//! | Element | `Days` (Numeric) | `Start` (String) | `Short` (Alias) |
//! |---------|------------------|------------------|-----------------|
//! | M01     | 31               | `2026-01-01`     | `Jan`           |
//! | M02     | 28               | `2026-02-01`     | `Feb`           |
//! | M03     | 31               | `2026-03-01`     | `Mar`           |
//! | M04     | 30               | `2026-04-01`     | `Apr`           |
//! | M05     | 31               | `2026-05-01`     | `May`           |
//! | M06     | 30               | `2026-06-01`     | `Jun`           |
//! | others  | unset            | unset            | unset           |
//!
//! # Dimension `QxMeasure` (one hierarchy)
//!
//! `Units`, `Price`, `Revenue`, `Cost` (N), `Margin` (C: Revenue (1),
//! Cost (-1)), `Comment` (S). Index order as written. Attribute `Unit`
//! (String): Units `ea`, Price `usd`, Revenue `usd`, others unset.
//!
//! # Dimension `QxEmpty`: one hierarchy `QxEmpty` with no elements.
//!
//! # Cubes
//!
//! | Cube      | Dimensions                    | Rules                                     |
//! |-----------|-------------------------------|-------------------------------------------|
//! | `QxSales` | QxItem, QxWhen, QxMeasure     | `['Revenue'] = N: ['Units'] * ['Price'];` |
//! | `QxPlan`  | QxItem, QxMeasure             | none                                      |
//! | `QxCal`   | QxWhen, QxMeasure             | none (no data)                            |
//!
//! `QxSales` data (QxItem, QxWhen, QxMeasure): (k1, M01, Units) 10,
//! (k1, M01, Price) 2, (k2, M01, Units) 5, (k2, M01, Price) 3,
//! (Shared, M02, Units) 4, (Shared, M02, Price) 10, (l1, M03, Units) -3,
//! (l1, M03, Price) 1, (bottom, M04, Units) 7, (k1, M01, Comment) `ok`.
//! Revenue by the rule: k1 M01 20, k2 M01 15, Shared M02 40, l1 M03 -3.
//! `QxPlan` data: (k1, Units) 1, (Shared, Units) 2.
//!
//! Views of `QxSales` (MDX): [`VIEW_REVENUE`] (`Revenue` on columns, k1 and
//! k2 on rows, M01 in the slicer) and [`VIEW_UNITS`] (`Units` on columns,
//! the leaves of Kappa on rows, `FY` in the slicer).
//!
//! # Subsets (public)
//!
//! | Hierarchy           | Subset         | Kind    | Elements                          |
//! |---------------------|----------------|---------|-----------------------------------|
//! | QxItem/QxItem       | `Static Three` | static  | k1, k2, Shared                    |
//! | QxItem/QxItem       | `Lambda Kids`  | dynamic | `{[QxItem].[QxItem].[Lambda].Children}`: l1, Shared, Deep |
//! | QxItem/QxItem       | `Nothing`      | static  | none                              |
//! | QxWhen/QxWhen       | `Early Months` | static  | M01, M02, M03                     |
//!
//! # Security
//!
//! Groups `QxReaders`, `QxAuditors` (besides the built-in ones). Users
//! (password `pw`): `qx_ann` (QxReaders), `qx_bob` (QxReaders, QxAuditors),
//! `qx_cy` (no group). Element security on `QxItem`: QxReaders may READ
//! Root Sum, Kappa, k1, k2, Shared, loose, O'Brien; QxAuditors may READ
//! Lambda, l1. Every other element is hidden from them (no right given), so
//! qx_ann sees 7 elements, qx_bob 9 and qx_cy none. The administrator sees all.
//!
//! # Processes
//!
//! `Qx Load` (parameters `pEpoch` String `2026`, `pKnob` Numeric 2) and
//! `Qx Clear` (no parameters).
//!
//! # How the server reads a filter (seen on this model)
//!
//! * A string comparison is case-sensitive (`Name eq 'kappa'` finds nothing,
//!   while `Elements('kappa')` finds `Kappa`: keys ignore case and spaces).
//! * `Attributes/<name>`: the attribute's name is matched exactly
//!   (`Attributes/score eq null` holds for every element).
//! * An unset attribute is `null`; `null eq null` holds, `null` against
//!   anything else is false for `eq`, `gt`, `lt`, ... and true for `ne`.
//! * `Type` compares as a number (`Type eq 3`: consolidated; `Type eq
//!   'Consolidated'` finds nothing).
//! * Arithmetic on `null` (an unset attribute), division or `mod` by 0:
//!   `400` "The request is not valid.", but only where it is evaluated:
//!   `and`/`or` stop early, and without `$orderby` or `$count` the filter
//!   stops once `$top` are found.
//! * A property, a lambda's navigation property or an order key the type
//!   does not have, a path through a collection (`Parents/Name`), and a
//!   function that is not there or given the wrong number of arguments: `400`
//!   whatever the data (also in an expansion's options). Inside a lambda
//!   body a path that starts with no variable is refused only where it is
//!   evaluated.
//! * A path through a single-valued navigation property (`Hierarchy/Name`)
//!   is an operand, and for a lambda such a property is a collection of one
//!   (`Hierarchy/any(h: h/Name eq 'QxItem')`).
//! * Comparisons chain left to right (`Level eq 0 eq true`), and `not` and
//!   `-` bind tighter than any binary operator (`not Level eq 1` is
//!   `(not Level) eq 1`).
//! * Not there (refused with `400`): `in`, `has`, `round`/`floor`/
//!   `ceiling`, date functions, `now()`, `$search`, `$apply`, `$levels` (but
//!   `$levels` inside `$expand(...)` is passed over).
//! * A lambda ranges over a process's `Parameters` (a collection of complex
//!   values).
//! * `$filter` given twice: the first one counts.
#![allow(dead_code)]

use saltydb_server::auth::SESSION_COOKIE;
use saltydb_server::compat::{SCHEMA_ALIAS, TYPE_NAMESPACE};
use saltydb_server::testkit::http::{self, Answered};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// The administrator's password.
pub const ADMIN_PASSWORD: &str = "admin-pw";
/// The users' password.
pub const USER_PASSWORD: &str = "pw";

/// `  padded  `: two spaces either side.
pub const PADDED: &str = "  padded  ";
/// `Ünïcode-Ω`.
pub const UNICODE: &str = "\u{dc}n\u{ef}code-\u{3a9}";
/// `Straße` (upper case `STRASSE`, one character longer).
pub const STRASSE: &str = "Stra\u{df}e";
/// The `Color` of `Ünïcode-Ω`: `ÄÖÜ`.
pub const UMLAUTS: &str = "\u{c4}\u{d6}\u{dc}";

/// The elements of `QxItem`'s default hierarchy (a collection path).
pub const ITEMS: &str = "Dimensions('QxItem')/Hierarchies('QxItem')/Elements";
/// The elements of hierarchy `Alt Path` of `QxItem`.
pub const ALT_ITEMS: &str = "Dimensions('QxItem')/Hierarchies('Alt Path')/Elements";
/// The elements of `QxWhen`.
pub const WHEN: &str = "Dimensions('QxWhen')/Hierarchies('QxWhen')/Elements";
/// The elements of `QxMeasure`.
pub const MEASURES: &str = "Dimensions('QxMeasure')/Hierarchies('QxMeasure')/Elements";
/// The hierarchy `QxItem` of `QxItem` (an entity path).
pub const ITEM_HIERARCHY: &str = "Dimensions('QxItem')/Hierarchies('QxItem')";
/// The edges of `QxItem`'s default hierarchy.
pub const ITEM_EDGES: &str = "Dimensions('QxItem')/Hierarchies('QxItem')/Edges";
/// The MDX view of revenue.
pub const VIEW_REVENUE: &str = "Revenue Grid";
/// The MDX view of units.
pub const VIEW_UNITS: &str = "Units Grid";

/// Every element of `QxItem`'s default hierarchy, in `Index` order.
pub fn item_names() -> Vec<String> {
    [
        "Root Sum",
        "Kappa",
        "k1",
        "k2",
        "Shared",
        "Lambda",
        "l1",
        "Deep",
        "Deeper",
        "bottom",
        "loose",
        "Offset Pair",
        "Orphan Total",
        "O'Brien",
        PADDED,
        UNICODE,
        STRASSE,
        "kI",
        "k_1",
        "100",
        "null",
        "x or y",
        "R&D",
        "a+b",
        "note",
        "memo A",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// The server, its model built (once per test binary).
pub struct Fixture {
    pub base: String,
    _dir: tempfile::TempDir,
}

/// An answer: status, body as JSON (`Null` where it is not JSON) and text.
pub struct Reply {
    pub status: u16,
    pub body: Value,
    pub text: String,
}

impl Reply {
    /// The error message of an error answer (`error.message`).
    pub fn message(&self) -> &str {
        self.body["error"]["message"].as_str().unwrap_or("")
    }

    /// The error code of an error answer (`error.code`).
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
}

/// The shared server with its model (built on first use).
pub fn start() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(build)
}

fn auth(user: &str) -> String {
    use base64::Engine;
    let password = if user == "Admin" { ADMIN_PASSWORD } else { USER_PASSWORD };
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
}

/// Sends a request as `user` (`"Admin"`: the administrator). `path` is
/// relative to the service root (`Dimensions?$filter=...`); what a URI may
/// not hold is percent-encoded on the way, except `%`, `&`, `+` and `#`
/// (encode literals holding those with [`q`]).
pub fn send_as(user: &str, method: &str, path: &str, body: Option<&Value>) -> Reply {
    send_to(&start().base, user, method, path, body)
}

/// The session cookie of each user who signed in (a password is checked
/// slowly on purpose: each user signs in once, later requests send the
/// cookie).
fn sessions() -> &'static Mutex<HashMap<String, String>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

fn send_to(base: &str, user: &str, method: &str, path: &str, body: Option<&Value>) -> Reply {
    let url = format!("{base}/{path}");
    let text_body = body.map(|b| b.to_string());
    let known = sessions().lock().unwrap().get(user).cloned();
    let signed_in = known.is_some();
    let credential = match known {
        Some(cookie) => ("Cookie", cookie),
        None => ("Authorization", auth(user)),
    };
    let mut headers = vec![(credential.0, credential.1.as_str())];
    if body.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    let r = http::send(method, &url, &headers, text_body.as_deref().map(str::as_bytes))
        .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
    let status = r.code();
    if status == 401 && signed_in {
        // (The session ended: sign in again.)
        sessions().lock().unwrap().remove(user);
        return send_to(base, user, method, path, body);
    }
    if let Some(cookie) = r.header("set-cookie").and_then(|c| c.split(';').next()) {
        if cookie.starts_with(SESSION_COOKIE) && cookie.contains('=') {
            sessions().lock().unwrap().insert(user.to_string(), cookie.to_string());
        }
    }
    let text = r.into_string().unwrap_or_default();
    Reply { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), text }
}

/// `GET` as the administrator: status and body.
pub fn get(path: &str) -> (u16, Value) {
    let r = send_as("Admin", "GET", path, None);
    (r.status, r.body)
}

/// `GET` as a user: status and body.
pub fn get_as(user: &str, path: &str) -> (u16, Value) {
    let r = send_as(user, "GET", path, None);
    (r.status, r.body)
}

/// `GET` as the administrator, the whole answer (for error bodies and
/// plain-text answers such as `/$count`).
pub fn get_reply(path: &str) -> Reply {
    send_as("Admin", "GET", path, None)
}

/// `POST` as the administrator: status and body.
pub fn post(path: &str, body: Value) -> (u16, Value) {
    let r = send_as("Admin", "POST", path, Some(&body));
    (r.status, r.body)
}

/// `GET` that must answer 200: the body.
#[track_caller]
pub fn ok(path: &str) -> Value {
    let r = send_as("Admin", "GET", path, None);
    assert_eq!(r.status, 200, "GET {path}: {}", r.text);
    r.body
}

/// `Name` of every entity of `value`, in order.
pub fn names(v: &Value) -> Vec<String> {
    field(v, "Name").into_iter().map(|x| x.as_str().unwrap_or("").to_string()).collect()
}

/// The values of one property of every entity of `value`, in order
/// (`Null` where an entity has none).
pub fn field(v: &Value, key: &str) -> Vec<Value> {
    v["value"].as_array().map(|a| a.iter().map(|x| x[key].clone()).collect()).unwrap_or_default()
}

/// `@odata.count` of a collection, if given.
pub fn count(v: &Value) -> Option<u64> {
    v["@odata.count"].as_u64()
}

/// A query option's value with `%`, `&`, `+` and `#` percent-encoded (the
/// other characters a URI may not hold are encoded when sent).
pub fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => out.push_str("%25"),
            '&' => out.push_str("%26"),
            '+' => out.push_str("%2B"),
            '#' => out.push_str("%23"),
            c => out.push(c),
        }
    }
    out
}

/// The names of the entities of `collection` that `filter` keeps, in the
/// collection's order (as the administrator; must answer 200).
#[track_caller]
pub fn filtered(collection: &str, filter: &str) -> Vec<String> {
    names(&ok(&format!("{collection}?$select=Name&$filter={}", q(filter))))
}

/// As [`filtered`], as a user.
#[track_caller]
pub fn filtered_as(user: &str, collection: &str, filter: &str) -> Vec<String> {
    let r = send_as(user, "GET", &format!("{collection}?$select=Name&$filter={}", q(filter)), None);
    assert_eq!(r.status, 200, "{user}: {filter}: {}", r.text);
    names(&r.body)
}

/// The status of a filter over `collection` (for refused filters).
pub fn filter_status(collection: &str, filter: &str) -> Reply {
    send_as("Admin", "GET", &format!("{collection}?$select=Name&$filter={}", q(filter)), None)
}

/// Names as owned strings (to compare with [`names`]).
pub fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The `Update` action of a cube (`Cubes('c')/<alias>.Update`).
pub fn update_path(cube: &str) -> String {
    format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update")
}

/// `ExecuteMDX` with cells and their members expanded: the cellset.
#[track_caller]
pub fn mdx(query: &str, expand: &str) -> Value {
    let r = send_as("Admin", "POST", &format!("ExecuteMDX?$expand={}", q(expand)), Some(&json!({ "MDX": query })));
    assert!(r.status == 201 || r.status == 200, "{query}: {}", r.text);
    r.body
}

// ---------------------------------------------------------------------------
// The model
// ---------------------------------------------------------------------------

fn elements(list: &[(&str, &str)]) -> Vec<Value> {
    list.iter().map(|(n, t)| json!({ "Name": n, "Type": t })).collect()
}

fn edges(list: &[(&str, &str, f64)]) -> Vec<Value> {
    list.iter().map(|(p, c, w)| json!({ "ParentName": p, "ComponentName": c, "Weight": w })).collect()
}

fn build() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let served = saltydb_server::testkit::serve_database("db", dir.path(), |c| {
        c.security.admin_password = ADMIN_PASSWORD.into();
        c.security.password_minimum_length = 0;
        c.security.mode = saltydb_server::config::SecurityMode::Basic;
    });
    let base = served.api();
    let must = |method: &str, path: &str, body: Value| {
        let r = send_to(&base, "Admin", method, path, Some(&body));
        assert!(r.status < 300, "fixture: {method} {path}: {} {}", r.status, r.text);
    };

    // QxItem, default hierarchy.
    let item_elements = elements(&[
        ("Root Sum", "Consolidated"),
        ("Kappa", "Consolidated"),
        ("k1", "Numeric"),
        ("k2", "Numeric"),
        ("Shared", "Numeric"),
        ("Lambda", "Consolidated"),
        ("l1", "Numeric"),
        ("Deep", "Consolidated"),
        ("Deeper", "Consolidated"),
        ("bottom", "Numeric"),
        ("loose", "Numeric"),
        ("Offset Pair", "Consolidated"),
        ("Orphan Total", "Consolidated"),
        ("O'Brien", "Numeric"),
        (PADDED, "Numeric"),
        (UNICODE, "Numeric"),
        (STRASSE, "Numeric"),
        ("kI", "Numeric"),
        ("k_1", "Numeric"),
        ("100", "Numeric"),
        ("null", "Numeric"),
        ("x or y", "Numeric"),
        ("R&D", "Numeric"),
        ("a+b", "Numeric"),
        ("note", "String"),
        ("memo A", "String"),
    ]);
    let item_edges = edges(&[
        ("Root Sum", "Kappa", 1.0),
        ("Root Sum", "Lambda", 1.0),
        ("Root Sum", "loose", 1.0),
        ("Kappa", "k1", 1.0),
        ("Kappa", "k2", 2.0),
        ("Kappa", "Shared", 0.5),
        ("Lambda", "l1", -1.0),
        ("Lambda", "Shared", 1.0),
        ("Lambda", "Deep", 1.0),
        ("Deep", "Deeper", 1.0),
        ("Deeper", "bottom", 0.0),
        ("Offset Pair", "k1", 1.0),
        ("Offset Pair", "l1", -1.0),
    ]);
    must(
        "POST",
        "Dimensions",
        json!({ "Name": "QxItem", "Hierarchies": [{ "Name": "QxItem", "Elements": item_elements, "Edges": item_edges }] }),
    );
    must(
        "POST",
        "Dimensions('QxItem')/Hierarchies",
        json!({
            "Name": "Alt Path",
            "Elements": elements(&[
                ("Alt Root", "Consolidated"),
                ("k1", "Numeric"),
                ("l1", "Numeric"),
                ("Shared", "Numeric"),
                ("alt only", "Numeric"),
            ]),
            "Edges": edges(&[("Alt Root", "k1", 2.0), ("Alt Root", "l1", 1.0), ("Alt Root", "alt only", 1.0)]),
        }),
    );
    must("POST", "Dimensions('QxItem')/Hierarchies", json!({ "Name": "Void" }));

    // QxWhen.
    must(
        "POST",
        "Dimensions",
        json!({ "Name": "QxWhen", "Hierarchies": [{
            "Name": "QxWhen",
            "Elements": elements(&[
                ("FY", "Consolidated"),
                ("H1", "Consolidated"),
                ("M01", "Numeric"),
                ("M02", "Numeric"),
                ("M03", "Numeric"),
                ("H2", "Consolidated"),
                ("M04", "Numeric"),
                ("M05", "Numeric"),
                ("M06", "Numeric"),
                ("Opening", "Numeric"),
            ]),
            "Edges": edges(&[
                ("FY", "H1", 1.0),
                ("FY", "H2", 1.0),
                ("H1", "M01", 1.0),
                ("H1", "M02", 1.0),
                ("H1", "M03", 1.0),
                ("H2", "M04", 1.0),
                ("H2", "M05", 1.0),
                ("H2", "M06", 1.0),
            ]),
        }] }),
    );

    // QxMeasure.
    must(
        "POST",
        "Dimensions",
        json!({ "Name": "QxMeasure", "Hierarchies": [{
            "Name": "QxMeasure",
            "Elements": elements(&[
                ("Units", "Numeric"),
                ("Price", "Numeric"),
                ("Revenue", "Numeric"),
                ("Cost", "Numeric"),
                ("Margin", "Consolidated"),
                ("Comment", "String"),
            ]),
            "Edges": edges(&[("Margin", "Revenue", 1.0), ("Margin", "Cost", -1.0)]),
        }] }),
    );

    // QxEmpty.
    must("POST", "Dimensions", json!({ "Name": "QxEmpty", "Hierarchies": [{ "Name": "QxEmpty" }] }));

    // Attributes.
    let attribute = |dim: &str, name: &str, kind: &str| {
        must(
            "POST",
            &format!("Dimensions('{dim}')/Hierarchies('{dim}')/ElementAttributes"),
            json!({ "Name": name, "Type": kind }),
        );
    };
    attribute("QxItem", "Color", "String");
    attribute("QxItem", "Score", "Numeric");
    attribute("QxItem", "Code", "Alias");
    attribute("QxItem", "Flag", "String");
    attribute("QxWhen", "Days", "Numeric");
    attribute("QxWhen", "Start", "String");
    attribute("QxWhen", "Short", "Alias");
    attribute("QxMeasure", "Unit", "String");
    let set_attributes = |dim: &str, values: &[(&str, &str, Value)]| {
        let cells: Vec<Value> =
            values.iter().map(|(e, a, v)| json!({ "Cells": [{ "Tuple": [e, a] }], "Value": v })).collect();
        must("POST", &update_path(&format!("}}ElementAttributes_{dim}")), Value::Array(cells));
    };
    set_attributes(
        "QxItem",
        &[
            ("k1", "Color", json!("red")),
            ("k2", "Color", json!("Red")),
            ("Shared", "Color", json!("blue")),
            ("l1", "Color", json!("RED")),
            ("bottom", "Color", json!("red ")),
            ("O'Brien", "Color", json!("green")),
            ("Kappa", "Color", json!("mixed")),
            (UNICODE, "Color", json!(UMLAUTS)),
            ("k1", "Score", json!(3)),
            ("k2", "Score", json!(-2)),
            ("Shared", "Score", json!(2.5)),
            ("l1", "Score", json!(10)),
            ("bottom", "Score", json!(1_000_000)),
            ("O'Brien", "Score", json!(7)),
            ("Lambda", "Score", json!(-0.5)),
            (UNICODE, "Score", json!(1)),
            ("k1", "Code", json!("K-ONE")),
            ("k2", "Code", json!("K-TWO")),
            ("Shared", "Code", json!("it's shared")),
            ("l1", "Code", json!("L-ONE")),
            ("O'Brien", "Code", json!("OB")),
            ("Lambda", "Code", json!("LAM")),
            ("k1", "Flag", json!("Y")),
            ("k2", "Flag", json!("N")),
            ("Shared", "Flag", json!("Y")),
            ("bottom", "Flag", json!("N")),
            ("Kappa", "Flag", json!("Y")),
        ],
    );
    let months = ["M01", "M02", "M03", "M04", "M05", "M06"];
    let days = [31, 28, 31, 30, 31, 30];
    let short = ["Jan", "Feb", "Mar", "Apr", "May", "Jun"];
    let mut when = Vec::new();
    for (i, m) in months.iter().enumerate() {
        when.push((*m, "Days", json!(days[i])));
        when.push((*m, "Start", json!(format!("2026-{:02}-01", i + 1))));
        when.push((*m, "Short", json!(short[i])));
    }
    set_attributes("QxWhen", &when);
    set_attributes(
        "QxMeasure",
        &[("Units", "Unit", json!("ea")), ("Price", "Unit", json!("usd")), ("Revenue", "Unit", json!("usd"))],
    );

    // Cubes, a rule and data.
    let cube = |name: &str, dims: &[&str]| {
        let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
        must("POST", "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }));
    };
    cube("QxSales", &["QxItem", "QxWhen", "QxMeasure"]);
    cube("QxPlan", &["QxItem", "QxMeasure"]);
    cube("QxCal", &["QxWhen", "QxMeasure"]);
    must("PATCH", "Cubes('QxSales')", json!({ "Rules": "['Revenue'] = N: ['Units'] * ['Price'];" }));
    let cells = |values: &[(&[&str], Value)]| -> Value {
        Value::Array(values.iter().map(|(t, v)| json!({ "Cells": [{ "Tuple": t }], "Value": v })).collect())
    };
    must(
        "POST",
        &update_path("QxSales"),
        cells(&[
            (&["k1", "M01", "Units"], json!(10)),
            (&["k1", "M01", "Price"], json!(2)),
            (&["k2", "M01", "Units"], json!(5)),
            (&["k2", "M01", "Price"], json!(3)),
            (&["Shared", "M02", "Units"], json!(4)),
            (&["Shared", "M02", "Price"], json!(10)),
            (&["l1", "M03", "Units"], json!(-3)),
            (&["l1", "M03", "Price"], json!(1)),
            (&["bottom", "M04", "Units"], json!(7)),
            (&["k1", "M01", "Comment"], json!("ok")),
        ]),
    );
    must("POST", &update_path("QxPlan"), cells(&[(&["k1", "Units"], json!(1)), (&["Shared", "Units"], json!(2))]));

    // Views.
    let view_type = format!("#{TYPE_NAMESPACE}.MDXView");
    must(
        "POST",
        "Cubes('QxSales')/Views",
        json!({ "@odata.type": view_type, "Name": VIEW_REVENUE,
                "MDX": "SELECT {[QxMeasure].[QxMeasure].[Revenue]} ON 0, {[QxItem].[QxItem].[k1],[QxItem].[QxItem].[k2]} ON 1 FROM [QxSales] WHERE ([QxWhen].[QxWhen].[M01])" }),
    );
    must(
        "POST",
        "Cubes('QxSales')/Views",
        json!({ "@odata.type": view_type, "Name": VIEW_UNITS,
                "MDX": "SELECT {[QxMeasure].[QxMeasure].[Units]} ON 0, {[QxItem].[QxItem].[Kappa].Children} ON 1 FROM [QxSales] WHERE ([QxWhen].[QxWhen].[FY])" }),
    );

    // Subsets.
    let bind = |dim: &str, names: &[&str]| -> Vec<String> {
        names.iter().map(|n| format!("Dimensions('{dim}')/Hierarchies('{dim}')/Elements('{n}')")).collect()
    };
    must(
        "POST",
        &format!("{ITEM_HIERARCHY}/Subsets"),
        json!({ "Name": "Static Three", "Elements@odata.bind": bind("QxItem", &["k1", "k2", "Shared"]) }),
    );
    must(
        "POST",
        &format!("{ITEM_HIERARCHY}/Subsets"),
        json!({ "Name": "Lambda Kids", "Expression": "{[QxItem].[QxItem].[Lambda].Children}" }),
    );
    must("POST", &format!("{ITEM_HIERARCHY}/Subsets"), json!({ "Name": "Nothing", "Elements@odata.bind": [] }));
    must(
        "POST",
        "Dimensions('QxWhen')/Hierarchies('QxWhen')/Subsets",
        json!({ "Name": "Early Months", "Elements@odata.bind": bind("QxWhen", &["M01", "M02", "M03"]) }),
    );

    // Processes.
    must(
        "POST",
        "Processes",
        json!({ "Name": "Qx Load", "Parameters": [
            { "Name": "pEpoch", "Prompt": "", "Value": "2026", "Type": "String" },
            { "Name": "pKnob", "Prompt": "", "Value": 2, "Type": "Numeric" },
        ] }),
    );
    must("POST", "Processes", json!({ "Name": "Qx Clear" }));

    // Groups, users and element security.
    for g in ["QxReaders", "QxAuditors"] {
        must("POST", "Groups", json!({ "Name": g }));
    }
    for (user, groups) in
        [("qx_ann", vec!["QxReaders"]), ("qx_bob", vec!["QxReaders", "QxAuditors"]), ("qx_cy", vec![])]
    {
        let binds: Vec<String> = groups.iter().map(|g| format!("Groups('{g}')")).collect();
        must("POST", "Users", json!({ "Name": user, "Password": USER_PASSWORD, "Groups@odata.bind": binds }));
    }
    must(
        "POST",
        "Cubes",
        json!({ "Name": "}ElementSecurity_QxItem", "Dimensions@odata.bind": ["Dimensions('QxItem')", "Dimensions('}Groups')"] }),
    );
    let mut rights = Vec::new();
    for e in ["Root Sum", "Kappa", "k1", "k2", "Shared", "loose", "O'Brien"] {
        rights.push(json!({ "Cells": [{ "Tuple": [e, "QxReaders"] }], "Value": "READ" }));
    }
    for e in ["Lambda", "l1"] {
        rights.push(json!({ "Cells": [{ "Tuple": [e, "QxAuditors"] }], "Value": "READ" }));
    }
    must("POST", &update_path("}ElementSecurity_QxItem"), Value::Array(rights));

    Fixture { base, _dir: dir }
}
