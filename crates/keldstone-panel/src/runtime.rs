use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keldstone::{Middleware, NextHttp, RequestContext, ResponseFuture};

use crate::{apply_common_headers, json_response};
use keldstone::http::StatusCode;

const MAX_PATH_BYTES: usize = 512;

#[derive(Debug, Clone)]
struct RequestEntry {
    method: String,
    path: String,
    status: u16,
    duration_ms: u64,
    timestamp: u64,
    request_id: Option<String>,
}

/// Bounded metadata-only request log.
#[derive(Debug, Clone)]
pub(crate) struct RequestLog {
    entries: Arc<Mutex<VecDeque<RequestEntry>>>,
    capacity: usize,
}

impl RequestLog {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            entries: Arc::new(Mutex::new(VecDeque::new())),
            capacity: capacity.clamp(1, 1024),
        }
    }

    pub(crate) fn record(
        &self,
        method: &str,
        path: &str,
        status: u16,
        elapsed: Duration,
        request_id: Option<&str>,
    ) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let mut path = path.to_owned();
        if path.len() > MAX_PATH_BYTES {
            // Paths arrive as arbitrary request targets, so the byte limit can
            // fall inside a multi-byte character. Truncate at the nearest
            // boundary instead of panicking on a non-boundary index.
            path.truncate(path.floor_char_boundary(MAX_PATH_BYTES));
        }
        entries.push_back(RequestEntry {
            method: method.to_ascii_uppercase(),
            path,
            status,
            duration_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            request_id: request_id.map(str::to_owned),
        });
        while entries.len() > self.capacity {
            entries.pop_front();
        }
    }

    pub(crate) fn snapshot_json(&self) -> String {
        let entries = self
            .entries
            .lock()
            .map(|entries| entries.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut aggregates: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for entry in &entries {
            let aggregate = aggregates
                .entry(format!("{} {}", entry.method, entry.path))
                .or_insert((0, 0));
            aggregate.0 += 1;
            aggregate.1 = aggregate.1.saturating_add(entry.duration_ms);
        }
        serde_json::json!({
            "capacity": self.capacity,
            "entries": entries.iter().rev().map(|entry| serde_json::json!({
                "method": entry.method,
                "path": entry.path,
                "status": entry.status,
                "durationMs": entry.duration_ms,
                "timestamp": entry.timestamp,
                "requestId": entry.request_id,
            })).collect::<Vec<_>>(),
            "aggregates": aggregates.into_iter().map(|(route, (count, total))| serde_json::json!({
                "route": route,
                "count": count,
                "averageMs": total.checked_div(count).unwrap_or(0),
            })).collect::<Vec<_>>()
        })
        .to_string()
    }
}

pub(crate) struct RequestLogMiddleware {
    log: Arc<RequestLog>,
    base_path: String,
}

impl RequestLogMiddleware {
    pub(crate) fn new(log: Arc<RequestLog>, base_path: String) -> Self {
        Self { log, base_path }
    }
}

impl<S> Middleware<S> for RequestLogMiddleware
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        let method = ctx.method().as_str().to_owned();
        let path = String::from_utf8_lossy(ctx.path()).into_owned();
        let request_id = ctx
            .extensions()
            .get::<keldstone::RequestId>()
            .map(|id| id.as_str().to_owned());
        let record = !(path == self.base_path || path.starts_with(&format!("{}/", self.base_path)));
        let log = Arc::clone(&self.log);
        let started = Instant::now();
        Box::pin(async move {
            let response = next.run(ctx).await;
            if record {
                log.record(
                    &method,
                    &path,
                    response.status().as_u16(),
                    started.elapsed(),
                    request_id.as_deref(),
                );
            }
            response
        })
    }
}

pub(crate) fn requests_response(log: Option<&RequestLog>) -> keldstone::Response {
    let body = match log {
        Some(log) => log.snapshot_json(),
        None => serde_json::json!({
            "enabled": false,
            "capacity": 0,
            "entries": [],
            "aggregates": []
        })
        .to_string(),
    };
    let mut response = json_response(StatusCode::OK, body, None);
    apply_common_headers(&mut response);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded_path(path: &str) -> String {
        let log = RequestLog::new(4);
        log.record("GET", path, 404, Duration::ZERO, None);
        let snapshot: serde_json::Value =
            serde_json::from_str(&log.snapshot_json()).expect("request log snapshot");
        snapshot["entries"][0]["path"]
            .as_str()
            .expect("recorded path")
            .to_owned()
    }

    #[test]
    fn record_truncates_ascii_paths_at_the_byte_limit() {
        let shortest_limit = format!("/{}", "a".repeat(MAX_PATH_BYTES - 1));
        assert_eq!(shortest_limit.len(), MAX_PATH_BYTES);
        assert_eq!(recorded_path(&shortest_limit), shortest_limit);

        let longer = format!("/{}", "a".repeat(MAX_PATH_BYTES + 16));
        let recorded = recorded_path(&longer);
        assert_eq!(recorded.len(), MAX_PATH_BYTES);
        assert_eq!(recorded, shortest_limit);
    }

    #[test]
    fn record_truncates_long_paths_on_a_utf8_boundary() {
        // Place 2-, 3-, and 4-byte characters so that byte MAX_PATH_BYTES
        // falls at every possible intra-character offset. Truncating at that
        // byte used to panic at `str::truncate`.
        for (character, width) in [('é', 2usize), ('€', 3), ('😀', 4)] {
            for split in 1..width {
                let character_start = MAX_PATH_BYTES - split;
                let ascii = "a".repeat(character_start - 1);
                let path = format!("/{ascii}{character}");
                assert!(path.len() > MAX_PATH_BYTES, "{path:?}");
                assert!(!path.is_char_boundary(MAX_PATH_BYTES), "{path:?}");
                let recorded = recorded_path(&path);
                assert_eq!(recorded, format!("/{ascii}"), "{character:?}");
                assert!(recorded.len() <= MAX_PATH_BYTES);
            }
        }
    }

    #[test]
    fn record_keeps_paths_whose_character_starts_at_the_limit() {
        // A multi-byte character that starts exactly at MAX_PATH_BYTES is
        // dropped whole, leaving the complete 512-byte prefix.
        let ascii = "b".repeat(MAX_PATH_BYTES - 1);
        let path = format!("/{ascii}é");
        assert!(path.is_char_boundary(MAX_PATH_BYTES));
        assert_eq!(recorded_path(&path), format!("/{ascii}"));
    }
}
