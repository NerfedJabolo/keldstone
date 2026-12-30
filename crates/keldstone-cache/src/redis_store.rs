//! Redis-backed cache store with explicit key and tag indexes.
//!
//! The store never calls `KEYS`, `SCAN`, or `FLUSHDB`. Every entry is also
//! recorded in a sorted set of live keys scored by its stale deadline, and each
//! tag has the same kind of sorted set. Expired index members are removed by
//! score before invalidation, and index keys expire when their last member
//! does. Prefix invalidation is a server-side scan of that explicit, bounded
//! key index rather than a Redis keyspace scan.

use std::time::{SystemTime, UNIX_EPOCH};

use redis::aio::ConnectionManager;

use crate::{CacheError, CacheRecord, CacheResult, CacheStore, CacheStoreFuture};

const SET_SCRIPT: &str = r#"
if ARGV[9] ~= '' and redis.call('GET', KEYS[#KEYS]) ~= ARGV[9] then
  return 0
end

local function refresh(index_key)
  local top = redis.call('ZREVRANGE', index_key, 0, 0, 'WITHSCORES')
  if top[2] then
    redis.call('PEXPIREAT', index_key, top[2])
  else
    redis.call('DEL', index_key)
  end
end

redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', ARGV[4])
for i = 3, #KEYS - 1 do
  redis.call('ZREMRANGEBYSCORE', KEYS[i], '-inf', ARGV[4])
end

local previous = redis.call('GET', KEYS[1])
if previous then
  local ok, old = pcall(cjson.decode, previous)
  if ok and type(old) == 'table' and type(old.tags) == 'table' then
    for _, tag in ipairs(old.tags) do
      local tag_key = ARGV[8] .. tag
      redis.call('ZREM', tag_key, ARGV[7])
      refresh(tag_key)
    end
  end
end

redis.call('SET', KEYS[1], ARGV[1], 'PX', ARGV[3])
redis.call('ZADD', KEYS[2], ARGV[2], ARGV[7])
for i = 3, #KEYS - 1 do
  redis.call('ZADD', KEYS[i], ARGV[2], ARGV[7])
end
refresh(KEYS[2])
for i = 3, #KEYS - 1 do
  refresh(KEYS[i])
end

local max_entries = tonumber(ARGV[5])
while redis.call('ZCARD', KEYS[2]) > max_entries do
  local oldest = redis.call('ZRANGE', KEYS[2], 0, 0)
  if #oldest == 0 then
    break
  end
  local evicted_key = oldest[1]
  redis.call('ZREM', KEYS[2], evicted_key)
  local evicted_value_key = ARGV[6] .. evicted_key
  local raw = redis.call('GET', evicted_value_key)
  redis.call('DEL', evicted_value_key)
  if raw then
    local ok, record = pcall(cjson.decode, raw)
    if ok and type(record) == 'table' and type(record.tags) == 'table' then
      for _, tag in ipairs(record.tags) do
        local tag_key = ARGV[8] .. tag
        redis.call('ZREM', tag_key, evicted_key)
        refresh(tag_key)
      end
    end
  end
end
refresh(KEYS[2])
return 1
"#;

const DELETE_SCRIPT: &str = r#"
local function refresh(index_key)
  local top = redis.call('ZREVRANGE', index_key, 0, 0, 'WITHSCORES')
  if top[2] then
    redis.call('PEXPIREAT', index_key, top[2])
  else
    redis.call('DEL', index_key)
  end
end

local raw = redis.call('GET', KEYS[1])
redis.call('DEL', KEYS[1])
redis.call('ZREM', KEYS[2], ARGV[1])
if raw then
  local ok, record = pcall(cjson.decode, raw)
  if ok and type(record) == 'table' and type(record.tags) == 'table' then
    for _, tag in ipairs(record.tags) do
      local tag_key = ARGV[2] .. tag
      redis.call('ZREM', tag_key, ARGV[1])
      refresh(tag_key)
    end
  end
end
refresh(KEYS[2])
return 1
"#;

const INVALIDATE_TAG_SCRIPT: &str = r#"
local function refresh(index_key)
  local top = redis.call('ZREVRANGE', index_key, 0, 0, 'WITHSCORES')
  if top[2] then
    redis.call('PEXPIREAT', index_key, top[2])
  else
    redis.call('DEL', index_key)
  end
end

redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', ARGV[1])
local members = redis.call('ZRANGE', KEYS[1], 0, -1)
for _, key in ipairs(members) do
  local value_key = ARGV[2] .. key
  local raw = redis.call('GET', value_key)
  redis.call('DEL', value_key)
  redis.call('ZREM', KEYS[2], key)
  if raw then
    local ok, record = pcall(cjson.decode, raw)
    if ok and type(record) == 'table' and type(record.tags) == 'table' then
      for _, tag in ipairs(record.tags) do
        local tag_key = ARGV[3] .. tag
        if tag_key ~= KEYS[1] then
          redis.call('ZREM', tag_key, key)
          refresh(tag_key)
        end
      end
    end
  end
end
redis.call('DEL', KEYS[1])
refresh(KEYS[2])
return #members
"#;

const INVALIDATE_PREFIX_SCRIPT: &str = r#"
local function refresh(index_key)
  local top = redis.call('ZREVRANGE', index_key, 0, 0, 'WITHSCORES')
  if top[2] then
    redis.call('PEXPIREAT', index_key, top[2])
  else
    redis.call('DEL', index_key)
  end
end

redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', ARGV[1])
local members = redis.call('ZRANGE', KEYS[1], 0, -1)
local removed = 0
local prefix_len = #ARGV[2]
for _, key in ipairs(members) do
  if string.sub(key, 1, prefix_len) == ARGV[2] then
    local value_key = ARGV[3] .. key
    local raw = redis.call('GET', value_key)
    redis.call('DEL', value_key)
    redis.call('ZREM', KEYS[1], key)
    if raw then
      local ok, record = pcall(cjson.decode, raw)
      if ok and type(record) == 'table' and type(record.tags) == 'table' then
        for _, tag in ipairs(record.tags) do
          local tag_key = ARGV[4] .. tag
          redis.call('ZREM', tag_key, key)
          refresh(tag_key)
        end
      end
    end
    removed = removed + 1
  end
end
refresh(KEYS[1])
return removed
"#;

/// A Redis-backed [`CacheStore`].
///
/// Each cache key is stored at `{prefix}cache:value:{key}` with a native Redis
/// expiry at the stale deadline. A single sorted set
/// `{prefix}cache:keys` holds every live key scored by that deadline, and one
/// sorted set `{prefix}cache:tag:{tag}` per tag holds the same members. The
/// explicit key index is what makes prefix invalidation work without scanning
/// Redis for arbitrary key patterns.
///
/// The store expects the cache to use real time (the default
/// [`SystemClock`](keldstone_clock::SystemClock)); Redis native expiry and index
/// deadlines are compared against the system clock.
#[derive(Clone)]
pub struct RedisCacheStore {
    connection: ConnectionManager,
    prefix: String,
    max_entries: usize,
}

impl RedisCacheStore {
    /// Wrap an existing Redis connection manager.
    ///
    /// `max_entries` is enforced by the write script by evicting entries whose
    /// stale deadline is earliest. Values below one are raised to one.
    pub fn new(connection: ConnectionManager, max_entries: usize) -> Self {
        Self {
            connection,
            prefix: "keldstone:".to_owned(),
            max_entries: max_entries.max(1),
        }
    }

    /// Connect to a Redis URL.
    pub async fn connect(url: &str, max_entries: usize) -> CacheResult<Self> {
        let client = redis::Client::open(url).map_err(|_| CacheError::backend("connect"))?;
        let connection = ConnectionManager::new(client)
            .await
            .map_err(|_| CacheError::backend("connect"))?;
        Ok(Self::new(connection, max_entries))
    }

    /// Change the cache namespace prefix. The prefix always ends with `:`.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.prefix = if prefix.is_empty() {
            "keldstone:".to_owned()
        } else if prefix.ends_with(':') {
            prefix
        } else {
            format!("{prefix}:")
        };
        self
    }

    fn value_prefix(&self) -> String {
        format!("{}cache:value:", self.prefix)
    }

    fn value_key(&self, key: &str) -> String {
        format!("{}{key}", self.value_prefix())
    }

    fn tag_prefix(&self) -> String {
        format!("{}cache:tag:", self.prefix)
    }

    fn tag_key(&self, tag: &str) -> String {
        format!("{}{tag}", self.tag_prefix())
    }

    fn keys_key(&self) -> String {
        format!("{}cache:keys", self.prefix)
    }

    /// Write `record` only while `lock_key` still holds `fencing_token`.
    ///
    /// The guard check and the complete cache write and index update run in one
    /// Lua script. A leader that lost its lease therefore cannot write at all,
    /// even if a newer holder writes concurrently. Returns `true` when the
    /// record was written.
    pub(crate) fn set_if_leader<'a>(
        &'a self,
        key: &'a str,
        record: CacheRecord,
        lock_key: &'a str,
        fencing_token: u64,
    ) -> CacheStoreFuture<'a, bool> {
        self.set_inner(key, record, Some((lock_key, fencing_token)))
    }

    fn set_inner<'a>(
        &'a self,
        key: &'a str,
        record: CacheRecord,
        guard: Option<(&'a str, u64)>,
    ) -> CacheStoreFuture<'a, bool> {
        let mut connection = self.connection.clone();
        let value_prefix = self.value_prefix();
        let tag_prefix = self.tag_prefix();
        let value_key = self.value_key(key);
        let mut keys = Vec::with_capacity(3 + record.tags.len());
        keys.push(value_key.clone());
        keys.push(self.keys_key());
        for tag in &record.tags {
            keys.push(self.tag_key(tag));
        }
        let guard_token = match guard {
            Some((lock_key, token)) => {
                keys.push(lock_key.to_owned());
                token.to_string()
            }
            None => {
                // The write script only reads the final key when ARGV[9] is
                // non-empty. A duplicate of the value key is a harmless filler.
                keys.push(value_key);
                String::new()
            }
        };
        let now = system_now_ms();
        let ttl_ms = record.stale_until_ms.saturating_sub(now).max(1);
        let stale_until_ms = record.stale_until_ms;
        let payload = match serde_json::to_string(&record) {
            Ok(payload) => payload,
            Err(_) => {
                return Box::pin(std::future::ready(Err(CacheError::new(
                    "cache record could not be serialized",
                ))));
            }
        };
        let args = vec![
            payload,
            stale_until_ms.to_string(),
            ttl_ms.to_string(),
            now.to_string(),
            self.max_entries.to_string(),
            value_prefix,
            key.to_owned(),
            tag_prefix,
            guard_token,
        ];
        Box::pin(async move {
            let written = eval(&mut connection, SET_SCRIPT, "set", &keys, &args).await?;
            Ok(written != 0)
        })
    }
}

impl CacheStore for RedisCacheStore {
    fn get<'a>(&'a self, key: &'a str) -> CacheStoreFuture<'a, Option<CacheRecord>> {
        let mut connection = self.connection.clone();
        let value_key = self.value_key(key);
        Box::pin(async move {
            let value: Option<String> = redis::cmd("GET")
                .arg(&value_key)
                .query_async(&mut connection)
                .await
                .map_err(|_| CacheError::backend("get"))?;
            let Some(value) = value else {
                return Ok(None);
            };
            match serde_json::from_str::<CacheRecord>(&value) {
                Ok(record) => Ok(Some(record)),
                Err(_) => {
                    let _: Result<i64, _> = redis::cmd("DEL")
                        .arg(&value_key)
                        .query_async(&mut connection)
                        .await;
                    Ok(None)
                }
            }
        })
    }

    fn set<'a>(&'a self, key: &'a str, record: CacheRecord) -> CacheStoreFuture<'a, ()> {
        let future = self.set_inner(key, record, None);
        Box::pin(async move {
            future.await?;
            Ok(())
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> CacheStoreFuture<'a, ()> {
        let mut connection = self.connection.clone();
        let keys = vec![self.value_key(key), self.keys_key()];
        let args = vec![key.to_owned(), self.tag_prefix()];
        Box::pin(async move {
            let _ = eval(&mut connection, DELETE_SCRIPT, "delete", &keys, &args).await?;
            Ok(())
        })
    }

    fn invalidate_tag<'a>(&'a self, tag: &'a str) -> CacheStoreFuture<'a, ()> {
        let mut connection = self.connection.clone();
        let keys = vec![self.tag_key(tag), self.keys_key()];
        let args = vec![
            system_now_ms().to_string(),
            self.value_prefix(),
            self.tag_prefix(),
        ];
        Box::pin(async move {
            let _ = eval(
                &mut connection,
                INVALIDATE_TAG_SCRIPT,
                "invalidate_tag",
                &keys,
                &args,
            )
            .await?;
            Ok(())
        })
    }

    fn invalidate_prefix<'a>(&'a self, prefix: &'a str) -> CacheStoreFuture<'a, ()> {
        let mut connection = self.connection.clone();
        let keys = vec![self.keys_key()];
        let args = vec![
            system_now_ms().to_string(),
            prefix.to_owned(),
            self.value_prefix(),
            self.tag_prefix(),
        ];
        Box::pin(async move {
            let _ = eval(
                &mut connection,
                INVALIDATE_PREFIX_SCRIPT,
                "invalidate_prefix",
                &keys,
                &args,
            )
            .await?;
            Ok(())
        })
    }

    fn as_redis_cache_store(&self) -> Option<&RedisCacheStore> {
        Some(self)
    }
}

async fn eval(
    connection: &mut ConnectionManager,
    script: &'static str,
    operation: &'static str,
    keys: &[String],
    args: &[String],
) -> CacheResult<i64> {
    let mut command = redis::cmd("EVAL");
    command.arg(script).arg(keys.len());
    for key in keys {
        command.arg(key);
    }
    for arg in args {
        command.arg(arg);
    }
    command
        .query_async(connection)
        .await
        .map_err(|_| CacheError::backend(operation))
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
