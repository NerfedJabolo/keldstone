// Pure request construction helpers for the panel request tester.

const FORBIDDEN_HEADERS = new Set([
  "accept-charset",
  "accept-encoding",
  "access-control-request-headers",
  "access-control-request-method",
  "connection",
  "content-length",
  "cookie",
  "cookie2",
  "date",
  "dnt",
  "expect",
  "host",
  "keep-alive",
  "origin",
  "referer",
  "set-cookie",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
  "user-agent",
  "via",
]);

/** @param {string} name */
export function isForbiddenHeader(name) {
  const lower = String(name).trim().toLowerCase();
  return (
    FORBIDDEN_HEADERS.has(lower) ||
    lower.startsWith("proxy-") ||
    lower.startsWith("sec-")
  );
}

/** @param {string} name */
export function assertAllowedHeader(name) {
  if (isForbiddenHeader(name)) {
    throw new Error(
      `browser JavaScript cannot set the ${JSON.stringify(name)} header`,
    );
  }
}

/** @param {string} pattern */
export function pathParameters(pattern) {
  const parameters = [];
  for (const segment of String(pattern).split("/").slice(1)) {
    if (segment.startsWith("{*") && segment.endsWith("}")) {
      parameters.push({ name: segment.slice(2, -1), catchAll: true });
    } else if (segment.startsWith("{") && segment.endsWith("}")) {
      parameters.push({ name: segment.slice(1, -1), catchAll: false });
    }
  }
  return parameters;
}

/**
 * Render a route pattern using the panel's encoded path rules.
 *
 * @param {string} pattern
 * @param {Record<string, string | undefined>} [values]
 */
export function renderPath(pattern, values = {}) {
  const routePattern = String(pattern);
  if (!routePattern.startsWith("/")) {
    throw new Error("route path must start with `/`");
  }
  let output = "";
  for (const segment of routePattern.split("/").slice(1)) {
    if (segment.startsWith("{*") && segment.endsWith("}")) {
      const name = segment.slice(2, -1);
      const raw = values[name];
      if (raw === undefined || raw === null) {
        throw new Error(`missing path parameter ${JSON.stringify(name)}`);
      }
      const value = String(raw);
      if (value.length === 0) {
        output += "/";
        continue;
      }
      if (
        value.startsWith("/") ||
        value.endsWith("/") ||
        value.split("/").some((part) => part.length === 0)
      ) {
        throw new Error(
          `catch-all parameter ${JSON.stringify(name)} must be a relative path without empty segments`,
        );
      }
      for (const part of value.split("/")) {
        output += `/${encodeURIComponent(part)}`;
      }
    } else if (segment.startsWith("{") && segment.endsWith("}")) {
      const name = segment.slice(1, -1);
      const raw = values[name];
      if (raw === undefined || raw === null) {
        throw new Error(`missing path parameter ${JSON.stringify(name)}`);
      }
      const value = String(raw);
      if (value.length === 0) {
        throw new Error(`path parameter ${JSON.stringify(name)} must not be empty`);
      }
      output += `/${encodeURIComponent(value)}`;
    } else {
      output += `/${segment}`;
    }
  }
  return output.length === 0 ? "/" : output;
}

function collectFieldValues(value) {
  if (value === undefined || value === null) return [];
  const values = Array.isArray(value) ? value : [value];
  return values
    .filter((item) => item !== undefined && item !== null && String(item).length > 0)
    .map((item) => String(item));
}

/** @param {Array<Record<string, any>>} fields @param {Record<string, any>} values */
export function queryEntries(fields, values = {}) {
  const entries = [];
  for (const field of fields ?? []) {
    for (const value of collectFieldValues(values[field.name])) {
      entries.push([field.name, value]);
    }
  }
  return entries;
}

/** @param {Array<Record<string, any>>} fields @param {Record<string, any>} values */
export function headerEntries(fields, values = {}) {
  const entries = [];
  for (const field of fields ?? []) {
    const items = collectFieldValues(values[field.name]);
    if (items.length === 0) continue;
    assertAllowedHeader(field.name);
    for (const value of items) {
      entries.push([field.name, value]);
    }
  }
  return entries;
}

function formScalar(value, name) {
  if (value === null) return "";
  if (
    typeof value === "string" ||
    typeof value === "number" ||
    typeof value === "boolean"
  ) {
    return String(value);
  }
  throw new Error(
    `field ${JSON.stringify(name)} must be a scalar form value`,
  );
}

/** @param {unknown} bodyValue */
export function serializeUrlEncoded(bodyValue) {
  if (bodyValue === undefined || bodyValue === null) return "";
  if (typeof bodyValue !== "object" || Array.isArray(bodyValue)) {
    throw new Error("urlencoded request bodies must be JSON objects");
  }
  const params = new URLSearchParams();
  for (const [name, raw] of Object.entries(bodyValue)) {
    if (raw === undefined) continue;
    const items = Array.isArray(raw) ? raw : [raw];
    for (const item of items) {
      if (item === undefined) continue;
      params.append(name, formScalar(item, name));
    }
  }
  return params.toString();
}

function appendMultipart(form, value, name) {
  if (value === undefined) return;
  if (Array.isArray(value)) {
    for (const item of value) {
      if (item !== undefined) appendMultipart(form, item, name);
    }
    return;
  }
  if (value instanceof Blob) {
    form.append(name, value);
  } else {
    form.append(name, formScalar(value, name));
  }
}

/**
 * @param {unknown} bodyValue
 * @param {Record<string, Blob | Blob[] | undefined>} [files]
 */
export function buildMultipartBody(bodyValue, files = {}) {
  const form = new FormData();
  if (bodyValue !== undefined && bodyValue !== null) {
    if (typeof bodyValue !== "object" || Array.isArray(bodyValue)) {
      throw new Error("multipart request bodies must be JSON objects");
    }
    for (const [name, value] of Object.entries(bodyValue)) {
      appendMultipart(form, value, name);
    }
  }
  for (const [name, raw] of Object.entries(files ?? {})) {
    appendMultipart(form, raw, name);
  }
  return form;
}

function flattenFormFields(bodyValue) {
  if (
    bodyValue === undefined ||
    bodyValue === null ||
    typeof bodyValue !== "object" ||
    Array.isArray(bodyValue)
  ) {
    return [];
  }
  const fields = [];
  for (const [name, raw] of Object.entries(bodyValue)) {
    if (raw === undefined) continue;
    const items = Array.isArray(raw) ? raw : [raw];
    for (const item of items) {
      if (item === undefined || item instanceof Blob) continue;
      fields.push([name, formScalar(item, name)]);
    }
  }
  return fields;
}

/** @param {string} text */
export function normalizeNdjsonText(text) {
  const value = String(text ?? "");
  return value.length === 0 || value.endsWith("\n") ? value : `${value}\n`;
}

/** @param {string} text */
export function buildNdjsonStream(text = "") {
  const payload = normalizeNdjsonText(text);
  const encoder = new TextEncoder();
  return new ReadableStream({
    start(controller) {
      if (payload.length > 0) {
        controller.enqueue(encoder.encode(payload));
      }
      controller.close();
    },
  });
}

/**
 * Build a same-origin URL from a request path and query entries.
 *
 * @param {string} path
 * @param {Array<[string, string]>} [query]
 * @param {string} [origin]
 */
export function buildRequestUrl(path, query = [], origin = globalThis.location?.origin) {
  const value = String(path ?? "");
  if (!value.startsWith("/") || value.startsWith("//")) {
    throw new Error("request path must be an absolute same-origin path");
  }
  if (typeof origin !== "string" || origin.length === 0) {
    throw new Error("current origin is unavailable");
  }
  const base = new URL(origin);
  const url = new URL(value, base);
  if (
    (url.protocol !== "http:" && url.protocol !== "https:") ||
    url.origin !== base.origin
  ) {
    throw new Error("request must stay on the panel's origin");
  }
  for (const [name, item] of query) {
    url.searchParams.append(name, item);
  }
  return url;
}

/** @param {string} text */
export function parseHeaderLines(text) {
  const entries = [];
  for (const rawLine of String(text ?? "").split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.length === 0) continue;
    const colon = line.indexOf(":");
    if (colon <= 0) {
      throw new Error(`invalid header line ${JSON.stringify(rawLine)}`);
    }
    const name = line.slice(0, colon).trim();
    const value = line.slice(colon + 1).trim();
    if (name.length === 0) {
      throw new Error(`invalid header line ${JSON.stringify(rawLine)}`);
    }
    assertAllowedHeader(name);
    entries.push([name, value]);
  }
  return entries;
}

/**
 * @param {Record<string, any>} route
 * @param {{ pathValues?: Record<string, any>, values?: Record<string, any>, files?: Record<string, any> }} [state]
 */
export function missingRequiredFields(route, state = {}) {
  const input = route.contract?.input;
  if (!input) return [];
  const missing = [];
  const pathValues = state.pathValues ?? {};
  const values = state.values ?? {};
  for (const field of input.path ?? []) {
    if (!field.optional && collectFieldValues(pathValues[field.name]).length === 0) {
      missing.push(field.name);
    }
  }
  for (const fields of [input.query ?? [], input.headers ?? []]) {
    for (const field of fields) {
      if (!field.optional && collectFieldValues(values[field.name]).length === 0) {
        missing.push(field.name);
      }
    }
  }
  for (const field of input.files ?? []) {
    if (!field.optional) {
      const raw = state.files?.[field.name];
      const present = Array.isArray(raw) ? raw.length > 0 : raw !== undefined && raw !== null;
      if (!present) missing.push(field.name);
    }
  }
  return missing;
}

/**
 * Build a fetch-ready typed request from panel form state.
 *
 * @param {Record<string, any>} route
 * @param {{
 *   pathValues?: Record<string, any>,
 *   values?: Record<string, any>,
 *   bodyValue?: unknown,
 *   files?: Record<string, any>,
 *   requestStreamText?: string
 * }} [state]
 */
export function buildTypedRequest(route, state = {}) {
  const contract = route.contract;
  if (!contract) {
    throw new Error("route has no typed contract");
  }
  const input = contract.input ?? {};
  const path = renderPath(route.path, state.pathValues ?? {});
  const query = queryEntries(input.query ?? [], state.values ?? {});
  const headers = headerEntries(input.headers ?? [], state.values ?? {});
  const files = state.files ?? {};
  const fileFields = (input.files ?? [])
    .filter((field) => {
      const raw = files[field.name];
      return Array.isArray(raw) ? raw.length > 0 : raw !== undefined && raw !== null;
    })
    .map((field) => field.name);

  let body;
  let bodyFormat = null;
  let contentType = null;
  let streamingBody = false;
  let bodyText = null;
  let formFields = [];

  if (contract.requestStream) {
    if (contract.requestStream.format !== "ndjson") {
      throw new Error(
        `unsupported request stream format ${JSON.stringify(contract.requestStream.format)}`,
      );
    }
    bodyFormat = "ndjson";
    bodyText = normalizeNdjsonText(state.requestStreamText ?? "");
    body = buildNdjsonStream(bodyText);
    contentType = "application/x-ndjson";
    streamingBody = true;
  } else if (input.body !== null && input.body !== undefined || fileFields.length > 0 || (input.files ?? []).length > 0) {
    bodyFormat = (input.files ?? []).length > 0
      ? "multipart"
      : (input.body?.format ?? "json");
    if (bodyFormat === "json") {
      if (state.bodyValue === undefined) {
        throw new Error("request body must be valid JSON");
      }
      bodyText = JSON.stringify(state.bodyValue);
      if (bodyText === undefined) {
        throw new Error("request body is not JSON-serializable");
      }
      body = bodyText;
      contentType = "application/json";
    } else if (bodyFormat === "urlencoded") {
      bodyText = serializeUrlEncoded(state.bodyValue);
      body = bodyText;
      contentType = "application/x-www-form-urlencoded";
    } else if (bodyFormat === "multipart") {
      formFields = flattenFormFields(state.bodyValue ?? {});
      body = buildMultipartBody(state.bodyValue ?? {}, files);
      contentType = null;
    } else {
      throw new Error(`unsupported request body format ${JSON.stringify(bodyFormat)}`);
    }
  }

  return {
    method: route.method,
    path,
    query,
    headers,
    body,
    bodyFormat,
    contentType,
    streamingBody,
    cookieFields: input.cookies ?? [],
    snippet: {
      bodyFormat,
      bodyText,
      formFields,
      fileFields,
    },
  };
}

/** @param {{ method?: string, path: string, headerText?: string, bodyText?: string }} input */
export function buildRawRequest(input) {
  const method = String(input.method ?? "GET").toUpperCase();
  const path = String(input.path ?? "").trim();
  if (!path.startsWith("/") || path.startsWith("//")) {
    throw new Error("request path must be an absolute same-origin path");
  }
  const headers = parseHeaderLines(input.headerText ?? "");
  const rawBody = String(input.bodyText ?? "");
  if (rawBody.length > 0 && (method === "GET" || method === "HEAD")) {
    throw new Error("GET and HEAD requests cannot have a body");
  }
  const body = rawBody.length > 0 ? rawBody : undefined;
  return {
    method,
    path,
    query: [],
    headers,
    body,
    bodyFormat: body === undefined ? null : "raw",
    contentType: null,
    streamingBody: false,
    cookieFields: [],
    snippet: {
      bodyFormat: body === undefined ? null : "raw",
      bodyText: body ?? null,
      formFields: [],
      fileFields: [],
    },
  };
}
