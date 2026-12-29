# keldstone-telemetry

Optional tracing/OpenTelemetry setup for Keldstone applications.

```rust
let guard = keldstone_telemetry::Telemetry::builder("my-service").init()?;
```

The default `fmt` feature installs a structured `tracing` subscriber. The
`otel` feature adds an OpenTelemetry tracer provider and span layer. The guard
keeps the providers alive and shuts them down on drop. `otlp` adds an OTLP/HTTP
trace exporter, `otlp-metrics` a metric exporter with a configurable interval,
and `otlp-logs` a tracing log bridge and log exporter. Set `.otlp_endpoint(...)`
or `OTEL_EXPORTER_OTLP_ENDPOINT`; signal-specific environment variables are also
honored.

SQLx query instrumentation and panel trace views remain follow-up work; core
Keldstone keeps its default dependency graph unchanged.
