// Pure helpers for the read-only metrics and request-timeline panel views.
// They never build markup; callers must render returned strings with DOM text
// APIs so metric labels and request metadata cannot become HTML.

const METRIC_NAME = /^[a-zA-Z_:][a-zA-Z0-9_:]*$/;
const LABEL_NAME = /^[a-zA-Z_][a-zA-Z0-9_]*$/;
const METRIC_NAME_CHARACTER = /[a-zA-Z0-9_:]/;
const METRIC_VALUE = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$|^(?:NaN|[+-]Inf)$/;

function findLabelEnd(line, start) {
  let quoted = false;
  for (let index = start; index < line.length; index += 1) {
    const character = line[index];
    if (quoted) {
      if (character === "\\") {
        index += 1;
      } else if (character === '"') {
        quoted = false;
      }
    } else if (character === '"') {
      quoted = true;
    } else if (character === "}") {
      return index;
    }
  }
  return -1;
}

function parseLabels(source) {
  const labels = [];
  let index = 0;
  while (index < source.length) {
    while (index < source.length && (source[index] === " " || source[index] === ",")) {
      index += 1;
    }
    if (index >= source.length) break;

    const nameStart = index;
    while (index < source.length && /[a-zA-Z0-9_]/.test(source[index])) index += 1;
    const name = source.slice(nameStart, index);
    if (!LABEL_NAME.test(name)) return null;

    while (index < source.length && source[index] === " ") index += 1;
    if (source[index] !== "=") return null;
    index += 1;
    while (index < source.length && source[index] === " ") index += 1;
    if (source[index] !== '"') return null;
    index += 1;

    let value = "";
    let closed = false;
    while (index < source.length) {
      const character = source[index];
      index += 1;
      if (character === "\\") {
        if (index >= source.length) return null;
        const escaped = source[index];
        index += 1;
        if (escaped === "n") value += "\n";
        else if (escaped === "\\" || escaped === '"') value += escaped;
        else value += `\\${escaped}`;
      } else if (character === '"') {
        closed = true;
        break;
      } else {
        value += character;
      }
    }
    if (!closed) return null;
    labels.push({ name, value });

    while (index < source.length && source[index] === " ") index += 1;
    if (index < source.length) {
      if (source[index] !== ",") return null;
      index += 1;
    }
  }
  return labels;
}

function parseSample(line) {
  let index = 0;
  while (index < line.length && METRIC_NAME_CHARACTER.test(line[index])) index += 1;
  const name = line.slice(0, index);
  if (!METRIC_NAME.test(name)) return null;

  let labels = [];
  if (line[index] === "{") {
    const end = findLabelEnd(line, index + 1);
    if (end === -1) return null;
    labels = parseLabels(line.slice(index + 1, end));
    if (labels === null) return null;
    index = end + 1;
  }
  if (index < line.length && line[index] !== " " && line[index] !== "\t") return null;

  const rest = line.slice(index).trim();
  if (rest.length === 0) return null;
  const tokens = rest.split(/\s+/);
  if (tokens.length > 2) return null;
  const [value] = tokens;
  if (!METRIC_VALUE.test(value)) return null;
  return { name, labels, value };
}

/**
 * Parse Prometheus text exposition format into samples.
 *
 * Comments and blank lines are ignored. Malformed sample lines are skipped so
 * an unexpected exporter line cannot break the view.
 */
export function parseMetricsText(text) {
  const samples = [];
  for (const line of String(text ?? "").split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed.length === 0 || trimmed.startsWith("#")) continue;
    const sample = parseSample(trimmed);
    if (sample) samples.push(sample);
  }
  return samples;
}

function escapeLabelValue(value) {
  return String(value)
    .replace(/\\/g, "\\\\")
    .replace(/"/g, '\\"')
    .replace(/\n/g, "\\n");
}

/**
 * Format parsed labels in Prometheus label syntax for display.
 */
export function formatMetricLabels(labels) {
  return (labels ?? [])
    .map(({ name, value }) => `${name}="${escapeLabelValue(value)}"`)
    .join(", ");
}

/**
 * Return a status tone used by the timeline badges.
 */
export function timelineStatusTone(status) {
  const code = Number(status);
  if (!Number.isFinite(code)) return "";
  if (code >= 500) return "error";
  if (code >= 400) return "warn";
  if (code >= 200 && code < 400) return "ok";
  return "";
}

/**
 * Return the status class (for example `4xx`) used by timeline filters.
 */
export function timelineStatusClass(status) {
  const code = Number(status);
  if (!Number.isFinite(code) || code < 100 || code >= 600) return "";
  return `${Math.floor(code / 100)}xx`;
}

/**
 * Filter metadata-only request log entries for the timeline view.
 */
export function filterTimelineEntries(entries, filters = {}) {
  const list = Array.isArray(entries) ? entries : [];
  const query = String(filters.query ?? "").trim().toLowerCase();
  const method = String(filters.method ?? "").trim().toUpperCase();
  const statusClass = String(filters.statusClass ?? "").trim().toLowerCase();

  return list.filter((entry) => {
    if (method && String(entry?.method ?? "").toUpperCase() !== method) return false;
    if (statusClass && timelineStatusClass(entry?.status) !== statusClass) return false;
    if (query) {
      const haystack = [
        entry?.method,
        entry?.path,
        entry?.status,
        entry?.requestId,
      ]
        .map((value) => (value === undefined || value === null ? "" : String(value)))
        .join(" ")
        .toLowerCase();
      if (!haystack.includes(query)) return false;
    }
    return true;
  });
}

/**
 * Format a Unix timestamp in seconds for the timeline.
 */
export function formatTimelineTimestamp(timestamp) {
  const seconds = Number(timestamp);
  if (!Number.isFinite(seconds)) return "unknown time";
  const date = new Date(seconds * 1000);
  if (Number.isNaN(date.getTime())) return "unknown time";
  return `${date.toISOString().slice(0, 19).replace("T", " ")} UTC`;
}

/**
 * Return the methods present in a request log, sorted for a filter control.
 */
export function timelineMethods(entries) {
  const methods = new Set();
  for (const entry of Array.isArray(entries) ? entries : []) {
    const method = String(entry?.method ?? "").trim().toUpperCase();
    if (method) methods.add(method);
  }
  return [...methods].sort();
}
