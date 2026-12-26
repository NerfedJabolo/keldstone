/** Rate-limit accounting algorithm. */
export type RateLimitAlgorithm =
  | "fixed-window"
  | "sliding-window-counter"
  | "token-bucket";

/** One rate-limit decision. */
export interface RateLimitDecision {
  allowed: boolean;
  remaining: number;
  /** Seconds until the window or bucket resets, at least 1. */
  resetSeconds: number;
}

/** A rate-limit store failure. */
export class RateLimitStoreError extends Error {
  readonly kind: "unavailable" | "unsupported";

  constructor(
    message: string,
    kind: "unavailable" | "unsupported" = "unavailable",
  ) {
    super(message);
    this.name = "RateLimitStoreError";
    this.kind = kind;
  }
}

/** A pluggable rate-limit store. */
export interface RateLimitStore {
  decide(
    key: string,
    algorithm: RateLimitAlgorithm,
    limit: number,
    windowMs: number,
  ): Promise<RateLimitDecision> | RateLimitDecision;
}

/** Rate-limit configuration. */
export interface RateLimitOptions {
  /** Maximum requests per key per window. */
  limit: number;
  /** Window duration in milliseconds. */
  windowMs: number;
  /** Accounting algorithm. Defaults to `fixed-window`. */
  algorithm?: RateLimitAlgorithm;
  /** Header used as the key before falling back to client IP. */
  keyHeader?: string;
  /** Maximum remembered keys for the default memory backend. Defaults to 4096. */
  maxEntries?: number;
  /** Custom store; unavailable errors fail open and unsupported errors return 500. */
  store?: RateLimitStore;
}

interface ResolvedRateLimitOptions {
  limit: number;
  windowMs: number;
  algorithm: RateLimitAlgorithm;
  keyHeader?: string;
  maxEntries: number;
  store?: RateLimitStore;
}

interface FixedBucket {
  kind: "fixed";
  windowStart: number;
  count: number;
  lastSeen: number;
}

interface SlidingBucket {
  kind: "sliding";
  windowStart: number;
  current: number;
  previous: number;
  lastSeen: number;
}

interface TokenBucket {
  kind: "token";
  tokens: number;
  lastRefill: number;
  lastSeen: number;
}

type Bucket = FixedBucket | SlidingBucket | TokenBucket;

const HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const ALGORITHMS: ReadonlySet<string> = new Set([
  "fixed-window",
  "sliding-window-counter",
  "token-bucket",
]);

function ceilSeconds(milliseconds: number): number {
  return Math.max(1, Math.ceil(milliseconds / 1000));
}

function resolveRateLimitOptions(
  input: RateLimitOptions,
): ResolvedRateLimitOptions {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("rateLimit must be an object or array of objects");
  }
  if (
    typeof input.limit !== "number" ||
    !Number.isSafeInteger(input.limit) ||
    input.limit < 0
  ) {
    throw new RangeError("rateLimit.limit must be a non-negative safe integer");
  }
  if (
    typeof input.windowMs !== "number" ||
    !Number.isSafeInteger(input.windowMs) ||
    input.windowMs < 1
  ) {
    throw new RangeError(
      "rateLimit.windowMs must be a positive safe integer",
    );
  }
  const algorithm = input.algorithm ?? "fixed-window";
  if (typeof algorithm !== "string" || !ALGORITHMS.has(algorithm)) {
    throw new TypeError("rateLimit.algorithm is not supported");
  }
  if (
    input.keyHeader !== undefined &&
    (typeof input.keyHeader !== "string" ||
      !HEADER_NAME.test(input.keyHeader))
  ) {
    throw new TypeError("rateLimit.keyHeader must be a valid header name");
  }
  if (
    input.maxEntries !== undefined &&
    (!Number.isSafeInteger(input.maxEntries) || input.maxEntries < 1)
  ) {
    throw new RangeError(
      "rateLimit.maxEntries must be a positive safe integer",
    );
  }
  if (input.store !== undefined) {
    if (
      typeof input.store !== "object" ||
      input.store === null ||
      typeof input.store.decide !== "function"
    ) {
      throw new TypeError("rateLimit.store must implement decide()");
    }
  }
  return {
    limit: input.limit,
    windowMs: input.windowMs,
    algorithm: algorithm as RateLimitAlgorithm,
    keyHeader: input.keyHeader?.toLowerCase(),
    maxEntries: input.maxEntries ?? 4096,
    store: input.store,
  };
}

/** One configured rate-limit policy. */
export class RateLimiter {
  readonly limit: number;
  readonly windowMs: number;
  readonly algorithm: RateLimitAlgorithm;
  readonly keyHeader?: string;
  readonly #options: ResolvedRateLimitOptions;
  readonly #buckets = new Map<string, Bucket>();

  constructor(options: RateLimitOptions) {
    this.#options = resolveRateLimitOptions(options);
    this.limit = this.#options.limit;
    this.windowMs = this.#options.windowMs;
    this.algorithm = this.#options.algorithm;
    this.keyHeader = this.#options.keyHeader;
  }

  /**
   * Record one request for a key. Returns `undefined` when a custom store is
   * unavailable so callers fail open; unsupported stores throw.
   */
  async decide(key: string): Promise<RateLimitDecision | undefined> {
    if (this.#options.store !== undefined) {
      try {
        return await this.#options.store.decide(
          key,
          this.#options.algorithm,
          this.#options.limit,
          this.#options.windowMs,
        );
      } catch (error) {
        if (error instanceof RateLimitStoreError) {
          if (error.kind === "unsupported") {
            throw error;
          }
          return undefined;
        }
        return undefined;
      }
    }
    return this.#decideMemory(key);
  }

  #decideMemory(key: string): RateLimitDecision {
    const now = performance.now();
    if (
      !this.#buckets.has(key) &&
      this.#buckets.size >= this.#options.maxEntries
    ) {
      for (const [candidate, bucket] of this.#buckets) {
        if (now - bucket.lastSeen >= this.#options.windowMs) {
          this.#buckets.delete(candidate);
        }
      }
      if (this.#buckets.size >= this.#options.maxEntries) {
        let oldestKey: string | undefined;
        let oldestSeen = Number.POSITIVE_INFINITY;
        for (const [candidate, bucket] of this.#buckets) {
          if (bucket.lastSeen < oldestSeen) {
            oldestSeen = bucket.lastSeen;
            oldestKey = candidate;
          }
        }
        if (oldestKey !== undefined) {
          this.#buckets.delete(oldestKey);
        }
      }
    }
    let bucket = this.#buckets.get(key);
    if (bucket === undefined) {
      bucket =
        this.#options.algorithm === "fixed-window"
          ? {
              kind: "fixed",
              windowStart: now,
              count: 0,
              lastSeen: now,
            }
          : this.#options.algorithm === "sliding-window-counter"
            ? {
                kind: "sliding",
                windowStart: now,
                current: 0,
                previous: 0,
                lastSeen: now,
              }
            : {
                kind: "token",
                tokens: this.#options.limit,
                lastRefill: now,
                lastSeen: now,
              };
      this.#buckets.set(key, bucket);
    }
    bucket.lastSeen = now;
    const limit = this.#options.limit;
    const windowMs = this.#options.windowMs;

    if (bucket.kind === "fixed") {
      if (now - bucket.windowStart >= windowMs) {
        bucket.windowStart = now;
        bucket.count = 0;
      }
      bucket.count += 1;
      const allowed = bucket.count <= limit;
      const elapsed = now - bucket.windowStart;
      return {
        allowed,
        remaining: Math.max(0, limit - bucket.count),
        resetSeconds: ceilSeconds(windowMs - elapsed),
      };
    }

    if (bucket.kind === "sliding") {
      let elapsed = now - bucket.windowStart;
      if (elapsed >= windowMs) {
        const windows = Math.floor(elapsed / windowMs);
        bucket.previous = windows === 1 ? bucket.current : 0;
        bucket.current = 0;
        bucket.windowStart += windows * windowMs;
        elapsed = now - bucket.windowStart;
      }
      const weight = 1 - elapsed / windowMs;
      const estimatedBefore =
        bucket.previous * weight + bucket.current;
      const allowed =
        estimatedBefore + 1 <= limit + Number.EPSILON;
      if (allowed) {
        bucket.current += 1;
      }
      const estimatedAfter =
        bucket.previous * weight + bucket.current;
      return {
        allowed,
        remaining: Math.max(
          0,
          Math.min(limit, Math.floor(limit - estimatedAfter)),
        ),
        resetSeconds: ceilSeconds(windowMs - elapsed),
      };
    }

    const capacity = limit;
    const rate = limit === 0 ? 0 : capacity / (windowMs / 1000);
    const elapsedSeconds = (now - bucket.lastRefill) / 1000;
    bucket.tokens = Math.min(
      capacity,
      bucket.tokens + elapsedSeconds * rate,
    );
    bucket.lastRefill = now;
    const allowed = bucket.tokens >= 1;
    if (allowed) {
      bucket.tokens -= 1;
    }
    const remaining = Math.max(
      0,
      Math.min(capacity, Math.floor(bucket.tokens)),
    );
    const reset =
      rate > 0
        ? Math.max(0, (capacity - bucket.tokens) / rate)
        : windowMs / 1000;
    return {
      allowed,
      remaining,
      resetSeconds: Math.max(1, Math.ceil(reset)),
    };
  }
}
