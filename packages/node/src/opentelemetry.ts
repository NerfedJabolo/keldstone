import {
  SpanKind,
  SpanStatusCode,
  trace,
  type Attributes,
  type Tracer,
} from "@opentelemetry/api";

import type { RequestTracer } from "./tracing.js";

/** Options for the OpenTelemetry request tracer adapter. */
export interface OpenTelemetryTracingOptions {
  /** Tracer to use. Defaults to the global provider's `keldstone` tracer. */
  tracer?: Tracer;
}

/**
 * Build a request tracer that emits one `keldstone.request` span per completed
 * request. The span carries the same method/path/request_id/status/latency_ms
 * fields as Keldstone's tracing span.
 */
export function openTelemetryTracing(
  options: OpenTelemetryTracingOptions = {},
): RequestTracer {
  if (
    typeof options !== "object" ||
    options === null ||
    Array.isArray(options)
  ) {
    throw new TypeError("openTelemetry tracing options must be an object");
  }
  const tracer = options.tracer ?? trace.getTracer("keldstone");
  if (
    typeof tracer !== "object" ||
    tracer === null ||
    typeof tracer.startSpan !== "function"
  ) {
    throw new TypeError("tracer must be an OpenTelemetry tracer");
  }
  return (event) => {
    const attributes: Attributes = {
      method: event.method,
      path: event.path,
      status: event.status,
      latency_ms: event.latencyMs,
      ...(event.requestId === undefined
        ? {}
        : { request_id: event.requestId }),
    };
    const started = Date.now() - Math.max(0, event.latencyMs);
    const span = tracer.startSpan("keldstone.request", {
      kind: SpanKind.SERVER,
      attributes,
      startTime: new Date(started),
    });
    if (typeof span.setAttribute === "function") {
      span.setAttribute("latency_ms", event.latencyMs);
    }
    if (event.status >= 500 && typeof span.setStatus === "function") {
      span.setStatus({ code: SpanStatusCode.ERROR });
    }
    span.end();
  };
}
