/**
 * Fetch transport and typed error handling for generated Keldstone clients.
 *
 * The transport knows nothing about individual routes. Generated clients
 * interpolate paths, prepare query/body inputs, and call `request` with the
 * manifest's expected success status.
 */

/** One request validation issue returned by the server. */
export interface ValidationIssue {
  pointer: string;
  code: string;
  message: string;
}

/** RFC 9457 Problem Details with Keldstone's validation extension. */
export interface ProblemDetails {
  type: string;
  title: string;
  status: number;
  detail?: string;
  instance?: string;
  errors?: ValidationIssue[];
}

/** Client-wide transport configuration. */
export interface ClientOptions {
  /** Base URL, for example `https://api.example.com`. */
  baseUrl: string;
  /** Fetch implementation. Defaults to `globalThis.fetch`. */
  fetch?: typeof fetch;
  /** Default headers, optionally resolved asynchronously for each request. */
  headers?: HeadersInit | (() => HeadersInit | Promise<HeadersInit>);
  /** WebSocket implementation override. Defaults to `globalThis.WebSocket`. */
  webSocket?: WebSocketFactory;
}

/** Per-call overrides. */
export interface RequestOptions {
  /** Abort signal forwarded to fetch. */
  signal?: AbortSignal;
  /** Headers merged over the client defaults. */
  headers?: HeadersInit;
}

/** Factory used by generated WebSocket clients. */
export type WebSocketFactory = (
  url: string,
  protocols: readonly string[],
  options: { headers?: HeadersInit; signal?: AbortSignal },
) => WebSocket;

/** Per-call WebSocket options. */
export interface WebSocketOptions {
  signal?: AbortSignal;
  headers?: HeadersInit;
}

/** Information delivered when a WebSocket closes. */
export interface WebSocketCloseInfo {
  code: number;
  reason: string;
  wasClean: boolean;
}

/** A typed JSON WebSocket connection. `In` is received; `Out` is sent. */
export interface WebSocketConnection<In, Out> extends AsyncIterable<In> {
  /** Resolves when the handshake completes. */
  readonly ready: Promise<void>;
  /** Resolves when the socket closes. */
  readonly closed: Promise<WebSocketCloseInfo>;
  /** Send one JSON message. */
  send(message: Out): void;
  /** Close the socket. */
  close(code?: number, reason?: string): void;
}

/** Low-level description of one WebSocket connection. */
export interface WebSocketSpec {
  path: string;
  query?: Record<string, QueryValue | readonly QueryValue[] | undefined>;
  headers?: Record<string, FieldValue | readonly FieldValue[] | undefined>;
  cookies?: Record<string, FieldValue | readonly FieldValue[] | undefined>;
  validations?: readonly FieldValidation[];
  protocols?: readonly string[];
}

/** A query value accepted by the runtime. Arrays are repeated parameters. */
export type QueryValue = string | number | boolean;
/** A header/cookie value accepted by the runtime. */
export type FieldValue = string | number | boolean;

/** One generated field-validation rule from manifest version 2. */
export interface FieldValidation {
  name: string;
  value: unknown;
  minimum?: number;
  maximum?: number;
  minLength?: number;
  maxLength?: number;
  pattern?: string;
  format?: string;
  allowedValues?: readonly string[];
}

/** Low-level description of one request produced by a generated client. */
export interface RequestSpec {
  method: string;
  path: string;
  query?: Record<string, QueryValue | readonly QueryValue[] | undefined>;
  /** Header input fields. Values are applied after client/per-call headers. */
  headers?: Record<string, FieldValue | readonly FieldValue[] | undefined>;
  /** Cookie input fields, assembled into a Cookie header. */
  cookies?: Record<string, FieldValue | readonly FieldValue[] | undefined>;
  /** Client-side contract validations from manifest version 2. */
  validations?: readonly FieldValidation[];
  /** Present for routes whose input contract contains a body field. */
  body?: unknown;
  /** Serialization format for the request body; defaults to JSON. */
  bodyFormat?: "json" | "urlencoded" | "multipart" | "ndjson";
  /** Exact success status declared by the contract. */
  expectedStatus: number;
  /** Whether the success response carries a JSON body. */
  expectBody: boolean;
}

/** One parsed server-sent event with typed JSON data. */
export interface SseEvent<T> {
  event?: string;
  id?: string;
  data: T;
}

/** The runtime transport used by generated clients. */
export interface Transport {
  request<T>(spec: RequestSpec, options?: RequestOptions): Promise<T>;
  sse<T>(spec: RequestSpec, options?: RequestOptions): AsyncIterable<SseEvent<T>>;
  ndjson<T>(spec: RequestSpec, options?: RequestOptions): AsyncIterable<T>;
  bytes(spec: RequestSpec, options?: RequestOptions): AsyncIterable<Uint8Array>;
  webSocket<In, Out>(
    spec: WebSocketSpec,
    options?: WebSocketOptions,
  ): Promise<WebSocketConnection<In, Out>>;
  encodePathValue(value: unknown): string;
}

/** An error response, or a response that did not match the declared contract. */
export class KeldstoneError extends Error {
  readonly status: number;
  readonly problem: ProblemDetails | undefined;
  readonly body: unknown;

  constructor(
    message: string,
    status: number,
    problem: ProblemDetails | undefined,
    body: unknown,
  ) {
    super(message);
    this.name = "KeldstoneError";
    this.status = status;
    this.problem = problem;
    this.body = body;
  }
}

/** A client-side validation failure for a manifest v2 field constraint. */
export class ClientValidationError extends Error {
  readonly field: string;

  constructor(field: string, message: string) {
    super(`invalid input field ${JSON.stringify(field)}: ${message}`);
    this.name = "ClientValidationError";
    this.field = field;
  }
}

/**
 * Build a transport from client options.
 */
export function createTransport(options: ClientOptions): Transport {
  if (typeof options.baseUrl !== "string") {
    throw new TypeError("Keldstone client requires a string baseUrl");
  }
  const baseUrl = options.baseUrl.replace(/\/+$/, "");
  const fetchImpl =
    options.fetch ??
    (typeof globalThis.fetch === "function"
      ? globalThis.fetch.bind(globalThis)
      : undefined);
  if (fetchImpl === undefined) {
    throw new TypeError(
      "Keldstone client requires a fetch implementation; pass options.fetch",
    );
  }
  const defaultWebSocketFactory: WebSocketFactory | undefined =
    typeof globalThis.WebSocket === "function"
      ? (url, protocols) => new globalThis.WebSocket(url, [...protocols])
      : undefined;
  const webSocketFactory = options.webSocket ?? defaultWebSocketFactory;
  const usingDefaultWebSocket = options.webSocket === undefined;

  async function resolveHeaders(
    requestOptions: RequestOptions | undefined,
    hasBody: boolean,
    bodyFormat: "json" | "urlencoded" | "multipart" | "ndjson",
  ): Promise<Headers> {
    const provider = options.headers;
    const defaultHeaders =
      typeof provider === "function" ? await provider() : provider;
    const headers = new Headers(defaultHeaders);
    if (requestOptions?.headers !== undefined) {
      for (const [name, value] of new Headers(requestOptions.headers)) {
        headers.set(name, value);
      }
    }
    if (!headers.has("accept")) {
      headers.set("accept", "application/json");
    }
    if (hasBody && bodyFormat !== "multipart" && !headers.has("content-type")) {
      headers.set(
        "content-type",
        bodyFormat === "urlencoded"
          ? "application/x-www-form-urlencoded"
          : bodyFormat === "ndjson"
            ? "application/x-ndjson"
            : "application/json",
      );
    }
    return headers;
  }

  function specUrl(spec: RequestSpec): string {
    let query = "";
    if (spec.query !== undefined) {
      const params = new URLSearchParams();
      for (const [name, value] of Object.entries(spec.query)) {
        if (value === undefined) continue;
        if (Array.isArray(value)) {
          for (const item of value) params.append(name, String(item));
        } else {
          params.append(name, String(value));
        }
      }
      query = params.toString();
    }
    return query.length > 0 ? `${baseUrl}${spec.path}?${query}` : `${baseUrl}${spec.path}`;
  }

  async function openStream(
    spec: RequestSpec,
    requestOptions: RequestOptions | undefined,
    accept: string,
  ): Promise<ReadableStream<Uint8Array>> {
    for (const validation of spec.validations ?? []) validateField(validation);
    const bodyFormat = spec.bodyFormat ?? "json";
    const hasBody = spec.body !== undefined;
    const headers = await resolveHeaders(requestOptions, hasBody, bodyFormat);
    headers.set("accept", accept);
    applyFieldHeaders(headers, spec.headers);
    applyCookies(headers, spec.cookies);
    const body = encodeRequestBody(spec.body, bodyFormat);
    const init: RequestInit & { duplex?: "half" } = {
      method: spec.method,
      headers,
      signal: requestOptions?.signal,
    };
    if (body !== undefined) init.body = body;
    if (bodyFormat === "ndjson") init.duplex = "half";
    const response = await fetchImpl!(specUrl(spec), init);
    if (response.status !== spec.expectedStatus) {
      throw await errorFromResponse(response);
    }
    if (response.body === null) {
      throw new KeldstoneError(
        "expected a streaming response body, but the body was empty",
        response.status,
        undefined,
        undefined,
      );
    }
    return response.body;
  }

  return {
    encodePathValue(value: unknown): string {
      if (value === undefined || value === null) {
        throw new TypeError("path parameters must not be null or undefined");
      }
      return encodeURIComponent(String(value));
    },

    async request<T>(
      spec: RequestSpec,
      requestOptions?: RequestOptions,
    ): Promise<T> {
      for (const validation of spec.validations ?? []) {
        validateField(validation);
      }

      let query = "";
      if (spec.query !== undefined) {
        const params = new URLSearchParams();
        for (const [name, value] of Object.entries(spec.query)) {
          if (value === undefined) {
            continue;
          }
          if (Array.isArray(value)) {
            for (const item of value) {
              params.append(name, String(item));
            }
          } else {
            params.append(name, String(value));
          }
        }
        query = params.toString();
      }

      const url = query.length > 0 ? `${baseUrl}${spec.path}?${query}` : `${baseUrl}${spec.path}`;
      const hasBody = spec.body !== undefined;
      const bodyFormat = spec.bodyFormat ?? "json";
      const headers = await resolveHeaders(requestOptions, hasBody, bodyFormat);
      applyFieldHeaders(headers, spec.headers);
      applyCookies(headers, spec.cookies);

      const body = encodeRequestBody(spec.body, bodyFormat);
      const init: RequestInit & { duplex?: "half" } = {
        method: spec.method,
        headers,
        signal: requestOptions?.signal,
      };
      if (body !== undefined) {
        init.body = body;
      }
      if (bodyFormat === "ndjson") {
        init.duplex = "half";
      }

      const response = await fetchImpl!(url, init);
      if (response.status !== spec.expectedStatus) {
        throw await errorFromResponse(response);
      }

      if (!spec.expectBody) {
        return undefined as T;
      }

      const text = await response.text();
      if (text.length === 0) {
        throw new KeldstoneError(
          "expected a JSON response body, but the body was empty",
          response.status,
          undefined,
          text,
        );
      }
      try {
        return JSON.parse(text) as T;
      } catch {
        throw new KeldstoneError(
          "failed to parse the response body as JSON",
          response.status,
          undefined,
          text,
        );
      }
    },

    async *sse<T>(
      spec: RequestSpec,
      requestOptions?: RequestOptions,
    ): AsyncIterable<SseEvent<T>> {
      const body = await openStream(spec, requestOptions, "text/event-stream");
      yield* parseSseEvents<T>(body);
    },

    async *ndjson<T>(
      spec: RequestSpec,
      requestOptions?: RequestOptions,
    ): AsyncIterable<T> {
      const body = await openStream(spec, requestOptions, "application/x-ndjson");
      yield* parseNdjson<T>(body);
    },

    async *bytes(
      spec: RequestSpec,
      requestOptions?: RequestOptions,
    ): AsyncIterable<Uint8Array> {
      const body = await openStream(
        spec,
        requestOptions,
        "application/octet-stream",
      );
      yield* readBytes(body);
    },

    async webSocket<In, Out>(
      spec: WebSocketSpec,
      requestOptions?: WebSocketOptions,
    ): Promise<WebSocketConnection<In, Out>> {
      for (const validation of spec.validations ?? []) {
        validateField(validation);
      }
      const headers = await resolveHeaders(requestOptions, false, "json");
      headers.delete("accept");
      applyFieldHeaders(headers, spec.headers);
      applyCookies(headers, spec.cookies);
      const hasHeaders = [...headers.keys()].length > 0;
      if (usingDefaultWebSocket && hasHeaders) {
        throw new TypeError(
          "browser WebSocket cannot set custom headers; provide options.webSocket",
        );
      }
      if (webSocketFactory === undefined) {
        throw new TypeError(
          "Keldstone client requires a WebSocket implementation; pass options.webSocket",
        );
      }
      const socket = webSocketFactory(webSocketUrl(baseUrl, spec), spec.protocols ?? [], {
        ...(hasHeaders ? { headers } : {}),
        ...(requestOptions?.signal === undefined ? {} : { signal: requestOptions.signal }),
      });
      return new DefaultWebSocketConnection<In, Out>(socket);
    },
  };
}

function webSocketUrl(baseUrl: string, spec: WebSocketSpec): string {
  let url: URL;
  try {
    url = new URL(`${baseUrl}${spec.path}`);
  } catch {
    throw new TypeError("invalid WebSocket URL");
  }
  if (url.protocol === "http:") {
    url.protocol = "ws:";
  } else if (url.protocol === "https:") {
    url.protocol = "wss:";
  } else if (url.protocol !== "ws:" && url.protocol !== "wss:") {
    throw new TypeError("baseUrl must use http, https, ws, or wss for WebSocket clients");
  }
  if (spec.query !== undefined) {
    for (const [name, value] of Object.entries(spec.query)) {
      if (value === undefined) continue;
      if (Array.isArray(value)) {
        for (const item of value) url.searchParams.append(name, String(item));
      } else {
        url.searchParams.append(name, String(value));
      }
    }
  }
  return url.toString();
}

interface WebSocketWaiter<In> {
  resolve: (result: IteratorResult<In>) => void;
  reject: (reason: unknown) => void;
}

class DefaultWebSocketConnection<In, Out>
  implements WebSocketConnection<In, Out>
{
  private readonly socket: WebSocket;
  private readonly queue: In[] = [];
  private readonly waiters: WebSocketWaiter<In>[] = [];
  private failure: unknown;
  private finished = false;
  private opened = false;
  private resolveReady!: () => void;
  private rejectReady!: (reason: unknown) => void;
  private resolveClosed!: (info: WebSocketCloseInfo) => void;
  readonly ready: Promise<void>;
  readonly closed: Promise<WebSocketCloseInfo>;

  constructor(socket: WebSocket) {
    this.socket = socket;
    this.ready = new Promise<void>((resolve, reject) => {
      this.resolveReady = resolve;
      this.rejectReady = reject;
    });
    this.closed = new Promise<WebSocketCloseInfo>((resolve) => {
      this.resolveClosed = resolve;
    });
    void this.ready.catch(() => {});
    socket.addEventListener("open", () => {
      this.opened = true;
      this.resolveReady();
    });
    socket.addEventListener("message", (event) => {
      const data = (event as MessageEvent).data;
      if (typeof data !== "string") {
        this.fail(
          new KeldstoneError(
            "binary WebSocket messages are not supported",
            0,
            undefined,
            data,
          ),
        );
        try {
          socket.close(1003, "binary messages are not supported");
        } catch {
          // The transport is already unusable.
        }
        return;
      }
      try {
        this.push(JSON.parse(data) as In);
      } catch {
        this.fail(
          new KeldstoneError(
            "failed to parse the WebSocket message as JSON",
            0,
            undefined,
            data,
          ),
        );
        try {
          socket.close(1003, "invalid JSON");
        } catch {
          // The transport is already unusable.
        }
      }
    });
    socket.addEventListener("error", () => {
      this.fail(new KeldstoneError("WebSocket connection error", 0, undefined, undefined));
    });
    socket.addEventListener("close", (event) => {
      const info: WebSocketCloseInfo = {
        code: (event as CloseEvent).code,
        reason: (event as CloseEvent).reason,
        wasClean: (event as CloseEvent).wasClean,
      };
      this.resolveClosed(info);
      if (info.code !== 1000 && info.code !== 1001) {
        this.fail(
          new KeldstoneError(
            `WebSocket closed with code ${info.code}${info.reason ? `: ${info.reason}` : ""}`,
            0,
            undefined,
            info,
          ),
        );
      } else {
        this.finish();
      }
    });
  }

  async *[Symbol.asyncIterator](): AsyncIterator<In> {
    while (true) {
      const result = await this.next();
      if (result.done) return;
      yield result.value;
    }
  }

  private next(): Promise<IteratorResult<In>> {
    if (this.queue.length > 0) {
      return Promise.resolve({ value: this.queue.shift() as In, done: false });
    }
    if (this.failure !== undefined) {
      return Promise.reject(this.failure);
    }
    if (this.finished) {
      return Promise.resolve({ value: undefined as unknown as In, done: true });
    }
    return new Promise<IteratorResult<In>>((resolve, reject) => {
      this.waiters.push({ resolve, reject });
    });
  }

  send(message: Out): void {
    const encoded = JSON.stringify(message);
    if (encoded === undefined) {
      throw new TypeError("WebSocket message is not JSON-serializable");
    }
    this.socket.send(encoded);
  }

  close(code = 1000, reason = ""): void {
    this.socket.close(code, reason);
  }

  private push(value: In): void {
    const waiter = this.waiters.shift();
    if (waiter === undefined) {
      this.queue.push(value);
    } else {
      waiter.resolve({ value, done: false });
    }
  }

  private fail(error: unknown): void {
    if (this.failure === undefined) {
      this.failure = error;
    }
    if (!this.opened) {
      this.rejectReady(error);
    }
    for (const waiter of this.waiters.splice(0)) {
      waiter.reject(error);
    }
  }

  private finish(): void {
    this.finished = true;
    for (const waiter of this.waiters.splice(0)) {
      waiter.resolve({ value: undefined as unknown as In, done: true });
    }
  }
}

async function* readBytes(
  body: ReadableStream<Uint8Array>,
): AsyncGenerator<Uint8Array> {
  const reader = body.getReader();
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (value !== undefined) yield value;
      if (done) break;
    }
  } finally {
    reader.releaseLock();
  }
}

async function* parseSseEvents<T>(
  body: ReadableStream<Uint8Array>,
): AsyncGenerator<SseEvent<T>> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (value !== undefined) buffer += decoder.decode(value, { stream: true });
      let boundary = buffer.indexOf("\n\n");
      while (boundary >= 0) {
        const block = buffer.slice(0, boundary);
        buffer = buffer.slice(boundary + 2);
        const event = parseSseBlock<T>(block);
        if (event !== undefined) yield event;
        boundary = buffer.indexOf("\n\n");
      }
      if (done) break;
    }
    if (buffer.trim().length > 0) {
      const event = parseSseBlock<T>(buffer);
      if (event !== undefined) yield event;
    }
  } finally {
    reader.releaseLock();
  }
}

function parseSseBlock<T>(block: string): SseEvent<T> | undefined {
  let eventName: string | undefined;
  let id: string | undefined;
  const data: string[] = [];
  for (const rawLine of block.split("\n")) {
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    if (line.startsWith(":")) continue;
    const separator = line.indexOf(":");
    const field = separator < 0 ? line : line.slice(0, separator);
    const value = separator < 0 ? "" : line.slice(separator + 1).replace(/^ /, "");
    if (field === "event") eventName = value;
    else if (field === "id") id = value;
    else if (field === "data") data.push(value);
  }
  if (data.length === 0) return undefined;
  return {
    ...(eventName === undefined ? {} : { event: eventName }),
    ...(id === undefined ? {} : { id }),
    data: JSON.parse(data.join("\n")) as T,
  };
}

async function* parseNdjson<T>(
  body: ReadableStream<Uint8Array>,
): AsyncGenerator<T> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (value !== undefined) buffer += decoder.decode(value, { stream: true });
      let newline = buffer.indexOf("\n");
      while (newline >= 0) {
        const line = buffer.slice(0, newline).trim();
        buffer = buffer.slice(newline + 1);
        if (line.length > 0) yield JSON.parse(line) as T;
        newline = buffer.indexOf("\n");
      }
      if (done) break;
    }
    const line = buffer.trim();
    if (line.length > 0) yield JSON.parse(line) as T;
  } finally {
    reader.releaseLock();
  }
}

function applyFieldHeaders(
  headers: Headers,
  values: RequestSpec["headers"],
): void {
  if (values === undefined) {
    return;
  }
  for (const [name, value] of Object.entries(values)) {
    if (value === undefined) {
      continue;
    }
    if (Array.isArray(value)) {
      for (const item of value) {
        headers.append(name, String(item));
      }
    } else {
      headers.set(name, String(value));
    }
  }
}

function applyCookies(
  headers: Headers,
  values: RequestSpec["cookies"],
): void {
  if (values === undefined) {
    return;
  }
  const pairs: string[] = [];
  const existing = headers.get("cookie");
  if (existing !== null && existing.length > 0) {
    pairs.push(existing);
  }
  for (const [name, value] of Object.entries(values)) {
    if (value === undefined) {
      continue;
    }
    const items = Array.isArray(value) ? value : [value];
    for (const item of items) {
      pairs.push(`${name}=${String(item)}`);
    }
  }
  if (pairs.length > 0) {
    headers.set("cookie", pairs.join("; "));
  }
}

type RequestBodyFormat = "json" | "urlencoded" | "multipart" | "ndjson";

function encodeRequestBody(
  body: unknown,
  bodyFormat: RequestBodyFormat,
): BodyInit | undefined {
  if (body === undefined) return undefined;
  if (bodyFormat === "ndjson") return encodeNdjson(body);
  if (bodyFormat === "json") {
    const serialized = JSON.stringify(body);
    if (serialized === undefined) {
      throw new TypeError("request body is not JSON-serializable");
    }
    return serialized;
  }
  if (body === null || typeof body !== "object" || Array.isArray(body)) {
    throw new TypeError(`${bodyFormat} request bodies must be form objects`);
  }
  if (bodyFormat === "urlencoded") {
    const params = new URLSearchParams();
    for (const [name, value] of Object.entries(body as Record<string, unknown>)) {
      if (value === undefined) continue;
      if (Array.isArray(value)) {
        for (const item of value) {
          if (item !== undefined) params.append(name, formScalar(item, name));
        }
      } else {
        params.append(name, formScalar(value, name));
      }
    }
    return params.toString();
  }
  const form = new FormData();
  const append = (name: string, value: unknown) => {
    if (value instanceof Blob) {
      form.append(name, value);
    } else {
      form.append(name, formScalar(value, name));
    }
  };
  for (const [name, value] of Object.entries(body as Record<string, unknown>)) {
    if (value === undefined) continue;
    if (Array.isArray(value)) {
      for (const item of value) {
        if (item !== undefined) append(name, item);
      }
    } else {
      append(name, value);
    }
  }
  return form;
}

function encodeNdjson(body: unknown): ReadableStream<Uint8Array> {
  if (
    body === null ||
    (typeof body !== "object" && typeof body !== "function") ||
    typeof (body as AsyncIterable<unknown>)[Symbol.asyncIterator] !== "function"
  ) {
    throw new TypeError("ndjson request bodies must be async iterables");
  }
  const iterator = (body as AsyncIterable<unknown>)[Symbol.asyncIterator]();
  const encoder = new TextEncoder();
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const item = await iterator.next();
        if (item.done) {
          controller.close();
          return;
        }
        const line = JSON.stringify(item.value);
        if (line === undefined) {
          throw new TypeError("ndjson items must be JSON-serializable");
        }
        controller.enqueue(encoder.encode(`${line}\n`));
      } catch (error) {
        controller.error(error);
      }
    },
    async cancel() {
      await iterator.return?.();
    },
  });
}

function validateField(validation: FieldValidation): void {
  const value = validation.value;
  if (value === undefined) {
    return;
  }
  const fail = (message: string): never => {
    throw new ClientValidationError(validation.name, message);
  };
  if (Array.isArray(value)) {
    if (validation.minLength !== undefined && value.length < validation.minLength) {
      fail(`must contain at least ${validation.minLength} items`);
    }
    if (validation.maxLength !== undefined && value.length > validation.maxLength) {
      fail(`must contain at most ${validation.maxLength} items`);
    }
    for (const item of value) {
      validateScalar(item, validation, fail);
    }
    return;
  }
  if (
    validation.minLength !== undefined &&
    (typeof value !== "string" || value.length < validation.minLength)
  ) {
    fail(`must be a string of at least ${validation.minLength} characters`);
  }
  if (
    validation.maxLength !== undefined &&
    (typeof value !== "string" || value.length > validation.maxLength)
  ) {
    fail(`must be a string of at most ${validation.maxLength} characters`);
  }
  validateScalar(value, validation, fail);
}

function formScalar(value: unknown, name: string): string {
  if (value === null) {
    return "";
  }
  if (
    typeof value === "string" ||
    typeof value === "number" ||
    typeof value === "boolean"
  ) {
    return String(value);
  }
  throw new TypeError(
    `field ${JSON.stringify(name)} must be a scalar form value`,
  );
}

function validateScalar(
  value: unknown,
  validation: FieldValidation,
  fail: (message: string) => never,
): void {
  if (
    (validation.minimum !== undefined || validation.maximum !== undefined) &&
    typeof value !== "number"
  ) {
    fail("must be a number");
  }
  if (validation.minimum !== undefined && (value as number) < validation.minimum) {
    fail(`must be at least ${validation.minimum}`);
  }
  if (validation.maximum !== undefined && (value as number) > validation.maximum) {
    fail(`must be at most ${validation.maximum}`);
  }
  if (validation.pattern !== undefined) {
    if (typeof value !== "string") {
      fail("must be a string matching the required pattern");
    }
    try {
      if (!new RegExp(validation.pattern).test(value)) {
        fail(`must match ${JSON.stringify(validation.pattern)}`);
      }
    } catch (error) {
      if (error instanceof ClientValidationError) {
        throw error;
      }
      // Rust regex syntax may not translate exactly; the server remains
      // authoritative when the client cannot evaluate the pattern.
    }
  }
  if (validation.format !== undefined) {
    if (typeof value !== "string" || !matchesFormat(validation.format, value)) {
      fail(`must match format ${JSON.stringify(validation.format)}`);
    }
  }
  if (
    validation.allowedValues !== undefined &&
    (typeof value !== "string" ||
      !validation.allowedValues.includes(value))
  ) {
    fail(`must be one of ${JSON.stringify(validation.allowedValues)}`);
  }
}

function matchesFormat(format: string, value: string): boolean {
  switch (format) {
    case "email":
      return /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value);
    case "uuid":
      return /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(
        value,
      );
    case "ip":
      return isIPv4(value) || isIPv6(value);
    case "ipv4":
      return isIPv4(value);
    case "ipv6":
      return isIPv6(value);
    default:
      return false;
  }
}

function isIPv4(value: string): boolean {
  const parts = value.split(".");
  if (parts.length !== 4) {
    return false;
  }
  return parts.every((part) => {
    if (!/^\d{1,3}$/.test(part) || /^0\d/.test(part)) {
      return false;
    }
    return Number(part) <= 255;
  });
}

function isIPv6(value: string): boolean {
  if (value.includes("%") || !value.includes(":")) {
    return false;
  }
  const halves = value.toLowerCase().split("::");
  if (halves.length > 2) {
    return false;
  }
  if (halves.length === 2 && halves[0] === "" && halves[1] === "") {
    return true;
  }
  const left = halves[0] === "" ? [] : halves[0].split(":");
  const right =
    halves.length === 2
      ? halves[1] === ""
        ? []
        : halves[1].split(":")
      : [];
  let groups = [...left, ...right];
  const last = groups[groups.length - 1];
  if (last !== undefined && last.includes(".")) {
    if (!isIPv4(last)) {
      return false;
    }
    groups = [...groups.slice(0, -1), "0", "0"];
  }
  if (!groups.every((group) => /^[0-9a-f]{1,4}$/.test(group))) {
    return false;
  }
  return halves.length === 2 ? groups.length < 8 : groups.length === 8;
}

async function errorFromResponse(response: Response): Promise<KeldstoneError> {
  const text = await response.text();
  let body: unknown = text;
  let problem: ProblemDetails | undefined;

  if (isJsonContentType(response.headers.get("content-type")) && text.length > 0) {
    try {
      const parsed: unknown = JSON.parse(text);
      body = parsed;
      if (isProblemDetails(parsed)) {
        problem = parsed;
      }
    } catch {
      body = text;
    }
  }

  const message = problem
    ? problem.detail === undefined
      ? problem.title
      : `${problem.title}: ${problem.detail}`
    : text.trim().length > 0
      ? text.trim()
      : `request failed with status ${response.status}`;

  return new KeldstoneError(message, response.status, problem, body);
}

function isJsonContentType(value: string | null): boolean {
  if (value === null) {
    return false;
  }
  const mediaType = value.split(";", 1)[0]?.trim().toLowerCase() ?? "";
  return (
    mediaType === "application/json" ||
    (mediaType.includes("/") && mediaType.endsWith("+json"))
  );
}

function isProblemDetails(value: unknown): value is ProblemDetails {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.title === "string" &&
    typeof candidate.status === "number"
  );
}
