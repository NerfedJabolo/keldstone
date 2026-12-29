//! Optional tracing/OpenTelemetry initialization.

use std::fmt;
use std::time::Duration;

/// Telemetry initialization failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryError(String);

impl fmt::Display for TelemetryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for TelemetryError {}

/// Telemetry builder.
#[derive(Debug, Clone)]
pub struct Telemetry {
    service_name: String,
    service_version: Option<String>,
    otlp_endpoint: Option<String>,
    metrics_interval: Option<Duration>,
}

impl Telemetry {
    /// Start configuring telemetry for one service.
    pub fn builder(service_name: impl Into<String>) -> Self {
        Self {
            service_name: service_name.into(),
            service_version: None,
            otlp_endpoint: None,
            metrics_interval: None,
        }
    }

    /// Set the service version resource attribute.
    pub fn service_version(mut self, version: impl Into<String>) -> Self {
        self.service_version = Some(version.into());
        self
    }

    /// Set the OTLP/HTTP endpoint (requires an `otlp` feature).
    pub fn otlp_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.otlp_endpoint = Some(endpoint.into());
        self
    }

    /// Set the OTLP metrics export interval (requires `otlp-metrics`).
    pub fn metrics_interval(mut self, interval: Duration) -> Self {
        self.metrics_interval = Some(interval);
        self
    }

    /// Initialize telemetry and return a shutdown guard.
    pub fn init(self) -> Result<TelemetryGuard, TelemetryError> {
        let _ = (
            &self.service_name,
            &self.service_version,
            &self.metrics_interval,
        );
        #[cfg(feature = "fmt")]
        {
            use tracing_subscriber::layer::SubscriberExt;
            #[cfg(feature = "otel")]
            let guard = {
                use opentelemetry::KeyValue;
                use opentelemetry::trace::TracerProvider as _;
                use opentelemetry_sdk::Resource;
                use opentelemetry_sdk::propagation::TraceContextPropagator;
                use opentelemetry_sdk::trace::SdkTracerProvider;
                use tracing_subscriber::util::SubscriberInitExt;
                opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
                let mut attributes = vec![KeyValue::new("service.name", self.service_name.clone())];
                if let Some(version) = &self.service_version {
                    attributes.push(KeyValue::new("service.version", version.clone()));
                }
                let endpoint = |signal: &str| {
                    self.otlp_endpoint.clone().or_else(|| {
                        std::env::var(signal)
                            .ok()
                            .or_else(|| std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok())
                    })
                };
                let _ = &endpoint;
                let mut provider_builder = SdkTracerProvider::builder().with_resource(
                    Resource::builder()
                        .with_attributes(attributes.clone())
                        .build(),
                );
                #[cfg(feature = "otlp")]
                {
                    use opentelemetry_otlp::{SpanExporter, WithExportConfig};
                    if let Some(endpoint) = endpoint("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") {
                        let exporter = SpanExporter::builder()
                            .with_http()
                            .with_endpoint(endpoint)
                            .build()
                            .map_err(|error| TelemetryError(error.to_string()))?;
                        provider_builder = provider_builder.with_batch_exporter(exporter);
                    }
                }
                let provider = provider_builder.build();
                let tracer = provider.tracer("rustify");
                let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
                #[cfg(feature = "otlp-metrics")]
                let meter_provider = {
                    use opentelemetry::global;
                    use opentelemetry_otlp::{MetricExporter, WithExportConfig};
                    use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
                    let mut builder = SdkMeterProvider::builder().with_resource(
                        Resource::builder()
                            .with_attributes(attributes.clone())
                            .build(),
                    );
                    if let Some(endpoint) = endpoint("OTEL_EXPORTER_OTLP_METRICS_ENDPOINT") {
                        let exporter = MetricExporter::builder()
                            .with_http()
                            .with_endpoint(endpoint)
                            .build()
                            .map_err(|error| TelemetryError(error.to_string()))?;
                        let interval = self
                            .metrics_interval
                            .unwrap_or_else(|| Duration::from_secs(60));
                        builder = builder.with_reader(
                            PeriodicReader::builder(exporter)
                                .with_interval(interval)
                                .build(),
                        );
                    }
                    let provider = builder.build();
                    global::set_meter_provider(provider.clone());
                    provider
                };
                #[cfg(feature = "otlp-logs")]
                let logger_provider = {
                    use opentelemetry_otlp::{LogExporter, WithExportConfig};
                    use opentelemetry_sdk::logs::SdkLoggerProvider;
                    let mut builder = SdkLoggerProvider::builder()
                        .with_resource(Resource::builder().with_attributes(attributes).build());
                    if let Some(endpoint) = endpoint("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT") {
                        let exporter = LogExporter::builder()
                            .with_http()
                            .with_endpoint(endpoint)
                            .build()
                            .map_err(|error| TelemetryError(error.to_string()))?;
                        builder = builder.with_batch_exporter(exporter);
                    }
                    builder.build()
                };
                let filter = tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
                let subscriber = tracing_subscriber::registry()
                    .with(filter)
                    .with(otel_layer)
                    .with(tracing_subscriber::fmt::layer());
                #[cfg(feature = "otlp-logs")]
                let subscriber = subscriber.with(
                    opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(
                        &logger_provider,
                    ),
                );
                subscriber
                    .try_init()
                    .map_err(|error| TelemetryError(error.to_string()))?;
                TelemetryGuard {
                    #[cfg(feature = "otel")]
                    provider: Some(provider),
                    #[cfg(feature = "otlp-metrics")]
                    meter_provider: Some(meter_provider),
                    #[cfg(feature = "otlp-logs")]
                    logger_provider: Some(logger_provider),
                }
            };
            #[cfg(not(feature = "otel"))]
            let guard = {
                use tracing_subscriber::util::SubscriberInitExt;
                let filter = tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
                tracing_subscriber::registry()
                    .with(filter)
                    .with(tracing_subscriber::fmt::layer())
                    .try_init()
                    .map_err(|error| TelemetryError(error.to_string()))?;
                TelemetryGuard {}
            };
            Ok(guard)
        }
        #[cfg(not(feature = "fmt"))]
        {
            Err(TelemetryError(
                "telemetry was built without the `fmt` or `otel` initialization feature".to_owned(),
            ))
        }
    }
}

/// Guard that keeps telemetry providers alive and flushes them on drop.
pub struct TelemetryGuard {
    #[cfg(feature = "otel")]
    provider: Option<opentelemetry_sdk::trace::SdkTracerProvider>,
    #[cfg(feature = "otlp-metrics")]
    meter_provider: Option<opentelemetry_sdk::metrics::SdkMeterProvider>,
    #[cfg(feature = "otlp-logs")]
    logger_provider: Option<opentelemetry_sdk::logs::SdkLoggerProvider>,
}

impl TelemetryGuard {
    /// Flush and stop configured telemetry providers.
    pub fn shutdown(mut self) {
        self.flush();
    }

    fn flush(&mut self) {
        #[cfg(feature = "otel")]
        if let Some(provider) = self.provider.take() {
            let _ = provider.shutdown();
        }
        #[cfg(feature = "otlp-metrics")]
        if let Some(provider) = self.meter_provider.take() {
            let _ = provider.shutdown();
        }
        #[cfg(feature = "otlp-logs")]
        if let Some(provider) = self.logger_provider.take() {
            let _ = provider.shutdown();
        }
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "fmt")]
    #[test]
    fn fmt_initialization_returns_a_guard() {
        let mut builder = Telemetry::builder("rustify-test").service_version("1.0.0");
        #[cfg(feature = "otlp")]
        {
            builder = builder.otlp_endpoint("http://127.0.0.1:1");
        }
        let guard = builder.init().expect("initialize telemetry");
        drop(guard);
    }
}
