import { Buffer } from "node:buffer";

import type {
  IdempotencyClaim,
  IdempotencyResponse,
  IdempotencyStore,
} from "./idempotency.js";
import { IdempotencyStoreError } from "./idempotency.js";
import type {
  RateLimitAlgorithm,
  RateLimitDecision,
  RateLimitStore,
} from "./rate_limit.js";
import type { ResponseCacheStore, CachedResponse } from "./response_cache.js";
import type { SessionRecord, SessionStore } from "./sessions.js";
import type { HeaderEntry } from "./response.js";

/**
 * Minimal Redis command surface used by the Redis stores.
 *
 * Applications wrap their Redis client. `eval` executes Lua scripts with the
 * Redis `EVAL` key/argument convention; `set` accepts an optional millisecond
 * PX expiry.
 */
export interface RedisStoreClient {
  get(key: string): Promise<string | null> | string | null;
  set(
    key: string,
    value: string,
    options?: { px?: number },
  ): Promise<unknown> | unknown;
  del(key: string): Promise<unknown> | unknown;
  eval(
    script: string,
    keys: readonly string[],
    args: readonly (string | number)[],
  ): Promise<unknown> | unknown;
}

/** Options shared by the Redis stores. */
export interface RedisStoreOptions {
  client: RedisStoreClient;
  /** Key namespace. Defaults to `keldstone:`; a trailing colon is added. */
  prefix?: string;
}

const FIXED_WINDOW_SCRIPT = `
local current = redis.call('INCR', KEYS[1])
if current == 1 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
end
local ttl = redis.call('PTTL', KEYS[1])
if ttl < 0 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
  ttl = tonumber(ARGV[1])
end
return {current, ttl}
`;

const SLIDING_WINDOW_SCRIPT = `
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local window = tonumber(ARGV[1])
local limit = tonumber(ARGV[2])
local ws = tonumber(redis.call('HGET', KEYS[1], 'ws') or now)
local current = tonumber(redis.call('HGET', KEYS[1], 'current') or 0)
local previous = tonumber(redis.call('HGET', KEYS[1], 'previous') or 0)
if now - ws >= window then
  local windows = math.floor((now - ws) / window)
  if windows == 1 then
    previous = current
  else
    previous = 0
  end
  current = 0
  ws = ws + windows * window
end
local elapsed = now - ws
local weight = 1 - elapsed / window
local estimated = previous * weight + current
local allowed = estimated + 1 <= limit + 0.000000001
if allowed then
  current = current + 1
end
local after = previous * weight + current
local remaining = math.max(0, math.floor(limit - after))
redis.call('HSET', KEYS[1], 'ws', ws, 'current', current, 'previous', previous)
redis.call('PEXPIRE', KEYS[1], window * 2)
return {allowed and 1 or 0, remaining, window - elapsed}
`;

const TOKEN_BUCKET_SCRIPT = `
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local window = tonumber(ARGV[1])
local limit = tonumber(ARGV[2])
local tokens = tonumber(redis.call('HGET', KEYS[1], 'tokens') or limit)
local last = tonumber(redis.call('HGET', KEYS[1], 'last') or now)
local rate = limit / window
tokens = math.min(limit, tokens + (now - last) * rate)
local allowed = tokens >= 1
if allowed then
  tokens = tokens - 1
end
local remaining = math.max(0, math.floor(tokens))
local reset = window
if rate > 0 then
  reset = (limit - tokens) / rate
end
redis.call('HSET', KEYS[1], 'tokens', tokens, 'last', now)
redis.call('PEXPIRE', KEYS[1], window * 2)
return {allowed and 1 or 0, remaining, reset}
`;

const IDEMPOTENCY_BEGIN_SCRIPT = `
local state = redis.call('HGET', KEYS[1], 'state')
if not state then
  redis.call('HSET', KEYS[1], 'state', 'pending', 'fp', ARGV[1])
  redis.call('PEXPIRE', KEYS[1], ARGV[2])
  return cjson.encode({status='acquired'})
end
local fp = redis.call('HGET', KEYS[1], 'fp')
if fp ~= ARGV[1] then
  return cjson.encode({status='mismatch'})
end
if state == 'pending' then
  local ttl = redis.call('PTTL', KEYS[1])
  if ttl < 0 then
    ttl = tonumber(ARGV[2])
  end
  return cjson.encode({status='pending', retry_after=ttl})
end
return cjson.encode({status='completed', response=redis.call('HGET', KEYS[1], 'response')})
`;

const IDEMPOTENCY_COMPLETE_SCRIPT = `
local state = redis.call('HGET', KEYS[1], 'state')
local fp = redis.call('HGET', KEYS[1], 'fp')
if state ~= 'pending' or fp ~= ARGV[1] then
  return 0
end
redis.call('HSET', KEYS[1], 'state', 'complete', 'response', ARGV[2])
redis.call('PEXPIRE', KEYS[1], ARGV[3])
return 1
`;

const IDEMPOTENCY_ABORT_SCRIPT = `
local state = redis.call('HGET', KEYS[1], 'state')
local fp = redis.call('HGET', KEYS[1], 'fp')
if state == 'pending' and fp == ARGV[1] then
  redis.call('DEL', KEYS[1])
  return 1
end
return 0
`;

interface WireResponse {
  status: number;
  headers: [string, string][];
  body: string;
}

interface StoredCache {
  response: WireResponse;
  stored_at_ms: number;
  expires_at_ms: number;
}

function normalizePrefix(prefix: string | undefined): string {
  if (prefix === undefined || prefix.length === 0) {
    return "keldstone:";
  }
  return prefix.endsWith(":") ? prefix : `${prefix}:`;
}

function encodeWire(
  response: IdempotencyResponse | CachedResponse,
): WireResponse {
  return {
    status: response.status,
    headers: response.headers.map((header: HeaderEntry) => [
      header.name,
      Buffer.from(header.value, "utf8").toString("base64"),
    ]),
    body: response.body.toString("base64"),
  };
}

function decodeWire(value: unknown): {
  status: number;
  headers: HeaderEntry[];
  body: Buffer;
} {
  if (
    typeof value !== "object" ||
    value === null ||
    Array.isArray(value)
  ) {
    throw new Error("invalid stored response");
  }
  const wire = value as Record<string, unknown>;
  const status = Number(wire.status);
  if (
    !Number.isInteger(status) ||
    status < 200 ||
    status > 599 ||
    !Array.isArray(wire.headers) ||
    typeof wire.body !== "string"
  ) {
    throw new Error("invalid stored response");
  }
  const headers: HeaderEntry[] = [];
  for (const entry of wire.headers) {
    if (
      !Array.isArray(entry) ||
      entry.length !== 2 ||
      typeof entry[0] !== "string" ||
      typeof entry[1] !== "string"
    ) {
      throw new Error("invalid stored response");
    }
    headers.push({
      name: entry[0],
      value: Buffer.from(entry[1], "base64").toString("utf8"),
    });
  }
  return { status, headers, body: Buffer.from(wire.body, "base64") };
}

function parseWire(
  encoded: unknown,
  onError: (error: unknown) => Error,
): { status: number; headers: HeaderEntry[]; body: Buffer } {
  try {
    const parsed = typeof encoded === "string" ? JSON.parse(encoded) : encoded;
    return decodeWire(parsed);
  } catch (error) {
    throw onError(error);
  }
}

/** Redis-backed server session storage. */
export class RedisSessionStore implements SessionStore {
  readonly #client: RedisStoreClient;
  readonly #prefix: string;

  constructor(options: RedisStoreOptions) {
    assertOptions(options);
    this.#client = options.client;
    this.#prefix = normalizePrefix(options.prefix);
  }

  async load(id: string): Promise<SessionRecord | undefined> {
    const key = `${this.#prefix}session:${id}`;
    let encoded: string | null;
    try {
      encoded = await this.#client.get(key);
    } catch (error) {
      throw new Error(`Redis session store load failed: ${String(error)}`);
    }
    if (encoded === null) {
      return undefined;
    }
    let stored: { data: unknown; expires_at_ms: unknown };
    try {
      stored = JSON.parse(encoded) as { data: unknown; expires_at_ms: unknown };
    } catch (error) {
      throw new Error(
        `Redis session store load failed: invalid session record: ${String(error)}`,
      );
    }
    const expiresAt = Number(stored.expires_at_ms);
    if (!Number.isFinite(expiresAt) || expiresAt <= Date.now()) {
      try {
        await this.#client.del(key);
      } catch {
        // Expired records are invisible even when cleanup fails.
      }
      return undefined;
    }
    if (
      typeof stored.data !== "object" ||
      stored.data === null ||
      Array.isArray(stored.data)
    ) {
      throw new Error(
        "Redis session store load failed: invalid session record: data must be an object",
      );
    }
    return {
      data: stored.data as Record<string, unknown>,
      expiresAt,
    };
  }

  async save(id: string, record: SessionRecord): Promise<void> {
    const key = `${this.#prefix}session:${id}`;
    if (!Number.isFinite(record.expiresAt)) {
      throw new TypeError("Redis session expiry must be a finite number");
    }
    const expiresAt = Math.trunc(record.expiresAt);
    try {
      if (expiresAt <= Date.now()) {
        await this.#client.del(key);
        return;
      }
      await this.#client.set(
        key,
        JSON.stringify({ data: record.data, expires_at_ms: expiresAt }),
        { px: Math.max(1, expiresAt - Date.now()) },
      );
    } catch (error) {
      throw new Error(`Redis session store save failed: ${String(error)}`);
    }
  }

  async delete(id: string): Promise<void> {
    try {
      await this.#client.del(`${this.#prefix}session:${id}`);
    } catch (error) {
      throw new Error(`Redis session store delete failed: ${String(error)}`);
    }
  }
}

/** Redis-backed fixed/sliding/token-bucket rate-limit storage. */
export class RedisRateLimitStore implements RateLimitStore {
  readonly #client: RedisStoreClient;
  readonly #prefix: string;

  constructor(options: RedisStoreOptions) {
    assertOptions(options);
    this.#client = options.client;
    this.#prefix = normalizePrefix(options.prefix);
  }

  async decide(
    key: string,
    algorithm: RateLimitAlgorithm,
    limit: number,
    windowMs: number,
  ): Promise<RateLimitDecision> {
    if (!Number.isFinite(windowMs) || windowMs < 1) {
      throw new RangeError("rate-limit windowMs must be positive");
    }
    let reply: unknown;
    try {
      if (algorithm === "fixed-window") {
        reply = await this.#client.eval(
          FIXED_WINDOW_SCRIPT,
          [`${this.#prefix}ratelimit:${key}`],
          [Math.trunc(windowMs)],
        );
      } else {
        const storageKey =
          algorithm === "sliding-window-counter"
            ? `${this.#prefix}ratelimit:sliding:${key}`
            : `${this.#prefix}ratelimit:token:${key}`;
        reply = await this.#client.eval(
          algorithm === "sliding-window-counter"
            ? SLIDING_WINDOW_SCRIPT
            : TOKEN_BUCKET_SCRIPT,
          [storageKey],
          [Math.trunc(windowMs), limit],
        );
      }
    } catch (error) {
      throw new Error(`Redis rate-limit store failed: ${String(error)}`);
    }
    if (!Array.isArray(reply) || reply.length < 2) {
      throw new Error("Redis rate-limit store returned an invalid reply");
    }
    if (algorithm === "fixed-window") {
      const current = Number(reply[0]);
      const ttlMs = Math.max(1, Number(reply[1]) || 1);
      const allowed = current <= limit;
      return {
        allowed,
        remaining: allowed ? Math.max(0, limit - current) : 0,
        resetSeconds: Math.max(1, Math.ceil(ttlMs / 1000)),
      };
    }
    const allowed = Number(reply[0]) === 1;
    const remaining = Math.max(0, Math.floor(Number(reply[1]) || 0));
    const resetMs = Math.max(1, Number(reply[2]) || 1);
    return {
      allowed,
      remaining,
      resetSeconds: Math.max(1, Math.ceil(resetMs / 1000)),
    };
  }
}

/** Redis-backed idempotency storage using the Rust-compatible Lua scripts. */
export class RedisIdempotencyStore implements IdempotencyStore {
  readonly #client: RedisStoreClient;
  readonly #prefix: string;

  constructor(options: RedisStoreOptions) {
    assertOptions(options);
    this.#client = options.client;
    this.#prefix = normalizePrefix(options.prefix);
  }

  async begin(
    key: string,
    fingerprint: string,
    _ttlMs: number,
    inProgressTtlMs: number,
  ): Promise<IdempotencyClaim> {
    let encoded: unknown;
    try {
      encoded = await this.#client.eval(
        IDEMPOTENCY_BEGIN_SCRIPT,
        [`${this.#prefix}idempotency:${key}`],
        [fingerprint, Math.max(1, Math.trunc(inProgressTtlMs))],
      );
    } catch (error) {
      throw new IdempotencyStoreError(String(error));
    }
    let reply: Record<string, unknown>;
    try {
      reply = JSON.parse(String(encoded)) as Record<string, unknown>;
    } catch (error) {
      throw new IdempotencyStoreError(`invalid idempotency reply: ${String(error)}`);
    }
    switch (reply.status) {
      case "acquired":
        return { kind: "acquired" };
      case "mismatch":
        return { kind: "mismatch" };
      case "pending":
        return {
          kind: "in-progress",
          retryAfterMs: Math.max(1, Number(reply.retry_after) || 1),
        };
      case "completed": {
        if (typeof reply.response !== "string") {
          throw new IdempotencyStoreError("stored response is missing");
        }
        const decoded = parseWire(
          reply.response,
          (error) => new IdempotencyStoreError(`invalid stored response: ${String(error)}`),
        );
        return { kind: "completed", response: decoded };
      }
      default:
        throw new IdempotencyStoreError("invalid idempotency reply");
    }
  }

  async complete(
    key: string,
    fingerprint: string,
    response: IdempotencyResponse,
    ttlMs: number,
  ): Promise<void> {
    let stored: number;
    try {
      stored = Number(
        await this.#client.eval(
          IDEMPOTENCY_COMPLETE_SCRIPT,
          [`${this.#prefix}idempotency:${key}`],
          [
            fingerprint,
            JSON.stringify(encodeWire(response)),
            Math.max(1, Math.trunc(ttlMs)),
          ],
        ),
      );
    } catch (error) {
      throw new IdempotencyStoreError(String(error));
    }
    if (stored === 0) {
      throw new IdempotencyStoreError(
        "idempotency claim is no longer pending",
      );
    }
  }

  async abort(key: string, fingerprint: string): Promise<void> {
    try {
      await this.#client.eval(
        IDEMPOTENCY_ABORT_SCRIPT,
        [`${this.#prefix}idempotency:${key}`],
        [fingerprint],
      );
    } catch (error) {
      throw new IdempotencyStoreError(String(error));
    }
  }
}

/** Redis-backed response-cache storage. */
export class RedisResponseCacheStore implements ResponseCacheStore {
  readonly #client: RedisStoreClient;
  readonly #prefix: string;

  constructor(options: RedisStoreOptions) {
    assertOptions(options);
    this.#client = options.client;
    this.#prefix = normalizePrefix(options.prefix);
  }

  async get(key: string): Promise<CachedResponse | undefined> {
    let encoded: string | null;
    try {
      encoded = await this.#client.get(`${this.#prefix}response-cache:${key}`);
    } catch {
      return undefined;
    }
    if (encoded === null) {
      return undefined;
    }
    let stored: StoredCache;
    try {
      stored = JSON.parse(encoded) as StoredCache;
    } catch {
      return undefined;
    }
    const now = Date.now();
    const expiresAt = Number(stored.expires_at_ms);
    if (!Number.isFinite(expiresAt) || expiresAt <= now) {
      return undefined;
    }
    try {
      const decoded = decodeWire(stored.response);
      return {
        status: decoded.status,
        headers: decoded.headers,
        body: decoded.body,
        storedAt: Number(stored.stored_at_ms),
        expiresAt,
      };
    } catch {
      return undefined;
    }
  }

  async put(key: string, response: CachedResponse): Promise<void> {
    const now = Date.now();
    const expiresAt = Math.trunc(response.expiresAt);
    if (!Number.isFinite(expiresAt) || expiresAt <= now) {
      return;
    }
    const stored: StoredCache = {
      response: encodeWire(response),
      stored_at_ms: Math.trunc(response.storedAt),
      expires_at_ms: expiresAt,
    };
    try {
      await this.#client.set(
        `${this.#prefix}response-cache:${key}`,
        JSON.stringify(stored),
        { px: Math.max(1, expiresAt - now) },
      );
    } catch {
      // Match the Rust response-cache store: cache write failures are ignored.
    }
  }
}

function assertOptions(options: RedisStoreOptions): void {
  if (
    typeof options !== "object" ||
    options === null ||
    Array.isArray(options)
  ) {
    throw new TypeError("Redis store options must be an object");
  }
  if (
    typeof options.client !== "object" ||
    options.client === null ||
    typeof options.client.get !== "function" ||
    typeof options.client.set !== "function" ||
    typeof options.client.del !== "function" ||
    typeof options.client.eval !== "function"
  ) {
    throw new TypeError(
      "Redis store client must expose get(), set(), del(), and eval()",
    );
  }
  if (options.prefix !== undefined && typeof options.prefix !== "string") {
    throw new TypeError("Redis store prefix must be a string");
  }
}
