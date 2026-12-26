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

/** Bounded in-process request metrics with a Prometheus text exporter. */
export class Metrics {
  readonly #routes = new Map<string, Map<string, RouteMetricsData>>();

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
  }

  /** Render all recorded metrics in Prometheus text exposition format. */
  renderPrometheus(): string {
    const methods = [...this.#routes.keys()].sort();
    let output = "";
    output +=
      "# HELP rustify_http_requests_total Total HTTP requests handled.\n";
    output += "# TYPE rustify_http_requests_total counter\n";
    output +=
      "# HELP rustify_http_request_duration_seconds HTTP request latency in seconds.\n";
    output +=
      "# TYPE rustify_http_request_duration_seconds histogram\n";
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
            `rustify_http_requests_total{method="${methodValue}",route="${routeValue}",status="${status}"} ${count}\n`;
        }
        for (let index = 0; index < LATENCY_BUCKETS.length; index += 1) {
          output +=
            `rustify_http_request_duration_seconds_bucket{method="${methodValue}",route="${routeValue}",le="${LATENCY_BUCKETS[index]}"} ${data.buckets[index]}\n`;
        }
        output +=
          `rustify_http_request_duration_seconds_bucket{method="${methodValue}",route="${routeValue}",le="+Inf"} ${data.count}\n`;
        output +=
          `rustify_http_request_duration_seconds_sum{method="${methodValue}",route="${routeValue}"} ${data.sumSeconds}\n`;
        output +=
          `rustify_http_request_duration_seconds_count{method="${methodValue}",route="${routeValue}"} ${data.count}\n`;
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
