import {
  metrics as otelMetrics,
  type Counter,
  type Histogram,
  type Meter,
} from "@opentelemetry/api";

import {
  text,
  type RouteResponse,
} from "./response.js";
import type { Handler } from "./types.js";

const LATENCY_BUCKETS = [
  0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10,
] as const;

interface RouteMetricsData {
  statuses: Map<number, number>;
  buckets: number[];
  count: number;
  sumSeconds: number;
}

function emptyRouteData(): RouteMetricsData {
  return {
    statuses: new Map(),
    buckets: LATENCY_BUCKETS.map(() => 0),
    count: 0,
    sumSeconds: 0,
  };
}

function escapeLabel(value: string): string {
  return value
    .replaceAll("\\", "\\\\")
    .replaceAll('"', '\\"')
    .replaceAll("\n", "\\n");
}

/** Options for a metrics registry. */
export interface MetricsOptions {
  /**
   * Enable OpenTelemetry metric instruments. Pass `true` to use the global
   * meter provider, or pass a specific meter. Defaults to disabled.
   */
  openTelemetry?: boolean | Meter;
}

interface OpenTelemetryInstruments {
  requests: Counter;
  duration: Histogram;
}

/** Bounded in-process request metrics with a Prometheus text exporter. */
export class Metrics {
  readonly #routes = new Map<string, Map<string, RouteMetricsData>>();
  readonly #otel: OpenTelemetryInstruments | undefined;

  constructor(options: MetricsOptions = {}) {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new TypeError("metrics options must be an object");
    }
    if (options.openTelemetry === undefined || options.openTelemetry === false) {
      this.#otel = undefined;
    } else {
      const meter =
        options.openTelemetry === true
          ? otelMetrics.getMeter("keldstone")
          : options.openTelemetry;
      if (
        typeof meter !== "object" ||
        meter === null ||
        typeof meter.createCounter !== "function" ||
        typeof meter.createHistogram !== "function"
      ) {
        throw new TypeError("openTelemetry must be a meter or boolean");
      }
      this.#otel = {
        requests: meter.createCounter("http.server.request.count", {
          description: "Total HTTP requests handled",
          unit: "requests",
        }),
        duration: meter.createHistogram("http.server.request.duration", {
          description: "HTTP request duration",
          unit: "s",
        }),
      };
    }
  }

  /** Record one completed request. Latency is in milliseconds. */
  record(
    method: string,
    route: string,
    status: number,
    latencyMs: number,
  ): void {
    let byRoute = this.#routes.get(method);
    if (byRoute === undefined) {
      byRoute = new Map();
      this.#routes.set(method, byRoute);
    }
    let data = byRoute.get(route);
    if (data === undefined) {
      data = emptyRouteData();
      byRoute.set(route, data);
    }
    data.statuses.set(status, (data.statuses.get(status) ?? 0) + 1);
    const seconds = Math.max(0, latencyMs / 1000);
    data.count += 1;
    data.sumSeconds += seconds;
    for (let index = 0; index < LATENCY_BUCKETS.length; index += 1) {
      if (seconds <= LATENCY_BUCKETS[index]) {
        data.buckets[index] += 1;
      }
    }
    if (this.#otel !== undefined) {
      const attributes = {
        "http.request.method": method,
        "http.route": route,
        "http.response.status_code": status,
      };
      this.#otel.requests.add(1, attributes);
      this.#otel.duration.record(seconds, attributes);
    }
  }

  /** Render all recorded metrics in Prometheus text exposition format. */
  renderPrometheus(): string {
    const methods = [...this.#routes.keys()].sort();
    let output = "";
    output +=
      "# HELP keldstone_http_requests_total Total HTTP requests handled.\n";
    output += "# TYPE keldstone_http_requests_total counter\n";
    output +=
      "# HELP keldstone_http_request_duration_seconds HTTP request latency in seconds.\n";
    output +=
      "# TYPE keldstone_http_request_duration_seconds histogram\n";
    for (const method of methods) {
      const byRoute = this.#routes.get(method);
      if (byRoute === undefined) {
        continue;
      }
      const routeNames = [...byRoute.keys()].sort();
      for (const route of routeNames) {
        const data = byRoute.get(route);
        if (data === undefined) {
          continue;
        }
        const methodValue = escapeLabel(method);
        const routeValue = escapeLabel(route);
        const statuses = [...data.statuses.entries()].sort(
          (left, right) => left[0] - right[0],
        );
        for (const [status, count] of statuses) {
          output +=
            `keldstone_http_requests_total{method="${methodValue}",route="${routeValue}",status="${status}"} ${count}\n`;
        }
        for (let index = 0; index < LATENCY_BUCKETS.length; index += 1) {
          output +=
            `keldstone_http_request_duration_seconds_bucket{method="${methodValue}",route="${routeValue}",le="${LATENCY_BUCKETS[index]}"} ${data.buckets[index]}\n`;
        }
        output +=
          `keldstone_http_request_duration_seconds_bucket{method="${methodValue}",route="${routeValue}",le="+Inf"} ${data.count}\n`;
        output +=
          `keldstone_http_request_duration_seconds_sum{method="${methodValue}",route="${routeValue}"} ${data.sumSeconds}\n`;
        output +=
          `keldstone_http_request_duration_seconds_count{method="${methodValue}",route="${routeValue}"} ${data.count}\n`;
      }
    }
    return output;
  }

  /** Return the Prometheus text response. */
  response(): RouteResponse {
    return text(this.renderPrometheus(), {
      headers: {
        "content-type": "text/plain; version=0.0.4; charset=utf-8",
      },
    });
  }

  /** Return a handler that serves the current Prometheus text response. */
  handler(): Handler {
    return () => this.response();
  }
}
