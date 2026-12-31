//! What a load through the REST interface takes that adds elements, sets an
//! attribute and writes a cell in turn: a request each, and in change
//! sets of 333 steps. (The engine's test of the same name has the loads of one
//! transaction and of a process.) A line a case, the best and the median of
//! several runs; read of two builds in turn. Ignored (performance measurement):
//! `cargo test --release -p saltydb-server --test load_in_turns -- --ignored --nocapture`.
//! `LOAD_STEPS` (1500) and `LOAD_ROUNDS` (3).

/// The server binary's allocator.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use saltydb_core::{AttributeKind, ElementType, Op};
use saltydb_server::testkit::http::{self, Answered};
use serde_json::{json, Value};
use std::time::Instant;

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `cubes` cubes over `D` and `M` (the first five) or `E` and `M`, each of
/// whose rules read the next; those of the first have `long` statements more.
fn model(cubes: usize, long: usize) -> Vec<Op> {
    let element = |dimension: &str, name: String| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: String::new(),
        name,
        element_type: ElementType::Numeric,
    };
    let mut ops: Vec<Op> = ["D", "E", "M"].map(|d| Op::CreateDimension { name: d.into() }).into();
    ops.extend((0..200).flat_map(|i| [element("D", format!("d{i}")), element("E", format!("e{i}"))]));
    ops.extend(["v", "w", "y"].map(|m| element("M", m.into())));
    ops.extend((0..long).map(|i| element("M", format!("m{i}"))));
    ops.push(Op::AddAttribute { dimension: "D".into(), name: "Rate".into(), kind: AttributeKind::Numeric });
    let first = |c: usize| if c < 5 { "D" } else { "E" };
    for c in 0..cubes {
        ops.push(Op::CreateCube { name: format!("C{c}"), dimensions: vec![first(c).into(), "M".into()] });
        let at = if c == 4 { "'e1'".into() } else { format!("!{}", first(c)) };
        let read = if c + 1 == cubes { "['v']".into() } else { format!("DB('C{}', {at}, 'w')", c + 1) };
        let mut text = format!("['w'] = N: {read} + 1;\n['y'] = N: IF(['w'] > 1000000, 1, CONTINUE);\n");
        for i in (0..long).filter(|_| c == 0) {
            text += &format!("['m{i}'] = N: IF(['v'] > {i}, ['w'] * {i}, DB('C1', !D, 'w'));\n");
        }
        ops.push(Op::SetRules { cube: format!("C{c}"), rules: Some(text) });
    }
    ops
}

#[test]
#[ignore = "performance measurement"]
fn elements_attributes_and_cells_in_turn_by_requests() {
    let (steps, rounds) = (setting("LOAD_STEPS", 1500), setting("LOAD_ROUNDS", 3));
    for (shape, cubes, long) in [("5 cubes", 5, 0), ("5 cubes, 500 statements", 5, 500), ("200 cubes", 200, 0)] {
        for in_sets in [false, true] {
            let mut ms: Vec<f64> = (0..rounds).map(|_| load(cubes, long, steps, in_sets)).collect();
            ms.sort_by(f64::total_cmp);
            let how = if in_sets { "REST, change sets" } else { "REST, a request each" };
            println!("LOAD | {shape} | {how} | {steps} | {:.1}ms | {:.1}ms", ms[0], ms[ms.len() / 2]);
        }
    }
}

/// Milliseconds a load takes.
fn load(cubes: usize, long: usize, steps: usize, in_sets: bool) -> f64 {
    let dir = tempfile::tempdir().unwrap();
    let mut db = saltydb_server::config::DatabaseConfig::in_dir("B", dir.path());
    db.storage.sync_mode = saltydb_core::config::SyncMode::Never;
    db.security.mode = saltydb_server::config::SecurityMode::None;
    let config = saltydb_server::config::Config { databases: vec![db], ..Default::default() };
    let registry = std::sync::Arc::new(saltydb_server::Registry::open(&config).unwrap());
    let db = registry.get("B").unwrap().clone();
    saltydb_core::Database::execute(&db, model(cubes, long)).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let served = registry.clone();
    rt.spawn(async move {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        axum::serve(listener, saltydb_server::router(served)).await.unwrap()
    });
    let agent = http::config().build().new_agent();
    let send = |path: &str, body: &Value| {
        let url = format!("http://127.0.0.1:{port}/B/api/v1/{path}");
        let headers = [("Content-Type", "application/json")];
        let r = http::request(&agent, "POST", &url, &headers, Some(body.to_string().as_bytes())).unwrap();
        let (code, text) = (r.code(), r.into_string().unwrap());
        assert!(code < 300 && !text.contains("\"error\""), "{path}: {code} {}", &text[..text.len().min(500)]);
    };
    let write = |cube: &str, element: &str, at: &str, value: usize| {
        let path = format!("Cubes('{cube}')/{}.UpdateCells", saltydb_server::compat::SCHEMA_ALIAS);
        (path, json!({ "Updates": [{ "Tuple": [element, at], "Value": value }] }))
    };
    let requests: Vec<(String, Value)> = (0..steps)
        .flat_map(|i| {
            let name = format!("n{i}");
            [
                ("Dimensions('D')/Hierarchies('D')/Elements".into(), json!({ "Name": name, "Type": "Numeric" })),
                write("}ElementAttributes_D", &name, "Rate", i + 1),
                write("C0", &name, "v", i + 1),
            ]
        })
        .collect();
    let began = Instant::now();
    if in_sets {
        let all: Vec<Value> = requests
            .into_iter()
            .enumerate()
            .map(|(i, (url, body))| {
                let headers = json!({ "Content-Type": "application/json" });
                json!({ "id": i.to_string(), "method": "POST", "atomicityGroup": "g", "url": url, "headers": headers, "body": body })
            })
            .collect();
        // (A batch takes 1,000 requests at most.)
        all.chunks(999).for_each(|some| send("$batch", &json!({ "requests": some })));
    } else {
        requests.iter().for_each(|(path, body)| send(path, body));
    }
    let ms = began.elapsed().as_secs_f64() * 1e3;
    let model = db.model();
    assert_eq!(model.dimension("D").unwrap().id_capacity(), 200 + steps);
    registry.shutdown();
    ms
}
