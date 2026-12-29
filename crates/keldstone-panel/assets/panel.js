import {
  availableKinds,
  availableMethods,
  availableTags,
  filterRoutes,
  routeKey,
  routeLabel,
} from "./modules/catalog.js";
import {
  buildRawRequest,
  buildRequestUrl,
  buildTypedRequest,
  missingRequiredFields,
} from "./modules/request.js";
import {
  constraintsLabel,
  schemaExample,
  schemaLabel,
} from "./modules/schema.js";
import { curlSnippet, fetchSnippet } from "./modules/snippets.js";
import {
  parseJsonMaybe,
  parseNdjsonText,
  parseSseText,
} from "./modules/streaming.js";
import { createHistory, historyLabel } from "./modules/history.js";
import {
  clearSaved,
  loadSaved,
  removeSaved,
  saveRequest,
} from "./modules/saved.js";
import {
  applyEnvironmentHeaders,
  loadEnvironments,
  removeEnvironment,
  saveEnvironment,
} from "./modules/environments.js";
import {
  filterTimelineEntries,
  formatMetricLabels,
  formatTimelineTimestamp,
  parseMetricsText,
  timelineMethods,
  timelineStatusTone,
} from "./modules/observability.js";

const MAX_STREAM_ITEMS = 500;
const MAX_RESPONSE_TEXT = 2 * 1024 * 1024;
const MAX_BYTE_PREVIEW = 8192;
const VIEW_TITLES = {
  route: "Routes",
  requests: "Request log",
  timeline: "Request timeline",
  metrics: "Metrics",
  jobs: "Jobs",
  mail: "Mail",
};

let nextId = 0;
const history = createHistory();

const state = {
  meta: null,
  routes: [],
  filters: { query: "", method: "", kind: "", tag: "" },
  selectedKey: null,
  activeAbort: null,
  activeWebSocket: null,
  runToken: 0,
  view: "route",
};

function el(tag, options = {}, ...children) {
  const node = document.createElement(tag);
  if (options.className) node.className = options.className;
  if (options.text !== undefined) node.textContent = String(options.text);
  if (options.attrs) {
    for (const [name, value] of Object.entries(options.attrs)) {
      if (value === undefined || value === null || value === false) continue;
      if (value === true) node.setAttribute(name, "");
      else node.setAttribute(name, String(value));
    }
  }
  if (options.hidden) node.hidden = true;
  for (const child of children.flat(Infinity)) {
    if (child === undefined || child === null || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

function clear(node) {
  node.replaceChildren();
}

function methodBadge(method, className = "method-badge") {
  const lower = String(method).toLowerCase();
  return el("span", {
    className: `${className} method-${lower}`,
    text: method,
  });
}

function addText(parent, className, text) {
  parent.append(el("span", { className, text }));
}

function currentRoute() {
  return state.routes.find((route) => routeKey(route) === state.selectedKey);
}

async function fetchJson(relative) {
  const url = new URL(relative, document.baseURI);
  const response = await fetch(url, {
    credentials: "same-origin",
    cache: "no-store",
  });
  if (!response.ok) {
    throw new Error(`request to ${relative} returned ${response.status}`);
  }
  return response.json();
}

async function fetchText(relative) {
  const url = new URL(relative, document.baseURI);
  const response = await fetch(url, {
    credentials: "same-origin",
    cache: "no-store",
  });
  if (!response.ok) {
    let detail = "";
    try {
      const problem = await response.json();
      if (typeof problem?.detail === "string" && problem.detail.length > 0) {
        detail = ` — ${problem.detail}`;
      }
    } catch {
      // The response may not be Problem Details.
    }
    throw new Error(`request to ${relative} returned ${response.status}${detail}`);
  }
  return response.text();
}

async function init() {
  const search = document.getElementById("route-search");
  const method = document.getElementById("method-filter");
  const kind = document.getElementById("kind-filter");
  const tag = document.getElementById("tag-filter");
  search.addEventListener("input", () => {
    state.filters.query = search.value;
    renderRouteList();
  });
  method.addEventListener("change", () => {
    state.filters.method = method.value;
    renderRouteList();
  });
  kind.addEventListener("change", () => {
    state.filters.kind = kind.value;
    renderRouteList();
  });
  tag.addEventListener("change", () => {
    state.filters.tag = tag.value;
    renderRouteList();
  });

  try {
    const [meta, catalog] = await Promise.all([
      fetchJson("api/meta.json"),
      fetchJson("api/catalog.json"),
    ]);
    state.meta = meta;
    state.routes = Array.isArray(catalog.routes) ? catalog.routes : [];
    populateFilters();
    renderHistory();
    renderExportActions();
    document.getElementById("sidebar-note").textContent =
      `Panel ${meta.panelVersion ?? "?"} · API ${meta.apiVersion ?? "?"} · ` +
      `${state.routes.length} route${state.routes.length === 1 ? "" : "s"}`;
    if (state.routes.length > 0) {
      state.selectedKey = routeKey(state.routes[0]);
    }
    renderRouteList();
    renderDetail();
  } catch (error) {
    document.getElementById("detail").replaceChildren(
      el("div", {
        className: "empty-state",
        text: `Could not load the route catalog: ${error instanceof Error ? error.message : String(error)}`,
      }),
    );
    document.getElementById("route-count").textContent = "Catalog unavailable";
  }
}

function renderHistory() {
  const container = document.getElementById("history-list");
  if (!container) return;
  clear(container);
  if (history.items().length === 0) {
    container.append(el("div", { className: "muted history-empty", text: "No requests yet." }));
    return;
  }
  for (const entry of history.items()) {
    const button = el("button", {
      className: "history-item",
      attrs: { type: "button", title: historyLabel(entry) },
      text: historyLabel(entry),
    });
    button.addEventListener("click", () => {
      const match = state.routes.find(
        (route) => route.method === entry.method && route.path === entry.path,
      );
      if (match) {
        state.selectedKey = routeKey(match);
        state.view = "route";
        renderExportActions();
        renderRouteList();
        renderDetail();
      }
    });
    container.append(button);
  }
}

function populateFilters() {
  const method = document.getElementById("method-filter");
  const kind = document.getElementById("kind-filter");
  const tag = document.getElementById("tag-filter");
  for (const value of availableMethods(state.routes)) {
    method.append(el("option", { text: value, attrs: { value } }));
  }
  for (const value of availableKinds(state.routes)) {
    kind.append(el("option", { text: value, attrs: { value } }));
  }
  for (const value of availableTags(state.routes)) {
    tag.append(el("option", { text: value, attrs: { value } }));
  }
}

function renderExportActions() {
  const container = document.getElementById("export-actions");
  clear(container);
  const exports = state.meta?.exports ?? {};
  const entries = [
    { key: "manifestV5", file: "api/manifest-v5.json", label: "Manifest v5" },
    { key: "openapi", file: "api/openapi.json", label: "OpenAPI" },
  ];
  for (const entry of entries) {
    const status = exports[entry.key];
    if (status?.available) {
      container.append(
        el("a", {
          className: "button",
          text: entry.label,
          attrs: { href: entry.file, download: "" },
        }),
      );
    } else {
      const error = status?.error ? ` — ${status.error}` : "";
      container.append(
        el("span", {
          className: "button-unavailable",
          text: `${entry.label} unavailable`,
          attrs: { title: error.trim() || "Export unavailable" },
        }),
      );
    }
  }
  const viewButton = (view, label) => {
    const button = el("button", {
      className: `button${state.view === view ? " primary" : ""}`,
      text: label,
      attrs: { type: "button" },
    });
    button.addEventListener("click", () => {
      state.view = view;
      renderExportActions();
      renderDetail();
    });
    return button;
  };
  if (state.meta?.features?.requestLog) {
    container.append(viewButton("requests", "Request log"));
    container.append(viewButton("timeline", "Request timeline"));
  }
  if (state.meta?.features?.jobs) {
    container.append(viewButton("jobs", "Jobs"));
  }
  if (state.meta?.features?.mail) {
    container.append(viewButton("mail", "Mail"));
  }
  container.append(viewButton("metrics", "Metrics"));
  if (state.view !== "route") {
    container.append(viewButton("route", "Routes"));
  }
}

function renderRouteList() {
  const list = document.getElementById("route-list");
  const count = document.getElementById("route-count");
  const routes = filterRoutes(state.routes, state.filters);
  clear(list);
  count.textContent = `${routes.length} of ${state.routes.length} routes`;
  if (routes.length === 0) {
    list.append(el("div", { className: "muted", text: "No routes match these filters." }));
    return;
  }
  for (const route of routes) {
    const key = routeKey(route);
    const item = el("button", {
      className: `route-item${key === state.selectedKey ? " active" : ""}`,
      attrs: { type: "button" },
    });
    const head = el("div", { className: "route-item-head" });
    head.append(
      el("span", {
        className: `route-item-method method-${route.method.toLowerCase()}`,
        text: route.method,
      }),
      el("span", { className: "route-item-path", text: route.path }),
    );
    const metaParts = [route.kind];
    const label = routeLabel(route);
    if (label !== route.path) metaParts.push(label);
    if (route.requestStreaming) metaParts.push("streaming input");
    if (route.tags?.length) metaParts.push(route.tags[0]);
    const meta = el("div", { className: "route-item-meta", text: metaParts.join(" · ") });
    item.append(head, meta);
    item.addEventListener("click", () => {
      state.selectedKey = key;
      state.view = "route";
      state.activeAbort?.abort();
      renderExportActions();
      renderRouteList();
      renderDetail();
    });
    list.append(item);
  }
}

function renderDetail() {
  const container = document.getElementById("detail");
  const pageTitle = document.getElementById("page-title");
  if (pageTitle) {
    pageTitle.textContent = VIEW_TITLES[state.view] ?? "Routes";
  }
  if (state.view === "requests") {
    renderRequestsView(container);
    return;
  }
  if (state.view === "timeline") {
    renderTimelineView(container);
    return;
  }
  if (state.view === "metrics") {
    renderMetricsView(container);
    return;
  }
  if (state.view === "jobs") {
    renderJobsView(container);
    return;
  }
  if (state.view === "mail") {
    renderMailView(container);
    return;
  }
  const route = currentRoute();
  clear(container);
  if (!route) {
    container.append(el("div", { className: "empty-state", text: "Select a route to inspect it." }));
    return;
  }
  container.append(renderRouteHeader(route));
  container.append(renderContractSection(route));
  container.append(buildTester(route));
}

function renderRequestsView(container) {
  clear(container);
  const header = el("header", { className: "route-header" });
  const top = el("div", { className: "route-header-top" });
  const refresh = el("button", { className: "button", text: "Refresh", attrs: { type: "button" } });
  top.append(el("h2", { text: "Request log" }), refresh);
  header.append(
    top,
    el("p", { className: "tester-subtitle", text: "Metadata only: method, path, status, latency, timestamp. No headers, query strings, or bodies." }),
  );
  const body = el("div");
  container.append(header, body);
  const load = async () => {
    clear(body);
    body.append(el("div", { className: "empty-state", text: "Loading request log…" }));
    try {
      const data = await fetchJson("api/requests.json");
      clear(body);
      if (!data.enabled) {
        body.append(el("div", { className: "info-box", text: "Request logging is not enabled for this panel." }));
        return;
      }
      if (!data.entries?.length) {
        body.append(el("div", { className: "empty-state", text: "No requests recorded yet." }));
        return;
      }
      const entries = el("div", { className: "saved-list" });
      for (const entry of data.entries) {
        const row = el("div", { className: "saved-row" });
        row.append(
          el("span", { className: `method-badge method-${String(entry.method).toLowerCase()}`, text: entry.method }),
          el("code", { text: entry.path }),
          el("span", { className: "muted", text: `${entry.status} · ${entry.durationMs} ms` }),
        );
        if (entry.requestId) {
          row.append(el("span", { className: "muted", text: `request ${entry.requestId}` }));
        }
        entries.append(row);
      }
      body.append(entries);
      if (data.aggregates?.length) {
        body.append(el("h3", { text: "Aggregates" }));
        for (const aggregate of data.aggregates) {
          body.append(
            el("div", {
              className: "muted",
              text: `${aggregate.route} · ${aggregate.count} request${aggregate.count === 1 ? "" : "s"} · avg ${aggregate.averageMs} ms`,
            }),
          );
        }
      }
    } catch (error) {
      clear(body);
      body.append(
        el("div", {
          className: "warning-box",
          text: `Request log unavailable: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
    }
  };
  refresh.addEventListener("click", () => void load());
  void load();
}

function renderTimelineView(container) {
  clear(container);
  const header = el("header", { className: "route-header" });
  const top = el("div", { className: "route-header-top" });
  const refresh = el("button", { className: "button", text: "Refresh", attrs: { type: "button" } });
  top.append(el("h2", { text: "Request timeline" }), refresh);
  header.append(
    top,
    el("p", {
      className: "tester-subtitle",
      text: "Time-ordered (newest first) view of the bounded, metadata-only request log.",
    }),
  );
  const body = el("div");
  container.append(header, body);

  const filters = { query: "", method: "", statusClass: "" };
  let entries = [];
  let list = null;
  let count = null;

  function renderEntries() {
    if (!list) return;
    clear(list);
    const filtered = filterTimelineEntries(entries, filters);
    if (count) {
      count.textContent = `${filtered.length} of ${entries.length} request${entries.length === 1 ? "" : "s"}`;
    }
    if (filtered.length === 0) {
      list.append(el("div", { className: "muted", text: "No requests match these filters." }));
      return;
    }
    for (const entry of filtered) {
      const instant = new Date(Number(entry.timestamp) * 1000);
      const datetime = Number.isNaN(instant.getTime()) ? undefined : instant.toISOString();
      const tone = timelineStatusTone(entry.status);
      const row = el("div", { className: "timeline-row" });
      row.append(
        el("time", {
          className: "timeline-time",
          text: formatTimelineTimestamp(entry.timestamp),
          attrs: { datetime },
        }),
        methodBadge(entry.method),
        el("code", { className: "timeline-path", text: entry.path }),
        el("span", {
          className: `status-badge${tone ? ` ${tone}` : ""}`,
          text: entry.status,
        }),
        el("span", { className: "response-meta", text: `${entry.durationMs} ms` }),
        entry.requestId
          ? el("code", { className: "timeline-request-id", text: `request ${entry.requestId}` })
          : el("span", { className: "muted", text: "no request ID" }),
      );
      list.append(row);
    }
  }

  function buildControls() {
    const search = el("input", {
      className: "text-input",
      attrs: {
        type: "search",
        placeholder: "Path, request ID, method, status…",
        "aria-label": "Filter request timeline",
        autocomplete: "off",
        spellcheck: "false",
      },
    });
    search.value = filters.query;
    search.addEventListener("input", () => {
      filters.query = search.value;
      renderEntries();
    });

    const methodSelect = el("select", {
      className: "select-input",
      attrs: { "aria-label": "Filter timeline by method" },
    });
    methodSelect.append(el("option", { text: "All methods", attrs: { value: "" } }));
    for (const method of timelineMethods(entries)) {
      methodSelect.append(el("option", { text: method, attrs: { value: method } }));
    }
    methodSelect.value = filters.method;
    methodSelect.addEventListener("change", () => {
      filters.method = methodSelect.value;
      renderEntries();
    });

    const statusSelect = el("select", {
      className: "select-input",
      attrs: { "aria-label": "Filter timeline by status class" },
    });
    for (const [value, label] of [
      ["", "All statuses"],
      ["2xx", "2xx"],
      ["3xx", "3xx"],
      ["4xx", "4xx"],
      ["5xx", "5xx"],
    ]) {
      statusSelect.append(el("option", { text: label, attrs: { value } }));
    }
    statusSelect.value = filters.statusClass;
    statusSelect.addEventListener("change", () => {
      filters.statusClass = statusSelect.value;
      renderEntries();
    });

    return el("div", { className: "timeline-controls" }, search, methodSelect, statusSelect);
  }

  const load = async () => {
    clear(body);
    body.append(el("div", { className: "empty-state", text: "Loading request timeline…" }));
    try {
      const data = await fetchJson("api/requests.json");
      entries = Array.isArray(data.entries) ? data.entries : [];
      clear(body);
      if (!data.enabled) {
        body.append(
          el("div", {
            className: "info-box",
            text: "Request logging is not enabled for this panel. Add Panel::with_request_log(capacity) before mounting the panel to see the timeline.",
          }),
        );
        return;
      }
      if (entries.length === 0) {
        body.append(el("div", { className: "empty-state", text: "No requests recorded yet." }));
        return;
      }
      if (filters.method && !timelineMethods(entries).includes(filters.method)) {
        filters.method = "";
      }
      count = el("div", { className: "muted timeline-count" });
      list = el("div", { className: "timeline-list" });
      body.append(
        el("div", {
          className: "info-box",
          text: "This is a request timeline, not a full trace-store UI. It shows the metadata-only request log: method, path without query, status, duration, timestamp, and request ID when present. Spans, trace context, headers, query strings, and bodies are not recorded.",
        }),
        buildControls(),
        count,
        list,
      );
      renderEntries();
    } catch (error) {
      clear(body);
      body.append(
        el("div", {
          className: "warning-box",
          text: `Request timeline unavailable: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
    }
  };
  refresh.addEventListener("click", () => void load());
  void load();
}

function renderMetricsView(container) {
  clear(container);
  const header = el("header", { className: "route-header" });
  const top = el("div", { className: "route-header-top" });
  const refresh = el("button", { className: "button", text: "Refresh", attrs: { type: "button" } });
  top.append(el("h2", { text: "Metrics" }), refresh);
  header.append(
    top,
    el("p", {
      className: "tester-subtitle",
      text: "Read-only Prometheus text from the configured metrics registry. Labels are low-cardinality route templates; concrete paths, query strings, headers, request IDs, and bodies are not exposed.",
    }),
  );
  const body = el("div");
  container.append(header, body);

  const metricsFeature = state.meta?.features?.metrics;
  const supported = Boolean(metricsFeature?.supported);
  const configured = Boolean(metricsFeature?.configured);
  if (!supported) {
    refresh.disabled = true;
    body.append(
      el("div", {
        className: "info-box",
        text: "Metrics support is not enabled in this panel build. Build keldstone-panel with the `metrics` feature and supply a keldstone::Metrics handle via Panel::with_metrics.",
      }),
    );
    return;
  }
  if (!configured) {
    refresh.disabled = true;
    body.append(
      el("div", {
        className: "info-box",
        text: "Metrics are not configured for this panel. Install a registry with App::with_metrics(metrics.clone()) and pass the same handle to Panel::with_metrics(metrics) before mounting. Requests recorded by the runtime appear here after a refresh.",
      }),
    );
    return;
  }

  const load = async () => {
    clear(body);
    body.append(el("div", { className: "empty-state", text: "Loading metrics…" }));
    try {
      const text = await fetchText("api/metrics");
      clear(body);
      const samples = parseMetricsText(text);
      if (samples.length === 0) {
        body.append(
          el("div", {
            className: "empty-state",
            text: "No HTTP metrics have been recorded yet. Send a request to the application, then refresh.",
          }),
        );
      } else {
        const names = new Set(samples.map((sample) => sample.name));
        body.append(
          el("div", {
            className: "muted",
            text: `${samples.length} sample${samples.length === 1 ? "" : "s"} across ${names.size} metric name${names.size === 1 ? "" : "s"}.`,
          }),
        );
        const groups = new Map();
        for (const sample of samples) {
          if (!groups.has(sample.name)) groups.set(sample.name, []);
          groups.get(sample.name).push(sample);
        }
        for (const name of [...groups.keys()].sort()) {
          const group = groups.get(name);
          const section = el("section", { className: "section" });
          section.append(
            el(
              "h3",
              { className: "section-title" },
              el("span", { text: name }),
              el("span", {
                className: "count",
                text: `${group.length} sample${group.length === 1 ? "" : "s"}`,
              }),
            ),
          );
          const table = el("table", { className: "field-table" });
          const head = el("thead");
          const headRow = el("tr");
          headRow.append(el("th", { text: "Labels" }), el("th", { text: "Value" }));
          head.append(headRow);
          const rows = el("tbody");
          for (const sample of group) {
            const row = el("tr");
            row.append(
              el(
                "td",
                {},
                el("code", { text: formatMetricLabels(sample.labels) || "—" }),
              ),
              el("td", { className: "field-name", text: sample.value }),
            );
            rows.append(row);
          }
          table.append(head, rows);
          const card = el("div", { className: "section-card" });
          card.append(table);
          section.append(card);
          body.append(section);
        }
      }
      const details = el("details", { className: "response-details" });
      details.append(
        el(
          "summary",
          { className: "summary-row" },
          el("span", { className: "summary-title", text: "Raw Prometheus text" }),
          el("span", { className: "summary-meta", text: `${text.length} characters` }),
        ),
      );
      const raw = el("div", { className: "response-body" });
      raw.append(el("pre", { text }));
      details.append(raw);
      body.append(details);
    } catch (error) {
      clear(body);
      body.append(
        el("div", {
          className: "warning-box",
          text: `Metrics unavailable: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
    }
  };
  refresh.addEventListener("click", () => void load());
  void load();
}

function renderJobsView(container) {
  clear(container);
  const header = el("header", { className: "route-header" });
  const top = el("div", { className: "route-header-top" });
  const refresh = el("button", { className: "button", text: "Refresh", attrs: { type: "button" } });
  top.append(el("h2", { text: "Jobs" }), refresh);
  header.append(
    top,
    el("p", { className: "tester-subtitle", text: "Read-only job summaries from the configured job client. Payloads, logs, and errors are not exposed." }),
  );
  const body = el("div");
  container.append(header, body);
  const load = async () => {
    clear(body);
    body.append(el("div", { className: "empty-state", text: "Loading jobs…" }));
    try {
      const data = await fetchJson("api/jobs.json");
      clear(body);
      if (!data.enabled) {
        body.append(el("div", { className: "info-box", text: "The jobs view is not configured." }));
        return;
      }
      if (!data.jobs?.length) {
        body.append(el("div", { className: "empty-state", text: "No jobs found." }));
        return;
      }
      const list = el("div", { className: "saved-list" });
      for (const job of data.jobs) {
        list.append(
          el("div", {
            className: "saved-row",
            text: `${job.name} · ${job.status} · ${job.attempts}/${job.maxAttempts} · ${job.queue}`,
          }),
        );
      }
      body.append(list);
    } catch (error) {
      clear(body);
      body.append(el("div", { className: "warning-box", text: `Jobs unavailable: ${error instanceof Error ? error.message : String(error)}` }));
    }
  };
  refresh.addEventListener("click", () => void load());
  void load();
}

function renderMailView(container) {
  clear(container);
  const header = el("header", { className: "route-header" });
  const top = el("div", { className: "route-header-top" });
  const refresh = el("button", { className: "button", text: "Refresh", attrs: { type: "button" } });
  top.append(el("h2", { text: "Mail" }), refresh);
  header.append(
    top,
    el("p", {
      className: "tester-subtitle",
      text: "Recent mail summaries. Bodies, recipients, headers, and attachments are not exposed.",
    }),
  );
  const body = el("div");
  container.append(header, body);
  const load = async () => {
    clear(body);
    body.append(el("div", { className: "empty-state", text: "Loading mail activity…" }));
    try {
      const data = await fetchJson("api/mail.json");
      clear(body);
      if (!data.enabled) {
        body.append(el("div", { className: "info-box", text: "Mail activity capture is not configured." }));
        return;
      }
      if (!data.messages?.length) {
        body.append(el("div", { className: "empty-state", text: "No mail activity recorded yet." }));
        return;
      }
      const list = el("div", { className: "saved-list" });
      for (const message of data.messages) {
        const extras = [
          `${message.toCount} to`,
          message.attachmentCount ? `${message.attachmentCount} attachment(s)` : null,
          message.hasHtml ? "HTML" : "text",
          message.delivered ? "delivered" : "failed",
        ]
          .filter(Boolean)
          .join(" · ");
        list.append(
          el("div", {
            className: "saved-row",
            text: `${message.subject || "(no subject)"} · ${extras}`,
          }),
        );
      }
      body.append(list);
    } catch (error) {
      clear(body);
      body.append(
        el("div", {
          className: "warning-box",
          text: `Mail activity unavailable: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
    }
  };
  refresh.addEventListener("click", () => void load());
  void load();
}

function renderRouteHeader(route) {
  const header = el("header", { className: "route-header" });
  const top = el("div", { className: "route-header-top" });
  top.append(
    el("span", {
      className: `route-method method-${route.method.toLowerCase()}`,
      text: route.method,
    }),
    el("span", { className: "route-path", text: route.path }),
    el("span", { className: "badge", text: route.kind }),
  );
  if (route.requestStreaming) top.append(el("span", { className: "badge accent", text: "streaming input" }));
  if (route.contract?.responseKind && route.contract.responseKind !== "json") {
    top.append(el("span", { className: "badge", text: `${route.contract.responseKind} response` }));
  }
  if (route.contract?.websocket) top.append(el("span", { className: "badge accent", text: "WebSocket" }));
  header.append(top);

  if (route.summary) {
    header.append(el("p", { className: "route-description", text: route.summary }));
  }
  if (route.description) {
    header.append(el("p", { className: "route-description", text: route.description }));
  }

  const meta = el("div", { className: "route-meta" });
  const addMeta = (label, value) => {
    if (value === undefined || value === null || value === "") return;
    const item = el("span");
    item.append(el("span", { text: `${label} ` }), el("code", { text: String(value) }));
    meta.append(item);
  };
  addMeta("name", route.name);
  addMeta("operation", route.operationId);
  addMeta("response", route.contract?.response
    ? `${route.contract.response.status}${route.contract.mediaType ? ` · ${route.contract.mediaType}` : ""}`
    : undefined);
  addMeta("request stream", route.contract?.requestStream
    ? `${route.contract.requestStream.name} (${route.contract.requestStream.format})`
    : undefined);
  if (meta.childElementCount > 0) header.append(meta);

  if (route.tags?.length) {
    const tags = el("div", { className: "tag-row" });
    for (const tag of route.tags) tags.append(el("span", { className: "tag", text: tag }));
    header.append(tags);
  }
  if (route.contractError) {
    header.append(el("div", {
      className: "warning-box",
      text: `Contract metadata could not be lowered for this route: ${route.contractError}`,
    }));
  }
  return header;
}

function detailsCard(title, meta, open, ...children) {
  const details = el("details", { className: "section-card" });
  if (open) details.open = true;
  const summary = el("summary", { className: "summary-row" });
  summary.append(el("span", { className: "summary-title", text: title }));
  if (meta) summary.append(el("span", { className: "summary-meta", text: meta }));
  details.append(summary, el("div", { className: "summary-body" }, ...children));
  return details;
}

function fieldTable(fields) {
  const table = el("table", { className: "field-table" });
  const head = el("thead");
  const headRow = el("tr");
  for (const label of ["Name", "Type", "Required", "Constraints"]) {
    headRow.append(el("th", { text: label }));
  }
  head.append(headRow);
  const body = el("tbody");
  for (const field of fields) {
    const row = el("tr");
    row.append(
      el("td", {}, el("span", { className: "field-name", text: field.name })),
      el("td", {}, el("span", { className: "field-type", text: schemaLabel(field.schema) })),
      el("td", { text: field.optional ? "optional" : "required" }),
      el("td", {
        className: "field-constraints",
        text: constraintsLabel(field.constraints) || "—",
      }),
    );
    body.append(row);
  }
  table.append(head, body);
  return table;
}

function inputGroups(input) {
  const groups = [
    ["Path", input.path],
    ["Query", input.query],
    ["Headers", input.headers],
    ["Cookies", input.cookies],
  ];
  const fragment = document.createDocumentFragment();
  for (const [label, fields] of groups) {
    if (!fields?.length) continue;
    fragment.append(el("div", { className: "form-section-title", text: label }));
    fragment.append(fieldTable(fields));
  }
  return fragment;
}

function renderSchema(schema, depth = 0) {
  const node = el("div", { className: "schema-node" });
  node.append(el("span", { className: "schema-type", text: schemaLabel(schema) }));
  if (!schema || typeof schema !== "object" || depth > 6) return node;
  if (schema.kind === "object" && schema.fields?.length) {
    const list = el("ul", { className: "schema-tree" });
    for (const field of schema.fields) {
      const item = el("li");
      const line = el("div", { className: "schema-node" });
      line.append(
        el("span", { className: "schema-name", text: field.name }),
        el("span", { className: "schema-type", text: schemaLabel(field.schema) }),
      );
      if (field.optional) line.append(el("span", { className: "schema-optional", text: "optional" }));
      item.append(line);
      if (["object", "array", "map", "union", "nullable"].includes(field.schema?.kind)) {
        item.append(renderSchema(field.schema, depth + 1));
      }
      list.append(item);
    }
    node.append(list);
  } else if (schema.kind === "array" && schema.items) {
    const list = el("ul", { className: "schema-tree" });
    const item = el("li");
    item.append(renderSchema(schema.items, depth + 1));
    list.append(item);
    node.append(list);
  } else if (schema.kind === "map" && schema.values) {
    const list = el("ul", { className: "schema-tree" });
    const item = el("li");
    item.append(renderSchema(schema.values, depth + 1));
    list.append(item);
    node.append(list);
  } else if (schema.kind === "nullable" && schema.schema) {
    node.append(renderSchema(schema.schema, depth + 1));
  } else if (schema.kind === "union") {
    const list = el("ul", { className: "schema-tree" });
    for (const variant of schema.variants ?? []) {
      const item = el("li");
      item.append(renderSchema(variant, depth + 1));
      list.append(item);
    }
    node.append(list);
  }
  return node;
}

function schemaBlock(schema) {
  const wrapper = el("div");
  wrapper.append(renderSchema(schema));
  wrapper.append(
    el("pre", {
      className: "schema-example",
      text: JSON.stringify(schemaExample(schema), null, 2),
    }),
  );
  return wrapper;
}

function renderContractSection(route) {
  const section = el("section", { className: "section" });
  section.append(el("h2", { className: "section-title", text: "Contract" }));
  const contract = route.contract;
  if (!contract) {
    section.append(
      el("div", {
        className: "info-box",
        text:
          route.kind === "raw"
            ? "This is a raw route. It has no typed input or response contract; use the raw request controls below to test it."
            : "No typed contract metadata is available for this route. Use the raw request controls below.",
      }),
    );
    return section;
  }

  const input = contract.input ?? {};
  section.append(
    detailsCard(
      "Input",
      `${(input.path?.length ?? 0) + (input.query?.length ?? 0) + (input.headers?.length ?? 0) + (input.cookies?.length ?? 0)} fields`,
      true,
      inputGroups(input),
    ),
  );

  if (contract.requestStream) {
    const stream = contract.requestStream;
    section.append(
      detailsCard(
        `Request stream · ${stream.name}`,
        stream.format,
        true,
        el("div", { className: "form-section-title", text: "Item schema" }),
        schemaBlock(stream.schema),
      ),
    );
  }

  if (input.body || input.files?.length) {
    const bodyChildren = [];
    if (input.body) {
      bodyChildren.push(
        el("div", {
          className: "form-section-title",
          text: `Body · ${input.body.name} · ${input.body.format ?? "json"}`,
        }),
      );
      bodyChildren.push(schemaBlock(input.body.schema));
    }
    if (input.files?.length) {
      bodyChildren.push(el("div", { className: "form-section-title", text: "Files" }));
      for (const file of input.files) {
        bodyChildren.push(
          el("div", {
            className: "field-hint",
            text: `${file.name}${file.optional ? " (optional)" : " (required)"}${file.repeated ? ", repeated" : ""}`,
          }),
        );
      }
    }
    section.append(detailsCard("Body", input.files?.length ? "multipart" : (input.body?.format ?? "json"), false, ...bodyChildren));
  }

  if (contract.response) {
    const responseChildren = [];
    responseChildren.push(
      el("div", {
        className: "route-meta",
        text: `${contract.response.status} · ${contract.responseKind ?? "json"}${contract.mediaType ? ` · ${contract.mediaType}` : ""}`,
      }),
    );
    if (contract.response.body) responseChildren.push(schemaBlock(contract.response.body));
    else responseChildren.push(el("div", { className: "field-hint", text: "No response body." }));
    section.append(detailsCard("Response", String(contract.response.status), false, ...responseChildren));
  }

  if (contract.websocket) {
    const ws = contract.websocket;
    section.append(
      detailsCard(
        "WebSocket messages",
        ws.subprotocols?.length ? `subprotocols: ${ws.subprotocols.join(", ")}` : "JSON text",
        true,
        el("div", { className: "form-section-title", text: "Server receives" }),
        schemaBlock(ws.clientMessage),
        el("div", { className: "form-section-title", text: "Server sends" }),
        schemaBlock(ws.serverMessage),
      ),
    );
  }

  return section;
}

function createFieldControl(field, location, typedContainer) {
  const id = `panel-field-${nextId++}`;
  const wrapper = el("div", { className: `form-field${field.repeated ? " wide" : ""}` });
  const label = el("label", { className: "field-label", text: field.name, attrs: { for: id } });
  if (!field.optional) label.append(el("span", { className: "required", text: " *" }));
  const input = field.repeated
    ? el("textarea", {
        className: "code-input",
        attrs: { id, rows: "2", spellcheck: "false" },
      })
    : el("input", {
        className: "text-input",
        attrs: { id, type: "text", autocomplete: "off", spellcheck: "false" },
      });
  const bits = [schemaLabel(field.schema)];
  if (field.repeated) bits.push("one value per line");
  const constraints = constraintsLabel(field.constraints);
  if (constraints) bits.push(constraints);
  wrapper.append(label, input, el("span", { className: "field-hint", text: bits.join(" · ") }));
  typedContainer.append(wrapper);
  return {
    field,
    input,
    read() {
      if (field.repeated) {
        return input.value
          .split(/\r?\n/)
          .map((value) => value.trim())
          .filter((value) => value.length > 0);
      }
      return location === "path" ? input.value.trim() : input.value;
    },
  };
}

function createFileControl(field, typedContainer) {
  const id = `panel-file-${nextId++}`;
  const wrapper = el("div", { className: "form-field wide" });
  const label = el("label", { className: "field-label", text: field.name, attrs: { for: id } });
  if (!field.optional) label.append(el("span", { className: "required", text: " *" }));
  const input = el("input", { attrs: { id, type: "file" } });
  if (field.repeated) input.multiple = true;
  wrapper.append(
    label,
    input,
    el("span", {
      className: "field-hint",
      text: field.repeated ? "One or more files; uploaded as a repeated multipart field." : "Uploaded as a multipart field.",
    }),
  );
  typedContainer.append(wrapper);
  return {
    field,
    input,
    read() {
      const files = Array.from(input.files ?? []);
      return field.repeated ? files : files[0];
    },
  };
}

function formField(labelText, control, hint, wide = false) {
  const id = control.getAttribute("id") ?? `panel-raw-${nextId++}`;
  control.setAttribute("id", id);
  const wrapper = el("div", { className: `form-field${wide ? " wide" : ""}` });
  wrapper.append(
    el("label", { className: "field-label", text: labelText, attrs: { for: id } }),
    control,
  );
  if (hint) wrapper.append(el("span", { className: "field-hint", text: hint }));
  return wrapper;
}

function createRawControls(route) {
  const container = el("div");
  container.append(el("div", { className: "form-section-title", text: "Raw request" }));
  const grid = el("div", { className: "form-grid" });
  const method = el("select", { className: "select-input" });
  for (const value of ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "CONNECT"]) {
    method.append(el("option", { text: value, attrs: { value } }));
  }
  method.value = route.method;
  const path = el("input", {
    className: "text-input",
    attrs: { type: "text", spellcheck: "false", placeholder: "/path/to/resource" },
  });
  path.value = route.path;
  grid.append(
    formField("Method", method, "The route normally expects this method."),
    formField("Path", path, "Use a same-origin absolute path; path parameters are not substituted automatically in raw mode."),
  );
  const headers = el("textarea", {
    className: "code-input",
    attrs: { rows: "4", spellcheck: "false", placeholder: "Accept: application/json" },
  });
  const body = el("textarea", {
    className: "code-input",
    attrs: { rows: "6", spellcheck: "false", placeholder: "Request body" },
  });
  grid.append(
    formField("Headers", headers, "One Name: value per line. Browser-forbidden headers are rejected.", true),
    formField("Body", body, "Sent as-is. Add a Content-Type header when needed.", true),
  );
  container.append(grid);
  return { element: container, method, path, headers, body };
}

function readTypedValues(controls) {
  const pathValues = {};
  const values = {};
  for (const control of controls) {
    const name = control.field.name;
    if (control.location === "path") pathValues[name] = control.read();
    else values[name] = control.read();
  }
  return { pathValues, values };
}

function buildTester(route) {
  const section = el("section", { className: "tester" });
  section.append(el("h2", { text: "Try it" }));
  section.append(
    el("p", {
      className: "tester-subtitle",
      text:
        "Requests are sent by this browser to the same origin. Browser-managed cookies are included automatically; panel responses are never persisted.",
    }),
  );
  const card = el("div", { className: "tester-card" });
  section.append(card);

  if (route.kind === "websocket") {
    buildWebSocketTester(route, card);
    return section;
  }

  const typedAvailable =
    route.kind === "typed" && Boolean(route.contract) && !route.contractError;
  const input = route.contract?.input ?? {};
  const typedControls = [];
  const fileControls = [];
  let bodyControl = null;
  let streamControl = null;
  let typedWrapper = null;
  let rawToggle = null;
  let rawControls = null;
  let rawPanel = null;
  const responseContainer = el("div", { className: "response-panel" });
  const formContainer = el("div");
  const actionStatus = el("span", { className: "action-status" });
  const actions = el("div", { className: "tester-actions" });

  if (typedAvailable) {
    typedWrapper = el("div");
    typedControls.push(...buildTypedForm(route, typedWrapper, fileControls, (value) => {
      bodyControl = value;
    }, (value) => {
      streamControl = value;
    }));
    formContainer.append(typedWrapper);

    rawToggle = el("label", { className: "raw-toggle" });
    const checkbox = el("input", { attrs: { type: "checkbox" } });
    rawToggle.append(checkbox, " Use raw request instead");
    formContainer.append(rawToggle);

    rawControls = createRawControls(route);
    rawPanel = el("div", { hidden: true }, rawControls.element);
    formContainer.append(rawPanel);
    checkbox.addEventListener("change", () => {
      typedWrapper.hidden = checkbox.checked;
      rawPanel.hidden = !checkbox.checked;
    });
  } else {
    rawControls = createRawControls(route);
    formContainer.append(rawControls.element);
  }

  const sendButton = el("button", { className: "button primary", text: "Send request", attrs: { type: "button" } });
  const copyCurl = el("button", { className: "button", text: "Copy curl", attrs: { type: "button" } });
  const copyFetch = el("button", { className: "button", text: "Copy fetch", attrs: { type: "button" } });
  actions.append(sendButton, copyCurl, copyFetch, actionStatus);
  const saveButton = el("button", { className: "button", text: "Save request", attrs: { type: "button" } });
  const savedList = el("div", { className: "saved-list" });
  actions.append(saveButton);
  const environmentSelect = el("select", { className: "select-input" });
  const environmentName = el("input", {
    className: "text-input",
    attrs: { type: "text", placeholder: "Environment name", spellcheck: "false" },
  });
  const saveEnvironmentButton = el("button", {
    className: "button",
    text: "Save headers as environment",
    attrs: { type: "button" },
  });
  const removeEnvironmentButton = el("button", {
    className: "button danger",
    text: "Remove environment",
    attrs: { type: "button" },
  });
  const environmentRow = el("div", { className: "environment-row" });
  environmentRow.append(
    el("span", { className: "field-label", text: "Environment headers" }),
    environmentSelect,
    environmentName,
    saveEnvironmentButton,
    removeEnvironmentButton,
  );
  formContainer.append(environmentRow, actions);
  card.append(formContainer, savedList, responseContainer);

  const useRaw = () => !typedAvailable || rawToggle?.querySelector("input")?.checked === true;

  function collectCurrentRequest() {
    let request;
    if (useRaw()) {
      request = buildRawRequest({
        method: rawControls.method.value,
        path: rawControls.path.value,
        headerText: rawControls.headers.value,
        bodyText: rawControls.body.value,
      });
    } else {
      const { pathValues, values } = readTypedValues(typedControls);
      const files = {};
      for (const control of fileControls) {
        const value = control.read();
        if (value !== undefined && (!Array.isArray(value) || value.length > 0)) {
          files[control.field.name] = value;
        }
      }
      let bodyValue;
      if (bodyControl) {
        const text = bodyControl.value.trim();
        if (text.length === 0) throw new Error("request body must be valid JSON");
        try {
          bodyValue = JSON.parse(text);
        } catch (error) {
          throw new Error(`invalid JSON body: ${error instanceof Error ? error.message : String(error)}`);
        }
      }
      const missing = missingRequiredFields(route, { pathValues, values, files });
      if (missing.length > 0) {
        throw new Error(`missing required field${missing.length === 1 ? "" : "s"}: ${missing.join(", ")}`);
      }
      request = buildTypedRequest(route, {
        pathValues,
        values,
        files,
        bodyValue,
        requestStreamText: streamControl?.value,
      });
    }
    const url = buildRequestUrl(request.path, request.query, window.location.origin);
    const headers = [...request.headers];
    if (
      request.contentType &&
      !headers.some(([name]) => name.toLowerCase() === "content-type")
    ) {
      headers.push(["content-type", request.contentType]);
    }
    const environment = loadEnvironments().find((item) => item.id === environmentSelect.value);
    const effectiveHeaders = environment
      ? applyEnvironmentHeaders(headers, environment.headers)
      : headers;
    return { ...request, url: url.toString(), headers: effectiveHeaders };
  }

  sendButton.addEventListener("click", async () => {
    let request;
    try {
      request = collectCurrentRequest();
    } catch (error) {
      showResponseError(responseContainer, error);
      return;
    }
    await executeRequest(request, route, responseContainer, actionStatus);
  });

  const copyCurrent = async (format) => {
    try {
      const request = collectCurrentRequest();
      const text = format === "curl" ? curlSnippet(request) : fetchSnippet(request);
      if (!navigator.clipboard?.writeText) {
        throw new Error("clipboard access is unavailable in this browser");
      }
      await navigator.clipboard.writeText(text);
      actionStatus.textContent = format === "curl" ? "Copied curl snippet" : "Copied fetch snippet";
    } catch (error) {
      actionStatus.textContent = `Copy failed: ${error instanceof Error ? error.message : String(error)}`;
    }
  };
  copyCurl.addEventListener("click", () => copyCurrent("curl"));
  copyFetch.addEventListener("click", () => copyCurrent("fetch"));
  saveButton.addEventListener("click", () => {
    try {
      const request = collectCurrentRequest();
      const saved = saveRequest({
        routeKey: routeKey(route),
        label: `${request.method} ${route.path}`,
        method: request.method,
        path: route.path,
        url: request.url,
        headers: request.headers,
        body: request.body,
        streamingBody: request.streamingBody,
      });
      actionStatus.textContent = saved
        ? "Request saved in this browser's localStorage; clear saved requests when done."
        : "Saving is unavailable in this browser.";
      renderSaved();
    } catch (error) {
      showResponseError(responseContainer, error);
    }
  });

  function renderEnvironments() {
    const selected = environmentSelect.value;
    clear(environmentSelect);
    environmentSelect.append(el("option", { text: "No environment", attrs: { value: "" } }));
    for (const environment of loadEnvironments()) {
      environmentSelect.append(
        el("option", { text: environment.name, attrs: { value: environment.id } }),
      );
    }
    environmentSelect.value = [...environmentSelect.options].some(
      (option) => option.value === selected,
    )
      ? selected
      : "";
    removeEnvironmentButton.disabled = environmentSelect.value === "";
  }

  environmentSelect.addEventListener("change", () => {
    removeEnvironmentButton.disabled = environmentSelect.value === "";
    actionStatus.textContent = environmentSelect.value
      ? "Environment headers are applied on send; request headers take precedence."
      : "No environment selected.";
  });
  saveEnvironmentButton.addEventListener("click", () => {
    try {
      const request = collectCurrentRequest();
      const name = environmentName.value.trim();
      if (!name) throw new Error("enter an environment name");
      const item = saveEnvironment({ name, headers: request.headers });
      if (!item) throw new Error("could not save environment in this browser");
      environmentName.value = "";
      actionStatus.textContent = "Environment saved in this browser's localStorage.";
      renderEnvironments();
      environmentSelect.value = item.id;
      removeEnvironmentButton.disabled = false;
    } catch (error) {
      actionStatus.textContent = `Could not save environment: ${error instanceof Error ? error.message : String(error)}`;
    }
  });
  removeEnvironmentButton.addEventListener("click", () => {
    if (!environmentSelect.value) return;
    removeEnvironment(environmentSelect.value);
    environmentSelect.value = "";
    actionStatus.textContent = "Environment removed from this browser.";
    renderEnvironments();
  });
  renderEnvironments();

  function renderSaved() {
    clear(savedList);
    const items = loadSaved().filter((item) => item.routeKey === routeKey(route));
    if (items.length === 0) return;
    savedList.append(
      el("div", {
        className: "field-hint",
        text: "Saved requests are stored in this browser only and may contain headers or bodies.",
      }),
    );
    for (const item of items) {
      const row = el("div", { className: "saved-row" });
      const replay = el("button", {
        className: "history-item",
        attrs: { type: "button" },
        text: `${item.method} ${item.path}`,
      });
      replay.addEventListener("click", async () => {
        await executeRequest(
          {
            method: item.method,
            url: item.url,
            headers: item.headers,
            body: item.body,
            streamingBody: item.streamingBody === true,
          },
          route,
          responseContainer,
          actionStatus,
        );
      });
      const remove = el("button", {
        className: "button danger",
        text: "Remove",
        attrs: { type: "button" },
      });
      remove.addEventListener("click", () => {
        removeSaved(item.id);
        renderSaved();
      });
      row.append(replay, remove);
      savedList.append(row);
    }
    const clearButton = el("button", {
      className: "button",
      text: "Clear saved requests",
      attrs: { type: "button" },
    });
    clearButton.addEventListener("click", () => {
      clearSaved();
      renderSaved();
    });
    savedList.append(clearButton);
  }
  renderSaved();

  return section;
}

function buildWebSocketTester(route, card) {
  state.activeWebSocket?.close();
  state.activeWebSocket = null;
  const pathInput = el("input", {
    className: "text-input",
    attrs: { type: "text", value: route.path, spellcheck: "false" },
  });
  const messageInput = el("textarea", {
    className: "code-input",
    attrs: { rows: "4", spellcheck: "false", placeholder: '{"message":"hello"}' },
  });
  const status = el("span", { className: "action-status", text: "Disconnected" });
  const log = el("div", { className: "ws-log" });
  const connectButton = el("button", {
    className: "button primary",
    text: "Connect",
    attrs: { type: "button" },
  });
  const sendButton = el("button", {
    className: "button",
    text: "Send JSON",
    attrs: { type: "button", disabled: true },
  });
  const disconnectButton = el("button", {
    className: "button danger",
    text: "Disconnect",
    attrs: { type: "button", disabled: true },
  });
  const append = (text) => {
    const row = el("div", { className: "ws-log-row", text });
    log.append(row);
    while (log.children.length > 200) log.firstChild?.remove();
    log.scrollTop = log.scrollHeight;
  };
  connectButton.addEventListener("click", () => {
    let url;
    try {
      url = new URL(pathInput.value, window.location.origin);
      if (url.origin !== window.location.origin) {
        throw new Error("WebSocket testing is limited to the panel's origin");
      }
      url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    } catch (error) {
      append(`error: ${error instanceof Error ? error.message : String(error)}`);
      return;
    }
    state.activeWebSocket?.close();
    append(`connecting ${url}`);
    const socket = new WebSocket(url);
    state.activeWebSocket = socket;
    let opened = false;
    connectButton.disabled = true;
    disconnectButton.disabled = false;
    status.textContent = "Connecting…";
    socket.addEventListener("open", () => {
      opened = true;
      sendButton.disabled = false;
      status.textContent = "Connected";
      append("connected");
    });
    socket.addEventListener("message", (event) => {
      append(`server: ${typeof event.data === "string" ? event.data : String(event.data)}`);
    });
    socket.addEventListener("close", (event) => {
      append(`closed (${event.code}${event.reason ? `: ${event.reason}` : ""})`);
      if (state.activeWebSocket === socket) state.activeWebSocket = null;
      sendButton.disabled = true;
      disconnectButton.disabled = true;
      connectButton.disabled = false;
      status.textContent = opened ? "Disconnected" : "Connection failed";
    });
    socket.addEventListener("error", () => append("socket error"));
  });
  sendButton.addEventListener("click", () => {
    const socket = state.activeWebSocket;
    if (!socket || socket.readyState !== WebSocket.OPEN) return;
    const text = messageInput.value.trim();
    if (text.length === 0) return;
    try {
      JSON.parse(text);
    } catch (error) {
      append(`error: invalid JSON (${error instanceof Error ? error.message : String(error)})`);
      return;
    }
    socket.send(text);
    append(`client: ${text}`);
  });
  disconnectButton.addEventListener("click", () => {
    state.activeWebSocket?.close(1000, "panel disconnect");
  });
  card.append(
    el("div", { className: "info-box", text: "WebSocket testing is same-origin and sends JSON text messages only." }),
    el("label", { className: "field-label", text: "Path" }),
    pathInput,
    el("label", { className: "field-label", text: "JSON message" }),
    messageInput,
    el("div", { className: "tester-actions" }, connectButton, sendButton, disconnectButton, status),
    log,
  );
}

function buildTypedForm(route, container, fileControls, setBodyControl, setStreamControl) {
  const input = route.contract.input ?? {};
  const controls = [];
  const addFields = (location, label, fields) => {
    if (!fields?.length) return;
    container.append(el("div", { className: "form-section-title", text: label }));
    const grid = el("div", { className: "form-grid" });
    for (const field of fields) {
      const control = createFieldControl(field, location, grid);
      control.location = location;
      controls.push(control);
    }
    container.append(grid);
  };
  addFields("path", "Path", input.path);
  addFields("query", "Query", input.query);
  addFields("headers", "Headers", input.headers);

  if (input.cookies?.length) {
    const names = input.cookies
      .map((field) => `${field.name}${field.optional ? "" : " (required)"}`)
      .join(", ");
    container.append(
      el("div", {
        className: "info-box",
        text: `Cookie fields are browser-managed and cannot be scripted from this page: ${names}. Log in or set them through your browser before testing.`,
      }),
    );
  }

  if (route.contract.requestStream) {
    const stream = route.contract.requestStream;
    const example = schemaExample(stream.schema);
    const textarea = el("textarea", {
      className: "code-input",
      attrs: { rows: "5", spellcheck: "false" },
    });
    textarea.value = example === null ? "" : `${JSON.stringify(example)}\n`;
    const grid = el("div", { className: "form-grid" });
    grid.append(
      formField(
        `NDJSON stream (${stream.name})`,
        textarea,
        "One JSON value per line. Sent as a ReadableStream where the browser supports streaming request bodies.",
        true,
      ),
    );
    container.append(el("div", { className: "form-section-title", text: "Request stream" }), grid);
    setStreamControl(textarea);
  }

  if (input.files?.length) {
    container.append(el("div", { className: "form-section-title", text: "Files" }));
    const grid = el("div", { className: "form-grid" });
    for (const field of input.files) {
      fileControls.push(createFileControl(field, grid));
    }
    container.append(grid);
  }

  if (input.body) {
    const body = input.body;
    const format = body.format ?? ((input.files?.length ?? 0) > 0 ? "multipart" : "json");
    const textarea = el("textarea", {
      className: "code-input",
      attrs: { rows: "8", spellcheck: "false" },
    });
    textarea.value = JSON.stringify(schemaExample(body.schema), null, 2);
    const grid = el("div", { className: "form-grid" });
    grid.append(
      formField(
        `Body (${format})${body.name ? ` · ${body.name}` : ""}`,
        textarea,
        format === "multipart"
          ? "JSON object of text fields. Selected files are merged into the same multipart body."
          : format === "urlencoded"
            ? "JSON object of form fields."
            : "JSON request body.",
        true,
      ),
    );
    container.append(el("div", { className: "form-section-title", text: "Body" }), grid);
    setBodyControl(textarea);
  }

  return controls;
}

function showResponseError(container, error) {
  clear(container);
  container.append(
    el("div", {
      className: "warning-box",
      text: error instanceof Error ? error.message : String(error),
    }),
  );
}

function mergeRequestHeaders(request) {
  const headers = new Headers();
  for (const [name, value] of request.headers ?? []) {
    headers.append(name, value);
  }
  return headers;
}

function responseMode(response, route) {
  if (!response.ok || !response.body) return null;
  const contentType = (response.headers.get("content-type") ?? "").toLowerCase();
  const responseKind = route.contract?.responseKind;
  if (responseKind === "sse" || contentType.includes("text/event-stream")) return "sse";
  if (responseKind === "ndjson" || contentType.includes("application/x-ndjson")) return "ndjson";
  if (responseKind === "bytes" || contentType.includes("application/octet-stream")) return "bytes";
  return null;
}

function renderResponseMeta(container, response, elapsed, route) {
  const summary = el("div", { className: "response-summary" });
  const statusClass = response.ok ? "ok" : "error";
  summary.append(
    el("span", {
      className: `status-badge ${statusClass}`,
      text: `${response.status} ${response.statusText}`.trim(),
    }),
    el("span", {
      className: "response-meta",
      text: `${Math.round(elapsed)} ms · ${response.url || "same-origin request"}`,
    }),
  );
  if (route.contract?.responseKind && route.contract.responseKind !== "json") {
    summary.append(el("span", { className: "badge", text: route.contract.responseKind }));
  }
  container.append(summary);

  const details = el("details", { className: "response-details" });
  const headerList = el("ul", { className: "header-list" });
  response.headers.forEach((value, name) => {
    headerList.append(el("li", { text: `${name}: ${value}` }));
  });
  details.append(
    el("summary", { className: "summary-row" }, el("span", { className: "summary-title", text: "Response headers" })),
    headerList,
  );
  container.append(details);
  return summary;
}

function streamEventText(event) {
  const parsed = parseJsonMaybe(event.data);
  return parsed.ok ? JSON.stringify(parsed.value, null, 2) : event.data;
}

function appendStreamItem(list, header, bodyText) {
  const item = el("div", { className: "stream-item" });
  if (header) item.append(el("div", { className: "stream-item-head", text: header }));
  item.append(el("div", { text: bodyText }));
  list.append(item);
}

async function executeRequest(request, route, container, actionStatus) {
  const token = ++state.runToken;
  state.activeAbort?.abort();
  const controller = new AbortController();
  state.activeAbort = controller;
  clear(container);
  actionStatus.textContent = "Sending…";
  const started = performance.now();
  container.append(el("div", { className: "response-meta", text: "Waiting for the application response…" }));

  const init = {
    method: request.method,
    headers: mergeRequestHeaders(request),
    credentials: "same-origin",
    redirect: "follow",
    signal: controller.signal,
  };
  if (request.body !== undefined) init.body = request.body;
  if (request.streamingBody) init.duplex = "half";

  try {
    const response = await fetch(request.url, init);
    if (token !== state.runToken) return;
    clear(container);
    const elapsed = performance.now() - started;
    history.add({
      method: request.method,
      path: route.path,
      status: response.status,
      elapsedMs: elapsed,
    });
    renderHistory();
    const responseSummary = renderResponseMeta(container, response, elapsed, route);
    const mode = responseMode(response, route);
    if (mode && response.body) {
      const streamStatus = await consumeStream(
        response,
        mode,
        route,
        container,
        controller,
        token,
        started,
      );
      if (token !== state.runToken) return;
      actionStatus.textContent =
        streamStatus === "complete"
          ? "Response stream finished"
          : streamStatus === "stopped"
            ? "Request stopped"
            : "Response stream failed";
    } else {
      const text = await response.text();
      if (token !== state.runToken) return;
      responseSummary.append(
        el("span", {
          className: "response-meta",
          text: `${new TextEncoder().encode(text).length} bytes`,
        }),
      );
      const truncated = text.length > MAX_RESPONSE_TEXT;
      const shown = truncated ? text.slice(0, MAX_RESPONSE_TEXT) : text;
      const contentType = (response.headers.get("content-type") ?? "").toLowerCase();
      let display = shown;
      const parsed = parseJsonMaybe(shown);
      if (
        !truncated &&
        (contentType.includes("json") || /^[\s]*[[{]/.test(shown)) &&
        parsed.ok
      ) {
        display = JSON.stringify(parsed.value, null, 2);
      }
      const bodyContainer = el("div", { className: "response-body" });
      bodyContainer.append(el("pre", { text: display.length > 0 ? display : "(empty body)" }));
      if (truncated) {
        bodyContainer.append(el("div", { className: "info-box", text: `Display limited to the first ${MAX_RESPONSE_TEXT} characters.` }));
      }
      container.append(bodyContainer);
      actionStatus.textContent = `Response received in ${Math.round(performance.now() - started)} ms`;
    }
  } catch (error) {
    if (token !== state.runToken) return;
    clear(container);
    if (error?.name === "AbortError" || controller.signal.aborted) {
      container.append(el("div", { className: "info-box", text: "Request stopped." }));
      actionStatus.textContent = "Request stopped";
    } else {
      container.append(
        el("div", {
          className: "warning-box",
          text: `Request failed: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
      actionStatus.textContent = "Request failed";
    }
  } finally {
    if (state.activeAbort === controller) state.activeAbort = null;
  }
}

async function consumeStream(response, mode, route, container, controller, token, started) {
  const controls = el("div", { className: "response-summary" });
  const stats = el("span", { className: "response-meta", text: "Streaming…" });
  const stopButton = el("button", {
    className: "button danger",
    text: "Stop",
    attrs: { type: "button" },
  });
  stopButton.addEventListener("click", () => controller.abort());
  controls.append(stopButton, stats);
  container.append(controls);
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let bytes = 0;
  let items = 0;
  let omitted = 0;
  let firstByte = null;
  const list = mode === "bytes" ? null : el("div", { className: "stream-items" });
  if (list) container.append(list);
  const bytePreview = mode === "bytes"
    ? el("pre", { className: "schema-example", text: "(waiting for bytes)" })
    : null;
  if (bytePreview) container.append(bytePreview);

  async function* textChunks() {
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value.byteLength > 0 && firstByte === null) {
          firstByte = performance.now() - started;
        }
        bytes += value.byteLength;
        const text = decoder.decode(value, { stream: true });
        if (text.length > 0) yield text;
        updateStats();
      }
      const tail = decoder.decode();
      if (tail.length > 0) yield tail;
    } finally {
      reader.releaseLock();
    }
  }

  function updateStats(suffix = "") {
    const first = firstByte === null ? "" : ` · first byte ${Math.round(firstByte)} ms`;
    if (mode === "bytes") {
      stats.textContent = `${bytes} bytes${first}${suffix}`;
      return;
    }
    const label = mode === "sse" ? "events" : "items";
    stats.textContent = `${items} ${label} · ${bytes} bytes${first}${suffix}`;
  }

  try {
    if (mode === "bytes") {
      let preview = new Uint8Array(0);
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value.byteLength > 0 && firstByte === null) {
          firstByte = performance.now() - started;
        }
        bytes += value.byteLength;
        if (preview.length < MAX_BYTE_PREVIEW) {
          const room = MAX_BYTE_PREVIEW - preview.length;
          const take = Math.min(room, value.length);
          const next = new Uint8Array(preview.length + take);
          next.set(preview);
          next.set(value.subarray(0, take), preview.length);
          preview = next;
          bytePreview.textContent =
            preview.length === 0
              ? "(empty body)"
              : new TextDecoder().decode(preview);
        }
        updateStats();
      }
      if (preview.length === 0) bytePreview.textContent = "(empty body)";
      updateStats(` · complete in ${Math.round(performance.now() - started)} ms`);
    } else {
      const iterator = mode === "sse"
        ? parseSseText(textChunks())
        : parseNdjsonText(textChunks());
      for await (const value of iterator) {
        if (token !== state.runToken) return;
        items += 1;
        if (items <= MAX_STREAM_ITEMS) {
          if (mode === "sse") {
            const headerParts = [];
            if (value.event) headerParts.push(`event ${value.event}`);
            if (value.id) headerParts.push(`id ${value.id}`);
            appendStreamItem(list, headerParts.join(" · "), streamEventText(value));
          } else {
            appendStreamItem(list, `item ${items}`, JSON.stringify(value, null, 2));
          }
        } else {
          omitted += 1;
        }
        updateStats();
      }
      updateStats(` · complete in ${Math.round(performance.now() - started)} ms`);
      if (omitted > 0) {
        container.append(
          el("div", {
            className: "info-box",
            text: `Display capped at ${MAX_STREAM_ITEMS} items; ${omitted} more were received.`,
          }),
        );
      }
    }
    stopButton.disabled = true;
    return "complete";
  } catch (error) {
    stopButton.disabled = true;
    if (error?.name === "AbortError" || controller.signal.aborted) {
      updateStats(" · stopped");
      return "stopped";
    } else {
      container.append(
        el("div", {
          className: "warning-box",
          text: `Stream failed: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
      return "error";
    }
  }
}

init();
