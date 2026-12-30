//! Redis-backed jobs using sorted sets, hashes, and atomic Lua scripts.

use std::collections::HashMap;
use std::sync::Arc;

use redis::aio::ConnectionManager;

use crate::backend::{BackendFuture, ClaimRequest, ClaimedJob, FailRequest, JobBackend, NewJob};
use crate::error::JobError;
use crate::util::{now_millis_with, time_from_millis};
use crate::{JobFilter, JobId, JobStatus, JobSummary};
use keldstone_clock::Clock;

const ENQUEUE: &str = r#"
local prefix = ARGV[1]
local id = ARGV[2]
local job_key = prefix .. ':job:' .. id
local queue = ARGV[4]
local priority = ARGV[6]
local run_at = tonumber(ARGV[7])
local max_attempts = ARGV[8]
local retry_backoff_ms = ARGV[9]
local timeout_ms = ARGV[10]
local unique_key = ARGV[11]
local unique_until = ARGV[12]
local created_at = ARGV[13]
local retention_ms = ARGV[14]
local now = tonumber(ARGV[15])
if unique_key ~= '' then
  local unique_redis_key = prefix .. ':unique:' .. unique_key
  local existing = redis.call('GET', unique_redis_key)
  if existing then
    if redis.call('EXISTS', prefix .. ':job:' .. existing) == 1 then
      return 'existing:' .. existing
    end
    redis.call('DEL', unique_redis_key)
  end
end
redis.call('HSET', job_key,
  'id', id, 'name', ARGV[3], 'queue', queue, 'payload', ARGV[5],
  'trace_parent', ARGV[16], 'trace_state', ARGV[17],
  'priority', priority, 'status', 'queued', 'run_at', ARGV[7],
  'attempts', '0', 'max_attempts', max_attempts,
  'retry_backoff_ms', retry_backoff_ms, 'timeout_ms', timeout_ms,
  'unique_key', unique_key, 'unique_until', unique_until,
  'worker_id', '', 'lease_until', '', 'last_error', '',
  'created_at', created_at, 'finished_at', '',
  'retention_ms', retention_ms, 'retain_until', '')
if unique_key ~= '' then
  local unique_redis_key = prefix .. ':unique:' .. unique_key
  if unique_until ~= '' then
    local ttl = tonumber(unique_until) - now
    if ttl < 1 then ttl = 1 end
    redis.call('SET', unique_redis_key, id, 'PX', ttl)
  else
    redis.call('SET', unique_redis_key, id)
  end
end
redis.call('ZADD', prefix .. ':all', tonumber(created_at), id)
if run_at <= now then
  redis.call('ZADD', prefix .. ':ready:' .. queue, tonumber(priority), id)
else
  redis.call('ZADD', prefix .. ':delayed:' .. queue, run_at, id)
end
return 'created:' .. id
"#;

const CLAIM: &str = r#"
local prefix = ARGV[1]
local worker = ARGV[2]
local lease_ms = tonumber(ARGV[3])
local now = tonumber(ARGV[4])
local running_key = prefix .. ':running'
local queue_running_key = prefix .. ':queue_running'
local function release_queue_running(queue)
  local count = tonumber(redis.call('HGET', queue_running_key, queue) or '0')
  if count <= 1 then
    redis.call('HDEL', queue_running_key, queue)
  else
    redis.call('HSET', queue_running_key, queue, tostring(count - 1))
  end
end
local function rate_window_start(window_ms)
  return now - (now % window_ms)
end
local function rate_count(queue, window_ms)
  local rate_key = prefix .. ':rate:' .. queue
  local stored_start = tonumber(redis.call('HGET', rate_key, 'window_start') or '0')
  local stored_window = tonumber(redis.call('HGET', rate_key, 'window_ms') or '0')
  local stored_count = tonumber(redis.call('HGET', rate_key, 'count') or '0')
  if stored_start == rate_window_start(window_ms) and stored_window == window_ms then
    return stored_count
  end
  return 0
end
local function clear_unique(key)
  local unique_key = redis.call('HGET', key, 'unique_key')
  local unique_until = redis.call('HGET', key, 'unique_until')
  if unique_key and unique_key ~= '' and (not unique_until or unique_until == '') then
    redis.call('DEL', prefix .. ':unique:' .. unique_key)
  end
end
local function expire_running(id, key)
  local status = redis.call('HGET', key, 'status')
  redis.call('ZREM', running_key, id)
  if status ~= 'running' then return end
  local attempts = tonumber(redis.call('HGET', key, 'attempts'))
  local max_attempts = tonumber(redis.call('HGET', key, 'max_attempts'))
  local queue = redis.call('HGET', key, 'queue')
  local priority = tonumber(redis.call('HGET', key, 'priority'))
  if queue then release_queue_running(queue) end
  redis.call('HSET', key, 'worker_id', '', 'lease_until', '', 'last_error', 'worker lease expired')
  if attempts >= max_attempts then
    local retain = redis.call('HGET', key, 'retention_ms')
    redis.call('HSET', key, 'status', 'failed', 'finished_at', tostring(now))
    if retain and retain ~= '' then
      redis.call('HSET', key, 'retain_until', tostring(now + tonumber(retain)))
    else
      redis.call('HSET', key, 'retain_until', '')
    end
    clear_unique(key)
  else
    redis.call('HSET', key, 'status', 'queued', 'run_at', tostring(now))
    redis.call('ZADD', prefix .. ':ready:' .. queue, priority, id)
  end
end
local expired = redis.call('ZRANGEBYSCORE', running_key, '-inf', now, 'LIMIT', 0, 100)
for _, id in ipairs(expired) do
  local key = prefix .. ':job:' .. id
  if redis.call('EXISTS', key) == 1 then expire_running(id, key) else redis.call('ZREM', running_key, id) end
end
for i = 5, #ARGV, 4 do
  local queue = ARGV[i]
  local delayed_key = prefix .. ':delayed:' .. queue
  local due = redis.call('ZRANGEBYSCORE', delayed_key, '-inf', now, 'LIMIT', 0, 100)
  for _, id in ipairs(due) do
    local key = prefix .. ':job:' .. id
    local status = redis.call('HGET', key, 'status')
    redis.call('ZREM', delayed_key, id)
    if status == 'queued' then
      local priority = tonumber(redis.call('HGET', key, 'priority'))
      redis.call('ZADD', prefix .. ':ready:' .. queue, priority, id)
    end
  end
end
local chosen_queue = nil
local chosen_id = nil
local chosen_priority = nil
local chosen_rate_max = 0
local chosen_rate_window = 0
for i = 5, #ARGV, 4 do
  local queue = ARGV[i]
  local concurrency_limit = tonumber(ARGV[i + 1]) or 0
  local rate_max = tonumber(ARGV[i + 2]) or 0
  local rate_window = tonumber(ARGV[i + 3]) or 0
  local allowed = true
  if concurrency_limit > 0 then
    local running = tonumber(redis.call('HGET', queue_running_key, queue) or '0')
    if running >= concurrency_limit then allowed = false end
  end
  if allowed and rate_max > 0 then
    if rate_window <= 0 then
      allowed = false
    else
      local count = rate_count(queue, rate_window)
      if count >= rate_max then allowed = false end
    end
  end
  if allowed then
    local top = redis.call('ZREVRANGE', prefix .. ':ready:' .. queue, 0, 0, 'WITHSCORES')
    if #top >= 2 then
      local priority = tonumber(top[2])
      if chosen_priority == nil or priority > chosen_priority then
        chosen_queue = queue
        chosen_id = top[1]
        chosen_priority = priority
        chosen_rate_max = rate_max
        chosen_rate_window = rate_window
      end
    end
  end
end
if not chosen_id then return {} end
redis.call('ZREM', prefix .. ':ready:' .. chosen_queue, chosen_id)
local key = prefix .. ':job:' .. chosen_id
if redis.call('HGET', key, 'status') ~= 'queued' then return {} end
local attempts = tonumber(redis.call('HGET', key, 'attempts')) + 1
local lease_until = now + lease_ms
redis.call('HSET', key, 'status', 'running', 'attempts', tostring(attempts),
  'worker_id', worker, 'lease_until', tostring(lease_until))
redis.call('ZADD', running_key, lease_until, chosen_id)
redis.call('HINCRBY', queue_running_key, chosen_queue, 1)
if chosen_rate_max > 0 and chosen_rate_window > 0 then
  local rate_key = prefix .. ':rate:' .. chosen_queue
  local count = rate_count(chosen_queue, chosen_rate_window)
  redis.call('HSET', rate_key,
    'window_start', tostring(rate_window_start(chosen_rate_window)),
    'window_ms', tostring(chosen_rate_window),
    'count', tostring(count + 1))
  if chosen_rate_window <= 2147483647 then
    redis.call('PEXPIRE', rate_key, chosen_rate_window)
  end
end
return redis.call('HGETALL', key)
"#;

const COMPLETE: &str = r#"
local prefix = ARGV[1]
local id = ARGV[2]
local now = tonumber(ARGV[3])
local key = prefix .. ':job:' .. id
if redis.call('HGET', key, 'status') ~= 'running' then return 0 end
local queue = redis.call('HGET', key, 'queue')
local retain = redis.call('HGET', key, 'retention_ms')
redis.call('HSET', key, 'status', 'completed', 'finished_at', tostring(now),
  'worker_id', '', 'lease_until', '', 'last_error', '')
if retain and retain ~= '' then
  redis.call('HSET', key, 'retain_until', tostring(now + tonumber(retain)))
else
  redis.call('HSET', key, 'retain_until', '')
end
redis.call('ZREM', prefix .. ':running', id)
if queue then
  local running_count = tonumber(redis.call('HGET', prefix .. ':queue_running', queue) or '0')
  if running_count <= 1 then
    redis.call('HDEL', prefix .. ':queue_running', queue)
  else
    redis.call('HSET', prefix .. ':queue_running', queue, tostring(running_count - 1))
  end
end
local unique_key = redis.call('HGET', key, 'unique_key')
local unique_until = redis.call('HGET', key, 'unique_until')
if unique_key and unique_key ~= '' and (not unique_until or unique_until == '') then
  redis.call('DEL', prefix .. ':unique:' .. unique_key)
end
return 1
"#;

const FAIL: &str = r#"
local prefix = ARGV[1]
local id = ARGV[2]
local message = ARGV[3]
local retry = ARGV[4]
local delay_ms = tonumber(ARGV[5])
local now = tonumber(ARGV[6])
local key = prefix .. ':job:' .. id
if redis.call('HGET', key, 'status') ~= 'running' then return 0 end
local attempts = tonumber(redis.call('HGET', key, 'attempts'))
local max_attempts = tonumber(redis.call('HGET', key, 'max_attempts'))
local queue = redis.call('HGET', key, 'queue')
local priority = tonumber(redis.call('HGET', key, 'priority'))
redis.call('HSET', key, 'last_error', message, 'worker_id', '', 'lease_until', '')
redis.call('ZREM', prefix .. ':running', id)
if queue then
  local running_count = tonumber(redis.call('HGET', prefix .. ':queue_running', queue) or '0')
  if running_count <= 1 then
    redis.call('HDEL', prefix .. ':queue_running', queue)
  else
    redis.call('HSET', prefix .. ':queue_running', queue, tostring(running_count - 1))
  end
end
if retry == '1' and attempts < max_attempts then
  local run_at = now + delay_ms
  redis.call('HSET', key, 'status', 'queued', 'run_at', tostring(run_at))
  if run_at <= now then
    redis.call('ZADD', prefix .. ':ready:' .. queue, priority, id)
  else
    redis.call('ZADD', prefix .. ':delayed:' .. queue, run_at, id)
  end
else
  local retain = redis.call('HGET', key, 'retention_ms')
  redis.call('HSET', key, 'status', 'failed', 'finished_at', tostring(now))
  if retain and retain ~= '' then
    redis.call('HSET', key, 'retain_until', tostring(now + tonumber(retain)))
  else
    redis.call('HSET', key, 'retain_until', '')
  end
  local unique_key = redis.call('HGET', key, 'unique_key')
  local unique_until = redis.call('HGET', key, 'unique_until')
  if unique_key and unique_key ~= '' and (not unique_until or unique_until == '') then
    redis.call('DEL', prefix .. ':unique:' .. unique_key)
  end
end
return 1
"#;

const HEARTBEAT: &str = r#"
local prefix = ARGV[1]
local id = ARGV[2]
local worker = ARGV[3]
local lease_until = tonumber(ARGV[4])
local key = prefix .. ':job:' .. id
if redis.call('HGET', key, 'status') ~= 'running' then return 0 end
if redis.call('HGET', key, 'worker_id') ~= worker then return 0 end
redis.call('HSET', key, 'lease_until', tostring(lease_until))
redis.call('ZADD', prefix .. ':running', lease_until, id)
return 1
"#;

const CANCEL: &str = r#"
local prefix = ARGV[1]
local id = ARGV[2]
local now = tonumber(ARGV[3])
local key = prefix .. ':job:' .. id
local status = redis.call('HGET', key, 'status')
if not status then return -1 end
if status ~= 'queued' and status ~= 'running' then return 0 end
local was_running = status == 'running'
local queue = redis.call('HGET', key, 'queue')
local retain = redis.call('HGET', key, 'retention_ms')
redis.call('HSET', key, 'status', 'cancelled', 'finished_at', tostring(now),
  'worker_id', '', 'lease_until', '')
if retain and retain ~= '' then
  redis.call('HSET', key, 'retain_until', tostring(now + tonumber(retain)))
else
  redis.call('HSET', key, 'retain_until', '')
end
redis.call('ZREM', prefix .. ':ready:' .. queue, id)
redis.call('ZREM', prefix .. ':delayed:' .. queue, id)
redis.call('ZREM', prefix .. ':running', id)
if was_running and queue then
  local running_count = tonumber(redis.call('HGET', prefix .. ':queue_running', queue) or '0')
  if running_count <= 1 then
    redis.call('HDEL', prefix .. ':queue_running', queue)
  else
    redis.call('HSET', prefix .. ':queue_running', queue, tostring(running_count - 1))
  end
end
local unique_key = redis.call('HGET', key, 'unique_key')
local unique_until = redis.call('HGET', key, 'unique_until')
if unique_key and unique_key ~= '' and (not unique_until or unique_until == '') then
  redis.call('DEL', prefix .. ':unique:' .. unique_key)
end
return 1
"#;

const RETRY: &str = r#"
local prefix = ARGV[1]
local id = ARGV[2]
local now = ARGV[3]
local key = prefix .. ':job:' .. id
local status = redis.call('HGET', key, 'status')
if not status then return -1 end
if status ~= 'completed' and status ~= 'failed' and status ~= 'cancelled' then return 0 end
local queue = redis.call('HGET', key, 'queue')
local priority = tonumber(redis.call('HGET', key, 'priority'))
redis.call('HSET', key, 'status', 'queued', 'attempts', '0', 'run_at', now,
  'worker_id', '', 'lease_until', '', 'last_error', '', 'finished_at', '', 'retain_until', '')
redis.call('ZREM', prefix .. ':ready:' .. queue, id)
redis.call('ZREM', prefix .. ':delayed:' .. queue, id)
redis.call('ZREM', prefix .. ':running', id)
redis.call('ZADD', prefix .. ':ready:' .. queue, priority, id)
return 1
"#;

const PURGE: &str = r#"
local prefix = ARGV[1]
local before = ARGV[2]
local ids = redis.call('ZRANGE', prefix .. ':all', 0, -1)
local removed = 0
for _, id in ipairs(ids) do
  local key = prefix .. ':job:' .. id
  local status = redis.call('HGET', key, 'status')
  if status == 'completed' or status == 'failed' or status == 'cancelled' then
    local finished = redis.call('HGET', key, 'finished_at')
    local match = before == '' or (finished and finished ~= '' and tonumber(finished) < tonumber(before))
    if match then
      local queue = redis.call('HGET', key, 'queue')
      redis.call('ZREM', prefix .. ':all', id)
      redis.call('ZREM', prefix .. ':ready:' .. queue, id)
      redis.call('ZREM', prefix .. ':delayed:' .. queue, id)
      redis.call('ZREM', prefix .. ':running', id)
      redis.call('DEL', key)
      removed = removed + 1
    end
  end
end
return removed
"#;

#[derive(Clone)]
pub(crate) struct RedisBackend {
    connection: ConnectionManager,
    prefix: String,
    clock: Arc<dyn Clock>,
}

impl RedisBackend {
    pub(crate) fn with_clock(
        connection: ConnectionManager,
        prefix: String,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, JobError> {
        if prefix.is_empty() || prefix.len() > 128 {
            return Err(JobError::new("Redis jobs key prefix is invalid"));
        }
        Ok(Self {
            connection,
            prefix,
            clock,
        })
    }

    fn now(&self) -> i64 {
        now_millis_with(self.clock.as_ref())
    }
}

impl JobBackend for RedisBackend {
    fn enqueue<'a>(&'a self, job: NewJob) -> BackendFuture<'a, JobId> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let now = self.now();
            let reply: String = redis::cmd("EVAL")
                .arg(ENQUEUE)
                .arg(0)
                .arg(&self.prefix)
                .arg(&job.id)
                .arg(&job.name)
                .arg(&job.queue)
                .arg(&job.payload)
                .arg(job.priority.to_string())
                .arg(job.run_at_ms.to_string())
                .arg(job.max_attempts.to_string())
                .arg(job.retry_backoff_ms.to_string())
                .arg(
                    job.timeout_ms
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                )
                .arg(job.unique_key.as_deref().unwrap_or(""))
                .arg(
                    job.unique_until_ms
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                )
                .arg(job.created_at_ms.to_string())
                .arg(
                    job.retention_ms
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                )
                .arg(now.to_string())
                .arg(job.trace_parent.as_deref().unwrap_or(""))
                .arg(job.trace_state.as_deref().unwrap_or(""))
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("enqueue", error))?;
            if let Some(existing) = reply.strip_prefix("existing:") {
                return Ok(JobId::from(existing.to_owned()));
            }
            reply
                .strip_prefix("created:")
                .map(|id| JobId::from(id.to_owned()))
                .ok_or_else(|| JobError::new("Redis jobs enqueue returned an invalid reply"))
        })
    }

    fn claim<'a>(&'a self, request: ClaimRequest) -> BackendFuture<'a, Option<ClaimedJob>> {
        Box::pin(async move {
            if request.queues.is_empty() {
                return Ok(None);
            }
            let mut connection = self.connection.clone();
            let now = self.now();
            let mut command = redis::cmd("EVAL");
            command
                .arg(CLAIM)
                .arg(0)
                .arg(&self.prefix)
                .arg(&request.worker_id)
                .arg(request.lease_ms.max(1).to_string())
                .arg(now.to_string());
            for queue in &request.queues {
                let limit = request.limits.for_queue(queue);
                command.arg(queue);
                command.arg(
                    limit
                        .and_then(|limit| limit.concurrency)
                        .unwrap_or(0)
                        .to_string(),
                );
                command.arg(
                    limit
                        .and_then(|limit| limit.rate)
                        .map(|rate| rate.max_jobs)
                        .unwrap_or(0)
                        .to_string(),
                );
                command.arg(
                    limit
                        .and_then(|limit| limit.rate)
                        .map(|rate| rate.interval_ms)
                        .unwrap_or(0)
                        .to_string(),
                );
            }
            let values: Vec<String> = command
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("claim", error))?;
            if values.is_empty() {
                return Ok(None);
            }
            let fields = fields(&values)?;
            let attempts = fields
                .get("attempts")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let max_attempts = fields
                .get("max_attempts")
                .and_then(|value| value.parse().ok())
                .unwrap_or(1);
            let retry_backoff_ms = fields
                .get("retry_backoff_ms")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let timeout_ms = fields
                .get("timeout_ms")
                .filter(|value| !value.is_empty())
                .and_then(|value| value.parse().ok());
            Ok(Some(ClaimedJob {
                id: field(&fields, "id")?,
                name: field(&fields, "name")?,
                queue: field(&fields, "queue")?,
                payload: field(&fields, "payload")?,
                trace_parent: fields
                    .get("trace_parent")
                    .filter(|value| !value.is_empty())
                    .cloned(),
                trace_state: fields
                    .get("trace_state")
                    .filter(|value| !value.is_empty())
                    .cloned(),
                attempts,
                max_attempts,
                retry_backoff_ms,
                timeout_ms,
            }))
        })
    }

    fn complete<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let _: i64 = redis::cmd("EVAL")
                .arg(COMPLETE)
                .arg(0)
                .arg(&self.prefix)
                .arg(id)
                .arg(self.now().to_string())
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("complete", error))?;
            Ok(())
        })
    }

    fn fail<'a>(&'a self, id: &'a str, failure: FailRequest) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let _: i64 = redis::cmd("EVAL")
                .arg(FAIL)
                .arg(0)
                .arg(&self.prefix)
                .arg(id)
                .arg(truncate_error(failure.error))
                .arg(if failure.retry { "1" } else { "0" })
                .arg(failure.delay_ms.max(0).to_string())
                .arg(self.now().to_string())
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("fail", error))?;
            Ok(())
        })
    }

    fn heartbeat<'a>(
        &'a self,
        id: &'a str,
        worker_id: &'a str,
        lease_ms: i64,
    ) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let _: i64 = redis::cmd("EVAL")
                .arg(HEARTBEAT)
                .arg(0)
                .arg(&self.prefix)
                .arg(id)
                .arg(worker_id)
                .arg((self.now() + lease_ms.max(1)).to_string())
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("heartbeat", error))?;
            Ok(())
        })
    }

    fn get<'a>(&'a self, id: &'a str) -> BackendFuture<'a, Option<JobSummary>> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let values: Vec<String> = redis::cmd("HGETALL")
                .arg(format!("{}:job:{id}", self.prefix))
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("get", error))?;
            if values.is_empty() {
                return Ok(None);
            }
            summary_from_fields(&fields(&values)?).map(Some)
        })
    }

    fn list<'a>(&'a self, filter: JobFilter) -> BackendFuture<'a, Vec<JobSummary>> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let limit = filter.limit.unwrap_or(100).clamp(1, 500);
            let ids: Vec<String> = redis::cmd("ZRANGE")
                .arg(format!("{}:all", self.prefix))
                .arg(0)
                .arg(4999)
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("list", error))?;
            let mut jobs = Vec::new();
            for id in ids {
                let values: Vec<String> = redis::cmd("HGETALL")
                    .arg(format!("{}:job:{id}", self.prefix))
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| redis_error("list job", error))?;
                if values.is_empty() {
                    continue;
                }
                let summary = summary_from_fields(&fields(&values)?)?;
                if filter
                    .queue
                    .as_ref()
                    .is_some_and(|queue| queue != &summary.queue)
                    || filter.status.is_some_and(|status| status != summary.status)
                {
                    continue;
                }
                jobs.push(summary);
                if jobs.len() >= limit {
                    break;
                }
            }
            Ok(jobs)
        })
    }

    fn retry<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let result: i64 = redis::cmd("EVAL")
                .arg(RETRY)
                .arg(0)
                .arg(&self.prefix)
                .arg(id)
                .arg(self.now().to_string())
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("retry", error))?;
            match result {
                1 => Ok(()),
                -1 => Err(JobError::new("job not found")),
                _ => Err(JobError::new("only terminal jobs can be retried")),
            }
        })
    }

    fn cancel<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let result: i64 = redis::cmd("EVAL")
                .arg(CANCEL)
                .arg(0)
                .arg(&self.prefix)
                .arg(id)
                .arg(self.now().to_string())
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("cancel", error))?;
            if result == -1 {
                return Err(JobError::new("job not found"));
            }
            Ok(())
        })
    }

    fn purge<'a>(&'a self, before_ms: Option<i64>) -> BackendFuture<'a, u64> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let removed: i64 = redis::cmd("EVAL")
                .arg(PURGE)
                .arg(0)
                .arg(&self.prefix)
                .arg(before_ms.map(|value| value.to_string()).unwrap_or_default())
                .query_async(&mut connection)
                .await
                .map_err(|error| redis_error("purge", error))?;
            Ok(u64::try_from(removed).unwrap_or(0))
        })
    }
}

fn summary_from_fields(fields: &HashMap<String, String>) -> Result<JobSummary, JobError> {
    let status = field(fields, "status")?;
    let finished_at = fields
        .get("finished_at")
        .filter(|value| !value.is_empty())
        .map(|value| value.parse::<i64>())
        .transpose()
        .map_err(|_| JobError::new("Redis jobs job has an invalid finished_at value"))?
        .map(time_from_millis);
    let last_error = fields
        .get("last_error")
        .filter(|value| !value.is_empty())
        .cloned();
    Ok(JobSummary {
        id: JobId::from(field(fields, "id")?),
        name: field(fields, "name")?,
        queue: field(fields, "queue")?,
        status: JobStatus::parse(&status).ok_or_else(|| JobError::new("invalid job status"))?,
        priority: field(fields, "priority")?
            .parse()
            .map_err(|_| JobError::new("Redis jobs job has an invalid priority"))?,
        attempts: field(fields, "attempts")?
            .parse()
            .map_err(|_| JobError::new("Redis jobs job has invalid attempts"))?,
        max_attempts: field(fields, "max_attempts")?
            .parse()
            .map_err(|_| JobError::new("Redis jobs job has invalid max attempts"))?,
        created_at: time_from_millis(
            field(fields, "created_at")?
                .parse()
                .map_err(|_| JobError::new("Redis jobs job has invalid created_at"))?,
        ),
        run_at: time_from_millis(
            field(fields, "run_at")?
                .parse()
                .map_err(|_| JobError::new("Redis jobs job has invalid run_at"))?,
        ),
        finished_at,
        last_error,
    })
}

fn fields(values: &[String]) -> Result<HashMap<String, String>, JobError> {
    if !values.len().is_multiple_of(2) {
        return Err(JobError::new("Redis jobs returned an invalid field list"));
    }
    let mut fields = HashMap::with_capacity(values.len() / 2);
    for pair in values.as_chunks::<2>().0 {
        fields.insert(pair[0].clone(), pair[1].clone());
    }
    Ok(fields)
}

fn field(fields: &HashMap<String, String>, name: &str) -> Result<String, JobError> {
    fields
        .get(name)
        .cloned()
        .ok_or_else(|| JobError::new(format!("Redis jobs job is missing field {name}")))
}

fn truncate_error(mut error: String) -> String {
    if error.len() > 2048 {
        error.truncate(2048);
    }
    error
}

fn redis_error(operation: &str, _error: redis::RedisError) -> JobError {
    JobError::new(format!("Redis jobs backend failed during {operation}"))
}

#[allow(dead_code)]
fn _assert_connection_send_sync(_connection: ConnectionManager) {}
