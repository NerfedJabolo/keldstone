import type { IncomingHeaders } from "./types.js";
import {
  stream,
  type ResponseHeaders,
  type RouteResponse,
  type StreamBody,
} from "./response.js";

/** One Server-Sent Event. */
export class SseEvent {
  readonly data: string;
  readonly event: string | undefined;
  readonly id: string | undefined;
  readonly retry: number | undefined;

  constructor(
    data: string,
    options: { event?: string; id?: string; retry?: number } = {},
  ) {
    if (typeof data !== "string") {
      throw new TypeError("SSE event data must be a string");
    }
    if (options.event !== undefined && typeof options.event !== "string") {
      throw new TypeError("SSE event name must be a string");
    }
    if (options.id !== undefined && typeof options.id !== "string") {
      throw new TypeError("SSE event id must be a string");
    }
    if (
      options.retry !== undefined &&
      (!Number.isSafeInteger(options.retry) || options.retry < 0)
    ) {
      throw new RangeError("SSE retry must be a non-negative integer");
    }
    this.data = data;
    this.event = options.event;
    this.id = options.id;
    this.retry = options.retry;
  }
}

/** Plain event values accepted by `sse()`. */
export interface SseEventInit {
  data: string;
  event?: string;
  id?: string;
  retry?: number;
}

/** Options for a Server-Sent Events response. */
export interface SseOptions {
  /** Comment keep-alive interval in milliseconds. */
  keepAliveMs?: number;
  /** Additional response headers. SSE framing headers are always set. */
  headers?: ResponseHeaders;
}

/** A replay cursor could not be satisfied from the retained window. */
export class SseReplayError extends Error {
  constructor() {
    super("the Last-Event-ID cursor is outside the replay window");
    this.name = "SseReplayError";
  }
}

/** A bounded in-memory log for SSE `Last-Event-ID` replay. */
export class SseEventLog {
  readonly #capacity: number;
  #events: SseEvent[] = [];
  #nextId = 1;

  constructor(maxEvents: number) {
    if (!Number.isSafeInteger(maxEvents)) {
      throw new TypeError("SSE log capacity must be a safe integer");
    }
    this.#capacity = Math.max(1, maxEvents);
  }

  /** Retain one event, assigning an id when it has none. */
  push(event: SseEvent | SseEventInit | string): SseEvent {
    let entry = event instanceof SseEvent ? event : new SseEvent(
      typeof event === "string" ? event : event.data,
      typeof event === "string" ? {} : event,
    );
    if (entry.id === undefined) {
      for (;;) {
        const id = String(this.#nextId);
        this.#nextId += 1;
        if (!this.#events.some((existing) => existing.id === id)) {
          entry = new SseEvent(entry.data, {
            event: entry.event,
            id,
            retry: entry.retry,
          });
          break;
        }
      }
    }
    if (this.#events.length >= this.#capacity) {
      this.#events.shift();
    }
    this.#events.push(entry);
    return entry;
  }

  /** Replay retained events after a `Last-Event-ID` cursor. */
  since(cursor: string | undefined): SseEvent[] {
    if (cursor === undefined || cursor.length === 0) {
      return [];
    }
    const position = this.#events.findIndex((event) => event.id === cursor);
    if (position === -1) {
      throw new SseReplayError();
    }
    return this.#events.slice(position + 1);
  }

  get length(): number {
    return this.#events.length;
  }
}

/** Parse a `Last-Event-ID` request header. */
export function lastEventId(
  headers: IncomingHeaders,
): string | undefined {
  const raw = headers["last-event-id"];
  const value = (Array.isArray(raw) ? raw[0] : raw)?.trim();
  return value !== undefined && value.length > 0 ? value : undefined;
}

function singleLine(value: string): string {
  return value.replace(/[\r\n]/g, " ");
}

function encodeEvent(event: SseEvent): string {
  let output = "";
  if (event.event !== undefined) {
    output += `event: ${singleLine(event.event)}\n`;
  }
  if (event.id !== undefined) {
    output += `id: ${singleLine(event.id)}\n`;
  }
  if (event.retry !== undefined) {
    output += `retry: ${event.retry}\n`;
  }
  for (const rawLine of event.data.split("\n")) {
    const line = rawLine.endsWith("\r")
      ? rawLine.slice(0, -1)
      : rawLine;
    output += `data: ${line}\n`;
  }
  return `${output}\n`;
}

function normalizeEvent(
  event: SseEvent | SseEventInit | string,
): SseEvent {
  if (event instanceof SseEvent) {
    return event;
  }
  if (typeof event === "string") {
    return new SseEvent(event);
  }
  if (typeof event !== "object" || event === null) {
    throw new TypeError("SSE source must yield events or strings");
  }
  return new SseEvent(event.data, event);
}

function sseHeaders(custom: ResponseHeaders | undefined): ResponseHeaders {
  const fixed = new Set([
    "content-type",
    "cache-control",
    "x-accel-buffering",
  ]);
  const headers: ResponseHeaders = {};
  for (const [name, value] of Object.entries(custom ?? {})) {
    if (!fixed.has(name.toLowerCase())) {
      headers[name] = value;
    }
  }
  headers["content-type"] = "text/event-stream";
  headers["cache-control"] = "no-cache";
  headers["x-accel-buffering"] = "no";
  return headers;
}

/**
 * Build a Server-Sent Events response from an async iterable of events.
 *
 * Events are framed with `event`, `id`, `retry`, and multi-line `data` fields.
 */
export function sse(
  events: AsyncIterable<SseEvent | SseEventInit | string>,
  options: SseOptions = {},
): RouteResponse {
  if (
    typeof events !== "object" ||
    events === null ||
    typeof (events as { [Symbol.asyncIterator]?: unknown })[
      Symbol.asyncIterator
    ] !== "function"
  ) {
    throw new TypeError("SSE source must be async iterable");
  }
  const keepAliveMs = options.keepAliveMs;
  if (
    keepAliveMs !== undefined &&
    (!Number.isSafeInteger(keepAliveMs) || keepAliveMs < 1)
  ) {
    throw new RangeError("SSE keepAliveMs must be a positive safe integer");
  }

  const body: StreamBody = (async function* () {
    const iterator = events[Symbol.asyncIterator]();
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      let pending = iterator.next();
      for (;;) {
        if (keepAliveMs === undefined) {
          const result = await pending;
          if (result.done) {
            return;
          }
          yield encodeEvent(normalizeEvent(result.value));
          pending = iterator.next();
          continue;
        }
        const result = await Promise.race([
          pending.then((value) => ({ kind: "event" as const, value })),
          new Promise<{ kind: "keepalive" }>((resolve) => {
            timer = setTimeout(() => resolve({ kind: "keepalive" }), keepAliveMs);
          }),
        ]);
        clearTimeout(timer);
        timer = undefined;
        if (result.kind === "keepalive") {
          yield ":\n\n";
          continue;
        }
        if (result.value.done) {
          return;
        }
        yield encodeEvent(normalizeEvent(result.value.value));
        pending = iterator.next();
      }
    } finally {
      clearTimeout(timer);
      try {
        await iterator.return?.();
      } catch {
        // The response is already closing; ignore source cleanup failures.
      }
    }
  })();

  return stream(body, { headers: sseHeaders(options.headers) });
}
