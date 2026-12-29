//! How often a request goes through all the memberships or all the rights
//! of a security cube, in a model of many users each in a group of their
//! own: counted (`security::work`), so that it holds on a busy machine. In
//! a program of its own, one test at a time: the counts are the process's.

use saltydb_core::security::work;
use saltydb_core::{CellValue, CellWrite, Database, ElementType, Op};
use saltydb_server::config::SecurityMode;
use saltydb_server::testkit::{self, http, Served};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, MutexGuard};

const USERS: usize = 120;
const ITEMS: usize = 400;

struct Site {
    base: String,
    db: Arc<Database>,
    _served: Served,
    _dir: tempfile::TempDir,
    _turn: MutexGuard<'static, ()>,
}

fn element(dimension: &str, name: String) -> Op {
    Op::AddElement { dimension: dimension.into(), hierarchy: String::new(), name, element_type: ElementType::Numeric }
}

fn texts(db: &Database, cube: &str, cells: impl Iterator<Item = (Vec<String>, String)>) {
    let model = db.model();
    let of = model.cube(cube).unwrap();
    let cells = cells
        .map(|(at, text)| {
            let at: Vec<_> = at.iter().map(|n| n.as_str().into()).collect();
            CellWrite { coords: model.resolve(of, &at).unwrap(), value: CellValue::String(text) }
        })
        .collect();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells }]).unwrap();
}

/// Users u0.. each in a group of their own and in `all`; `all` reads every
/// item but one in ten, each group three more; one cell in every item's row
/// is hidden from a group or another.
fn site() -> Site {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let served = testkit::serve_database("db", dir.path(), |c| {
        c.security.mode = SecurityMode::Basic;
        c.security.admin_password = "pw".into();
    });
    let db = served.registry.get("db").unwrap().clone();
    let mut ops = vec![Op::CreateDimension { name: "Item".into() }, Op::CreateDimension { name: "Kind".into() }];
    ops.extend((0..ITEMS).map(|i| element("Item", format!("i{i}"))));
    ops.extend((0..2).map(|k| element("Kind", format!("k{k}"))));
    let cube = |name: &str, over: &[&str]| Op::CreateCube {
        name: name.into(),
        dimensions: over.iter().map(|d| d.to_string()).collect(),
    };
    ops.push(cube("Stock", &["Item", "Kind"]));
    ops.push(Op::CreateGroup { name: "all".into() });
    for u in 0..USERS {
        ops.push(Op::CreateGroup { name: format!("g{u}") });
        ops.push(Op::CreateUser { name: format!("u{u}"), friendly_name: None, password_hash: None, enabled: true });
        ops.push(Op::SetUserGroups { user: format!("u{u}"), groups: vec!["all".into(), format!("g{u}")] });
        let (_, token) = saltydb_server::auth::new_api_token("t", None);
        ops.push(Op::CreateApiToken { user: format!("u{u}"), token });
    }
    ops.push(cube("}ElementSecurity_Item", &["Item", "}Groups"]));
    ops.push(cube("}CellSecurity_Stock", &["Item", "Kind", "}Groups"]));
    db.execute(ops).unwrap();
    let open = (0..ITEMS).filter(|i| i % 10 != 9).map(|i| (vec![format!("i{i}"), "all".into()], "READ".into()));
    let own = (0..USERS * 3).map(|n| (vec![format!("i{}", n * 7 % ITEMS), format!("g{}", n / 3)], "WRITE".into()));
    texts(&db, "}ElementSecurity_Item", open.chain(own));
    let hidden = (0..ITEMS).map(|i| (vec![format!("i{i}"), "k0".into(), format!("g{}", i % USERS)], "NONE".into()));
    texts(&db, "}CellSecurity_Stock", hidden);
    Site { base: served.api(), db, _served: served, _dir: dir, _turn: turn }
}

impl Site {
    fn send(&self, auth: &str, method: &str, path: &str, body: Option<Value>) -> Value {
        let body = body.map(|b| b.to_string());
        let headers = [("Authorization", auth), ("Content-Type", "application/json")];
        let url = format!("{}/{path}", self.base);
        let r = http::send(method, &url, &headers, body.as_ref().map(|b| b.as_bytes())).unwrap();
        let status = r.status().as_u16();
        let text = r.into_body().read_to_string().unwrap();
        assert!(status < 300, "{path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// A token of a user's.
    fn token(&self, user: usize) -> String {
        let (secret, token) = saltydb_server::auth::new_api_token("own", None);
        self.db.execute(vec![Op::CreateApiToken { user: format!("u{user}"), token }]).unwrap();
        format!("Bearer {secret}")
    }

    fn admin(&self) -> String {
        use base64::Engine;
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("Admin:pw"))
    }
}

/// The passes over a whole cube of texts that `f` took.
fn passes(f: impl FnOnce()) -> u64 {
    let settled = || {
        let mut last = work::taken();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let now = work::taken();
            if now == last {
                return now;
            }
            last = now;
        }
    };
    let before = settled();
    f();
    settled().since(before).passes
}

/// Listings of the users and of the groups with whom they have, and the
/// access review, go through the memberships once, whatever the users and
/// the groups are, and not at all where they are kept; so do the requests
/// of any number of tokens, once when a membership has changed and once
/// more to keep them.
#[test]
fn listings_and_tokens_go_through_the_memberships_once() {
    let s = site();
    let admin = s.admin();
    let change = |n: usize| {
        let groups = vec!["all".to_string(), "g5".into(), format!("g{n}")];
        s.db.execute(vec![Op::SetUserGroups { user: "u5".into(), groups }]).unwrap();
    };
    s.send(&admin, "GET", "Configuration", None);
    let listings: [(&str, &str, Option<Value>); 4] = [
        ("GET", "Users?$select=Name&$expand=Groups($select=Name)", None),
        ("GET", "Groups?$select=Name&$expand=Users($select=Name)", None),
        ("GET", "Groups('all')/Users?$select=Name", None),
        ("POST", "saltydb.AccessReview", Some(json!({}))),
    ];
    for (n, (method, path, body)) in listings.into_iter().enumerate() {
        change(n + 10);
        // (Who asks is looked up first: one more.)
        let first = passes(|| drop(s.send(&admin, method, path, body.clone())));
        assert!(first <= 2, "{path}: {first} passes");
        assert_eq!(passes(|| drop(s.send(&admin, method, path, body))), 0, "{path}, again");
    }
    let tokens: Vec<String> = (0..30).map(|u| s.token(u)).collect();
    change(20);
    let asked = passes(|| tokens.iter().for_each(|t| drop(s.send(t, "GET", "Configuration", None))));
    assert_eq!(asked, 2, "of thirty tokens");
    assert_eq!(passes(|| tokens.iter().for_each(|t| drop(s.send(t, "GET", "Configuration", None)))), 0);
    // One written before each request: a pass for each, no more. (The
    // change goes through them itself.)
    let each = passes(|| {
        for (n, t) in tokens.iter().enumerate().take(6) {
            change(n + 30);
            s.send(t, "GET", "Configuration", None);
        }
    });
    assert_eq!(each, 6 + 6);
}

/// Users each in a group of their own read the same secured grid and list
/// the same secured elements once a right was written: the rights of each
/// security cube are gone through twice, whatever the users, and each is
/// shown what their own groups have.
#[test]
fn users_in_groups_of_their_own_share_the_rights_gone_through() {
    let s = site();
    const ASKING: usize = 40;
    let tokens: Vec<String> = (0..ASKING).map(|u| s.token(u)).collect();
    let mdx = json!({ "MDX": "SELECT {[Kind].[Kind].[k0]} ON 0, {[Item].[Item].Members} ON 1 FROM [Stock]" });
    let stored = {
        let model = s.db.model();
        let cells = |i: usize| {
            let at = [format!("i{i}").as_str().into(), "k0".into()];
            CellWrite {
                coords: model.resolve(model.cube("Stock").unwrap(), &at).unwrap(),
                value: CellValue::Number(i as f64 + 1.0),
            }
        };
        (0..ITEMS).map(cells).collect()
    };
    s.db.execute(vec![Op::WriteCells { cube: "Stock".into(), cells: stored }]).unwrap();
    let expected = |u: usize| -> Vec<(usize, bool)> {
        let own: Vec<usize> = (u * 3..u * 3 + 3).map(|n| n * 7 % ITEMS).collect();
        (0..ITEMS).filter(|i| i % 10 != 9 || own.contains(i)).map(|i| (i, i % USERS == u)).collect()
    };
    let ask = |u: usize| {
        let want = expected(u);
        let grid = s.send(&tokens[u], "POST", "ExecuteMDX?$expand=Cells($select=Value)", Some(mdx.clone()));
        let cells: Vec<Value> = grid["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
        let shown = |(i, hidden): &(usize, bool)| if *hidden { Value::Null } else { json!(i + 1) };
        let same = |a: &Value, b: &Value| a.as_f64() == b.as_f64();
        assert_eq!(cells.len(), want.len(), "u{u}");
        assert!(cells.iter().zip(want.iter().map(shown)).all(|(a, b)| same(a, &b)), "u{u}: {cells:?}");
        let listed = s.send(&tokens[u], "GET", "Dimensions('Item')/Hierarchies('Item')/Elements?$select=Name", None);
        assert_eq!(listed["value"].as_array().unwrap().len(), want.len(), "u{u}");
    };
    // (Of the memberships nothing changes from here on.)
    ask(0);
    ask(1);
    for text in ["READ", "WRITE"] {
        texts(&s.db, "}ElementSecurity_Item", [(vec!["i0".into(), "all".into()], text.into())].into_iter());
        texts(&s.db, "}CellSecurity_Stock", [(vec!["i0".into(), "k1".into(), "all".into()], text.into())].into_iter());
        assert_eq!(passes(|| (0..ASKING).for_each(ask)), 2 * 2);
        assert_eq!(passes(|| (0..ASKING).for_each(ask)), 0);
    }
}
