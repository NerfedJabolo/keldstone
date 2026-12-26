import { problem, withHeaders } from "./response.js";
import type { RouteResponse } from "./response.js";
import type { Middleware } from "./types.js";

/** Options for the shared concurrency-limit middleware. */
export interface ConcurrencyLimitOptions {
  /** Maximum inner pipelines running at once. */
  maxConcurrent: number;
  /** Milliseconds to wait for a permit before returning 503. */
  queueTimeoutMs?: number;
}

function positiveInteger(value: number, name: string): number {
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new RangeError(`${name} must be a positive safe integer`);
  }
  return value;
}

function nonNegativeInteger(value: number, name: string): number {
  if (!Number.isSafeInteger(value) || value < 0) {
    throw new RangeError(`${name} must be a non-negative safe integer`);
  }
  return value;
}

function limitUnavailable(): RouteResponse {
  return withHeaders(
    problem(503, "Service Unavailable", "request concurrency limit reached"),
    { "retry-after": "1" },
  );
}

/**
 * Shared concurrency-limiter middleware. By default an unavailable permit
 * rejects immediately with 503 and `Retry-After: 1`; `queueTimeoutMs` waits
 * briefly for a permit before rejecting.
 */
export function concurrencyLimit(
  options: ConcurrencyLimitOptions,
): Middleware {
  if (
    typeof options !== "object" ||
    options === null ||
    Array.isArray(options)
  ) {
    throw new TypeError("concurrencyLimit options must be an object");
  }
  const maxConcurrent = positiveInteger(
    options.maxConcurrent,
    "concurrencyLimit.maxConcurrent",
  );
  const queueTimeoutMs =
    options.queueTimeoutMs === undefined
      ? undefined
      : nonNegativeInteger(
          options.queueTimeoutMs,
          "concurrencyLimit.queueTimeoutMs",
        );

  let active = 0;
  const waiters: Array<{
    resolve: (acquired: boolean) => void;
    timer: ReturnType<typeof setTimeout> | undefined;
  }> = [];

  const release = () => {
    active -= 1;
    for (;;) {
      const waiter = waiters.shift();
      if (waiter === undefined) {
        return;
      }
      if (waiter.timer !== undefined) {
        clearTimeout(waiter.timer);
        waiter.timer = undefined;
      }
      active += 1;
      waiter.resolve(true);
      return;
    }
  };

  const acquire = (): Promise<boolean> => {
    if (active < maxConcurrent) {
      active += 1;
      return Promise.resolve(true);
    }
    if (queueTimeoutMs === undefined) {
      return Promise.resolve(false);
    }
    return new Promise<boolean>((resolve) => {
      const waiter = {
        resolve,
        timer: undefined as ReturnType<typeof setTimeout> | undefined,
      };
      waiter.timer = setTimeout(() => {
        waiter.timer = undefined;
        const index = waiters.indexOf(waiter);
        if (index >= 0) {
          waiters.splice(index, 1);
        }
        resolve(false);
      }, queueTimeoutMs);
      waiters.push(waiter);
    });
  };

  return async (_context, next) => {
    if (!(await acquire())) {
      return limitUnavailable();
    }
    try {
      return await next();
    } finally {
      release();
    }
  };
}

/**
 * Bound the time an inner request pipeline may run. On timeout the response
 * is 504 and a cooperative cancellation token, when present, is cancelled.
 */
export function timeout(timeoutMs: number): Middleware {
  const duration = positiveInteger(timeoutMs, "timeout");
  return async (context, next) => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const expired = new Promise<RouteResponse>((resolve) => {
      timer = setTimeout(() => {
        timer = undefined;
        context.cancellation?.cancel();
        resolve(
          problem(
            504,
            "Gateway Timeout",
            "request exceeded its configured timeout",
          ),
        );
      }, duration);
    });
    try {
      return await Promise.race([next(), expired]);
    } finally {
      if (timer !== undefined) {
        clearTimeout(timer);
      }
    }
  };
}

/**
 * Reject bodies larger than `maxBytes`. Declared `Content-Length` is checked
 * before buffering; buffered bodies are checked after `readBody()`. Streaming
 * bodies without a declared length are bounded by their route/body stream
 * limit instead.
 */
export function bodyLimit(maxBytes: number): Middleware {
  const limit = positiveInteger(maxBytes, "bodyLimit");
  return async (context, next) => {
    const lengthHeader = context.headers["content-length"];
    const lengthValue = Array.isArray(lengthHeader)
      ? lengthHeader[0]
      : lengthHeader;
    if (lengthValue !== undefined) {
      const declared = Number(lengthValue);
      if (Number.isFinite(declared) && declared > limit) {
        return problem(
          413,
          "Payload Too Large",
          "request body exceeds the configured limit",
        );
      }
    }
    if (!context.bodyStreaming && context.hasBody) {
      const body = await context.readBody();
      if (body !== undefined && body.length > limit) {
        return problem(
          413,
          "Payload Too Large",
          "request body exceeds the configured limit",
        );
      }
    }
    return next();
  };
}
