import { Buffer } from "node:buffer";
import { createHash, type Hash } from "node:crypto";

import {
  problem,
  problemWithHeaders,
  responseFromSnapshot,
  responseParts,
  withResponseHeaders,
  type HeaderEntry,
  type RouteResponse,
} from "./response.js";
import type { Middleware, MiddlewareContext } from "./types.js";

const DEFAULT_HEADER = "idempotency-key";
const DEFAULT_TTL_MS = 24 * 60 * 60 * 1000;
const DEFAULT_IN_PROGRESS_TTL_MS = 30_000;
const DEFAULT_MAX_RESPONSE_BYTES = 1024 * 1024;
const HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const METHOD_TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const IDEMPOTENCY_KEY = /^[\x21-\x7e]{1,255}$/;
// Must match the Rust `store_key_for` domain separator.
const STORE_KEY_DOMAIN = "keldstone:idempotency:store-key:v2";
const HOP_BY_HOP = new Set([
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
]);

/** A completed response stored for idempotent replay. */
export interface IdempotencyResponse {
  status: number;
  headers: readonly HeaderEntry[];
  body: Buffer;
}

/** The result of attempting to claim an idempotency key. */
export type IdempotencyClaim =
  | { kind: "acquired" }
  | { kind: "in-progress"; retryAfterMs: number }
  | { kind: "completed"; response: IdempotencyResponse }
  | { kind: "mismatch" };

/** An idempotency store failure. */
export class IdempotencyStoreError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "IdempotencyStoreError";
  }
}

/** Async or sync idempotency storage. */
export interface IdempotencyStore {
  begin(
    key: string,
    fingerprint: string,
    ttlMs: number,
    inProgressTtlMs: number,
  ):
    | Promise<IdempotencyClaim>
    | IdempotencyClaim;
  complete(
    key: string,
    fingerprint: string,
    response: IdempotencyResponse,
    ttlMs: number,
  ): Promise<void> | void;
  abort(key: string, fingerprint: string): Promise<void> | void;
}

type IdempotencyEntry =
  | {
      kind: "pending";
      fingerprint: string;
      expiresAt: number;
    }
  | {
      kind: "completed";
      fingerprint: string;
      response: IdempotencyResponse;
      expiresAt: number;
    };

function cloneResponse(response: IdempotencyResponse): IdempotencyResponse {
  return {
    status: response.status,
    headers: response.headers.map((header) => ({ ...header })),
    body: Buffer.from(response.body),
  };
}

/** A bounded in-memory idempotency store. */
export class MemoryIdempotencyStore implements IdempotencyStore {
  readonly #entries = new Map<string, IdempotencyEntry>();
  readonly #maxEntries: number;

  constructor(maxEntries = 4096) {
    if (!Number.isSafeInteger(maxEntries) || maxEntries < 1) {
      throw new RangeError(
        "idempotency maxEntries must be a positive safe integer",
      );
    }
    this.#maxEntries = maxEntries;
  }

  begin(
    key: string,
    fingerprint: string,
    _ttlMs: number,
    inProgressTtlMs: number,
  ): IdempotencyClaim {
    const now = Date.now();
    const existing = this.#entries.get(key);
    if (existing !== undefined) {
      if (existing.expiresAt > now) {
        if (existing.fingerprint !== fingerprint) {
          return { kind: "mismatch" };
        }
        if (existing.kind === "pending") {
          return {
            kind: "in-progress",
            retryAfterMs: Math.max(0, existing.expiresAt - now),
          };
        }
        return {
          kind: "completed",
          response: cloneResponse(existing.response),
        };
      }
      this.#entries.delete(key);
    }
    if (this.#entries.size >= this.#maxEntries) {
      for (const [candidate, entry] of this.#entries) {
        if (entry.expiresAt <= now) {
          this.#entries.delete(candidate);
        }
      }
      if (this.#entries.size >= this.#maxEntries) {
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
    }
    this.#entries.set(key, {
      kind: "pending",
      fingerprint,
      expiresAt: now + inProgressTtlMs,
    });
    return { kind: "acquired" };
  }

  complete(
    key: string,
    fingerprint: string,
    response: IdempotencyResponse,
    ttlMs: number,
  ): void {
    const existing = this.#entries.get(key);
    if (
      existing === undefined ||
      existing.kind !== "pending" ||
      existing.fingerprint !== fingerprint
    ) {
      throw new IdempotencyStoreError(
        "idempotency claim is no longer pending",
      );
    }
    this.#entries.set(key, {
      kind: "completed",
      fingerprint,
      response: cloneResponse(response),
      expiresAt: Date.now() + ttlMs,
    });
  }

  abort(key: string, fingerprint: string): void {
    const existing = this.#entries.get(key);
    if (
      existing !== undefined &&
      existing.kind === "pending" &&
      existing.fingerprint === fingerprint
    ) {
      this.#entries.delete(key);
    }
  }
}

/** Idempotency policy. */
export interface IdempotencyOptions {
  /** Header carrying the idempotency key. Defaults to `idempotency-key`. */
  headerName?: string;
  /** Methods subject to idempotency. Defaults to POST and PATCH. */
  methods?: readonly string[];
  /** Whether requests must carry a key. Defaults to true. */
  required?: boolean;
  /** Stored-response lifetime. Defaults to 24 hours. */
  ttlMs?: number;
  /** In-progress lease lifetime. Defaults to 30 seconds. */
  inProgressTtlMs?: number;
  /** Maximum replayable response size. Defaults to 1 MiB. */
  maxResponseBytes?: number;
  /** Namespace used in store keys. Defaults to `default`. */
  namespace?: string;
  /** Explicit scope hook; defaults to the verified principal subject. */
  scope?: (context: MiddlewareContext) => string | Promise<string>;
  /** Custom store; store failures return 503. */
  store?: IdempotencyStore;
}

interface ResolvedIdempotencyOptions {
  headerName: string;
  methods: ReadonlySet<string>;
  required: boolean;
  ttlMs: number;
  inProgressTtlMs: number;
  maxResponseBytes: number;
  namespace: string;
  scope?: (context: MiddlewareContext) => string | Promise<string>;
  store: IdempotencyStore;
}

function resolveIdempotencyOptions(
  options: IdempotencyOptions,
): ResolvedIdempotencyOptions {
  if (typeof options !== "object" || options === null || Array.isArray(options)) {
    throw new TypeError("idempotency options must be an object");
  }
  const headerName = options.headerName ?? DEFAULT_HEADER;
  if (typeof headerName !== "string" || !HEADER_NAME.test(headerName)) {
    throw new TypeError("idempotency headerName must be a valid header name");
  }
  const methodInput = options.methods ?? ["POST", "PATCH"];
  if (!Array.isArray(methodInput)) {
    throw new TypeError("idempotency methods must be an array");
  }
  const methods = new Set<string>();
  for (const method of methodInput) {
    if (typeof method !== "string" || !METHOD_TOKEN.test(method)) {
      throw new TypeError("idempotency methods must contain valid methods");
    }
    methods.add(method.toUpperCase());
  }
  if (options.required !== undefined && typeof options.required !== "boolean") {
    throw new TypeError("idempotency required must be a boolean");
  }
  for (const name of ["ttlMs", "inProgressTtlMs"] as const) {
    const value = options[name];
    if (
      value !== undefined &&
      (!Number.isSafeInteger(value) || value < 0)
    ) {
      throw new RangeError(
        `idempotency ${name} must be a non-negative safe integer`,
      );
    }
  }
  if (
    options.maxResponseBytes !== undefined &&
    (!Number.isSafeInteger(options.maxResponseBytes) ||
      options.maxResponseBytes < 0)
  ) {
    throw new RangeError(
      "idempotency maxResponseBytes must be a non-negative safe integer",
    );
  }
  if (
    options.namespace !== undefined &&
    typeof options.namespace !== "string"
  ) {
    throw new TypeError("idempotency namespace must be a string");
  }
  if (options.scope !== undefined && typeof options.scope !== "function") {
    throw new TypeError("idempotency scope must be a function");
  }
  if (options.store !== undefined) {
    if (
      typeof options.store !== "object" ||
      options.store === null ||
      typeof options.store.begin !== "function" ||
      typeof options.store.complete !== "function" ||
      typeof options.store.abort !== "function"
    ) {
      throw new TypeError(
        "idempotency store must implement begin(), complete(), and abort()",
      );
    }
  }
  return {
    headerName: headerName.toLowerCase(),
    methods,
    required: options.required ?? true,
    ttlMs: options.ttlMs ?? DEFAULT_TTL_MS,
    inProgressTtlMs: options.inProgressTtlMs ?? DEFAULT_IN_PROGRESS_TTL_MS,
    maxResponseBytes: options.maxResponseBytes ?? DEFAULT_MAX_RESPONSE_BYTES,
    namespace: options.namespace ?? "default",
    scope: options.scope,
    store: options.store ?? new MemoryIdempotencyStore(),
  };
}

function headerValues(headers: MiddlewareContext["headers"], name: string): string[] {
  const values: string[] = [];
  if (typeof headers !== "object" || headers === null) {
    return values;
  }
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

function updatePart(hash: Hash, part: Uint8Array): void {
  const length = Buffer.alloc(8);
  length.writeBigUInt64BE(BigInt(part.length));
  hash.update(length);
  hash.update(part);
}

function encodeStoreKey(namespace: string, scope: string, key: string): string {
  const hash = createHash("sha256");
  updatePart(hash, Buffer.from(STORE_KEY_DOMAIN));
  updatePart(hash, Buffer.from(namespace));
  updatePart(hash, Buffer.from(scope));
  updatePart(hash, Buffer.from(key));
  return `v2:${hash.digest("hex")}`;
}

function requestKey(
  context: MiddlewareContext,
  headerName: string,
): { kind: "missing" } | { kind: "malformed" } | { kind: "key"; key: string } {
  const values = headerValues(context.headers, headerName);
  if (values.length === 0) {
    return { kind: "missing" };
  }
  if (values.length > 1) {
    return { kind: "malformed" };
  }
  if (!IDEMPOTENCY_KEY.test(values[0])) {
    return { kind: "malformed" };
  }
  return { kind: "key", key: values[0] };
}

function requestFingerprint(
  context: MiddlewareContext,
  body: Buffer | undefined,
): string {
  const hash = createHash("sha256");
  hash.update(context.method.toUpperCase());
  hash.update(Buffer.from([0]));
  for (const value of headerValues(context.headers, "host")) {
    updatePart(hash, Buffer.from(value));
  }
  updatePart(hash, Buffer.from(context.rawUrl));
  for (const value of headerValues(context.headers, "content-type")) {
    updatePart(hash, Buffer.from(value));
  }
  updatePart(hash, body ?? Buffer.alloc(0));
  return hash.digest("hex");
}

function responseHeaderValues(
  headers: readonly HeaderEntry[],
  name: string,
): string[] {
  return headers
    .filter((header) => header.name.toLowerCase() === name)
    .map((header) => header.value);
}

function storedHeaders(headers: readonly HeaderEntry[]): HeaderEntry[] {
  return headers
    .filter((header) => !HOP_BY_HOP.has(header.name.toLowerCase()))
    .map((header) => ({ ...header }));
}

function storeUnavailable(): RouteResponse {
  return problem(
    503,
    "Service Unavailable",
    "the idempotency store is unavailable",
  );
}

function replay(stored: IdempotencyResponse): RouteResponse {
  const response = responseFromSnapshot(
    stored.status,
    stored.headers,
    stored.body,
  );
  return withResponseHeaders(response, { "idempotent-replayed": "true" });
}

/** Idempotency-Key request deduplication middleware. */
export class Idempotency {
  readonly #options: ResolvedIdempotencyOptions;

  constructor(options: IdempotencyOptions = {}) {
    this.#options = resolveIdempotencyOptions(options);
  }

  /** Create the middleware function usable with `server.use()` or routes. */
  middleware(): Middleware {
    return async (context, next) => {
      const options = this.#options;
      if (!options.methods.has(context.method.toUpperCase())) {
        return next();
      }
      const key = requestKey(context, options.headerName);
      if (key.kind === "missing") {
        if (options.required) {
          return problem(400, "Bad Request", "Idempotency-Key is required");
        }
        return next();
      }
      if (key.kind === "malformed") {
        return problem(400, "Bad Request", "Idempotency-Key is malformed");
      }
      if (context.bodyStreaming && context.hasBody) {
        return problem(
          400,
          "Bad Request",
          "idempotency requires a buffered request body",
        );
      }
      const body = await context.readBody();
      const fingerprint = requestFingerprint(context, body);
      const scope =
        options.scope !== undefined
          ? await options.scope(context)
          : (context.principal?.subject ?? "");
      const storeKey = encodeStoreKey(options.namespace, scope, key.key);
      let claim: IdempotencyClaim;
      try {
        claim = await options.store.begin(
          storeKey,
          fingerprint,
          options.ttlMs,
          options.inProgressTtlMs,
        );
      } catch {
        return storeUnavailable();
      }
      if (claim.kind === "mismatch") {
        return problem(
          422,
          "Unprocessable Entity",
          "Idempotency-Key was reused with a different request",
        );
      }
      if (claim.kind === "in-progress") {
        return problemWithHeaders(
          409,
          "Conflict",
          "a request with this Idempotency-Key is in progress",
          {
            "retry-after": String(
              Math.max(1, Math.floor(claim.retryAfterMs / 1000)),
            ),
          },
        );
      }
      if (claim.kind === "completed") {
        return replay(claim.response);
      }

      let response: RouteResponse;
      try {
        response = await next();
      } catch (error) {
        try {
          await options.store.abort(storeKey, fingerprint);
        } catch {
          // Preserve the original downstream error.
        }
        throw error;
      }
      const parts = responseParts(response);
      if (parts.status >= 500) {
        try {
          await options.store.abort(storeKey, fingerprint);
        } catch {
          return storeUnavailable();
        }
        return response;
      }
      if (responseHeaderValues(parts.headers, "set-cookie").length > 0) {
        try {
          await options.store.abort(storeKey, fingerprint);
        } catch {
          // The response is still usable when cleanup fails.
        }
        return response;
      }
      if (
        context.session?.wouldSetCookie() === true ||
        context.cookieJar?.hasPendingSetCookieHeaders() === true
      ) {
        try {
          await options.store.abort(storeKey, fingerprint);
        } catch {
          // The response is still usable when cleanup fails.
        }
        return response;
      }
      if (parts.stream !== undefined) {
        try {
          await options.store.abort(storeKey, fingerprint);
        } catch {
          // The response is still usable when cleanup fails.
        }
        return problem(
          500,
          "Internal Server Error",
          "idempotent responses must be complete buffered bodies",
        );
      }
      const bodyBuffer = parts.body ?? Buffer.alloc(0);
      if (bodyBuffer.length > options.maxResponseBytes) {
        try {
          await options.store.abort(storeKey, fingerprint);
        } catch {
          // The response is still usable when cleanup fails.
        }
        return problem(
          500,
          "Internal Server Error",
          "idempotent response exceeds the configured response limit",
        );
      }
      const stored: IdempotencyResponse = {
        status: parts.status,
        headers: storedHeaders(parts.headers),
        body: Buffer.from(bodyBuffer),
      };
      try {
        await options.store.complete(
          storeKey,
          fingerprint,
          stored,
          options.ttlMs,
        );
      } catch {
        return storeUnavailable();
      }
      return response;
    };
  }
}

/** Create an idempotency middleware. */
export function idempotency(options: IdempotencyOptions = {}): Middleware {
  return new Idempotency(options).middleware();
}
