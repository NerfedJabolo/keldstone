import type { IncomingHttpHeaders } from "node:http";

import {
  empty,
  responseParts,
  withResponseHeaders,
  type ResponseHeaders,
  type RouteResponse,
} from "./response.js";

const METHOD_TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const PREFLIGHT_VARY =
  "Origin, Access-Control-Request-Method, Access-Control-Request-Headers";
const STANDARD_METHODS = [
  "GET",
  "HEAD",
  "POST",
  "PUT",
  "PATCH",
  "DELETE",
  "OPTIONS",
];

/** CORS policy configuration. */
export interface CorsOptions {
  /**
   * Exact origins, a single origin, or `"*"` for any origin. With
   * `allowCredentials`, any-origin policies grant no origins.
   */
  origins: string | readonly string[];
  /** Methods allowed in preflights. Defaults to standard HTTP methods. */
  methods?: readonly string[];
  /** Restrict requested headers, or `"*"` to reflect any requested header. */
  allowedHeaders?: readonly string[] | "*";
  /** Response headers exposed to browser scripts. */
  exposedHeaders?: readonly string[];
  /**
   * Allow browser credentials. Requires an exact origin allowlist: any-origin
   * policies grant no origins, and `Origin: null` is rejected even when listed.
   */
  allowCredentials?: boolean;
  /** Preflight cache lifetime in seconds. */
  maxAgeSeconds?: number;
}

export interface ResolvedCorsOptions {
  origins: "*" | ReadonlySet<string>;
  methods: readonly string[];
  allowedHeaders: "*" | readonly string[];
  exposedHeaders: readonly string[];
  allowCredentials: boolean;
  maxAgeSeconds?: number;
}

function visibleAscii(value: string): boolean {
  return (
    value.length > 0 &&
    [...value].every((character) => {
      const code = character.codePointAt(0) ?? 0;
      return code >= 0x21 && code <= 0x7e;
    })
  );
}

function headerNameList(
  value: unknown,
  fallback: readonly string[],
  field: string,
): string[] {
  if (value === undefined) {
    return [...fallback];
  }
  if (!Array.isArray(value)) {
    throw new TypeError(`${field} must be an array of header names`);
  }
  const result: string[] = [];
  for (const entry of value) {
    if (typeof entry !== "string" || !HEADER_NAME.test(entry)) {
      throw new TypeError(`${field} contains an invalid header name`);
    }
    const name = entry.toLowerCase();
    if (!result.includes(name)) {
      result.push(name);
    }
  }
  return result;
}

function methodList(value: unknown): string[] {
  if (value === undefined) {
    return [...STANDARD_METHODS];
  }
  if (!Array.isArray(value)) {
    throw new TypeError("cors.methods must be an array of methods");
  }
  const result: string[] = [];
  for (const entry of value) {
    if (typeof entry !== "string" || !METHOD_TOKEN.test(entry)) {
      throw new TypeError("cors.methods contains an invalid method");
    }
    const method = entry.toUpperCase();
    if (!result.includes(method)) {
      result.push(method);
    }
  }
  return result;
}

/** Normalize and validate CORS options. */
export function resolveCorsOptions(input: CorsOptions): ResolvedCorsOptions {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("cors must be an object");
  }
  const rawOrigins =
    typeof input.origins === "string"
      ? [input.origins]
      : input.origins;
  if (!Array.isArray(rawOrigins)) {
    throw new TypeError("cors.origins must be an origin or array of origins");
  }
  let origins: "*" | ReadonlySet<string>;
  if (rawOrigins.length === 1 && rawOrigins[0] === "*") {
    origins = "*";
  } else {
    const values: string[] = [];
    for (const origin of rawOrigins) {
      if (typeof origin !== "string" || !visibleAscii(origin)) {
        throw new TypeError("cors.origins contains an invalid origin");
      }
      if (origin === "*") {
        throw new TypeError('cors.origins must use "*" alone for any origin');
      }
      if (!values.includes(origin)) {
        values.push(origin);
      }
    }
    origins = new Set(values);
  }
  const allowedHeadersValue = input.allowedHeaders;
  const allowedHeaders =
    allowedHeadersValue === undefined || allowedHeadersValue === "*"
      ? "*"
      : headerNameList(allowedHeadersValue, [], "cors.allowedHeaders");
  const exposedHeaders = headerNameList(
    input.exposedHeaders,
    [],
    "cors.exposedHeaders",
  );
  if (
    input.allowCredentials !== undefined &&
    typeof input.allowCredentials !== "boolean"
  ) {
    throw new TypeError("cors.allowCredentials must be a boolean");
  }
  let maxAgeSeconds: number | undefined;
  if (input.maxAgeSeconds !== undefined) {
    if (
      !Number.isSafeInteger(input.maxAgeSeconds) ||
      input.maxAgeSeconds < 0
    ) {
      throw new RangeError("cors.maxAgeSeconds must be a non-negative integer");
    }
    maxAgeSeconds = input.maxAgeSeconds;
  }
  return {
    origins,
    methods: methodList(input.methods),
    allowedHeaders,
    exposedHeaders,
    allowCredentials: input.allowCredentials ?? false,
    maxAgeSeconds,
  };
}

function headerValue(
  headers: IncomingHttpHeaders,
  name: string,
): string | undefined {
  const raw = headers[name];
  if (raw === undefined) {
    return undefined;
  }
  return Array.isArray(raw) ? raw[0] : raw;
}

function hasHeader(headers: IncomingHttpHeaders, name: string): boolean {
  return headers[name] !== undefined;
}

function originAllowed(
  options: ResolvedCorsOptions,
  origin: string,
): boolean {
  if (!visibleAscii(origin)) {
    return false;
  }
  if (options.allowCredentials) {
    if (origin.toLowerCase() === "null") {
      return false;
    }
    if (options.origins === "*") {
      return false;
    }
  }
  return options.origins === "*" || options.origins.has(origin);
}

function allowOriginValue(
  options: ResolvedCorsOptions,
  origin: string,
): string {
  return options.origins === "*" && !options.allowCredentials
    ? "*"
    : origin;
}

function reflectOrigin(options: ResolvedCorsOptions): boolean {
  return options.allowCredentials || options.origins !== "*";
}

function appendVary(current: string | string[] | undefined, token: string): string {
  const values = (
    Array.isArray(current) ? current : current === undefined ? [] : [current]
  )
    .flatMap((value) => value.split(","))
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
  if (
    values.includes("*") ||
    values.some((value) => value.toLowerCase() === token.toLowerCase())
  ) {
    return Array.isArray(current)
      ? current.join(", ")
      : (current ?? "");
  }
  return current === undefined
    ? token
    : `${Array.isArray(current) ? current.join(", ") : current}, ${token}`;
}

function requestedHeaders(
  value: string,
): string[] | undefined {
  const names: string[] = [];
  for (const part of value.split(",")) {
    const name = part.trim();
    if (name.length === 0 || !HEADER_NAME.test(name)) {
      return undefined;
    }
    names.push(name);
  }
  return names;
}

function headersForPreflight(
  options: ResolvedCorsOptions,
  headers: IncomingHttpHeaders,
): ResponseHeaders {
  const response: ResponseHeaders = {
    vary: PREFLIGHT_VARY,
  };
  const origin = headerValue(headers, "origin");
  const requestedMethod = headerValue(
    headers,
    "access-control-request-method",
  );
  if (origin === undefined || !originAllowed(options, origin)) {
    return response;
  }
  if (
    requestedMethod === undefined ||
    !METHOD_TOKEN.test(requestedMethod)
  ) {
    return response;
  }
  const method = requestedMethod.toUpperCase();
  if (!options.methods.includes(method)) {
    return response;
  }
  const rawRequestedHeaders = headerValue(
    headers,
    "access-control-request-headers",
  );
  let allowHeaders: string | undefined;
  const allowedHeaders = options.allowedHeaders;
  if (allowedHeaders === "*") {
    if (
      rawRequestedHeaders !== undefined &&
      rawRequestedHeaders.length > 0
    ) {
      if (requestedHeaders(rawRequestedHeaders) === undefined) {
        return response;
      }
      allowHeaders = rawRequestedHeaders;
    }
  } else {
    if (rawRequestedHeaders !== undefined) {
      const requested = requestedHeaders(rawRequestedHeaders);
      if (
        requested === undefined ||
        requested.some(
          (name) =>
            !allowedHeaders.some(
              (allowed) => allowed === name.toLowerCase(),
            ),
        )
      ) {
        return response;
      }
    }
    if (allowedHeaders.length > 0) {
      allowHeaders = allowedHeaders.join(", ");
    }
  }
  response["access-control-allow-origin"] = allowOriginValue(
    options,
    origin,
  );
  if (options.allowCredentials) {
    response["access-control-allow-credentials"] = "true";
  }
  if (options.methods.length > 0) {
    response["access-control-allow-methods"] = options.methods.join(", ");
  }
  if (allowHeaders !== undefined) {
    response["access-control-allow-headers"] = allowHeaders;
  }
  if (options.maxAgeSeconds !== undefined) {
    response["access-control-max-age"] = String(options.maxAgeSeconds);
  }
  return response;
}

/** Whether a request is a CORS preflight. */
export function isCorsPreflight(
  method: string,
  headers: IncomingHttpHeaders,
): boolean {
  return (
    method.toUpperCase() === "OPTIONS" &&
    hasHeader(headers, "origin") &&
    hasHeader(headers, "access-control-request-method")
  );
}

/** Build the 204 CORS preflight response. */
export function corsPreflightResponse(
  options: ResolvedCorsOptions,
  method: string,
  headers: IncomingHttpHeaders,
): RouteResponse {
  if (!isCorsPreflight(method, headers)) {
    throw new TypeError("request is not a CORS preflight");
  }
  return empty(204, headersForPreflight(options, headers));
}

/** Add actual-request CORS headers to a final response. */
export function applyCorsHeaders(
  response: RouteResponse,
  requestMethod: string,
  headers: IncomingHttpHeaders,
  options: ResolvedCorsOptions,
): RouteResponse {
  if (isCorsPreflight(requestMethod, headers)) {
    return response;
  }
  const origin = headerValue(headers, "origin");
  if (origin === undefined || !originAllowed(options, origin)) {
    return response;
  }
  const responseHeaders: ResponseHeaders = {
    "access-control-allow-origin": allowOriginValue(options, origin),
  };
  if (options.allowCredentials) {
    responseHeaders["access-control-allow-credentials"] = "true";
  }
  if (options.exposedHeaders.length > 0) {
    responseHeaders["access-control-expose-headers"] =
      options.exposedHeaders.join(", ");
  }
  if (reflectOrigin(options)) {
    responseHeaders.vary = appendVary(
      responseParts(response).writeHeaders.vary,
      "Origin",
    );
  }
  return withResponseHeaders(response, responseHeaders);
}
