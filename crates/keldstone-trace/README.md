# keldstone-trace

Small W3C Trace Context parsing/formatting helpers shared by Keldstone's core,
outbound client, jobs, and notification companions. The optional `otel` feature
bridges to OpenTelemetry contexts and tracing spans.

`TraceContext::headers()` is the recommended sender helper: it always returns
`traceparent` and only includes the `tracestate` pair when a non-empty tracestate
is present, so callers never emit an empty W3C `tracestate` header. The legacy
`header_pairs()` is deprecated and remains available for 1.x source
compatibility; it always returns a fixed two-element array.
