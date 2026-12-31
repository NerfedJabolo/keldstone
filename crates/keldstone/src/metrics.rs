//! Low-cardinality HTTP metrics with a Prometheus text exporter.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use http::header::{self, HeaderValue};
use http::{Method, StatusCode};

use crate::{RawCtx, RawHandler, Response};

#[cfg(feature = "otel")]
use opentelemetry::KeyValue;
#[cfg(feature = "otel")]
use opentelemetry::metrics::{Counter, Histogram};

const LATENCY_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

type RouteMap = HashMap<Method, HashMap<Box<str>, Arc<RouteMetrics>>>;

/// A bounded, in-process metrics registry with a Prometheus text exporter.
#[derive(Clone, Debug)]
pub struct Metrics {
    inner: Arc<MetricsInner>,
}

#[derive(Debug)]
struct MetricsInner {
    routes: RwLock<RouteMap>,
    #[cfg(feature = "otel")]
    otel: OtelMetrics,
}

#[cfg(feature = "otel")]
#[derive(Debug)]
struct OtelMetrics {
    requests: Counter<u64>,
    duration: Histogram<f64>,
}

#[derive(Debug, Default)]
struct RouteMetrics {
    data: Mutex<RouteData>,
}

#[derive(Debug, Default)]
struct RouteData {
    statuses: BTreeMap<u16, u64>,
    buckets: [u64; LATENCY_BUCKETS.len()],
    count: u64,
    sum_seconds: f64,
}

impl Metrics {
    /// Create an empty metrics registry.
    pub fn new() -> Self {
        #[cfg(feature = "otel")]
        let otel = {
            let meter = opentelemetry::global::meter("keldstone");
            OtelMetrics {
                requests: meter
                    .u64_counter("http.server.request.count")
                    .with_description("Total HTTP requests handled")
                    .with_unit("requests")
                    .build(),
                duration: meter
                    .f64_histogram("http.server.request.duration")
                    .with_description("HTTP request duration")
                    .with_unit("s")
                    .build(),
            }
        };
        Self {
            inner: Arc::new(MetricsInner {
                routes: RwLock::new(HashMap::new()),
                #[cfg(feature = "otel")]
                otel,
            }),
        }
    }

    /// Record one completed request.
    pub fn record(&self, method: &Method, route: &str, status: StatusCode, latency: Duration) {
        let metrics = self.route_metrics(method, route);
        let mut data = metrics
            .data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *data.statuses.entry(status.as_u16()).or_insert(0) += 1;
        let seconds = latency.as_secs_f64();
        data.count += 1;
        data.sum_seconds += seconds;
        for (index, bucket) in LATENCY_BUCKETS.iter().enumerate() {
            if seconds <= *bucket {
                data.buckets[index] += 1;
            }
        }
        drop(data);
        #[cfg(feature = "otel")]
        {
            let attributes = [
                KeyValue::new("http.request.method", method.as_str().to_owned()),
                KeyValue::new("http.route", route.to_owned()),
                KeyValue::new("http.response.status_code", i64::from(status.as_u16())),
            ];
            self.inner.otel.requests.add(1, &attributes);
            self.inner.otel.duration.record(seconds, &attributes);
        }
    }

    /// Render all recorded metrics in Prometheus text exposition format.
    pub fn render_prometheus(&self) -> String {
        let routes = self
            .inner
            .routes
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut methods = routes.keys().collect::<Vec<_>>();
        methods.sort_by(|left, right| left.as_str().cmp(right.as_str()));

        let mut output = String::new();
        output.push_str("# HELP keldstone_http_requests_total Total HTTP requests handled.\n");
        output.push_str("# TYPE keldstone_http_requests_total counter\n");
        output.push_str(
            "# HELP keldstone_http_request_duration_seconds HTTP request latency in seconds.\n",
        );
        output.push_str("# TYPE keldstone_http_request_duration_seconds histogram\n");

        for method in methods {
            let Some(route_map) = routes.get(method) else {
                continue;
            };
            let mut route_names = route_map.keys().map(|route| &**route).collect::<Vec<_>>();
            route_names.sort_unstable();
            for route in route_names {
                let Some(metrics) = route_map.get(route) else {
                    continue;
                };
                let data = metrics
                    .data
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let method_value = escape_label(method.as_str());
                let route_value = escape_label(route);
                for (status, count) in &data.statuses {
                    let _ = writeln!(
                        output,
                        "keldstone_http_requests_total{{method=\"{method_value}\",route=\"{route_value}\",status=\"{status}\"}} {count}"
                    );
                }
                for (index, bucket) in LATENCY_BUCKETS.iter().enumerate() {
                    let _ = writeln!(
                        output,
                        "keldstone_http_request_duration_seconds_bucket{{method=\"{method_value}\",route=\"{route_value}\",le=\"{bucket}\"}} {}",
                        data.buckets[index]
                    );
                }
                let _ = writeln!(
                    output,
                    "keldstone_http_request_duration_seconds_bucket{{method=\"{method_value}\",route=\"{route_value}\",le=\"+Inf\"}} {}",
                    data.count
                );
                let _ = writeln!(
                    output,
                    "keldstone_http_request_duration_seconds_sum{{method=\"{method_value}\",route=\"{route_value}\"}} {}",
                    data.sum_seconds
                );
                let _ = writeln!(
                    output,
                    "keldstone_http_request_duration_seconds_count{{method=\"{method_value}\",route=\"{route_value}\"}} {}",
                    data.count
                );
            }
        }
        output
    }

    fn route_metrics(&self, method: &Method, route: &str) -> Arc<RouteMetrics> {
        {
            let routes = self
                .inner
                .routes
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(metrics) = routes.get(method).and_then(|methods| methods.get(route)) {
                return metrics.clone();
            }
        }
        let mut routes = self
            .inner
            .routes
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        routes
            .entry(method.clone())
            .or_default()
            .entry(route.into())
            .or_insert_with(|| Arc::new(RouteMetrics::default()))
            .clone()
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> RawHandler<S> for Metrics
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

    fn call(&self, _ctx: RawCtx<S>) -> Self::Future {
        let body = self.render_prometheus().into_bytes();
        Box::pin(async move {
            let mut response = Response::full(StatusCode::OK, body);
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
            );
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            response
        })
    }
}

fn escape_label(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            _ => escaped.push(character),
        }
    }
    escaped
}
