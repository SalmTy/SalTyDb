//! What goes on while something is out: an identity provider that does not
//! answer, an account that is disabled.

use super::tests::{provider, KEYS};
use super::*;

/// Regression: with keys half a day old, every token waited for a provider
/// that did not answer, ten seconds each, and was let in with the keys of
/// before then. One token waits, a second at most; the others are answered at
/// once, the provider is asked once, and its answer is taken when it comes.
#[test]
fn a_silent_provider_holds_no_token_up() {
    let old = r#"{"keys":[{"kty":"oct","kid":"old","k":"c2VjcmV0"}]}"#;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/keys", listener.local_addr().unwrap());
    let cfg = crate::config::OAuthConfig { jwks_url: Some(url), ..Default::default() };
    let jwks = Arc::new(Jwks::default());
    let age = |hours: u64| {
        let set = serde_json::from_str(old).unwrap();
        *jwks.keys.write() = Some(Kept { set, at: epoch_ms() - hours * 3_600_000 - 1 });
    };
    age(13);
    let start = Instant::now();
    std::thread::scope(|s| {
        let ask = || (jwks.load(&cfg, false).unwrap().find("old").is_some(), start.elapsed());
        let asked: Vec<_> = (0..8).map(|_| s.spawn(ask)).collect();
        let mut took: Vec<Duration> =
            asked.into_iter().map(|t| t.join().unwrap()).map(|(old, t)| (assert!(old), t).1).collect();
        took.sort();
        assert!(took[6] < JWKS_PATIENCE / 2, "more than one waited: {took:?}");
        assert!(took[7] < JWKS_FETCH_TIMEOUT / 2, "{took:?}");
    });
    // The fetch goes on, asked for once; its answer is taken.
    let (mut one, _) = listener.accept().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "asked for more than once");
    // (The request read whole: closed at once, not reset.)
    let mut reader = std::io::BufReader::new(one.try_clone().unwrap());
    let mut line = String::new();
    while std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) > 0 && line != "\r\n" {
        line.clear();
    }
    let head = format!("HTTP/1.1 200 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", KEYS.len());
    std::io::Write::write_all(&mut one, (head + KEYS).as_bytes()).unwrap();
    let has = || jwks.load(&cfg, false).unwrap().find("one").is_some();
    assert!((0..200).any(|_| has() || (std::thread::sleep(Duration::from_millis(25)), false).1), "never taken");

    // One that answers is heard before the token is let in: a key it took
    // back is not taken once more.
    let (url, _) = provider(vec![Some((200, KEYS))]);
    let cfg = crate::config::OAuthConfig { jwks_url: Some(url), ..Default::default() };
    age(13);
    let set = jwks.load(&cfg, false).unwrap();
    assert!(set.find("old").is_none() && set.find("one").is_some());
}

/// A disabled user is held off as any name is (answered without a look at the
/// password, so that the time tells nothing), and signs in at once when an
/// administrator has enabled them. (The right password was counted as well
/// while the account was disabled, and refused for up to five minutes after.)
#[test]
fn an_enabled_user_begins_anew() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = crate::config::DatabaseConfig::in_dir("held", dir.path().join("db"));
    cfg.storage.sync_mode = saltydb_core::config::SyncMode::Never;
    cfg.security.mode = crate::config::SecurityMode::Basic;
    cfg.security.maximum_login_attempts = 7;
    let db = Arc::new(Database::open(cfg.engine()).unwrap());
    let set = |enabled: bool| Op::UpdateUser {
        name: "kim".into(),
        friendly_name: None,
        password_hash: None,
        enabled: Some(enabled),
        earlier_kept: 0,
    };
    db.execute(vec![Op::CreateUser {
        name: "kim".into(),
        friendly_name: None,
        password_hash: Some(hash_password("pw")),
        enabled: false,
    }])
    .unwrap();
    let sign_in = |name: &str, password: &str| {
        let text = base64::engine::general_purpose::STANDARD.encode(format!("{name}:{password}"));
        basic(&db, &text, None).is_some()
    };
    let held = |name: &str| held_off(&guesser(&db, name, None), db.model().user(name).is_some_and(|u| u.enabled));
    // Disabled, or nobody's: held off alike.
    for name in ["kim", "nobody"] {
        assert!((0..7).all(|_| !sign_in(name, "pw")));
        assert!(held(name), "{name} is not held off");
    }
    db.execute(vec![set(true)]).unwrap();
    assert!(!held("kim") && sign_in("kim", "pw"), "still held off");
    // Wrong guesses at an enabled user hold it off as before.
    assert!((0..6).all(|_| !sign_in("kim", "wrong")));
    assert!(held("kim") && !sign_in("kim", "pw"));
    // Until they disable the account, and it is enabled again.
    let release = || GUESSES.lock().get_mut(&guesser(&db, "kim", None)).unwrap().last -= Duration::from_secs(10);
    (0..2).for_each(|_| {
        release();
        sign_in("kim", "wrong");
    });
    assert!(!db.model().user("kim").unwrap().enabled && held("kim"));
    db.execute(vec![set(true)]).unwrap();
    assert!(sign_in("kim", "pw"), "enabled by an administrator, and held off");
}
