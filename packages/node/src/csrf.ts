import { Buffer } from "node:buffer";
import { randomUUID, timingSafeEqual } from "node:crypto";

import type { IncomingHttpHeaders } from "node:http";

import {
  problem,
  problemWithHeaders,
  type RouteResponse,
} from "./response.js";
import type { Session } from "./sessions.js";

const CSRF_SESSION_KEY = "__keldstone_csrf";
const HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;

/** CSRF protection configuration. */
export interface CsrfOptions {
  /** Request header carrying the token. Defaults to `x-csrf-token`. */
  headerName?: string;
}

/** Server option; `true` uses the default header name. */
export type CsrfSetting = boolean | CsrfOptions;

export interface ResolvedCsrfOptions {
  headerName: string;
}

/** Normalize and validate CSRF options. */
export function resolveCsrfOptions(
  input: CsrfSetting,
): ResolvedCsrfOptions {
  if (input === true) {
    return { headerName: "x-csrf-token" };
  }
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("csrf must be a boolean or object");
  }
  if (
    input.headerName !== undefined &&
    (typeof input.headerName !== "string" ||
      !HEADER_NAME.test(input.headerName))
  ) {
    throw new TypeError("csrf.headerName must be a valid header name");
  }
  return {
    headerName: (input.headerName ?? "x-csrf-token").toLowerCase(),
  };
}

function safeMethod(method: string): boolean {
  const upper = method.toUpperCase();
  return (
    upper === "GET" ||
    upper === "HEAD" ||
    upper === "OPTIONS" ||
    upper === "TRACE"
  );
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

function constantTimeEqual(left: string, right: string): boolean {
  const leftBytes = Buffer.from(left, "utf8");
  const rightBytes = Buffer.from(right, "utf8");
  return (
    leftBytes.length === rightBytes.length &&
    timingSafeEqual(leftBytes, rightBytes)
  );
}

function forbiddenResponse(): RouteResponse {
  return problemWithHeaders(
    403,
    "Forbidden",
    "CSRF token is missing or invalid",
    { "cache-control": "no-store" },
  );
}

export interface CsrfCheckResult {
  token?: string;
  response?: RouteResponse;
}

/** Run the session-backed CSRF check for one request. */
export function checkCsrf(
  session: Session | undefined,
  method: string,
  headers: IncomingHttpHeaders,
  options: ResolvedCsrfOptions,
): CsrfCheckResult {
  if (session === undefined) {
    return { response: problem(500, "Internal Server Error") };
  }
  const existing = session.get(CSRF_SESSION_KEY);
  if (safeMethod(method)) {
    let token = typeof existing === "string" ? existing : undefined;
    if (token === undefined) {
      token = randomUUID();
      session.set(CSRF_SESSION_KEY, token);
    }
    return { token };
  }
  if (typeof existing !== "string") {
    return { response: forbiddenResponse() };
  }
  const actual = headerValue(headers, options.headerName);
  if (actual === undefined || !constantTimeEqual(actual, existing)) {
    return { response: forbiddenResponse() };
  }
  return { token: existing };
}
