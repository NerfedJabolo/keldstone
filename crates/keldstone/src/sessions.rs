//! Server-side sessions with signed cookie identifiers.
//!
//! Enable the `sessions` feature. Register [`Sessions`] with `App::layer`;
//! handlers read the request-scoped [`Session`] from typed extensions.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use cookie::{Cookie, CookieJar as RawCookieJar};
pub use cookie::{Key, SameSite};
use http::HeaderValue;
use http::header;
use keldstone_clock::{Clock, SystemClock};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::fields::request_cookie_jar;
use crate::{Middleware, NextHttp, RequestContext, ResponseFuture};

const DEFAULT_SESSION_COOKIE: &str = "session";
const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// A persisted session record.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    /// Session values.
    pub data: Map<String, Value>,
    /// Absolute expiration time.
    pub expires_at: SystemTime,
}

/// A session-store failure.
#[derive(Debug, Clone)]
pub struct SessionStoreError {
    message: String,
}

impl SessionStoreError {
    /// Create a store error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SessionStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SessionStoreError {}

/// A boxed session-store future.
pub type StoreFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, SessionStoreError>> + Send + 'a>>;

/// A pluggable server-side session store.
pub trait SessionStore: Send + Sync + 'static {
    /// Load one record, returning `None` when absent or expired.
    fn load<'a>(&'a self, id: &'a str) -> StoreFuture<'a, Option<SessionRecord>>;
    /// Save one record.
    fn save<'a>(&'a self, id: &'a str, record: SessionRecord) -> StoreFuture<'a, ()>;
    /// Delete one record.
    fn delete<'a>(&'a self, id: &'a str) -> StoreFuture<'a, ()>;
}

impl<T: SessionStore + ?Sized> SessionStore for Arc<T> {
    fn load<'a>(&'a self, id: &'a str) -> StoreFuture<'a, Option<SessionRecord>> {
        (**self).load(id)
    }

    fn save<'a>(&'a self, id: &'a str, record: SessionRecord) -> StoreFuture<'a, ()> {
        (**self).save(id, record)
    }

    fn delete<'a>(&'a self, id: &'a str) -> StoreFuture<'a, ()> {
        (**self).delete(id)
    }
}

/// A bounded in-memory session store.
#[derive(Clone)]
pub struct MemorySessionStore {
    sessions: Arc<Mutex<HashMap<String, StoredSession>>>,
    max_entries: usize,
    clock: Arc<dyn Clock>,
}

impl std::panic::UnwindSafe for MemorySessionStore {}
impl std::panic::RefUnwindSafe for MemorySessionStore {}

#[derive(Clone)]
struct StoredSession {
    record: SessionRecord,
    last_seen: SystemTime,
}

impl Default for MemorySessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemorySessionStore {
    /// Create a store with a default cap of 4096 sessions.
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            max_entries: 4096,
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Set the maximum number of retained sessions.
    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    /// Use an injected clock for session expiry and eviction.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

impl SessionStore for MemorySessionStore {
    fn load<'a>(&'a self, id: &'a str) -> StoreFuture<'a, Option<SessionRecord>> {
        let sessions = Arc::clone(&self.sessions);
        let clock = Arc::clone(&self.clock);
        let id = id.to_owned();
        Box::pin(async move {
            let now = clock.now();
            let mut sessions = sessions
                .lock()
                .map_err(|_| SessionStoreError::new("session store lock poisoned"))?;
            let Some(stored) = sessions.get(&id).cloned() else {
                return Ok(None);
            };
            if stored.record.expires_at <= now {
                sessions.remove(&id);
                return Ok(None);
            }
            if let Some(stored) = sessions.get_mut(&id) {
                stored.last_seen = now;
            }
            Ok(Some(stored.record))
        })
    }

    fn save<'a>(&'a self, id: &'a str, record: SessionRecord) -> StoreFuture<'a, ()> {
        let sessions = Arc::clone(&self.sessions);
        let clock = Arc::clone(&self.clock);
        let id = id.to_owned();
        let max_entries = self.max_entries;
        Box::pin(async move {
            let now = clock.now();
            let mut sessions = sessions
                .lock()
                .map_err(|_| SessionStoreError::new("session store lock poisoned"))?;
            sessions.retain(|_, stored| stored.record.expires_at > now);
            if !sessions.contains_key(&id)
                && sessions.len() >= max_entries
                && let Some(oldest) = sessions
                    .iter()
                    .min_by_key(|(_, stored)| stored.last_seen)
                    .map(|(key, _)| key.clone())
            {
                sessions.remove(&oldest);
            }
            sessions.insert(
                id,
                StoredSession {
                    record,
                    last_seen: now,
                },
            );
            Ok(())
        })
    }

    fn delete<'a>(&'a self, id: &'a str) -> StoreFuture<'a, ()> {
        let sessions = Arc::clone(&self.sessions);
        let id = id.to_owned();
        Box::pin(async move {
            let mut sessions = sessions
                .lock()
                .map_err(|_| SessionStoreError::new("session store lock poisoned"))?;
            sessions.remove(&id);
            Ok(())
        })
    }
}

/// A request-scoped server-side session handle.
#[derive(Clone)]
pub struct Session {
    state: Arc<Mutex<SessionState>>,
}

struct SessionState {
    id: String,
    data: Map<String, Value>,
    dirty: bool,
    destroyed: bool,
    retired_ids: Vec<String>,
}

type SessionSnapshot = (String, Map<String, Value>, bool, bool, Vec<String>);

impl Session {
    fn new(id: String, data: Map<String, Value>) -> Self {
        Self {
            state: Arc::new(Mutex::new(SessionState {
                id,
                data,
                dirty: false,
                destroyed: false,
                retired_ids: Vec::new(),
            })),
        }
    }

    /// The session id.
    pub fn id(&self) -> String {
        self.state
            .lock()
            .map(|state| state.id.clone())
            .unwrap_or_default()
    }

    /// Read a typed value.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let value = self.state.lock().ok()?.data.get(key)?.clone();
        serde_json::from_value(value).ok()
    }

    /// Write a typed value and mark the session dirty.
    pub fn set<T: Serialize>(
        &self,
        key: impl Into<String>,
        value: T,
    ) -> Result<(), serde_json::Error> {
        let value = serde_json::to_value(value)?;
        if let Ok(mut state) = self.state.lock() {
            state.data.insert(key.into(), value);
            state.dirty = true;
        }
        Ok(())
    }

    /// Remove one value.
    pub fn remove(&self, key: &str) -> Option<Value> {
        let mut state = self.state.lock().ok()?;
        state.dirty = true;
        state.data.remove(key)
    }

    /// Clear all values while keeping the session identity.
    pub fn clear(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.data.clear();
            state.dirty = true;
        }
    }

    /// Destroy the session and clear its cookies.
    pub fn destroy(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.data.clear();
            state.dirty = true;
            state.destroyed = true;
        }
    }

    /// Whether [`Session::destroy`] was called.
    pub fn is_destroyed(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.destroyed)
            .unwrap_or(false)
    }

    /// Rotate the session id while preserving data.
    ///
    /// The old server-side record is deleted and a new signed cookie is
    /// issued when the request completes. Call this after a successful login
    /// or privilege change to prevent session fixation. Calling this on a
    /// destroyed session is a no-op.
    pub fn regenerate(&self) {
        if let Ok(mut state) = self.state.lock() {
            if state.destroyed {
                return;
            }
            let previous = std::mem::replace(&mut state.id, Uuid::new_v4().to_string());
            state.retired_ids.push(previous);
            state.dirty = true;
        }
    }

    fn snapshot(&self) -> Option<SessionSnapshot> {
        let state = self.state.lock().ok()?;
        Some((
            state.id.clone(),
            state.data.clone(),
            state.dirty,
            state.destroyed,
            state.retired_ids.clone(),
        ))
    }
}

/// Session middleware and cookie configuration.
pub struct Sessions {
    store: Arc<dyn SessionStore>,
    clock: Arc<dyn Clock>,
    key: Key,
    previous_keys: Vec<Key>,
    cookie_name: String,
    ttl: Duration,
    sliding: bool,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    path: String,
    domain: Option<String>,
}

impl Sessions {
    /// Create session middleware with a store and cookie signing key.
    pub fn new(store: impl SessionStore, key: Key) -> Self {
        Self {
            store: Arc::new(store),
            clock: Arc::new(SystemClock::new()),
            key,
            previous_keys: Vec::new(),
            cookie_name: DEFAULT_SESSION_COOKIE.to_owned(),
            ttl: DEFAULT_SESSION_TTL,
            sliding: false,
            secure: true,
            http_only: true,
            same_site: SameSite::Lax,
            path: "/".to_owned(),
            domain: None,
        }
    }

    /// Use an injected clock for session expiry checks and sliding expiry.
    ///
    /// Combine this with the store's own `with_clock` (for example
    /// [`MemorySessionStore::with_clock`] or `SqlxSessionStore::with_clock`) so
    /// middleware expiry checks and the store agree on the current time. A
    /// custom store that uses the host clock must be given the same clock;
    /// otherwise sessions can be expired or accepted at different instants.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Set the session cookie name.
    pub fn cookie_name(mut self, name: impl Into<String>) -> Self {
        self.cookie_name = name.into();
        self
    }

    /// Set the absolute session lifetime.
    pub fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Extend expiry and reissue the cookie on authenticated requests.
    pub fn sliding(mut self, sliding: bool) -> Self {
        self.sliding = sliding;
        self
    }

    /// Accept a previous signing key for verification.
    ///
    /// Cookies verified with an old key are re-signed with the current key.
    /// The current key is always tried first.
    pub fn previous_key(mut self, key: Key) -> Self {
        self.previous_keys.push(key);
        self
    }

    /// Set the cookie `Secure` attribute.
    pub fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    /// Set the cookie `HttpOnly` attribute.
    pub fn http_only(mut self, http_only: bool) -> Self {
        self.http_only = http_only;
        self
    }

    /// Set the cookie `SameSite` attribute.
    pub fn same_site(mut self, same_site: SameSite) -> Self {
        self.same_site = same_site;
        self
    }

    /// Set the cookie path.
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Set the cookie domain.
    pub fn domain(mut self, domain: impl Into<String>) -> Self {
        self.domain = Some(domain.into());
        self
    }

    fn cookie_ttl(&self) -> cookie::time::Duration {
        let seconds = i64::try_from(self.ttl.as_secs()).unwrap_or(i64::MAX);
        cookie::time::Duration::seconds(seconds)
    }

    fn cookie_builder(&self, name: String, value: String) -> cookie::CookieBuilder<'static> {
        let mut builder = Cookie::build((name, value))
            .path(self.path.clone())
            .secure(self.secure)
            .http_only(self.http_only)
            .same_site(self.same_site);
        if let Some(domain) = &self.domain {
            builder = builder.domain(domain.clone());
        }
        builder
    }

    fn append_session_cookie(&self, response: &mut crate::Response, id: &str) {
        let cookie = self
            .cookie_builder(self.cookie_name.clone(), id.to_owned())
            .max_age(self.cookie_ttl())
            .build();
        let mut jar = RawCookieJar::new();
        jar.signed_mut(&self.key).add(cookie);
        append_cookie_delta(response, &jar);
    }

    fn append_clear_cookie(&self, response: &mut crate::Response) {
        let cookie = self
            .cookie_builder(self.cookie_name.clone(), String::new())
            .max_age(cookie::time::Duration::ZERO)
            .build();
        let mut jar = RawCookieJar::new();
        jar.add(cookie);
        append_cookie_delta(response, &jar);
    }
}

impl<S> Middleware<S> for Sessions
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let raw_jar = request_cookie_jar(ctx.headers());
            let mut incoming_id = None;
            let mut matched_previous_key = false;
            for (index, key) in std::iter::once(&self.key)
                .chain(self.previous_keys.iter())
                .enumerate()
            {
                if let Some(cookie) = raw_jar.signed(key).get(&self.cookie_name) {
                    incoming_id = Some(cookie.value().to_owned());
                    matched_previous_key = index > 0;
                    break;
                }
            }
            let record = match &incoming_id {
                Some(id) => match self.store.load(id).await {
                    Ok(record) => record,
                    Err(_) => return crate::response::internal_server_error(),
                },
                None => None,
            };
            let (id, data, existing) = match (incoming_id, record) {
                (Some(id), Some(record)) if record.expires_at > self.clock.now() => {
                    (id, record.data, true)
                }
                (Some(id), Some(_)) => {
                    let _ = self.store.delete(&id).await;
                    (Uuid::new_v4().to_string(), Map::new(), false)
                }
                _ => (Uuid::new_v4().to_string(), Map::new(), false),
            };
            let session = Session::new(id, data);
            ctx.extensions_mut().insert(session.clone());
            let mut response = next.run(ctx).await;
            let Some((id, data, dirty, destroyed, retired_ids)) = session.snapshot() else {
                return crate::response::internal_server_error();
            };
            if destroyed {
                if self.store.delete(&id).await.is_err() {
                    return crate::response::internal_server_error();
                }
                for retired in retired_ids {
                    if self.store.delete(&retired).await.is_err() {
                        return crate::response::internal_server_error();
                    }
                }
                self.append_clear_cookie(&mut response);
            } else if dirty || !retired_ids.is_empty() {
                for retired in &retired_ids {
                    if self.store.delete(retired).await.is_err() {
                        return crate::response::internal_server_error();
                    }
                }
                let now = self.clock.now();
                let record = SessionRecord {
                    data,
                    expires_at: now.checked_add(self.ttl).unwrap_or(now),
                };
                if self.store.save(&id, record).await.is_err() {
                    return crate::response::internal_server_error();
                }
                self.append_session_cookie(&mut response, &id);
            } else if existing && (self.sliding || matched_previous_key) {
                if self.sliding {
                    let now = self.clock.now();
                    let record = SessionRecord {
                        data,
                        expires_at: now.checked_add(self.ttl).unwrap_or(now),
                    };
                    if self.store.save(&id, record).await.is_err() {
                        return crate::response::internal_server_error();
                    }
                }
                self.append_session_cookie(&mut response, &id);
            }
            response
        })
    }
}

fn append_cookie_delta(response: &mut crate::Response, jar: &RawCookieJar) {
    for cookie in jar.delta() {
        if let Ok(value) = HeaderValue::from_str(&cookie.to_string()) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
}
