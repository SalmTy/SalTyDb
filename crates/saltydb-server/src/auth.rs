//! Authentication: The reference server native users (HTTP Basic), OAuth 2.0 / OpenID Connect
//! bearer tokens, application tokens, session cookies, and administrators
//! acting as another user. See `docs/security.md`.

use saltydb_core::NameKey;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::Argon2;
use axum::http::HeaderMap;
use base64::Engine;
use parking_lot::{Mutex, RwLock};
use saltydb_core::security::{Memberships, Principal, ADMIN, SECURITY_ADMIN};
use saltydb_core::{Database, Op};

use crate::config::SecurityMode;
use serde_json::Value;

use crate::rest::{Body, Reply};

mod acting;
mod means;
#[cfg(test)]
mod outage_tests;
use acting::{impersonate, may_act_as};
pub use means::Means;
use means::{may_be_let_in, Stamp};

/// Who a request runs as (sendable; turned into a `Principal` per request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub user: String,
    pub groups: Vec<String>,
    pub admin: bool,
    /// Those of `groups` the provider's token gives (see
    /// `Principal::given`).
    pub given: Vec<String>,
}

/// A user with their groups, as the memberships are now.
fn principal_of(model: &saltydb_core::Model, user: &str) -> Option<Principal> {
    #[cfg(test)]
    MEMBERSHIPS_READ.with(|n| n.set(n.get() + 1));
    Principal::for_user(model, user)
}

impl Identity {
    pub fn system() -> Identity {
        Identity { user: "Admin".into(), groups: vec![ADMIN.into()], admin: true, given: Vec::new() }
    }

    pub fn principal(&self) -> Principal {
        let mut p = Principal::new(self.user.clone(), self.groups.clone(), self.admin);
        p.given.clone_from(&self.given);
        p
    }

    /// The same, for rights asked in `db` (see `Principal::in_database`).
    pub fn principal_in(&self, db: &Database) -> Principal {
        self.principal().in_database(db)
    }

    fn from_principal(p: &Principal) -> Identity {
        Identity { user: p.user.clone(), groups: p.groups.clone(), admin: p.admin, given: p.given.clone() }
    }
}

/// Name of the session cookie (with `Server.ReferenceClients`:
/// [`crate::compat::REFERENCE_SESSION_COOKIE`]; see [`session_cookie`]).
pub const SESSION_COOKIE: &str = "SalTyDBSessionToken";

/// The name the session cookie is set and read under: the server's own, or,
/// for clients written for the reference server (`Server.ReferenceClients`),
/// the one they look for. One name at a time: the other is not read.
pub fn session_cookie(reference_clients: bool) -> &'static str {
    if reference_clients {
        crate::compat::REFERENCE_SESSION_COOKIE
    } else {
        SESSION_COOKIE
    }
}

/// Claims of a session token.
#[derive(serde::Serialize, serde::Deserialize)]
struct SessionClaims {
    /// The user.
    sub: String,
    /// The session's public number.
    sid: u64,
    /// Issued at (seconds since the Unix epoch).
    iat: u64,
}

/// Sessions of one database. The session cookie is a JWT (HS256, signed
/// with a key generated when the server starts) naming the user and the
/// session number; the server keeps each session's last use, so sessions
/// expire when idle and can be closed.
pub struct Sessions {
    open: Mutex<Open>,
    timeout: Duration,
    /// How long a session lasts however busy (`Security.SessionMaxHours`).
    lifetime: Option<Duration>,
    /// The name of the session cookie.
    cookie: &'static str,
    next: std::sync::atomic::AtomicU64,
    encoding: jsonwebtoken::EncodingKey,
    decoding: jsonwebtoken::DecodingKey,
}

/// The open sessions.
struct Open {
    /// Session number -> (identity, last use).
    map: HashMap<u64, (Identity, Instant)>,
    /// The session a credential that is sent with every request signs in
    /// to (an application token, an OAuth token): its key -> the session's
    /// number and cookie. Without it each such request opened a session of
    /// its own, kept until the idle timeout: a thousand requests a second
    /// were millions of sessions an hour.
    by_credential: HashMap<String, (u64, String)>,
    /// What each session's user signed in with last (see `Means`): the
    /// session goes on while that would let them in again.
    means: HashMap<u64, Means>,
    /// What a session's identity was last read from (see `Stamp`): read
    /// again when the users or their groups have changed since.
    read_at: HashMap<u64, Stamp>,
    /// The user's password as a session knew it (a fingerprint of its
    /// hash): a session whose user's password has changed since is closed
    /// (security L5), the one that changed it excepted.
    password_at: HashMap<u64, u64>,
    /// Sessions opened for a request whose cookie has not come back yet:
    /// a client that sends its password with every request and keeps no
    /// cookie opens one with each, and they were kept for the whole idle
    /// timeout (a thousand requests a second, 3.6 million sessions an
    /// hour: memory audit 22). Gone after `UNCONFIRMED_IDLE`.
    unconfirmed: std::collections::HashSet<u64>,
    /// When each session was opened (for `Sessions::lifetime`).
    opened: HashMap<u64, Instant>,
    /// When each session's user last gave their credentials: when it was
    /// opened, and at each request that sent them again
    /// (`Security.ReauthMinutes`).
    proved: HashMap<u64, Instant>,
    /// What the client that opened a session called itself (see
    /// `Sessions::name_client`); sessions whose client said nothing have
    /// no entry.
    context: HashMap<u64, String>,
    /// When idle sessions were last swept out.
    swept: Instant,
}

/// Idle sessions are swept out at most this often (a session past its time
/// is refused when it is looked up, swept or not).
const SWEEP_EVERY: Duration = Duration::from_secs(1);

/// How long a session whose cookie never came back is kept.
const UNCONFIRMED_IDLE: Duration = Duration::from_secs(60);

impl Open {
    /// Sweeps idle sessions out when that is due. (Every request did, a
    /// pass over all sessions under the lock.)
    fn sweep(&mut self, timeout: Duration, lifetime: Option<Duration>, now: Instant, force: bool) {
        if !force && now.duration_since(self.swept) < SWEEP_EVERY {
            return;
        }
        self.swept = now;
        let (unconfirmed, opened) = (&mut self.unconfirmed, &self.opened);
        self.map.retain(|sid, (_, t)| {
            let idle = now.duration_since(*t);
            idle < timeout
                && (idle < UNCONFIRMED_IDLE || !unconfirmed.contains(sid))
                && !past(opened, *sid, lifetime, now)
        });
        let map = &self.map;
        self.opened.retain(|sid, _| map.contains_key(sid));
        self.proved.retain(|sid, _| map.contains_key(sid));
        unconfirmed.retain(|sid| map.contains_key(sid));
        self.by_credential.retain(|_, (sid, _)| map.contains_key(sid));
        self.read_at.retain(|sid, _| map.contains_key(sid));
        self.password_at.retain(|sid, _| map.contains_key(sid));
        self.means.retain(|sid, _| map.contains_key(sid));
        self.context.retain(|sid, _| map.contains_key(sid));
    }
}

/// Whether a session has outlived `lifetime`.
fn past(opened: &HashMap<u64, Instant>, sid: u64, lifetime: Option<Duration>, now: Instant) -> bool {
    match (lifetime, opened.get(&sid)) {
        (Some(most), Some(at)) => now.duration_since(*at) >= most,
        _ => false,
    }
}

/// A session as listed in `Sessions` (the token itself stays secret).
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub number: u64,
    pub user: String,
    /// What the client that opened it called itself ("" when it did not).
    pub context: String,
}

/// The most characters kept of what a client calls itself.
const CONTEXT_MOST: usize = 256;

impl Sessions {
    pub fn new(timeout_minutes: u64) -> Sessions {
        crate::jwt::install();
        let mut key = [0u8; 32];
        random_bytes(&mut key);
        Sessions {
            open: Mutex::new(Open {
                map: HashMap::new(),
                by_credential: HashMap::new(),
                read_at: HashMap::new(),
                password_at: HashMap::new(),
                means: HashMap::new(),
                context: HashMap::new(),
                unconfirmed: std::collections::HashSet::new(),
                opened: HashMap::new(),
                proved: HashMap::new(),
                swept: Instant::now(),
            }),
            timeout: Duration::from_secs(timeout_minutes.max(1) * 60),
            lifetime: None,
            cookie: SESSION_COOKIE,
            next: std::sync::atomic::AtomicU64::new(1),
            encoding: jsonwebtoken::EncodingKey::from_secret(&key).expect("a key of 32 bytes"),
            decoding: jsonwebtoken::DecodingKey::from_secret(&key).expect("a key of 32 bytes"),
        }
    }

    /// Sessions whose cookie has the name [`session_cookie`] gives.
    pub fn with_cookie(mut self, reference_clients: bool) -> Sessions {
        self.cookie = session_cookie(reference_clients);
        self
    }

    /// The name of the session cookie.
    pub fn cookie(&self) -> &'static str {
        self.cookie
    }

    /// The session id a request carries, if any.
    pub fn id_of(&self, headers: &HeaderMap) -> Option<String> {
        cookie(headers, self.cookie)
    }

    /// Sessions that last at most `hours` however busy (0: no limit).
    pub fn with_lifetime(mut self, hours: u64) -> Sessions {
        self.lifetime = (hours > 0).then(|| Duration::from_secs(hours.saturating_mul(3600)));
        self
    }

    /// The session number of a valid token (signature and claims checked;
    /// whether the session is still open is up to the caller).
    fn decode(&self, token: &str) -> Option<(u64, String)> {
        let mut v = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256);
        // Expiry is the server's idle timeout, not a claim.
        v.validate_exp = false;
        v.required_spec_claims.clear();
        let data = jsonwebtoken::decode::<SessionClaims>(token, &self.decoding, &v).ok()?;
        Some((data.claims.sid, data.claims.sub))
    }

    fn get(&self, token: &str) -> Option<Identity> {
        let (sid, user) = self.decode(token)?;
        let mut open = self.open.lock();
        let now = Instant::now();
        open.sweep(self.timeout, self.lifetime, now, false);
        if past(&open.opened, sid, self.lifetime, now) {
            open.map.remove(&sid);
            return None;
        }
        let (identity, last) = open.map.get_mut(&sid)?;
        if now.duration_since(*last) >= self.timeout {
            open.map.remove(&sid);
            return None;
        }
        if !identity.user.eq_ignore_ascii_case(&user) {
            return None;
        }
        *last = now;
        let identity = identity.clone();
        // (Its cookie came back: kept for the idle timeout from now on.)
        open.unconfirmed.remove(&sid);
        Some(identity)
    }

    /// The identity of a session as its user is now, and what they signed
    /// in with last: none once the user
    /// is gone or disabled or what they signed in with lets nobody in any
    /// more (the session is closed), and with the groups the user has now,
    /// not those of the day the session was opened. A session kept busy
    /// outlived everything it was given otherwise: a dismissed
    /// administrator stayed one. (Read again only when the users or the
    /// memberships have changed.)
    fn let_in(&self, token: &str, db: &Database) -> Option<(Identity, Option<Means>)> {
        let (sid, user) = self.decode(token)?;
        let model = db.model();
        let Some(stamp) = Stamp::of(&model).filter(|_| may_be_let_in(&model, &user)) else {
            self.open.lock().map.remove(&sid);
            return None;
        };
        let password = password_print(&model, &user);
        let (user, means) = {
            let mut open = self.open.lock();
            let now = Instant::now();
            open.sweep(self.timeout, self.lifetime, now, false);
            if past(&open.opened, sid, self.lifetime, now) {
                open.map.remove(&sid);
                return None;
            }
            let (held, last) = open.map.get_mut(&sid)?;
            if now.duration_since(*last) >= self.timeout {
                open.map.remove(&sid);
                return None;
            }
            if !held.user.eq_ignore_ascii_case(&user) {
                return None;
            }
            *last = now;
            let current = held.clone();
            open.unconfirmed.remove(&sid);
            let changed = *open.password_at.entry(sid).or_insert(password) != password;
            let means = open.means.get(&sid).cloned();
            if changed || means.as_ref().is_some_and(|m| !m.lasts(&model)) {
                open.map.remove(&sid);
                return None;
            }
            if open.read_at.get(&sid).is_some_and(|read| *read == stamp) {
                return Some((current, means));
            }
            (current.user, means)
        };
        let fresh = match &means {
            Some(means) => means.identity(&model, &user),
            None => principal_of(&model, &user).map(|p| Identity::from_principal(&p)),
        };
        let mut open = self.open.lock();
        let Some(fresh) = fresh else {
            open.map.remove(&sid);
            return None;
        };
        // (Not where another credential was given for it meanwhile: the
        // groups are that one's.)
        if open.means.get(&sid) == means.as_ref() {
            if let Some((held, _)) = open.map.get_mut(&sid) {
                *held = fresh.clone();
                open.read_at.insert(sid, stamp);
            }
        }
        Some((fresh, means))
    }

    #[cfg(test)]
    fn current(&self, token: &str, db: &Database) -> Option<Identity> {
        self.let_in(token, db).map(|(identity, _)| identity)
    }

    fn sign(&self, user: &str, sid: u64) -> String {
        let iat = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let claims = SessionClaims { sub: user.to_string(), sid, iat };
        jsonwebtoken::encode(&jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256), &claims, &self.encoding)
            .expect("HS256 signing cannot fail")
    }

    fn create(&self, identity: Identity) -> String {
        let sid = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let token = self.sign(&identity.user, sid);
        let mut open = self.open.lock();
        let now = Instant::now();
        open.map.insert(sid, (identity, now));
        open.opened.insert(sid, now);
        open.proved.insert(sid, now);
        open.unconfirmed.insert(sid);
        token
    }

    /// The session of a credential sent with every request (see
    /// `Open::by_credential`): its cookie, and whether it was opened just
    /// now. The session is the identity's as it is at this request (the
    /// user's groups may have changed since the last one).
    fn for_credential(&self, key: &str, identity: &Identity, password: u64, means: &Means) -> (String, bool) {
        let mut open = self.open.lock();
        let now = Instant::now();
        open.sweep(self.timeout, self.lifetime, now, false);
        if let Some((sid, token)) = open.by_credential.get(key).cloned() {
            // (Past its lifetime: a new session, the credential being proved
            // again with each request.)
            // Of an earlier password of its user, or of who acts as them,
            // likewise.
            let expired = past(&open.opened, sid, self.lifetime, now)
                || open.password_at.get(&sid).is_some_and(|known| *known != password)
                || open.means.get(&sid).is_some_and(|held| !means.those_of(held));
            if let Some((held, last)) =
                open.map.get_mut(&sid).filter(|(_, last)| !expired && now.duration_since(*last) < self.timeout)
            {
                if held.user.eq_ignore_ascii_case(&identity.user) {
                    *last = now;
                    if held != identity {
                        *held = identity.clone();
                        // (Read from an older model, maybe, than the
                        // session's last request saw: to be read again.)
                        open.read_at.remove(&sid);
                    }
                    open.proved.insert(sid, now);
                    return (token, false);
                }
            }
        }
        let sid = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let token = self.sign(&identity.user, sid);
        open.map.insert(sid, (identity.clone(), now));
        open.opened.insert(sid, now);
        open.proved.insert(sid, now);
        open.by_credential.insert(key.to_string(), (sid, token.clone()));
        (token, true)
    }

    /// Live sessions, by number.
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut open = self.open.lock();
        open.sweep(self.timeout, self.lifetime, Instant::now(), true);
        let mut out: Vec<SessionInfo> = open
            .map
            .iter()
            .map(|(n, (i, _))| SessionInfo {
                number: *n,
                user: i.user.clone(),
                context: open.context.get(n).cloned().unwrap_or_default(),
            })
            .collect();
        out.sort_by_key(|s| s.number);
        out
    }

    /// Keeps what the client that opened a session calls itself (the
    /// header `compat::SESSION_CONTEXT_HEADER` of the request that opened
    /// it): shown as the session's `Context`. Its first `CONTEXT_MOST`
    /// characters, control characters left out; nothing is kept of an
    /// empty one.
    fn name_client(&self, token: &str, headers: &HeaderMap) {
        let Some(text) = headers.get(crate::compat::SESSION_CONTEXT_HEADER).and_then(|v| v.to_str().ok()) else {
            return;
        };
        let text: String = text.trim().chars().filter(|c| !c.is_control()).take(CONTEXT_MOST).collect();
        let Some((sid, _)) = self.decode(token) else { return };
        let mut open = self.open.lock();
        if !text.is_empty() && open.map.contains_key(&sid) {
            open.context.insert(sid, text);
        }
    }

    /// What the client of the session with this number called itself.
    pub fn context_of(&self, number: u64) -> String {
        self.open.lock().context.get(&number).cloned().unwrap_or_default()
    }

    /// The public number of an open session's token.
    pub fn number(&self, token: &str) -> Option<u64> {
        let (sid, _) = self.decode(token)?;
        self.open.lock().map.contains_key(&sid).then_some(sid)
    }

    /// Ends a session by its public number.
    pub fn close_number(&self, number: u64) -> bool {
        self.open.lock().map.remove(&number).is_some()
    }

    /// Ends a session (the close action on `ActiveSession`).
    pub fn close(&self, token: &str) {
        if let Some((sid, _)) = self.decode(token) {
            self.open.lock().map.remove(&sid);
        }
    }

    /// Takes the user's password as it is now as the one a session knows,
    /// after the session itself changed it.
    pub fn pin_password(&self, token: &str, model: &saltydb_core::Model) {
        if let Some((_, user)) = self.decode(token) {
            self.pin(token, password_print(model, &user));
        }
    }

    /// The password (see `password_print`) a session knows its user by.
    fn pin(&self, token: &str, password: u64) {
        if let Some((sid, _)) = self.decode(token) {
            let mut open = self.open.lock();
            if open.map.contains_key(&sid) {
                open.password_at.insert(sid, password);
            }
        }
    }

    /// Whether a session knows its user by `password`, as far as it knows
    /// any. One of an earlier password has ended, whatever credential comes
    /// with its cookie: whoever else holds the cookie does not go on in it.
    fn is_of(&self, token: &str, password: u64) -> bool {
        let Some((sid, _)) = self.decode(token) else { return false };
        self.open.lock().password_at.get(&sid).is_none_or(|known| *known == password)
    }

    /// Notes what a session's user signed in with, with this request: the
    /// session goes on by it from now on. Answered as the session has it
    /// (where it is what it signed in with before, with what is known of
    /// it: see `Found`).
    fn signed_in_by(&self, token: &str, means: Means) -> Means {
        if let Some((sid, _)) = self.decode(token) {
            let mut open = self.open.lock();
            if let Some(held) = open.means.get(&sid).filter(|held| **held == means) {
                return held.clone();
            }
            if open.map.contains_key(&sid) {
                open.means.insert(sid, means.clone());
                open.read_at.remove(&sid);
            }
        }
        means
    }

    /// What an open session's user signed in with last.
    fn means_of(&self, token: &str) -> Option<Means> {
        let (sid, _) = self.decode(token)?;
        let open = self.open.lock();
        open.map.contains_key(&sid).then(|| open.means.get(&sid).cloned())?
    }

    /// Notes that a session's user gave their credentials with this request.
    fn proved(&self, token: &str) {
        if let Some((sid, _)) = self.decode(token) {
            let mut open = self.open.lock();
            if open.map.contains_key(&sid) {
                open.proved.insert(sid, Instant::now());
            }
        }
    }

    /// Whether a session's user gave their credentials less than `within`
    /// ago (`Security.ReauthMinutes`).
    pub fn proved_within(&self, token: &str, within: Duration) -> bool {
        let Some((sid, _)) = self.decode(token) else { return false };
        self.open.lock().proved.get(&sid).is_some_and(|at| at.elapsed() < within)
    }

    /// Moves back when every session's user last gave their credentials.
    #[cfg(any(test, feature = "test-support"))]
    pub fn age_proofs(&self, by: Duration) {
        for at in self.open.lock().proved.values_mut() {
            *at = at.checked_sub(by).unwrap_or(*at);
        }
    }

    /// Whether a user has an active session (`IsActive`).
    pub fn is_active(&self, user: &str) -> bool {
        self.open.lock().map.values().any(|(i, _)| i.user.eq_ignore_ascii_case(user))
    }

    /// Lets the sessions of a user on this server in no more, the user
    /// disabled here or enabled again, nor those the user opened acting as
    /// another: each closes at its next request with its cookie alone.
    /// (Listed until then, and the user active.)
    pub fn end_when_used(&self, user: &str) {
        let mut open = self.open.lock();
        let acts = |sid: &u64| {
            let by = open.means.get(sid).and_then(Means::acting);
            by.is_some_and(|by| by.eq_ignore_ascii_case(user))
        };
        let of_user = open.map.iter().filter(|(sid, (i, _))| i.user.eq_ignore_ascii_case(user) || acts(sid));
        let sids: Vec<u64> = of_user.map(|(sid, _)| *sid).collect();
        open.password_at.extend(sids.into_iter().map(|sid| (sid, NOBODYS)));
    }

    /// Ends the sessions of a user on this server, when the user is
    /// deleted here. (They ended with their next request, and until then
    /// counted for whoever had the name: a user made again under it was
    /// shown as signed in, `IsActive`, from the moment they were made.)
    pub fn close_user(&self, user: &str) {
        self.open.lock().map.retain(|_, (i, _)| !i.user.eq_ignore_ascii_case(user));
    }
}

/// A fingerprint no user has (`password_print` gives 0 or an odd one).
const NOBODYS: u64 = 2;

/// A fingerprint of a user and of their password hash (0: no such user).
/// (Of the user too, by their element among the users, whose id is never
/// given to another: one without a password, deleted and made again, was
/// taken for the first one in a session opened before.)
fn password_print(model: &saltydb_core::Model, user: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some(known) = model.user(user) else { return 0 };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (model.control_id(saltydb_core::security::CLIENTS, user), &known.password_hash).hash(&mut h);
    h.finish() | 1
}

/// What every application token starts with: told apart from an OAuth
/// token by it, and easy to find where it should not be (a log, a file).
pub const API_TOKEN_PREFIX: &str = "sdb_";

/// A new application token: the secret (shown once) and the record kept
/// (its hash). 256 random bits, so a fast hash is enough to keep it.
pub fn new_api_token(name: &str, expires_in_days: Option<f64>) -> (String, saltydb_core::security::ApiToken) {
    let mut secret = [0u8; 32];
    random_bytes(&mut secret);
    let mut id = [0u8; 8];
    random_bytes(&mut id);
    let token = format!("{API_TOKEN_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret));
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let record = saltydb_core::security::ApiToken {
        id: id.iter().map(|b| format!("{b:02x}")).collect(),
        name: name.to_string(),
        hash: token_hash(&token),
        created_ms: now,
        // (Saturating: a huge number of days wrapped to a time already past.)
        expires_ms: expires_in_days.map(|d| now.saturating_add((d * 86_400_000.0) as u64)),
    };
    (token, record)
}

fn token_hash(token: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, token.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Milliseconds since the Unix epoch.
fn epoch_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Whether an application token is past its end.
fn token_expired(token: &saltydb_core::security::ApiToken) -> bool {
    token.expires_ms.is_some_and(|e| e <= epoch_ms())
}

/// The user an application token signs in as (a token that is known, not
/// expired, and whose user is enabled).
fn api_token(db: &Arc<Database>, token: &str) -> Option<(Identity, Means)> {
    let model = db.model();
    let hash = token_hash(token);
    let (user, t) = model.token(&hash)?;
    if !user.enabled || token_expired(t) {
        return None;
    }
    if !may_sign_in(db, user, None) {
        return None;
    }
    let identity = principal_of(&model, &user.name).map(|p| Identity::from_principal(&p))?;
    let password = password_print(&model, &user.name);
    let token_ends = t.expires_ms;
    let means = Means { token: Some(hash), token_ends, ..Means::of_password(&identity.user, password) };
    Some((identity, means))
}

const DAY_MS: u64 = 86_400_000;

/// The time the account rules (`Security.MaxInactiveDays`,
/// `Security.PasswordMaxAgeDays`) are judged at.
fn now_ms() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    #[cfg(feature = "test-support")]
    let now = now + DAYS_AHEAD.load(std::sync::atomic::Ordering::Relaxed) * DAY_MS;
    now
}

/// Days the account rules are judged ahead of the clock (a test of them
/// that does not wait).
#[cfg(feature = "test-support")]
static DAYS_AHEAD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Judges the account rules `days` ahead of the clock from now on.
#[cfg(feature = "test-support")]
pub fn judge_accounts_days_ahead(days: u64) {
    DAYS_AHEAD.store(days, std::sync::atomic::Ordering::Relaxed);
}

/// Whether `user` is an administrator and no other enabled user is one:
/// never disabled or locked out by a rule of the configuration (nobody
/// could enable it again).
fn only_administrator(model: &saltydb_core::Model, user: &str) -> bool {
    let members = Memberships::of(model);
    let administers = |name: &str| Principal::among(model, name, &members).is_some_and(|p| p.admin);
    administers(user) && !model.users().any(|u| u.enabled && !u.name.eq_ignore_ascii_case(user) && administers(&u.name))
}

/// Whether an enabled user is an administrator.
pub fn any_administrator(model: &saltydb_core::Model) -> bool {
    let members = Memberships::of(model);
    model.users().any(|u| u.enabled && Principal::among(model, &u.name, &members).is_some_and(|p| p.admin))
}

/// Whether an account whose credentials were right may sign in, by
/// `Security.MaxInactiveDays` and, signing in with a password (`from`:
/// where from), `Security.PasswordMaxAgeDays`. An account unused for
/// longer than the days is disabled. A sign-in let through is noted as the
/// account's last use, at most once a day (a write of the model each time).
fn may_sign_in(db: &Arc<Database>, user: &saltydb_core::security::UserInfo, from: Option<&str>) -> bool {
    let cfg = crate::config::security(db);
    let now = now_ms();
    let days = |n: u32| u64::from(n) * DAY_MS;
    let model = db.model();
    if cfg.max_inactive_days > 0 && now.saturating_sub(user.last_active_ms) > days(cfg.max_inactive_days) {
        if only_administrator(&model, &user.name) {
            tracing::warn!(
                database = db.name(),
                user = user.name,
                "the only administrator is unused for longer than Security.MaxInactiveDays: not disabled"
            );
        } else {
            let n = cfg.max_inactive_days;
            match db.execute(vec![Op::UpdateUser {
                name: user.name.clone(),
                friendly_name: None,
                password_hash: None,
                enabled: Some(false),
                earlier_kept: 0,
            }]) {
                Ok(_) => {
                    tracing::warn!(
                        database = db.name(),
                        user = user.name,
                        days = n,
                        "account disabled: not used for longer than Security.MaxInactiveDays"
                    );
                    db.audit_event(&user.name, "User", &user.name, format!("Disabled after {n} days unused"));
                }
                Err(e) => {
                    tracing::error!(
                        database = db.name(),
                        user = user.name,
                        days = n,
                        error = %e,
                        "could not disable account after Security.MaxInactiveDays"
                    );
                }
            }
            return false;
        }
    }
    if let Some(from) = from {
        let expired = user.password_set_ms.is_some_and(|at| now.saturating_sub(at) > days(cfg.password_max_age_days));
        if cfg.password_max_age_days > 0 && expired {
            if only_administrator(&model, &user.name) {
                tracing::warn!(
                    database = db.name(),
                    user = user.name,
                    "the only administrator's password is older than Security.PasswordMaxAgeDays: let in"
                );
            } else {
                if first_sign_in_lately(db, &user.name, &format!("an expired password from {from}")) {
                    let n = cfg.password_max_age_days;
                    db.audit_event(
                        &user.name,
                        "User",
                        &user.name,
                        format!("Sign-in refused from {from}: the password is older than {n} days"),
                    );
                }
                return false;
            }
        }
    }
    note_sign_in(db, user);
    true
}

/// Notes a sign-in as the account's last use, when the last noted is a
/// day old or more.
fn note_sign_in(db: &Database, user: &saltydb_core::security::UserInfo) {
    if now_ms().saturating_sub(user.last_active_ms) >= DAY_MS {
        let _ = db.execute(vec![Op::UserSignedIn { name: user.name.clone() }]);
    }
}

/// Whether a password is the configured administrator's first one
/// (`AdminPassword`, or the password `AdminPasswordHash` was made from).
fn is_first_password(cfg: &crate::config::SecurityConfig, password: &str) -> bool {
    (!cfg.admin_password.is_empty() && same_text(password, &cfg.admin_password))
        || (!cfg.admin_password_hash.is_empty() && verify_password(&cfg.admin_password_hash, password))
}

/// Whether a text is a password hash this server reads (an Argon2 one).
pub fn is_password_hash(text: &str) -> bool {
    PasswordHash::new(text).is_ok_and(|h| h.algorithm.as_str().starts_with("argon2"))
}

/// Random bytes from the system (keys, secrets, ids).
pub(crate) fn random_bytes(out: &mut [u8]) {
    use ring::rand::SecureRandom;
    ring::rand::SystemRandom::new().fill(out).expect("the system's random numbers");
}

/// A random id of `len` characters of `alphabet` (at most 256 of them),
/// each equally likely, from the system's random numbers.
pub(crate) fn random_id(len: usize, alphabet: &[u8]) -> String {
    // (Bytes past the last whole round of the alphabet are passed over.)
    let below = 256 - 256 % alphabet.len();
    let mut id = String::with_capacity(len);
    let mut bytes = [0u8; 64];
    while id.len() < len {
        random_bytes(&mut bytes);
        let fair = bytes.iter().filter(|&&b| usize::from(b) < below);
        id.extend(fair.map(|&b| char::from(alphabet[usize::from(b) % alphabet.len()])).take(len - id.len()));
    }
    id
}

/// An Argon2id hash of a password, with a random salt of its own.
pub fn hash_password(password: &str) -> String {
    Argon2::default().hash_password(password.as_bytes()).map(|h| h.to_string()).unwrap_or_default()
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    #[cfg(test)]
    CHECKS_SPENT.with(|n| n.set(n.get() + 1));
    let _turn = Verifying::enter();
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
}

#[cfg(test)]
thread_local! {
    /// The password checks made on this thread (tests count them: a check
    /// spent where no password is compared takes the time one takes).
    static CHECKS_SPENT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How often a user's groups were read on this thread.
    static MEMBERSHIPS_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A turn at checking a password: each check takes a core and some 19 MiB
/// for a while, on purpose, and logins sent by the hundred would take the
/// machine with them. As many at once as there are cores; the rest wait.
struct Verifying;

static VERIFYING: (parking_lot::Mutex<usize>, parking_lot::Condvar) =
    (parking_lot::Mutex::new(0), parking_lot::Condvar::new());

impl Verifying {
    fn enter() -> Verifying {
        let most = saltydb_core::numa::cores().max(2);
        let mut running = VERIFYING.0.lock();
        while *running >= most {
            VERIFYING.1.wait(&mut running);
        }
        *running += 1;
        Verifying
    }
}

impl Drop for Verifying {
    fn drop(&mut self) {
        *VERIFYING.0.lock() -= 1;
        VERIFYING.1.notify_one();
    }
}

/// Wrong passwords in a row for one name from one address (security M10).
struct Guesses {
    wrong: u32,
    last: std::time::Instant,
    /// The name was a disabled user's, or no user's, at the last of them.
    disabled: bool,
}

type Guesser = (String, String, Option<std::net::IpAddr>);

static GUESSES: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<Guesser, Guesses>>> =
    std::sync::LazyLock::new(Default::default);

/// Wrong passwords that cost nothing; each one after them doubles the time
/// its sender is held off for that name.
const FREE_GUESSES: u32 = 5;
const LONGEST_HOLD: std::time::Duration = std::time::Duration::from_secs(300);
/// A name's wrong guesses are forgotten after this long without another.
const GUESSES_KEPT: std::time::Duration = std::time::Duration::from_secs(900);
const MOST_GUESSERS: usize = 100_000;

fn hold_after(wrong: u32) -> std::time::Duration {
    match wrong.checked_sub(FREE_GUESSES) {
        None => std::time::Duration::ZERO,
        Some(over) => std::time::Duration::from_secs(1 << over.min(16)).min(LONGEST_HOLD),
    }
}

fn guesser(db: &Database, user: &str, peer: Option<std::net::IpAddr>) -> Guesser {
    // (The name as it was sent, a user's or not, as names compare (`ad min`
    // is `admin`): what is kept does not tell which, and a long one is not
    // kept whole.)
    let name: String = saltydb_core::NameKey::new(user).as_str().chars().take(128).collect();
    // (The database by where it is kept: two of one name are two.)
    (db.config().storage.data_directory.display().to_string(), name, peer)
}

/// Whether logins for this name from this address are held off: answered
/// as a wrong password, without looking at the password. (`enabled`: the name
/// is an enabled user's. What was counted while the user was disabled is let
/// go once an administrator has enabled them, by whatever road and at
/// whatever node: the right password counted too, and was refused on.)
fn held_off(who: &Guesser, enabled: bool) -> bool {
    let mut all = GUESSES.lock();
    if enabled && all.get(who).is_some_and(|g| g.disabled) {
        all.remove(who);
    }
    all.get(who).is_some_and(|g| g.last.elapsed() < hold_after(g.wrong))
}

/// Room for one more guesser among `most`: those forgotten by now go, and
/// if that is not enough, the tenth that guessed longest ago. (All of them
/// went before: a flood of names from one sender let go of every hold, the
/// one on the account it was guessing at among them.)
fn make_room(all: &mut std::collections::HashMap<Guesser, Guesses>, most: usize) {
    if all.len() < most {
        return;
    }
    all.retain(|_, g| g.last.elapsed() < GUESSES_KEPT);
    if all.len() < most {
        return;
    }
    let mut times: Vec<std::time::Instant> = all.values().map(|g| g.last).collect();
    let go = (times.len() / 10).max(1);
    let (_, newest_going, _) = times.select_nth_unstable(go - 1);
    let newest_going = *newest_going;
    // (Held-off guessers stay while any other can go: a hold is what the
    // table is for.)
    let mut left = go;
    all.retain(|_, g| {
        let goes = left > 0 && g.last <= newest_going && g.last.elapsed() >= hold_after(g.wrong);
        left -= usize::from(goes);
        !goes
    });
    if all.len() >= most {
        let mut left = go;
        all.retain(|_, g| {
            let goes = left > 0 && g.last <= newest_going;
            left -= usize::from(goes);
            !goes
        });
    }
}

fn guessed_wrong(who: Guesser, disabled: bool) {
    let mut all = GUESSES.lock();
    make_room(&mut all, MOST_GUESSERS);
    let g = all.entry(who).or_insert(Guesses { wrong: 0, last: std::time::Instant::now(), disabled });
    if g.last.elapsed() >= GUESSES_KEPT {
        g.wrong = 0;
    }
    g.wrong += 1;
    g.disabled = disabled;
    g.last = std::time::Instant::now();
}

/// The work of checking a password, for a name that is no user: a login
/// that is answered at once tells its sender that the name is nobody's,
/// and one that takes a hash's time that it is somebody's.
fn spend_a_check(password: &str) {
    static NOBODY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| hash_password("nobody's password"));
    let _ = verify_password(&NOBODY, password);
}

/// Whether two secrets are the same, in a time that does not tell where they
/// first differ (`subtle`, which keeps the compiler from cutting the
/// comparison short).
pub(crate) fn same_text(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// The keys as they were fetched, and when (milliseconds since the Unix
/// epoch).
struct Kept {
    set: jsonwebtoken::jwk::JwkSet,
    at: u64,
}

impl Kept {
    fn older_than(&self, age: Duration) -> bool {
        // (Also where the clock was put back.)
        u128::from(epoch_ms().abs_diff(self.at)) >= age.as_millis()
    }
}

/// JSON Web Key Set cache for bearer tokens.
#[derive(Default)]
pub struct Jwks {
    keys: RwLock<Option<Kept>>,
    /// When the keys were last fetched because a token named a key that is
    /// not among them.
    refetched: Mutex<Option<Instant>>,
    /// When a fetch last failed, why, and how long to wait before asking
    /// again.
    failed: Mutex<Option<(Instant, String, Duration)>>,
    /// Old keys are being fetched anew.
    renewing: AtomicBool,
}

/// A token naming an unknown key has the keys fetched again (keys rotate),
/// but not more often than this: anyone can send such a token, and each
/// fetch is a request to the identity provider.
const JWKS_REFETCH_EVERY: Duration = Duration::from_secs(30);

/// After a failed fetch the provider is asked again after this, then after
/// twice as long with each failure that follows, up to
/// `JWKS_REFETCH_EVERY`: a provider that failed once (a moment's network
/// trouble at start) is not taken for gone for half a minute, with every
/// token refused meanwhile, and one that stays down is asked once in
/// `JWKS_REFETCH_EVERY` after a few tries.
const JWKS_RETRY_FIRST: Duration = Duration::from_secs(1);

/// How long a fetch of the keys may take, a second try after a failure of
/// the connection included.
const JWKS_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// The pause before that second try.
const JWKS_FETCH_PAUSE: Duration = Duration::from_millis(250);

/// Keys are fetched anew once they are this old, and taken no more a day
/// after they were fetched: a provider that takes a key back (it was stolen)
/// says so by leaving it out. (They were kept until a token named a key
/// that was not among them.) Between the two they are taken while the
/// provider does not answer.
const JWKS_FRESH: Duration = Duration::from_secs(12 * 3600);
const JWKS_LAST: Duration = Duration::from_secs(24 * 3600);

/// How long the token that has old keys fetched anew waits for them: a
/// provider that answers is heard first. The others meanwhile, and this one
/// after it, are checked with the keys there are. (Each waited for the whole
/// fetch: ten seconds, with a provider that did not answer.)
const JWKS_PATIENCE: Duration = Duration::from_secs(1);

impl Jwks {
    /// The keys, fetched where there are none, where they are old, or where a
    /// token names one that is not among them (`force`).
    fn load(
        self: &Arc<Self>,
        cfg: &crate::config::OAuthConfig,
        force: bool,
    ) -> Result<jsonwebtoken::jwk::JwkSet, String> {
        let kept = self.keys.read().as_ref().filter(|k| !k.older_than(JWKS_LAST)).map(|k| {
            let old = k.older_than(JWKS_FRESH);
            (k.set.clone(), old)
        });
        let Some((kept, old)) = kept else { return self.fetched(cfg) };
        if force {
            let mut last = self.refetched.lock();
            if last.is_some_and(|t| t.elapsed() < JWKS_REFETCH_EVERY) {
                return Ok(kept);
            }
            *last = Some(Instant::now());
            drop(last);
            return self.fetched(cfg);
        }
        let renewed = if old { self.renewed(cfg) } else { None };
        Ok(renewed.unwrap_or(kept))
    }

    /// Has keys that are old fetched anew, on a thread of its own: the new
    /// ones, if they come soon. Nothing where that is under way, or failed a
    /// moment ago.
    fn renewed(self: &Arc<Self>, cfg: &crate::config::OAuthConfig) -> Option<jsonwebtoken::jwk::JwkSet> {
        struct Renewing(Arc<Jwks>);
        impl Drop for Renewing {
            fn drop(&mut self) {
                self.0.renewing.store(false, Ordering::Release);
            }
        }
        if self.failed.lock().as_ref().is_some_and(|(at, _, wait)| at.elapsed() < *wait)
            || self.renewing.swap(true, Ordering::AcqRel)
        {
            return None;
        }
        let (renewing, cfg) = (Renewing(self.clone()), cfg.clone());
        let (tell, told) = std::sync::mpsc::channel();
        let fetch = move || {
            let fetched = renewing.0.fetched(&cfg);
            if let Err(why) = &fetched {
                tracing::warn!(
                    error = why,
                    "the identity provider's keys could not be fetched anew: those of before are taken, a day at most"
                );
            }
            drop(renewing);
            let _ = tell.send(fetched.ok());
        };
        std::thread::Builder::new().name("saltydb-keys".into()).spawn(fetch).ok()?;
        told.recv_timeout(JWKS_PATIENCE).ok().flatten()
    }

    /// Fetches the keys and keeps them, not at once again after a failure.
    fn fetched(&self, cfg: &crate::config::OAuthConfig) -> Result<jsonwebtoken::jwk::JwkSet, String> {
        // A provider that does not answer is not asked again with every
        // token sent meanwhile (each such request waited for it, on a
        // thread of its own; security L7). (A file is read every time.)
        let waited = match self.failed.lock().as_ref() {
            Some((at, why, wait)) if cfg.jwks_file.is_none() => {
                if at.elapsed() < *wait {
                    return Err(why.clone());
                }
                Some(*wait)
            }
            _ => None,
        };
        let fetched = self.fetch(cfg);
        *self.failed.lock() = fetched.as_ref().err().map(|why| {
            let wait = waited.map_or(JWKS_RETRY_FIRST, |w| (w * 2).min(JWKS_REFETCH_EVERY));
            (Instant::now(), why.clone(), wait)
        });
        let set = fetched?;
        *self.keys.write() = Some(Kept { set: set.clone(), at: epoch_ms() });
        Ok(set)
    }

    fn fetch(&self, cfg: &crate::config::OAuthConfig) -> Result<jsonwebtoken::jwk::JwkSet, String> {
        let text = if let Some(f) = &cfg.jwks_file {
            std::fs::read_to_string(f).map_err(|e| format!("cannot read {}: {e}", f.display()))?
        } else if let Some(url) = &cfg.jwks_url {
            let get = |timeout: Duration| -> Result<String, ureq::Error> {
                crate::outbound_tls::agent(timeout).get(url).call()?.body_mut().read_to_string()
            };
            // A connection that failed (refused, reset, closed before the
            // answer, no socket to be had) is tried once more within the
            // same time: a moment's trouble does not refuse the token that
            // asked. (An answer, an error status or a timeout is final.)
            let start = Instant::now();
            match get(JWKS_FETCH_TIMEOUT) {
                Err(ureq::Error::Io(_) | ureq::Error::ConnectionFailed)
                    if start.elapsed() + JWKS_FETCH_PAUSE < JWKS_FETCH_TIMEOUT / 2 =>
                {
                    std::thread::sleep(JWKS_FETCH_PAUSE);
                    get(JWKS_FETCH_TIMEOUT - start.elapsed())
                }
                first => first,
            }
            .map_err(|e| e.to_string())?
        } else {
            return Err("OAuth needs JwksUrl or JwksFile".into());
        };
        serde_json::from_str(&text).map_err(|e| format!("invalid JWKS: {e}"))
    }
}

pub enum Outcome {
    /// (`means`: what the request, or the session of its cookie, signed in
    /// with, as it was when the request was let in. Asked of the session
    /// later, nobody acted as the user once it was closed.)
    Allowed {
        identity: Identity,
        means: Means,
        new_session: Option<String>,
    },
    Denied(Reply),
}

fn unauthorized(mode: SecurityMode) -> Reply {
    let mut r = Reply::new(401, Body::Empty);
    let challenge = match mode {
        SecurityMode::OAuth => "Bearer",
        SecurityMode::Mixed => "Basic realm=\"SalTyDB\", Bearer",
        _ => "Basic realm=\"SalTyDB\"",
    };
    r.headers.push(("WWW-Authenticate", challenge.to_string()));
    r
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.to_string())
}

/// Authenticates a request against a database.
pub fn authenticate(
    db: &Arc<Database>,
    sessions: &Sessions,
    jwks: &Arc<Jwks>,
    headers: &HeaderMap,
    peer: Option<std::net::IpAddr>,
) -> Outcome {
    let cfg = crate::config::security(db);
    if cfg.mode == SecurityMode::None {
        return Outcome::Allowed { identity: Identity::system(), means: Means::default(), new_session: None };
    }
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::trim).unwrap_or("");
    if auth.is_empty() {
        // (A session ends with what it was opened by: see `Means::lasts`.)
        let open = |id: String| sessions.let_in(&id, db);
        if let Some((identity, Some(means))) = sessions.id_of(headers).and_then(open) {
            return Outcome::Allowed { identity, means, new_session: None };
        }
        return Outcome::Denied(unauthorized(cfg.mode));
    }
    let (scheme, value) = auth.split_once(' ').unwrap_or((auth, ""));
    let value = value.trim();
    // How and from where, for the audit log (security R3).
    let from = peer.map_or_else(|| "an unknown address".to_string(), |p| p.to_string());
    let how = match scheme.to_ascii_lowercase().as_str() {
        "bearer" if value.starts_with(API_TOKEN_PREFIX) => "an application token",
        "basic" => "a password",
        "bearer" => "an identity provider's token",
        _ => "an unknown scheme",
    };
    // (A token is sent with every request: its requests share a session.)
    let mut stateless = false;
    let signed_in = match scheme.to_ascii_lowercase().as_str() {
        // Application tokens sign in whatever the mode (there is security).
        "bearer" if value.starts_with(API_TOKEN_PREFIX) => {
            stateless = true;
            api_token(db, value)
        }
        "basic" if matches!(cfg.mode, SecurityMode::Basic | SecurityMode::Mixed) => basic(db, value, peer),
        "bearer" if matches!(cfg.mode, SecurityMode::OAuth | SecurityMode::Mixed) => {
            stateless = true;
            bearer(db, jwks, value)
        }
        _ => None,
    };
    // An administrator acting as another user: the request, and the session
    // it opens, are that user's. (Read with credentials only: a session's
    // requests keep the session's user.)
    let signed_in = match signed_in {
        Some((caller, means)) => match impersonate(db, &caller, headers) {
            // (Who names themselves acts as nobody.)
            Ok(Some(user)) if user.user != caller.user => Some((user, Means { acting: true, ..means })),
            Ok(_) => Some((caller, means)),
            Err(reply) => {
                if reply.status == 403 {
                    let target = headers.get(crate::compat::IMPERSONATE_HEADER).and_then(|v| v.to_str().ok());
                    audit_refusal(db, &caller.user, None, "act as", target.unwrap_or_default().trim());
                }
                return Outcome::Denied(reply);
            }
        },
        None => None,
    };
    match signed_in {
        Some((identity, means)) => {
            // The password a session opened now knows its user by: the one
            // just checked, or that of the user acted as.
            let password = match means.acting().is_some() {
                true => password_print(&db.model(), &identity.user),
                false => means.password,
            };
            // Reuse the client's session when it is still valid, and was
            // opened by what the request signs in with. (One that has ended
            // is not opened again: whoever else has its cookie would go on
            // in it.)
            let session =
                sessions.id_of(headers).filter(|id| sessions.means_of(id).is_some_and(|m| means.those_of(&m)));
            let (new_session, opened) = match session.and_then(|id| sessions.get(&id).map(|i| (id, i))) {
                Some((id, existing)) if existing == identity && sessions.is_of(&id, password) => {
                    sessions.proved(&id);
                    (None, false)
                }
                _ if stateless => {
                    // Keyed by the credential and who it acts as (an
                    // administrator's token acts as several users).
                    let key = format!("{}\n{}", token_hash(value), identity.user.to_lowercase());
                    let (token, opened) = sessions.for_credential(&key, &identity, password, &means);
                    if opened {
                        sessions.pin(&token, password);
                        sessions.name_client(&token, headers);
                    }
                    (Some(token), opened)
                }
                _ => {
                    let token = sessions.create(identity.clone());
                    sessions.pin(&token, password);
                    sessions.name_client(&token, headers);
                    (Some(token), true)
                }
            };
            let means = match new_session.clone().or_else(|| sessions.id_of(headers)) {
                Some(session) => sessions.signed_in_by(&session, means),
                None => means,
            };
            // A sign-in is a new session (a session's later requests, and a
            // token's, are not sign-ins of their own).
            // (By the administrator's credential, where one acts as the user.)
            let by = means.acting();
            let how = saltydb_core::audit::said_by(format!("Signed in with {how} from {from}"), &identity.user, by);
            if opened && first_sign_in_lately(db, &identity.user, &how) {
                db.audit_event(&identity.user, "User", &identity.user, how);
            }
            Outcome::Allowed { identity, means, new_session }
        }
        None => {
            // (The name asked for, as given: it may be no user's.)
            let claimed = match scheme.to_ascii_lowercase().as_str() {
                "basic" => base64::engine::general_purpose::STANDARD
                    .decode(value)
                    .ok()
                    .and_then(|d| String::from_utf8(d).ok())
                    .and_then(|t| t.split_once(':').map(|(u, _)| u.chars().take(128).collect::<String>()))
                    .unwrap_or_default(),
                _ => String::new(),
            };
            // (By the database's folder: two databases of one name are not one.)
            let place = db.config().storage.data_directory.to_string_lossy().into_owned();
            let (written, before) = REFUSALS.lock().refused(&place, &from, Instant::now());
            for (from, more) in before {
                db.audit_event(
                    "",
                    "User",
                    "",
                    format!("{more} more sign-ins refused from {from}, not written one by one"),
                );
            }
            if written {
                db.audit_event(&claimed, "User", &claimed, format!("Sign-in refused ({how}) from {from}"));
            }
            Outcome::Denied(unauthorized(cfg.mode))
        }
    }
}

/// Who a caller of another database's request is in `target` (cross-database
/// MDX and cellset write-back): the user of the same name with the target's
/// group memberships. `None` when the user does not exist there, or when the
/// caller was not authenticated (a database without security) but the target
/// has security.
///
/// A name is the same user in two databases only where the target says so
/// (`Security.TrustUsersOf` names the caller's database): each database
/// has its own users, passwords and identity provider, and whoever may sign
/// in as (or create) a name in one would otherwise be that name in every
/// other, its administrator included (security H5).
pub fn identity_in(
    caller_mode: SecurityMode,
    caller_database: &str,
    caller: &Identity,
    target: &Database,
) -> Option<Identity> {
    let security = crate::config::security(target);
    if security.mode == SecurityMode::None {
        return Some(Identity::system());
    }
    if caller_mode == SecurityMode::None {
        return None;
    }
    if !security.trust_users_of.iter().any(|d| d.eq_ignore_ascii_case(caller_database)) {
        return None;
    }
    // (Disabled there, they do not sign in there: nor by this road.)
    let model = target.model();
    let p = principal_of(&model, &caller.user)?;
    model.user(&p.user).is_none_or(|u| u.enabled).then(|| Identity::from_principal(&p))
}

/// Failed Basic logins in a row, by the database's folder and the user (by
/// their element among the users: one made later under the name begins
/// anew, as in another database of the same name).
static FAILED_LOGINS: std::sync::LazyLock<Mutex<HashMap<Account, u32>>> = std::sync::LazyLock::new(Default::default);

type Account = (String, Option<saltydb_core::ElementId>);

fn account(db: &Database, user: &str) -> Account {
    let id = db.model().control_id(saltydb_core::security::CLIENTS, user);
    (db.config().storage.data_directory.to_string_lossy().into_owned(), id)
}

/// Refused sign-ins of an address written to the audit log one by one in a
/// minute; the rest of the minute are counted, and the count written.
const REFUSALS_WRITTEN: u32 = 10;
const REFUSALS_OVER: Duration = Duration::from_secs(60);
/// Addresses whose refusals are counted apart; those past it share a count.
const REFUSING_MOST: usize = 10_000;

/// The refused sign-ins of the last minute, by database and address: a
/// refusal is written to the audit log with the name that was sent, by
/// anyone who can reach the server, so what one address has written in a
/// minute is bounded (a sender of logins grew the log by a line each, of a
/// name of its choosing, for as long as it went on).
#[derive(Default)]
struct Refusals {
    by: HashMap<(String, String), Refused>,
    swept: Option<Instant>,
}

struct Refused {
    since: Instant,
    written: u32,
    more: u64,
}

static REFUSALS: std::sync::LazyLock<Mutex<Refusals>> = std::sync::LazyLock::new(Default::default);

impl Refusals {
    /// Notes a refused sign-in from `from` in the database kept at `place`:
    /// whether it is written to the audit log, and the counts to write of
    /// this database's refusals that were not, minutes that are over (an
    /// address, how many).
    fn refused(&mut self, place: &str, from: &str, now: Instant) -> (bool, Vec<(String, u64)>) {
        let over = |r: &Refused| now.duration_since(r.since) >= REFUSALS_OVER;
        let mut before = Vec::new();
        // (Once a minute: the counts of addresses that sent nothing since.)
        if self.swept.is_none_or(|at| now.duration_since(at) >= REFUSALS_OVER) {
            self.swept = Some(now);
            self.by.retain(|(of, from), r| {
                if !over(r) {
                    return true;
                }
                if r.more > 0 && of == place {
                    before.push((from.clone(), r.more));
                }
                // (Another database's count waits for its next refusal.)
                r.more > 0 && of != place
            });
        }
        let mut key = (place.to_string(), from.to_string());
        if self.by.len() >= REFUSING_MOST && !self.by.contains_key(&key) {
            key.1 = "other addresses".to_string();
        }
        let r = self.by.entry(key).or_insert(Refused { since: now, written: 0, more: 0 });
        if over(r) {
            if r.more > 0 {
                before.push((from.to_string(), r.more));
            }
            *r = Refused { since: now, written: 0, more: 0 };
        }
        let written = r.written < REFUSALS_WRITTEN;
        if written {
            r.written += 1;
        } else {
            r.more += 1;
        }
        (written, before)
    }
}

/// Requests refused for their user's rights, by database and user: written
/// to the audit log as sign-ins refused are, ten a minute by one user one
/// by one and the rest counted (a client that asks again and again for
/// what it may not have would otherwise grow the log a line a request).
static DENIALS: std::sync::LazyLock<Mutex<Refusals>> = std::sync::LazyLock::new(Default::default);

/// Writes a refused request (`403`) to the audit log: who, what was asked
/// (the method and the path, or what was asked for otherwise) and of what.
/// `by`: the administrator who acts as the user, if one does.
pub fn audit_refusal(db: &Database, user: &str, by: Option<&str>, method: &str, path: &str) {
    // (Its length is the sender's choice: a header, or an address in a batch.)
    const SHOWN: usize = 1000;
    let place = db.config().storage.data_directory.to_string_lossy().into_owned();
    let (written, before) = DENIALS.lock().refused(&place, NameKey::new(user).as_str(), Instant::now());
    for (who, more) in before {
        db.audit_event(&who, "Request", "", format!("{more} more requests of {who} refused, not written one by one"));
    }
    if written {
        let path = path.trim_start_matches('/');
        let path = match path.char_indices().nth(SHOWN) {
            Some((end, _)) => &format!("{}...", &path[..end]),
            None => path,
        };
        let said = saltydb_core::audit::said_by(format!("Refused: {method} {path}"), user, by);
        db.audit_event(user, "Request", path, said);
    }
}

/// Whether a sign-in is the first of its user, from its address, by its
/// means, in five minutes. A client that sends its password with every
/// request and keeps no cookie opens a session each time: each was a line
/// of the audit log (a thousand requests a second, 13 GB a day).
fn first_sign_in_lately(db: &Database, user: &str, how: &str) -> bool {
    type Key = (String, NameKey, String);
    static RECENT: std::sync::LazyLock<Mutex<HashMap<Key, Instant>>> = std::sync::LazyLock::new(Default::default);
    const AGAIN_AFTER: Duration = Duration::from_secs(300);
    let now = Instant::now();
    // (By the database's folder: two databases of one name are not one.)
    let place = db.config().storage.data_directory.to_string_lossy().into_owned();
    let key = (place, NameKey::new(user), how.to_string());
    let mut recent = RECENT.lock();
    if recent.len() > 10_000 {
        recent.retain(|_, at| now.duration_since(*at) < AGAIN_AFTER);
    }
    match recent.get(&key) {
        Some(at) if now.duration_since(*at) < AGAIN_AFTER => false,
        _ => {
            recent.insert(key, now);
            true
        }
    }
}

/// Counts a failed login; past `Security.MaximumLoginAttempts` the account
/// is disabled (an administrator enables it again).
fn failed_login(db: &Arc<Database>, user: &str, max: u32) {
    if max == 0 {
        return;
    }
    let account = account(db, user);
    let n = {
        let mut fails = FAILED_LOGINS.lock();
        let n = fails.entry(account.clone()).or_insert(0);
        *n += 1;
        *n
    };
    if n >= max {
        // (Never the last administrator: nobody could enable it again, and
        // anybody who knows its name could have it disabled.)
        if only_administrator(&db.model(), user) {
            tracing::warn!(
                database = db.name(),
                user,
                attempts = n,
                "failed logins of the only administrator: not disabled"
            );
            FAILED_LOGINS.lock().remove(&account);
            return;
        }
        match db.execute(vec![Op::UpdateUser {
            name: user.to_string(),
            friendly_name: None,
            password_hash: None,
            enabled: Some(false),
            earlier_kept: 0,
        }]) {
            Ok(_) => {
                tracing::warn!(database = db.name(), user, attempts = n, "account disabled after failed logins");
                db.audit_event(user, "User", user, format!("Disabled after {n} failed sign-ins"));
                FAILED_LOGINS.lock().remove(&account);
            }
            Err(e) => {
                tracing::error!(
                    database = db.name(),
                    user,
                    attempts = n,
                    error = %e,
                    "could not disable account after failed logins"
                );
            }
        }
    }
}

/// A password given as the user's current one by a request already signed
/// in: whether it is, a wrong one counted as a wrong sign-in is. It holds
/// off the next (`false` unseen meanwhile, as a sign-in is refused), and
/// is one of those `Security.MaximumLoginAttempts` counts, which `count`
/// is given to do (it may write the model, and the request may hold its
/// lock).
///
/// An administrator acting as the user (`acting`) is held off for
/// themselves and counted towards nobody's account: they do not shut the
/// user out by it.
pub fn gives_current(
    db: &Database,
    user: &saltydb_core::security::UserInfo,
    password: &str,
    peer: Option<std::net::IpAddr>,
    acting: Option<&str>,
    count: impl FnOnce(),
) -> bool {
    // (Nothing to guess of a user without one.)
    let Some(hash) = user.password_hash.as_deref() else { return false };
    let who = match acting {
        Some(by) => guesser(db, &format!("{by}\n{}", user.name), peer),
        None => guesser(db, &user.name, peer),
    };
    if held_off(&who, user.enabled) {
        return false;
    }
    if verify_password(hash, password) {
        GUESSES.lock().remove(&who);
        if acting.is_none() {
            FAILED_LOGINS.lock().remove(&account(db, &user.name));
        }
        return true;
    }
    guessed_wrong(who, false);
    if acting.is_none() {
        count();
    }
    false
}

/// Counts a wrong password given for a user by a request signed in as them
/// (see `gives_current`).
pub fn wrong_current(db: &Arc<Database>, user: &str) {
    failed_login(db, user, crate::config::security(db).maximum_login_attempts);
}

fn basic(db: &Arc<Database>, value: &str, peer: Option<std::net::IpAddr>) -> Option<(Identity, Means)> {
    let decoded = base64::engine::general_purpose::STANDARD.decode(value).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (user, password) = text.split_once(':')?;
    let cfg = crate::config::security(db);
    let model = db.model();
    let who = guesser(db, user, peer);
    if held_off(&who, model.user(user).is_some_and(|u| u.enabled)) {
        return None;
    }
    let verified = match model.user(user) {
        Some(u) => {
            if !u.enabled {
                spend_a_check(password);
                // (Held off as any name is: one never held off was a
                // disabled user's.)
                guessed_wrong(who, true);
                return None;
            }
            let verified = match u.password_hash.as_deref() {
                Some(h) => verify_password(h, password),
                None => {
                    spend_a_check(password);
                    false
                }
            };
            if !verified {
                guessed_wrong(who.clone(), false);
                failed_login(db, &u.name, cfg.maximum_login_attempts);
                if !db.model().user(&u.name).is_some_and(|u| u.enabled) {
                    // (Disabled by it: enabled again, they begin anew.)
                    GUESSES.lock().entry(who).and_modify(|g| g.disabled = true);
                }
                return None;
            }
            GUESSES.lock().remove(&who);
            FAILED_LOGINS.lock().remove(&account(db, &u.name));
            let from = peer.map_or_else(|| "an unknown address".to_string(), |p| p.to_string());
            if !may_sign_in(db, u, Some(&from)) {
                return None;
            }
            password_print(&model, &u.name)
        }
        // First login of the configured administrator creates it: while
        // the database has no administrator. (The configured password made
        // one again whenever that user was not there, for the life of the
        // installation: after the administrator was renamed or replaced,
        // whoever read the configuration file was one.)
        // (Never with an empty password: anyone would be the administrator
        // until the first one signed in.)
        None if user.eq_ignore_ascii_case(&cfg.admin_user)
            && is_first_password(cfg, password)
            && !any_administrator(&model) =>
        {
            let ops = vec![Op::CreateUser {
                name: cfg.admin_user.clone(),
                friendly_name: None,
                password_hash: Some(hash_password(password)),
                enabled: true,
            }];
            if db.execute(ops).is_ok() {
                let _ =
                    db.execute(vec![Op::SetUserGroups { user: cfg.admin_user.clone(), groups: vec![ADMIN.into()] }]);
            }
            password_print(&db.model(), user)
        }
        None => {
            spend_a_check(password);
            guessed_wrong(who, true);
            return None;
        }
    };
    let model = db.model();
    let identity = principal_of(&model, user).map(|p| Identity::from_principal(&p))?;
    let means = Means::of_password(&identity.user, verified);
    Some((identity, means))
}

/// A claim of a token by the name the configuration gives it: the claim of
/// that name, or, where there is none, the one a path of names separated by
/// dots leads to (`realm_access.roles`: the roles inside the claim
/// `realm_access`). The whole name first: a provider's own claims may be
/// named by an address, which has dots of its own.
fn claim<'c>(claims: &'c Value, name: &str) -> Option<&'c Value> {
    if let Some(v) = claims.get(name) {
        return Some(v);
    }
    if !name.contains('.') {
        return None;
    }
    name.split('.').try_fold(claims, |at, part| at.get(part))
}

/// How long after its end a token is still taken, in seconds (clocks
/// differ between machines).
const TOKEN_LEEWAY: u64 = 60;

/// A user with their groups of the database and those of `groups`, the
/// ones their provider's token names, that exist here (`administers`: the
/// administrator groups among them).
fn principal_with(model: &saltydb_core::Model, user: &str, groups: &[String], administers: bool) -> Option<Principal> {
    use saltydb_core::security::{group_named, is_builtin_group};
    let mut principal = principal_of(model, user)?;
    let mut given = Vec::new();
    for g in groups {
        // (A group given as a path, `/name`, as some providers give theirs:
        // by its name. By an alias none is found: see `group_named`.)
        let found = group_named(model, g).or_else(|| group_named(model, g.strip_prefix('/')?));
        let Some(name) = found.filter(|n| administers || !is_builtin_group(n)) else { continue };
        if !principal.in_group(name) {
            principal.groups.push(name.to_string());
            given.push(name.to_string());
        }
    }
    if given.is_empty() {
        return Some(principal);
    }
    // (Made anew, as what a member of a group may is worked out then. The
    // configured administrator is one already.)
    let admin = principal.admin || principal.in_group(ADMIN);
    let mut principal = Principal::new(principal.user, principal.groups, admin);
    principal.given = given;
    Some(principal)
}

fn bearer(db: &Arc<Database>, jwks: &Arc<Jwks>, token: &str) -> Option<(Identity, Means)> {
    let cfg = crate::config::security(db).oauth.clone()?;
    crate::jwt::install();
    let header = jsonwebtoken::decode_header(token).ok()?;
    // Signed as this server takes tokens to be signed, not as the token
    // says it may be; never with a shared secret (security M9).
    use jsonwebtoken::Algorithm::{HS256, HS384, HS512};
    let algorithm = format!("{:?}", header.alg);
    if matches!(header.alg, HS256 | HS384 | HS512) || !cfg.algorithms.iter().any(|a| a.eq_ignore_ascii_case(&algorithm))
    {
        return None;
    }
    // (Checked at start too: a token is this provider's, for this server,
    // by these two.)
    if cfg.issuer.is_empty() || cfg.audience.is_empty() {
        return None;
    }
    let find = |set: &jsonwebtoken::jwk::JwkSet| -> Option<jsonwebtoken::DecodingKey> {
        let jwk = match &header.kid {
            Some(kid) => set.find(kid)?,
            // Without a key's name, the set's only key: of several, none
            // is the one meant.
            None if set.keys.len() == 1 => set.keys.first()?,
            None => return None,
        };
        if matches!(jwk.algorithm, jsonwebtoken::jwk::AlgorithmParameters::OctetKey(_)) {
            return None;
        }
        jsonwebtoken::DecodingKey::from_jwk(jwk).ok()
    };
    let key = match jwks.load(&cfg, false).ok().and_then(|s| find(&s)) {
        Some(k) => k,
        // Keys rotate: refetch once for an unknown key id.
        None => find(&jwks.load(&cfg, true).ok()?)?,
    };
    let mut validation = jsonwebtoken::Validation::new(header.alg);
    validation.set_issuer(&[cfg.issuer.as_str()]);
    // (One that names no issuer was taken for this one's.)
    validation.set_required_spec_claims(&["exp", "iss"]);
    validation.leeway = TOKEN_LEEWAY;
    // (A token that is not valid yet is not taken before its time.)
    validation.validate_nbf = true;
    // (The audience is looked at below: a token may name it another way.)
    validation.validate_aud = false;
    let data = jsonwebtoken::decode::<Value>(token, &key, &validation).ok()?;
    let claims = data.claims;
    // For this server: its audience is the token's, or one of the token's
    // several. A token with no audience at all (the access tokens of a
    // provider that names the client they were issued to instead) is for
    // here when that client is the audience configured.
    let for_here = match claims.get("aud") {
        Some(Value::String(a)) => *a == cfg.audience,
        Some(Value::Array(several)) => several.iter().any(|a| a.as_str() == Some(cfg.audience.as_str())),
        Some(_) => false,
        None => claims.get("client_id").and_then(Value::as_str) == Some(cfg.audience.as_str()),
    };
    if !for_here {
        return None;
    }
    let user = claim(&claims, &cfg.username_claim)
        .and_then(Value::as_str)
        .or_else(|| claims.get("sub").and_then(Value::as_str))
        .filter(|u| !u.is_empty())?
        .to_string();
    let token_groups: Vec<String> = match claim(&claims, &cfg.groups_claim) {
        Some(Value::Array(a)) => a.iter().filter_map(|g| g.as_str().map(String::from)).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    };
    let model = db.model();
    // A user with a password is this database's own: a provider's account
    // of the same name is somebody else (the administrator's, for one).
    if model.user(&user).is_some_and(|u| u.password_hash.is_some()) {
        return None;
    }
    if model.user(&user).is_none() {
        // The configured administrator (`Security.AdminUser`) is one
        // whatever its groups: never made by a provider's token (whoever
        // named an account so at the provider were the administrator).
        if !cfg.auto_create_users || model.is_admin_user(&user) {
            return None;
        }
        let _ = db.execute(vec![Op::CreateUser {
            name: user.clone(),
            friendly_name: None,
            password_hash: None,
            enabled: true,
        }]);
    }
    let model = db.model();
    match model.user(&user) {
        Some(u) if !u.enabled => return None,
        // (The provider's own rules decide whether its account may sign
        // in; the use is noted.)
        Some(u) => note_sign_in(db, u),
        None => {}
    }
    // The reference server groups from }ClientGroups plus the token's groups that exist.
    let administers = cfg.administrator_groups_from_token;
    let principal = principal_with(&model, &user, &token_groups, administers)?;
    let means = Means {
        until: Some(claims.get("exp").and_then(Value::as_f64).map_or(0, |end| end as u64)),
        groups: token_groups.into(),
        administers,
        ..Means::of_password(&principal.user, password_print(&model, &principal.user))
    };
    Some((Identity::from_principal(&principal), means))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A password hashed here verifies with itself and with nothing else,
    /// reads as a password hash, and each hash has its own salt.
    #[test]
    fn a_password_hashed_verifies_with_itself_alone() {
        let h = hash_password("Tide-Pool 7");
        assert!(h.starts_with("$argon2id$") && is_password_hash(&h), "{h}");
        assert!(verify_password(&h, "Tide-Pool 7"));
        assert!(!verify_password(&h, "Tide-Pool 8") && !verify_password(&h, ""));
        assert!(!verify_password("not a hash", "Tide-Pool 7") && !is_password_hash("plain text"));
        assert_ne!(h, hash_password("Tide-Pool 7"), "the same salt twice");
    }

    /// The table of guessers, full, lets go of those that guessed longest
    /// ago and keeps the rest: a hold in force stays. (All went before.)
    #[test]
    fn a_full_table_of_guessers_keeps_the_holds_in_force() {
        let now = std::time::Instant::now();
        let ago = |secs: u64| now.checked_sub(Duration::from_secs(secs)).unwrap();
        let who = |n: usize| -> Guesser { ("db".into(), format!("user{n}"), None) };
        let mut all = std::collections::HashMap::new();
        // Names tried once each, the first the longest ago; one account
        // guessed at twelve times (held off for 128 s) 100 s ago, older
        // than any of them.
        for n in 0..99 {
            all.insert(who(n), Guesses { wrong: 1, last: ago(90 - n as u64 / 2), disabled: false });
        }
        all.insert(who(1000), Guesses { wrong: 12, last: ago(100), disabled: false });
        make_room(&mut all, 100);
        assert!((85..=91).contains(&all.len()), "{}", all.len());
        assert!(all.contains_key(&who(1000)), "the hold in force was let go");
        assert!(!all.contains_key(&who(0)) && all.contains_key(&who(98)));
        // Room is made even where every guesser is held off.
        let mut held: std::collections::HashMap<Guesser, Guesses> =
            (0..50).map(|n| (who(n), Guesses { wrong: 14, last: ago(n as u64), disabled: false })).collect();
        make_room(&mut held, 50);
        assert!(held.len() < 50 && held.contains_key(&who(0)), "{}", held.len());
        // Below the most, nothing goes.
        make_room(&mut held, 50);
        make_room(&mut all, 100);
        assert!(all.len() >= 85);
    }

    /// Refused sign-ins of one address are written one by one up to ten a
    /// minute; the rest are counted, and the count is written with the
    /// first refusal after the minute (from that address or another).
    #[test]
    fn refused_sign_ins_of_a_minute_are_written_up_to_ten() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut r = Refusals::default();
        let mut written = 0;
        for n in 0..500 {
            let (w, before) = r.refused("db", "10.0.0.1", at(n / 10));
            assert!(before.is_empty());
            written += usize::from(w);
        }
        assert_eq!(written, 10);
        // Another address, and another database, are written meanwhile.
        assert_eq!(r.refused("db", "10.0.0.2", at(50)), (true, vec![]));
        assert_eq!(r.refused("other", "10.0.0.1", at(50)), (true, vec![]));
        // After the minute: the count, and the refusal itself.
        assert_eq!(r.refused("db", "10.0.0.1", at(61)), (true, vec![("10.0.0.1".to_string(), 490)]));
        // The count of an address that sends nothing more is written with
        // another's refusal.
        for _ in 0..30 {
            r.refused("db", "10.0.0.3", at(62));
        }
        assert_eq!(r.refused("db", "10.0.0.2", at(200)), (true, vec![("10.0.0.3".to_string(), 20)]));
        assert!(r.by.len() <= 2, "{}", r.by.len());
    }

    #[test]
    fn wrong_passwords_hold_their_sender_off_for_longer_each_time() {
        let secs = |n| hold_after(n).as_secs();
        assert_eq!([secs(0), secs(4), secs(5), secs(6), secs(9)], [0, 0, 1, 2, 16]);
        assert_eq!((secs(14), secs(1000), secs(u32::MAX)), (300, 300, 300));
    }

    #[test]
    fn a_token_for_ages_does_not_expire_at_once() {
        let (_, t) = new_api_token("forever", Some(1e300));
        assert_eq!(t.expires_ms, Some(u64::MAX));
        let (_, t) = new_api_token("week", Some(7.0));
        assert!(t.expires_ms.unwrap() > t.created_ms);
    }

    fn sessions(timeout: Duration) -> Sessions {
        let mut s = Sessions::new(1);
        s.timeout = timeout;
        s
    }

    fn user(name: &str) -> Identity {
        Identity { user: name.into(), groups: Vec::new(), admin: false, given: Vec::new() }
    }

    #[test]
    fn texts_are_compared_whole() {
        assert!(same_text("", ""));
        assert!(same_text("s3cret", "s3cret"));
        for (a, b) in [("s3cret", "s3creT"), ("s3cret", "s3cre"), ("", "x"), ("x", ""), ("abc", "abd\0")] {
            assert!(!same_text(a, b), "{a:?} {b:?}");
        }
    }

    /// A session whose cookie never comes back (a client that sends its
    /// password with every request) is gone after a minute, not the idle
    /// timeout; one whose cookie came back stays (memory audit 22).
    #[test]
    fn a_session_whose_cookie_never_came_back_is_let_go_soon() {
        let s = sessions(Duration::from_secs(3600));
        let once = s.create(user("kim"));
        let kept = s.create(user("kim"));
        assert_eq!(s.get(&kept), Some(user("kim")));
        let later = Instant::now() + UNCONFIRMED_IDLE + Duration::from_secs(1);
        s.open.lock().sweep(s.timeout, s.lifetime, later, true);
        let open = s.open.lock();
        assert!(!open.map.contains_key(&s.decode(&once).unwrap().0));
        assert!(open.map.contains_key(&s.decode(&kept).unwrap().0));
        assert!(open.unconfirmed.is_empty());
    }

    /// A session kept busy ends at its lifetime (`Security.SessionMaxHours`):
    /// refused when it is looked up, swept out, and a credential sent with
    /// every request gets a new one.
    #[test]
    fn a_busy_session_ends_at_its_lifetime() {
        let mut s = sessions(Duration::from_secs(3600));
        s.lifetime = Some(Duration::from_millis(150));
        let token = s.create(user("kim"));
        let (by_key, new) = s.for_credential("key", &user("kim"), 0, &Means::default());
        assert!(new);
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(40));
            assert!(s.get(&token).is_some(), "in use, within its lifetime");
            assert_eq!(s.for_credential("key", &user("kim"), 0, &Means::default()), (by_key.clone(), false));
        }
        std::thread::sleep(Duration::from_millis(120));
        assert!(s.get(&token).is_none(), "past its lifetime, however busy");
        let (again, new) = s.for_credential("key", &user("kim"), 0, &Means::default());
        assert!(new && again != by_key);
        let later = Instant::now() + Duration::from_secs(1);
        s.open.lock().sweep(s.timeout, s.lifetime, later, true);
        let open = s.open.lock();
        assert!(open.map.is_empty() && open.opened.is_empty() && open.by_credential.is_empty());
        // Without a lifetime, as long as it is used.
        drop(open);
        assert!(Sessions::new(60).with_lifetime(0).lifetime.is_none());
        assert_eq!(Sessions::new(60).with_lifetime(8).lifetime, Some(Duration::from_secs(8 * 3600)));
    }

    #[test]
    fn an_idle_session_ends_though_not_swept_yet() {
        let s = sessions(Duration::from_millis(40));
        let token = s.create(user("kim"));
        assert_eq!(s.get(&token), Some(user("kim")));
        std::thread::sleep(Duration::from_millis(60));
        // (The sweep ran at the lookup above, less than its interval ago.)
        assert!(s.open.lock().map.len() == 1 && s.get(&token).is_none());
        assert!(s.open.lock().map.is_empty(), "the lookup took it out");
        assert!(s.get("not.a.token").is_none());
    }

    /// A session's user gave their credentials when it was opened, and again
    /// with each request that sends them; a request with the cookie alone
    /// does not (`Security.ReauthMinutes`).
    #[test]
    fn credentials_given_again_are_noted_and_a_cookie_is_not_them() {
        let s = sessions(Duration::from_secs(60));
        let minute = Duration::from_secs(60);
        let token = s.create(user("ann"));
        assert!(s.proved_within(&token, minute));
        s.age_proofs(Duration::from_secs(120));
        assert!(!s.proved_within(&token, minute));
        // The cookie alone: still the session, not a proof.
        assert!(s.get(&token).is_some());
        assert!(!s.proved_within(&token, minute));
        s.proved(&token);
        assert!(s.proved_within(&token, minute));
        // A credential sent with every request proves itself each time.
        let (t, _) = s.for_credential("k", &user("bo"), 0, &Means::default());
        s.age_proofs(Duration::from_secs(120));
        assert!(!s.proved_within(&t, minute));
        let (again, opened) = s.for_credential("k", &user("bo"), 0, &Means::default());
        assert!(!opened && again == t);
        assert!(s.proved_within(&t, minute));
        assert!(!s.proved_within("not a token", minute));
    }

    #[test]
    fn a_session_in_use_stays() {
        let s = sessions(Duration::from_millis(150));
        let token = s.create(user("kim"));
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(60));
            assert!(s.get(&token).is_some());
        }
        assert!(s.is_active("KIM") && !s.is_active("lee"));
        s.close(&token);
        assert!(s.get(&token).is_none() && !s.is_active("kim"));
    }

    #[test]
    fn a_credential_sent_with_every_request_has_one_session() {
        let s = sessions(Duration::from_millis(80));
        let (first, opened) = s.for_credential("a", &user("kim"), 0, &Means::default());
        assert!(opened);
        assert_eq!(s.for_credential("a", &user("kim"), 0, &Means::default()), (first.clone(), false));
        // Another credential, or the same acting as someone else, is another.
        assert!(s.for_credential("b", &user("kim"), 0, &Means::default()).1);
        let (other, opened) = s.for_credential("a", &user("lee"), 0, &Means::default());
        assert!(opened && other != first);
        assert_eq!(s.list().len(), 3);
        // The session is the identity as it is now.
        let mut grown = user("lee");
        grown.groups.push("tide-watchers".into());
        assert_eq!(s.for_credential("a", &grown, 0, &Means::default()), (other.clone(), false));
        assert_eq!(s.get(&other), Some(grown));
        // Idle past its time: a new one, and the sweep forgets the old.
        std::thread::sleep(Duration::from_millis(100));
        let (again, opened) = s.for_credential("b", &user("kim"), 0, &Means::default());
        assert!(opened && s.get(&again).is_some());
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.open.lock().by_credential.len(), 1);
        // Closed by an administrator: the next request opens another.
        let number = s.number(&again).unwrap();
        assert!(s.close_number(number) && s.get(&again).is_none());
        assert!(s.for_credential("b", &user("kim"), 0, &Means::default()).1);
    }

    #[test]
    fn a_session_token_of_another_server_is_not_one() {
        let (a, b) = (sessions(Duration::from_secs(60)), sessions(Duration::from_secs(60)));
        let token = a.create(user("kim"));
        // Same number, another key.
        b.create(user("kim"));
        assert!(a.get(&token).is_some() && b.get(&token).is_none() && b.number(&token).is_none());
    }

    #[test]
    fn keys_are_fetched_again_for_an_unknown_key_but_not_at_every_token() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("keys.json");
        let set = |kid: &str| format!(r#"{{"keys":[{{"kty":"oct","kid":"{kid}","k":"c2VjcmV0"}}]}}"#);
        let cfg = crate::config::OAuthConfig { jwks_file: Some(file.clone()), ..Default::default() };
        let jwks = Arc::new(Jwks::default());
        assert!(jwks.load(&cfg, false).is_err(), "no file yet");
        std::fs::write(&file, set("one")).unwrap();
        assert!(jwks.load(&cfg, false).unwrap().find("one").is_some());
        std::fs::write(&file, set("two")).unwrap();
        assert!(jwks.load(&cfg, false).unwrap().find("two").is_none(), "kept until a token names an unknown key");
        assert!(jwks.load(&cfg, true).unwrap().find("two").is_some());
        std::fs::write(&file, set("three")).unwrap();
        assert!(jwks.load(&cfg, true).unwrap().find("three").is_none(), "fetched a moment ago");
        *jwks.refetched.lock() = Instant::now().checked_sub(JWKS_REFETCH_EVERY);
        assert!(jwks.load(&cfg, true).unwrap().find("three").is_some());
        assert!(
            Arc::new(Jwks::default()).load(&crate::config::OAuthConfig::default(), false).is_err(),
            "neither a file nor a URL"
        );
    }

    #[test]
    fn a_provider_that_does_not_answer_is_not_asked_with_every_token() {
        // (Nothing listens there: refused at once.)
        let cfg = crate::config::OAuthConfig { jwks_url: Some("http://127.0.0.1:9/keys".into()), ..Default::default() };
        let jwks = Arc::new(Jwks::default());
        let first = jwks.load(&cfg, false).unwrap_err();
        let asked = jwks.failed.lock().as_ref().map(|(at, ..)| *at).expect("the failure is kept");
        assert_eq!(jwks.load(&cfg, false).unwrap_err(), first);
        assert_eq!(jwks.failed.lock().as_ref().map(|(at, ..)| *at), Some(asked), "not asked again a moment later");
        if let Some(earlier) = Instant::now().checked_sub(JWKS_REFETCH_EVERY) {
            jwks.failed.lock().as_mut().unwrap().0 = earlier;
            assert!(jwks.load(&cfg, false).is_err());
            assert!(jwks.failed.lock().as_ref().is_some_and(|(at, ..)| *at > earlier), "asked again after a while");
        }
    }

    /// Keys are fetched anew once half a day old, whatever the tokens name: one
    /// the provider took back is taken no more. While the provider does not
    /// answer those of before are, and none a day after they were fetched.
    #[test]
    fn keys_are_fetched_anew_as_they_age() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("jwks.json");
        let cfg = crate::config::OAuthConfig { jwks_file: Some(file.clone()), ..Default::default() };
        let set = |kid: &str| format!(r#"{{"keys":[{{"kty":"oct","kid":"{kid}","k":"c2VjcmV0"}}]}}"#);
        let jwks = Arc::new(Jwks::default());
        let hours = |h: u64| jwks.keys.write().as_mut().unwrap().at = epoch_ms() - h * 3_600_000 - 1;
        let has = |kid: &str| jwks.load(&cfg, false).is_ok_and(|s| s.find(kid).is_some());
        std::fs::write(&file, set("stolen")).unwrap();
        assert!(has("stolen"));
        std::fs::write(&file, set("next")).unwrap();
        hours(11);
        assert!(has("stolen"), "not fetched with every token");
        hours(12);
        assert!(!has("stolen") && has("next"), "taken back, and taken still");
        std::fs::remove_file(&file).unwrap();
        hours(23);
        assert!(has("next"), "the provider does not answer for a while");
        hours(24);
        assert!(!has("next"), "a day later nothing says that they are good");
        std::fs::write(&file, set("next")).unwrap();
        assert!(has("next"));
    }

    /// A key set's address on this machine that gives `answers` in turn to
    /// the connections made to it (`None`: closed without an answer), and
    /// the count of connections made.
    pub(super) fn provider(answers: Vec<Option<(u16, &'static str)>>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/keys", listener.local_addr().unwrap());
        let made = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = made.clone();
        std::thread::spawn(move || {
            for answer in answers {
                let Ok((mut stream, _)) = listener.accept() else { return };
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                // (The request read whole: closed at once, not reset.)
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
                if let Some((status, body)) = answer {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            }
        });
        (url, made)
    }

    pub(super) const KEYS: &str = r#"{"keys":[{"kty":"oct","kid":"one","k":"c2VjcmV0"}]}"#;

    /// A connection that fails (here closed before the answer, as a
    /// connection reset or a moment without sockets fails) is tried again
    /// at once: the token that asked is not refused for it. An answer is
    /// not asked for twice, an error status included.
    #[test]
    fn a_connection_that_fails_is_tried_once_more() {
        let (url, made) = provider(vec![None, Some((200, KEYS))]);
        let cfg = crate::config::OAuthConfig { jwks_url: Some(url), ..Default::default() };
        let jwks = Arc::new(Jwks::default());
        assert!(jwks.load(&cfg, false).unwrap().find("one").is_some());
        assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(jwks.failed.lock().is_none());

        let (url, made) = provider(vec![Some((503, "")), Some((200, KEYS))]);
        let cfg = crate::config::OAuthConfig { jwks_url: Some(url), ..Default::default() };
        assert!(Arc::new(Jwks::default()).load(&cfg, false).is_err());
        assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 1, "an answer is final");
    }

    /// After a failed fetch the provider is asked again a second later, then
    /// after twice as long with each failure, up to the half minute; the
    /// keys, once fetched, end the waiting.
    #[test]
    fn a_provider_that_failed_is_asked_again_sooner_at_first() {
        let unavailable = Some((503, ""));
        let (url, made) = provider(vec![unavailable, unavailable, unavailable, unavailable, Some((200, KEYS))]);
        let made = || made.load(std::sync::atomic::Ordering::SeqCst);
        let cfg = crate::config::OAuthConfig { jwks_url: Some(url), ..Default::default() };
        let jwks = Arc::new(Jwks::default());
        let ago = |d: Duration| Instant::now().checked_sub(d).unwrap();
        let rewind = |by: Duration| jwks.failed.lock().as_mut().unwrap().0 = ago(by);
        let wait = || jwks.failed.lock().as_ref().map(|(.., w)| *w);
        assert!(jwks.load(&cfg, false).is_err());
        assert_eq!((made(), wait()), (1, Some(JWKS_RETRY_FIRST)));
        assert!(jwks.load(&cfg, false).is_err());
        assert_eq!(made(), 1, "not asked again at once");
        rewind(JWKS_RETRY_FIRST + Duration::from_millis(100));
        assert!(jwks.load(&cfg, false).is_err());
        assert_eq!((made(), wait()), (2, Some(JWKS_RETRY_FIRST * 2)), "asked again after a second");
        rewind(JWKS_RETRY_FIRST + Duration::from_millis(100));
        assert!(jwks.load(&cfg, false).is_err());
        assert_eq!(made(), 2, "the second failure waits twice as long");
        rewind(JWKS_RETRY_FIRST * 2 + Duration::from_millis(100));
        assert!(jwks.load(&cfg, false).is_err());
        assert_eq!((made(), wait()), (3, Some(JWKS_RETRY_FIRST * 4)));
        jwks.failed.lock().as_mut().unwrap().2 = Duration::from_secs(20);
        rewind(Duration::from_secs(21));
        assert!(jwks.load(&cfg, false).is_err());
        assert_eq!((made(), wait()), (4, Some(JWKS_REFETCH_EVERY)), "no longer than the half minute");
        rewind(JWKS_REFETCH_EVERY + Duration::from_millis(100));
        assert!(jwks.load(&cfg, false).unwrap().find("one").is_some());
        assert_eq!((made(), wait()), (5, None));
    }

    #[test]
    fn application_tokens_are_kept_as_hashes() {
        let (token, kept) = new_api_token("nightly", Some(1.0));
        assert!(token.starts_with(API_TOKEN_PREFIX) && !kept.hash.contains(&token[API_TOKEN_PREFIX.len()..]));
        assert_eq!(kept.hash, token_hash(&token));
        assert!(kept.expires_ms.is_some_and(|e| e > kept.created_ms));
        let (other, never) = new_api_token("nightly", None);
        assert!(other != token && never.id != kept.id && never.expires_ms.is_none());
    }

    #[test]
    fn passwords() {
        let hash = hash_password("s3cret");
        assert!(verify_password(&hash, "s3cret") && !verify_password(&hash, "S3cret"));
        assert!(!verify_password("not a hash", "s3cret") && !verify_password("", ""));
    }

    /// Basic sign-in spends a password check
    /// (`spend_a_check`) for a disabled account and for one without a
    /// password (single sign-on), as for a wrong password of an account
    /// that has one and for a user who is not there, so the time of the
    /// answer does not tell them apart: counted, one check each.
    #[test]
    fn basic_auth_spends_hash_check_on_disabled_and_passwordless_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::config::DatabaseConfig::in_dir("auth_timing", dir.path().join("db"));
        cfg.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        cfg.security.mode = crate::config::SecurityMode::Mixed;
        cfg.security.admin_password = "initial-admin-password".into();
        let db = Arc::new(Database::open(cfg.engine()).unwrap());
        db.execute(vec![
            Op::CreateUser {
                name: "disabled_user".into(),
                friendly_name: None,
                password_hash: Some(hash_password("correct-pw-123")),
                enabled: false,
            },
            Op::CreateUser {
                name: "password_user".into(),
                friendly_name: None,
                password_hash: Some(hash_password("correct-pw-123")),
                enabled: true,
            },
            Op::CreateUser { name: "oauth_user".into(), friendly_name: None, password_hash: None, enabled: true },
        ])
        .unwrap();
        let cred = |u: &str, p: &str| base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"));
        let spent = || CHECKS_SPENT.with(|n| n.get());
        for who in ["disabled_user", "oauth_user", "password_user", "nobody_at_all"] {
            let before = spent();
            assert!(basic(&db, &cred(who, "wrong-pw"), None).is_none(), "{who} is not let in");
            assert_eq!(spent() - before, 1, "{who}: the password checks spent");
        }
    }

    /// The memberships' cube deleted and made again counts its versions from
    /// the start: at the version a session's groups were read at before, it
    /// is still another cube, and they are read again.
    #[test]
    fn memberships_made_again_are_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::config::DatabaseConfig::in_dir("again", dir.path().join("db"));
        cfg.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let db = Arc::new(Database::open(cfg.engine()).unwrap());
        let made =
            |name: &str| Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true };
        let put = |user: &str| {
            db.execute(vec![Op::SetUserGroups { user: user.into(), groups: vec![ADMIN.into()] }]).unwrap();
            db.model().cube(saltydb_core::security::CLIENT_GROUPS).unwrap().data_version()
        };
        db.execute(vec![made("ann"), made("bo")]).unwrap();
        let mut version = put("ann");
        let s = sessions(Duration::from_secs(3600));
        let session = s.create(user("ann"));
        assert!(s.current(&session, &db).unwrap().admin);
        let name = saltydb_core::security::CLIENT_GROUPS.to_string();
        let dimensions = vec![saltydb_core::security::CLIENTS.into(), saltydb_core::security::GROUPS.into()];
        db.execute(vec![Op::DeleteCube { name: name.clone() }]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        db.execute(vec![Op::CreateCube { name, dimensions }]).unwrap();
        let before = std::mem::replace(&mut version, put("bo"));
        assert_eq!(version, before, "the version alone does not tell them apart");
        assert!(!s.current(&session, &db).unwrap().admin);
    }

    /// A session's identity as `Sessions::current` worked it out before the
    /// token was read once, the sessions locked once and the sessions of
    /// credentials looked up by number: the session looked up first
    /// (`get`), the users read, then the credentials' sessions searched.
    fn current_as_before(s: &Sessions, token: &str, db: &Database) -> Option<Identity> {
        let identity = s.get(token)?;
        let (sid, _) = s.decode(token)?;
        let model = db.model();
        let Ok(clients) = model.dimension(saltydb_core::security::CLIENTS) else { return Some(identity) };
        let known = clients.lookup_default(&identity.user).is_some();
        if !known || model.user(&identity.user).is_some_and(|u| !u.enabled) {
            s.open.lock().map.remove(&sid);
            return None;
        }
        {
            let password = password_print(&model, &identity.user);
            let mut open = s.open.lock();
            match open.password_at.get(&sid) {
                Some(known) if *known != password => {
                    open.map.remove(&sid);
                    return None;
                }
                Some(_) => {}
                None => {
                    open.password_at.insert(sid, password);
                }
            }
        }
        let stamp = Stamp::of(&model)?;
        {
            let open = s.open.lock();
            if open.read_at.get(&sid).is_some_and(|read| *read == stamp) {
                return Some(identity);
            }
        }
        let fresh = Principal::for_user(&model, &identity.user).map(|p| Identity::from_principal(&p))?;
        let mut open = s.open.lock();
        if let Some((held, _)) = open.map.get_mut(&sid) {
            *held = fresh.clone();
        }
        open.read_at.insert(sid, stamp);
        Some(fresh)
    }

    /// Sessions behave as they did before `current` read the token once,
    /// locked the sessions once and looked the credentials' sessions up by
    /// number: two sets of sessions are given the same sessions and the
    /// same changes, one answered by `current`, the other as before, and
    /// every session answers alike after each change (its user's groups
    /// changed, password changed, disabled, deleted; a session closed, idle
    /// past its time, past its lifetime; a credential's session opened
    /// again, as another spelling of its user, and replaced), and the
    /// credentials' sessions by number are those the credentials hold.
    #[test]
    fn sessions_answer_as_they_did_before_one_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::config::DatabaseConfig::in_dir("sessions", dir.path().join("db"));
        cfg.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let db = Arc::new(Database::open(cfg.engine()).unwrap());
        let (first, second) = (hash_password("first-pw-1"), hash_password("second-pw-2"));
        let mut ops = vec![Op::CreateGroup { name: "Tide".into() }, Op::CreateGroup { name: "Reef".into() }];
        for name in ["ann", "bo", "cy", "dan", "eve"] {
            ops.push(Op::CreateUser {
                name: name.into(),
                friendly_name: None,
                password_hash: Some(first.clone()),
                enabled: true,
            });
        }
        ops.push(Op::SetUserGroups { user: "ann".into(), groups: vec!["Tide".into()] });
        ops.push(Op::SetUserGroups { user: "eve".into(), groups: vec!["Tide".into()] });
        db.execute(ops).unwrap();
        let who = |name: &str| Identity::from_principal(&Principal::for_user(&db.model(), name).unwrap());
        let now = sessions(Duration::from_secs(3600));
        let before = sessions(Duration::from_secs(3600));
        let mut tokens: Vec<(&str, String, String)> = Vec::new();
        let open = |name: &'static str, credential: Option<&str>, as_user: &str| {
            let identity = who(as_user);
            let (a, b) = match credential {
                Some(key) => (
                    now.for_credential(key, &identity, 0, &Means::default()).0,
                    before.for_credential(key, &identity, 0, &Means::default()).0,
                ),
                None => (now.create(identity.clone()), before.create(identity)),
            };
            (name, a, b)
        };
        tokens.push(open("ann", None, "ann"));
        tokens.push(open("ann by credential", Some("ann-key"), "ann"));
        tokens.push(open("bo", None, "bo"));
        tokens.push(open("cy", None, "cy"));
        tokens.push(open("dan", None, "dan"));
        tokens.push(open("eve by credential", Some("eve-key"), "eve"));
        tokens.push(open("eve", None, "eve"));
        let mut step = 0;
        let mut compare = |tokens: &[(&str, String, String)], what: &str| {
            step += 1;
            for (name, a, b) in tokens {
                let (x, y) = (now.current(a, &db), current_as_before(&before, b, &db));
                assert_eq!(x, y, "step {step} ({what}): session {name}");
            }
        };
        compare(&tokens, "opened");
        compare(&tokens, "asked again");
        db.execute(vec![Op::SetUserGroups { user: "ann".into(), groups: vec!["Reef".into()] }]).unwrap();
        compare(&tokens, "ann's groups changed");
        db.execute(vec![Op::SetUserGroups { user: "eve".into(), groups: Vec::new() }]).unwrap();
        compare(&tokens, "eve's groups changed");
        let password = |name: &str, hash: &str| Op::UpdateUser {
            name: name.into(),
            friendly_name: None,
            password_hash: Some(hash.into()),
            enabled: None,
            earlier_kept: 0,
        };
        db.execute(vec![password("bo", &second)]).unwrap();
        compare(&tokens, "bo's password changed");
        db.execute(vec![Op::UpdateUser {
            name: "cy".into(),
            friendly_name: None,
            password_hash: None,
            enabled: Some(false),
            earlier_kept: 0,
        }])
        .unwrap();
        compare(&tokens, "cy disabled");
        db.execute(vec![Op::DeleteUser { name: "dan".into() }]).unwrap();
        compare(&tokens, "dan deleted");
        let ann = tokens[0].clone();
        now.close(&ann.1);
        before.close(&ann.2);
        compare(&tokens, "ann's session closed");
        // The credential again: the same session, its identity as it is now.
        tokens.push(open("ann by credential again", Some("ann-key"), "ann"));
        compare(&tokens, "ann's credential again");
        // The credential acting as another spelling of its user, then as
        // another user: the second replaces its session.
        tokens.push(open("ann by credential, spelt otherwise", Some("ann-key"), "ANN"));
        compare(&tokens, "ann's credential spelt otherwise");
        tokens.push(open("eve's credential as bo", Some("eve-key"), "bo"));
        compare(&tokens, "eve's credential as bo");
        db.execute(vec![password("bo", &first)]).unwrap();
        compare(&tokens, "bo's password back");
        // Idle past its time: eve's own session.
        for s in [&now, &before] {
            let sid = |t: &str| s.decode(t).unwrap().0;
            let t = &tokens.iter().find(|t| t.0 == "eve").unwrap();
            let token = if std::ptr::eq(s, &now) { &t.1 } else { &t.2 };
            let mut o = s.open.lock();
            let at = o.map.get_mut(&sid(token)).unwrap();
            at.1 = Instant::now().checked_sub(Duration::from_secs(3601)).unwrap();
        }
        compare(&tokens, "eve idle");
        // Past its lifetime: every session.
        for s in [&now, &before] {
            let mut o = s.open.lock();
            for at in o.opened.values_mut() {
                *at = Instant::now().checked_sub(Duration::from_secs(7200)).unwrap();
            }
        }
        let (mut now, mut before) = (now, before);
        now.lifetime = Some(Duration::from_secs(3600));
        before.lifetime = Some(Duration::from_secs(3600));
        let (now, before) = (now, before);
        for (name, a, b) in &tokens {
            assert_eq!(now.current(a, &db), None, "{name} past its lifetime");
            assert_eq!(current_as_before(&before, b, &db), None, "{name} past its lifetime");
        }
    }
}
