import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import type { Hash } from "node:crypto";

import type { Principal } from "./auth.js";
import {
  responseFromSnapshot,
  responseParts,
  withResponseHeaders,
  type HeaderEntry,
  type RouteResponse,
} from "./response.js";
import type {
  IncomingHeaders,
  Middleware,
  MiddlewareContext,
} from "./types.js";

const CACHE_KEY_PREFIX = "keldstone-response-cache-v2:";
const DEFAULT_MAX_ENTRIES = 1024;
const DEFAULT_MAX_BODY_BYTES = 1024 * 1024;
const HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const DEFAULT_CREDENTIAL_HEADERS = [
  "authorization",
  "cookie",
  "proxy-authorization",
  "x-api-key",
] as const;
const U64_MAX_DECIMAL = "18446744073709551615";

/** A cacheable response snapshot. */
export interface CachedResponse {
  status: number;
  headers: readonly HeaderEntry[];
  body: Buffer;
  storedAt: number;
  expiresAt: number;
}

/** Async or sync cache storage used by a response cache. */
export interface ResponseCacheStore {
  get(
    key: string,
  ): Promise<CachedResponse | undefined> | CachedResponse | undefined;
  put(key: string, response: CachedResponse): Promise<void> | void;
}

/** A bounded in-memory response cache store. */
export class MemoryResponseCacheStore implements ResponseCacheStore {
  readonly #entries = new Map<string, CachedResponse>();
  readonly #maxEntries: number;

  constructor(maxEntries = DEFAULT_MAX_ENTRIES) {
    if (!Number.isSafeInteger(maxEntries) || maxEntries < 1) {
      throw new RangeError(
        "response cache maxEntries must be a positive safe integer",
      );
    }
    this.#maxEntries = maxEntries;
  }

  get(key: string): CachedResponse | undefined {
    const entry = this.#entries.get(key);
    if (entry === undefined) {
      return undefined;
    }
    if (entry.expiresAt > Date.now()) {
      return cloneCached(entry);
    }
    this.#entries.delete(key);
    return undefined;
  }

  put(key: string, response: CachedResponse): void {
    const now = Date.now();
    for (const [candidate, entry] of this.#entries) {
      if (entry.expiresAt <= now) {
        this.#entries.delete(candidate);
      }
    }
    if (!this.#entries.has(key) && this.#entries.size >= this.#maxEntries) {
      let oldestKey: string | undefined;
      let oldestExpiry = Number.POSITIVE_INFINITY;
      for (const [candidate, entry] of this.#entries) {
        if (entry.expiresAt < oldestExpiry) {
          oldestExpiry = entry.expiresAt;
          oldestKey = candidate;
        }
      }
      if (oldestKey !== undefined) {
        this.#entries.delete(oldestKey);
      }
    }
    this.#entries.set(key, cloneCached(response));
  }
}

function cloneCached(entry: CachedResponse): CachedResponse {
  return {
    status: entry.status,
    headers: entry.headers.map((header) => ({ ...header })),
    body: Buffer.from(entry.body),
    storedAt: entry.storedAt,
    expiresAt: entry.expiresAt,
  };
}

/** Response-cache configuration. */
export interface ResponseCacheOptions {
  /** Entry lifetime in milliseconds. */
  ttlMs: number;
  /** In-memory store entry limit. Defaults to 1024. */
  maxEntries?: number;
  /** Maximum cached response body size. Defaults to 1 MiB. */
  maxBodyBytes?: number;
  /** Request headers that participate in the cache key. */
  varyHeaders?: readonly string[];
  /**
   * Additional request headers that carry credentials, besides
   * `Authorization`, `Cookie`, `Proxy-Authorization`, and `x-api-key`.
   */
  credentialHeaders?: readonly string[];
  /**
   * Cache requests carrying credential headers or a verified principal and
   * include their values in the key.
   */
  cacheAuthenticated?: boolean;
  /** Custom cache store; store errors fail open. */
  store?: ResponseCacheStore;
}

interface ResolvedResponseCacheOptions {
  ttlMs: number;
  maxEntries: number;
  maxBodyBytes: number;
  varyHeaders: readonly string[];
  credentialHeaders: readonly string[];
  cacheAuthenticated: boolean;
  store?: ResponseCacheStore;
}

function resolveResponseCacheOptions(
  input: ResponseCacheOptions,
): ResolvedResponseCacheOptions {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("response cache options must be an object");
  }
  if (
    typeof input.ttlMs !== "number" ||
    !Number.isSafeInteger(input.ttlMs) ||
    input.ttlMs < 0
  ) {
    throw new RangeError(
      "response cache ttlMs must be a non-negative safe integer",
    );
  }
  if (
    input.maxEntries !== undefined &&
    (!Number.isSafeInteger(input.maxEntries) || input.maxEntries < 1)
  ) {
    throw new RangeError(
      "response cache maxEntries must be a positive safe integer",
    );
  }
  if (
    input.maxBodyBytes !== undefined &&
    (!Number.isSafeInteger(input.maxBodyBytes) || input.maxBodyBytes < 0)
  ) {
    throw new RangeError(
      "response cache maxBodyBytes must be a non-negative safe integer",
    );
  }
  if (input.cacheAuthenticated !== undefined &&
    typeof input.cacheAuthenticated !== "boolean") {
    throw new TypeError(
      "response cache cacheAuthenticated must be a boolean",
    );
  }
  if (input.store !== undefined) {
    if (
      typeof input.store !== "object" ||
      input.store === null ||
      typeof input.store.get !== "function" ||
      typeof input.store.put !== "function"
    ) {
      throw new TypeError(
        "response cache store must implement get() and put()",
      );
    }
  }
  const varyHeaders: string[] = [];
  if (input.varyHeaders !== undefined && !Array.isArray(input.varyHeaders)) {
    throw new TypeError("response cache varyHeaders must be an array");
  }
  for (const header of input.varyHeaders ?? []) {
    if (typeof header !== "string" || !HEADER_NAME.test(header)) {
      throw new TypeError(
        "response cache varyHeaders must contain valid header names",
      );
    }
    const lower = header.toLowerCase();
    if (!varyHeaders.includes(lower)) {
      varyHeaders.push(lower);
    }
  }
  const credentialHeaders: string[] = [];
  if (
    input.credentialHeaders !== undefined &&
    !Array.isArray(input.credentialHeaders)
  ) {
    throw new TypeError(
      "response cache credentialHeaders must be an array",
    );
  }
  for (const header of input.credentialHeaders ?? []) {
    if (typeof header !== "string" || !HEADER_NAME.test(header)) {
      throw new TypeError(
        "response cache credentialHeaders must contain valid header names",
      );
    }
    const lower = header.toLowerCase();
    if (!credentialHeaders.includes(lower)) {
      credentialHeaders.push(lower);
    }
  }
  return {
    ttlMs: input.ttlMs,
    maxEntries: input.maxEntries ?? DEFAULT_MAX_ENTRIES,
    maxBodyBytes: input.maxBodyBytes ?? DEFAULT_MAX_BODY_BYTES,
    varyHeaders,
    credentialHeaders,
    cacheAuthenticated: input.cacheAuthenticated ?? false,
    store: input.store,
  };
}

interface CacheEvaluation {
  safe: boolean;
  isHead: boolean;
  key: string | undefined;
  ifNoneMatch: readonly string[];
}

function headerValues(headers: IncomingHeaders, name: string): string[] {
  if (typeof headers !== "object" || headers === null) {
    return [];
  }
  const values: string[] = [];
  for (const [key, raw] of Object.entries(headers)) {
    if (key.toLowerCase() !== name) {
      continue;
    }
    if (Array.isArray(raw)) {
      for (const value of raw) {
        values.push(String(value));
      }
    } else if (raw !== undefined) {
      values.push(String(raw));
    }
  }
  return values;
}

function hasHeader(headers: IncomingHeaders, name: string): boolean {
  if (typeof headers !== "object" || headers === null) {
    return false;
  }
  return Object.keys(headers).some((key) => key.toLowerCase() === name);
}

function responseHeaderValues(
  headers: readonly HeaderEntry[],
  name: string,
): string[] {
  return headers
    .filter((header) => header.name.toLowerCase() === name)
    .map((header) => header.value);
}

interface CacheControlDirective {
  readonly name: string;
  readonly value: string | undefined;
}

function splitCacheControl(value: string): string[] | undefined {
  const parts: string[] = [];
  let start = 0;
  let quoted = false;
  let escaped = false;
  for (let index = 0; index < value.length; index += 1) {
    const character = value[index];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (character === "\\" && quoted) {
      escaped = true;
    } else if (character === '"') {
      quoted = !quoted;
    } else if (character === "," && !quoted) {
      parts.push(value.slice(start, index));
      start = index + 1;
    }
  }
  if (quoted || escaped) {
    return undefined;
  }
  parts.push(value.slice(start));
  return parts;
}

function unquoteCacheControlValue(value: string): string | undefined {
  const trimmed = value.trim();
  if (trimmed.startsWith('"')) {
    const rest = trimmed.slice(1);
    return rest.endsWith('"') ? rest.slice(0, -1) : undefined;
  }
  if (trimmed.includes('"')) {
    return undefined;
  }
  return trimmed;
}

function parseCacheControl(
  value: string,
): CacheControlDirective[] | undefined {
  const parts = splitCacheControl(value);
  if (parts === undefined) {
    return undefined;
  }
  const directives: CacheControlDirective[] = [];
  for (const raw of parts) {
    const trimmed = raw.trim();
    if (trimmed.length === 0) {
      continue;
    }
    const separator = trimmed.indexOf("=");
    let name: string;
    let rawValue: string | undefined;
    if (separator === -1) {
      name = trimmed;
    } else {
      name = trimmed.slice(0, separator).trim();
      rawValue = trimmed.slice(separator + 1);
    }
    if (name.length === 0) {
      return undefined;
    }
    let parsedValue: string | undefined;
    if (rawValue !== undefined) {
      parsedValue = unquoteCacheControlValue(rawValue);
      if (parsedValue === undefined) {
        return undefined;
      }
    }
    directives.push({ name, value: parsedValue });
  }
  return directives;
}

/**
 * Match `u64::from_str` for delta-seconds directives: a missing or malformed
 * value, an overflow, and zero all take the same path in the Rust cache.
 */
function lifetimeIsZeroOrInvalid(value: string | undefined): boolean {
  if (value === undefined) {
    return true;
  }
  const digits = value.startsWith("+") ? value.slice(1) : value;
  if (!/^[0-9]+$/.test(digits)) {
    return true;
  }
  const significant = digits.replace(/^0+/, "");
  if (significant.length === 0) {
    return true;
  }
  return (
    significant.length > U64_MAX_DECIMAL.length ||
    (significant.length === U64_MAX_DECIMAL.length &&
      significant > U64_MAX_DECIMAL)
  );
}

function directiveIs(
  directive: CacheControlDirective,
  name: string,
): boolean {
  return directive.name.toLowerCase() === name;
}

function directiveForbidsSharedCache(
  directive: CacheControlDirective,
): boolean {
  return (
    directiveIs(directive, "private") ||
    directiveIs(directive, "no-store") ||
    directiveIs(directive, "no-cache") ||
    ((directiveIs(directive, "max-age") ||
      directiveIs(directive, "s-maxage")) &&
      lifetimeIsZeroOrInvalid(directive.value))
  );
}

function directiveBypassesRequestCache(
  directive: CacheControlDirective,
): boolean {
  return (
    directiveIs(directive, "no-store") ||
    directiveIs(directive, "no-cache") ||
    (directiveIs(directive, "max-age") &&
      lifetimeIsZeroOrInvalid(directive.value))
  );
}

function requestCacheControlBypasses(headers: IncomingHeaders): boolean {
  for (const value of headerValues(headers, "cache-control")) {
    const directives = parseCacheControl(value);
    if (directives === undefined) {
      return true;
    }
    if (directives.some(directiveBypassesRequestCache)) {
      return true;
    }
  }
  return false;
}

function responseCacheControlForbids(
  headers: readonly HeaderEntry[],
): boolean {
  for (const value of responseHeaderValues(headers, "cache-control")) {
    const directives = parseCacheControl(value);
    if (directives === undefined) {
      return true;
    }
    if (directives.some(directiveForbidsSharedCache)) {
      return true;
    }
  }
  return false;
}

function updatePart(hash: Hash, part: Uint8Array): void {
  const length = Buffer.alloc(8);
  length.writeBigUInt64BE(BigInt(part.length));
  hash.update(length);
  hash.update(part);
}

function hex(buffer: Buffer): string {
  return buffer.toString("hex");
}

function jsonString(value: unknown): string {
  const encoded = JSON.stringify(value);
  if (encoded === undefined) {
    throw new TypeError("value is not JSON-serializable");
  }
  return encoded;
}

/**
 * Encode JSON with sorted object keys so the same principal always produces
 * the same cache key, matching serde_json's struct/field output.
 */
function canonicalJson(value: unknown): string {
  if (value === null) {
    return "null";
  }
  if (
    typeof value === "string" ||
    typeof value === "boolean" ||
    typeof value === "number"
  ) {
    return jsonString(value);
  }
  if (typeof value !== "object") {
    throw new TypeError("value is not JSON-serializable");
  }
  const object = value as { toJSON?: unknown };
  if (typeof object.toJSON === "function") {
    return canonicalJson((object.toJSON as () => unknown).call(value));
  }
  if (Array.isArray(value)) {
    return `[${value
      .map((item) => {
        if (
          item === undefined ||
          typeof item === "function" ||
          typeof item === "symbol"
        ) {
          return "null";
        }
        return canonicalJson(item);
      })
      .join(",")}]`;
  }
  const entries: string[] = [];
  for (const key of Object.keys(value).sort()) {
    const item = (value as Record<string, unknown>)[key];
    if (
      item === undefined ||
      typeof item === "function" ||
      typeof item === "symbol"
    ) {
      continue;
    }
    entries.push(`${jsonString(key)}:${canonicalJson(item)}`);
  }
  return `{${entries.join(",")}}`;
}

function serializePrincipal(principal: Principal): string | undefined {
  try {
    return (
      `{"subject":${jsonString(principal.subject)},` +
      `"issuer":${
        principal.issuer === undefined
          ? "null"
          : jsonString(principal.issuer)
      },` +
      `"roles":${jsonString(principal.roles)},` +
      `"scopes":${jsonString(principal.scopes)},` +
      `"claims":${canonicalJson(principal.claims)}}`
    );
  } catch {
    return undefined;
  }
}

function weakEtagEqual(left: string, right: string): boolean {
  const strip = (value: string): string => {
    let candidate = value.trim();
    if (candidate.startsWith("W/") || candidate.startsWith("w/")) {
      candidate = candidate.slice(2).trim();
    }
    return candidate;
  };
  return strip(left) === strip(right);
}

function etagMatches(
  response: RouteResponse,
  ifNoneMatch: readonly string[],
): boolean {
  const etag = responseHeaderValues(responseParts(response).headers, "etag")[0];
  if (etag === undefined) {
    return false;
  }
  for (const value of ifNoneMatch) {
    for (const candidate of value.split(",")) {
      const trimmed = candidate.trim();
      if (trimmed === "*" || weakEtagEqual(trimmed, etag)) {
        return true;
      }
    }
  }
  return false;
}

function notModified(response: RouteResponse): RouteResponse {
  const headers = responseParts(response).headers.filter(
    (header) => header.name.toLowerCase() !== "content-length",
  );
  return responseFromSnapshot(304, headers, undefined);
}

/** A response cache and conditional-response middleware. */
export class ResponseCache {
  readonly #config: ResolvedResponseCacheOptions;
  readonly #store: ResponseCacheStore;

  constructor(options: ResponseCacheOptions) {
    this.#config = resolveResponseCacheOptions(options);
    this.#store =
      this.#config.store ??
      new MemoryResponseCacheStore(this.#config.maxEntries);
  }

  /** Create the middleware function usable with `server.use()` or routes. */
  middleware(): Middleware {
    return async (context, next) => {
      const evaluation = this.#evaluate(context);
      if (evaluation.key !== undefined) {
        let cached: CachedResponse | undefined;
        try {
          cached = await this.#store.get(evaluation.key);
        } catch {
          cached = undefined;
        }
        if (cached !== undefined && cached.expiresAt > Date.now()) {
          let response = this.#responseFromCached(cached);
          if (etagMatches(response, evaluation.ifNoneMatch)) {
            response = notModified(response);
          }
          return response;
        }
      }
      const response = await next();
      return this.#finishResponse(context, response, evaluation);
    };
  }

  #evaluate(context: MiddlewareContext): CacheEvaluation {
    const method = context.method;
    const safe = method === "GET" || method === "HEAD";
    const isHead = method === "HEAD";
    if (!safe) {
      return { safe, isHead, key: undefined, ifNoneMatch: [] };
    }
    const ifNoneMatch = headerValues(context.headers, "if-none-match");
    return {
      safe,
      isHead,
      key: this.#cacheKey(context),
      ifNoneMatch,
    };
  }

  #cacheKey(context: MiddlewareContext): string | undefined {
    if (
      hasHeader(context.headers, "range") ||
      requestCacheControlBypasses(context.headers)
    ) {
      return undefined;
    }
    const credentialHeaders = [
      ...DEFAULT_CREDENTIAL_HEADERS,
      ...this.#config.credentialHeaders,
    ];
    const hasCredential = credentialHeaders.some((name) =>
      hasHeader(context.headers, name)
    );
    const principal = context.principal;
    if (
      !this.#config.cacheAuthenticated &&
      (hasCredential || principal !== undefined)
    ) {
      return undefined;
    }

    const hash = createHash("sha256");
    updatePart(hash, Buffer.from("GET"));
    for (const value of headerValues(context.headers, "host")) {
      updatePart(hash, Buffer.from(value));
    }
    updatePart(hash, Buffer.from(context.rawUrl));
    for (const name of this.#config.varyHeaders) {
      updatePart(hash, Buffer.from(name));
      for (const value of headerValues(context.headers, name)) {
        updatePart(hash, Buffer.from(value));
      }
    }
    if (this.#config.cacheAuthenticated) {
      for (const name of credentialHeaders) {
        updatePart(hash, Buffer.from(name));
        let present = false;
        for (const value of headerValues(context.headers, name)) {
          present = true;
          updatePart(hash, Buffer.from(value));
        }
        updatePart(hash, Buffer.from(present ? "1" : "0"));
      }
      if (principal !== undefined) {
        const serialized = serializePrincipal(principal);
        if (serialized === undefined) {
          return undefined;
        }
        updatePart(hash, Buffer.from("principal"));
        updatePart(hash, Buffer.from(serialized));
      }
    }
    return `${CACHE_KEY_PREFIX}${hex(hash.digest())}`;
  }

  #responseFromCached(cached: CachedResponse): RouteResponse {
    const headers = cached.headers
      .filter((header) => header.name.toLowerCase() !== "age")
      .map((header) => ({ ...header }));
    const age = Math.max(
      0,
      Math.floor((Date.now() - cached.storedAt) / 1000),
    );
    headers.push({ name: "age", value: String(age) });
    return responseFromSnapshot(cached.status, headers, cached.body);
  }

  #isCacheable(response: RouteResponse): boolean {
    const parts = responseParts(response);
    if (parts.status !== 200 || parts.stream !== undefined) {
      return false;
    }
    if (
      responseHeaderValues(parts.headers, "set-cookie").length > 0 ||
      responseHeaderValues(parts.headers, "content-range").length > 0 ||
      responseCacheControlForbids(parts.headers)
    ) {
      return false;
    }
    const body = parts.body ?? Buffer.alloc(0);
    if (body.length > this.#config.maxBodyBytes) {
      return false;
    }
    if (responseHeaderValues(parts.headers, "etag").length === 0) {
      return false;
    }
    for (const value of responseHeaderValues(parts.headers, "vary")) {
      for (const token of value.split(",")) {
        const name = token.trim();
        if (name === "*" || !HEADER_NAME.test(name)) {
          return false;
        }
        if (!this.#config.varyHeaders.includes(name.toLowerCase())) {
          return false;
        }
      }
    }
    return true;
  }

  async #finishResponse(
    context: MiddlewareContext,
    response: RouteResponse,
    evaluation: CacheEvaluation,
  ): Promise<RouteResponse> {
    if (!evaluation.safe) {
      return response;
    }
    let result = response;
    const parts = responseParts(result);
    if (
      parts.status === 200 &&
      parts.stream === undefined &&
      responseHeaderValues(parts.headers, "etag").length === 0
    ) {
      const body = parts.body ?? Buffer.alloc(0);
      const etag = `W/"${hex(createHash("sha256").update(body).digest())}"`;
      result = withResponseHeaders(result, { etag });
    }

    if (
      evaluation.key !== undefined &&
      !evaluation.isHead &&
      context.session?.wouldSetCookie() !== true &&
      context.cookieJar?.hasPendingSetCookieHeaders() !== true &&
      this.#isCacheable(result)
    ) {
      const finalParts = responseParts(result);
      const now = Date.now();
      const cached: CachedResponse = {
        status: finalParts.status,
        headers: finalParts.headers.map((header) => ({ ...header })),
        body: Buffer.from(finalParts.body ?? Buffer.alloc(0)),
        storedAt: now,
        expiresAt: now + this.#config.ttlMs,
      };
      try {
        await this.#store.put(evaluation.key, cached);
      } catch {
        // Cache writes fail open.
      }
    }

    if (etagMatches(result, evaluation.ifNoneMatch)) {
      return notModified(result);
    }
    return result;
  }
}

/** Create a response-cache middleware. */
export function responseCache(
  options: ResponseCacheOptions,
): Middleware {
  return new ResponseCache(options).middleware();
}
