import test from "node:test";
import assert from "node:assert/strict";

import {
  filterTimelineEntries,
  formatMetricLabels,
  formatTimelineTimestamp,
  parseMetricsText,
  timelineMethods,
  timelineStatusClass,
  timelineStatusTone,
} from "../../assets/modules/observability.js";

test("Prometheus text parsing extracts samples, labels, and escapes", () => {
  const text = [
    "# HELP keldstone_http_requests_total Total HTTP requests handled.",
    "# TYPE keldstone_http_requests_total counter",
    'keldstone_http_requests_total{method="GET",route="/users/{id}",status="200"} 3',
    'keldstone_http_request_duration_seconds_bucket{method="GET",route="/users/{id}",le="0.005"} 2',
    'custom_metric{note="a \\"quote\\" and \\\\ slash"} 0.5',
    "no_labels 7",
    "metric_with_timestamp 1 1700000000",
    "not a metric line",
    '{broken} 1',
    'metric{unterminated="value} 1',
    "# trailing comment",
    "",
  ].join("\n");
  const samples = parseMetricsText(text);
  assert.equal(samples.length, 5);
  assert.deepEqual(samples[0], {
    name: "keldstone_http_requests_total",
    labels: [
      { name: "method", value: "GET" },
      { name: "route", value: "/users/{id}" },
      { name: "status", value: "200" },
    ],
    value: "3",
  });
  assert.equal(
    formatMetricLabels(samples[1].labels),
    'method="GET", route="/users/{id}", le="0.005"',
  );
  assert.equal(samples[2].labels[0].value, 'a "quote" and \\ slash');
  assert.equal(
    formatMetricLabels(samples[2].labels),
    'note="a \\"quote\\" and \\\\ slash"',
  );
  assert.deepEqual(samples[3], { name: "no_labels", labels: [], value: "7" });
  assert.equal(samples[4].value, "1");
  assert.deepEqual(parseMetricsText(""), []);
  assert.deepEqual(parseMetricsText("# only comments\n\n"), []);
  assert.deepEqual(parseMetricsText("metric_without_value"), []);
});

test("timeline filters match query, method, and status class", () => {
  const entries = [
    {
      method: "GET",
      path: "/users/1",
      status: 200,
      durationMs: 12,
      timestamp: 1700000000,
      requestId: "req-1",
    },
    {
      method: "POST",
      path: "/orders",
      status: 503,
      durationMs: 90,
      timestamp: 1700000001,
      requestId: null,
    },
    {
      method: "GET",
      path: "/orders/9",
      status: 404,
      durationMs: 5,
      timestamp: 1700000002,
      requestId: "req-3",
    },
  ];
  assert.deepEqual(filterTimelineEntries(entries), entries);
  assert.deepEqual(filterTimelineEntries(entries, { query: "REQ-1" }), [entries[0]]);
  assert.deepEqual(filterTimelineEntries(entries, { query: "post" }), [entries[1]]);
  assert.deepEqual(filterTimelineEntries(entries, { query: "404" }), [entries[2]]);
  assert.deepEqual(filterTimelineEntries(entries, { method: "post" }), [entries[1]]);
  assert.deepEqual(filterTimelineEntries(entries, { statusClass: "4xx" }), [entries[2]]);
  assert.deepEqual(filterTimelineEntries(entries, { statusClass: "5xx" }), [entries[1]]);
  assert.deepEqual(
    filterTimelineEntries(entries, { method: "GET", statusClass: "2xx" }),
    [entries[0]],
  );
  assert.deepEqual(filterTimelineEntries(entries, { query: "/missing" }), []);
  assert.deepEqual(filterTimelineEntries(null), []);
  assert.deepEqual(timelineMethods(entries), ["GET", "POST"]);
  assert.deepEqual(timelineMethods(null), []);
});

test("timeline status classes, tones, and timestamps are stable", () => {
  assert.equal(timelineStatusClass(200), "2xx");
  assert.equal(timelineStatusClass(404), "4xx");
  assert.equal(timelineStatusClass(503), "5xx");
  assert.equal(timelineStatusClass(99), "");
  assert.equal(timelineStatusClass("not-a-status"), "");
  assert.equal(timelineStatusTone(204), "ok");
  assert.equal(timelineStatusTone(302), "ok");
  assert.equal(timelineStatusTone(404), "warn");
  assert.equal(timelineStatusTone(500), "error");
  assert.equal(timelineStatusTone("bad"), "");
  assert.equal(formatTimelineTimestamp(0), "1970-01-01 00:00:00 UTC");
  assert.equal(formatTimelineTimestamp(1700000000), "2023-11-14 22:13:20 UTC");
  assert.equal(formatTimelineTimestamp("bad"), "unknown time");
});
