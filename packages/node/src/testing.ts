import { Buffer } from "node:buffer";
import http from "node:http";
import https from "node:https";
import http2 from "node:http2";

import type {
  ListenOptions,
  ListenResult,
  Server,
  ServerTransport,
} from "./server.js";

const HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const HEADER_VALUE = /^[\t\x20-\x7e]*$/;
const FORBIDDEN_HTTP2_HEADERS = new Set([
  "connection",
  "keep-alive",
  "proxy-connection",
  "transfer-encoding",
  "upgrade",
]);

/** Collected response headers keyed by lower-case name. */
export type TestHeaders = Readonly<
  Record<string, string | readonly string[]>
>;

function normalizeHeaders(
  headers: Record<string, unknown>,
): TestHeaders {
  const normalized: Record<string, string | readonly string[]> = Object.create(
    null,
  ) as Record<string, string | readonly string[]>;
  for (const [name, raw] of Object.entries(headers)) {
    if (name.startsWith(":") || raw === undefined) {
      continue;
    }
    const lower = name.toLowerCase();
    if (Array.isArray(raw)) {
      normalized[lower] = raw.map((value) => String(value));
    } else {
      normalized[lower] = String(raw);
    }
  }
  return normalized;
}

/** A collected test response. */
export class TestResponse {
  readonly status: number;
  readonly headers: TestHeaders;
  readonly body: Buffer;

  constructor(status: number, headers: TestHeaders, body: Buffer) {
    this.status = status;
    this.headers = headers;
    this.body = body;
  }

  /** Node-style alias for `status`. */
  get statusCode(): number {
    return this.status;
  }

  /** Look up the first value for a header by case-insensitive name. */
  header(name: string): string | undefined {
    const value = this.headers[name.toLowerCase()];
    if (value === undefined) {
      return undefined;
    }
    return typeof value === "string" ? value : value[0];
  }

  /** Look up all values for a header by case-insensitive name. */
  headerValues(name: string): readonly string[] {
    const value = this.headers[name.toLowerCase()];
    if (value === undefined) {
      return [];
    }
    return typeof value === "string" ? [value] : value;
  }

  /** Decode the body as UTF-8. */
  text(): string {
    return this.body.toString("utf8");
  }

  /** Decode the body as JSON. */
  json<T = unknown>(): T {
    return JSON.parse(this.text()) as T;
  }
}

type RequestHeaders = readonly (readonly [string, string])[];

function buildRequestHeaders(
  headers: RequestHeaders,
  body: Buffer | undefined,
  target: string,
): Record<string, string | string[]> {
  const result: Record<string, string | string[]> = {};
  for (const [rawName, value] of headers) {
    const name = rawName.toLowerCase();
    const existing = result[name];
    if (existing === undefined) {
      result[name] = value;
    } else if (Array.isArray(existing)) {
      existing.push(value);
    } else {
      result[name] = [existing, value];
    }
  }
  if (
    body !== undefined &&
    result["content-length"] === undefined &&
    result["transfer-encoding"] === undefined
  ) {
    result["content-length"] = String(body.length);
  }
  if (target.startsWith("http://") || target.startsWith("https://")) {
    // Node HTTP/1.1 accepts absolute-form targets; HTTP/2 paths must stay
    // origin-form, so callers should use relative targets for h2 servers.
  }
  return result;
}

function sendHttp1(
  transport: "http" | "https",
  info: ListenResult,
  method: string,
  target: string,
  headers: Record<string, string | string[]>,
  body: Buffer | undefined,
): Promise<TestResponse> {
  return new Promise((resolve, reject) => {
    const module = transport === "https" ? https : http;
    const request = module.request(
      {
        host: info.host,
        port: info.port,
        path: target,
        method,
        headers,
        agent: false,
        ...(transport === "https" ? { rejectUnauthorized: false } : {}),
      },
      (response) => {
        const chunks: Buffer[] = [];
        response.on("data", (chunk: Buffer | string) => {
          chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
        });
        response.on("end", () => {
          resolve(
            new TestResponse(
              response.statusCode ?? 0,
              normalizeHeaders(response.headers),
              Buffer.concat(chunks),
            ),
          );
        });
        response.on("error", reject);
      },
    );
    request.on("error", reject);
    if (body === undefined) {
      request.end();
    } else {
      request.end(body);
    }
  });
}

function sendHttp2(
  info: ListenResult,
  method: string,
  target: string,
  headers: Record<string, string | string[]>,
  body: Buffer | undefined,
): Promise<TestResponse> {
  return new Promise((resolve, reject) => {
    const scheme = info.transport === "http2" ? "https" : "http";
    const authority = info.address;
    const session = http2.connect(`${scheme}://${authority}`, {
      ...(info.transport === "http2" ? { rejectUnauthorized: false } : {}),
    });
    let settled = false;
    const fail = (error: Error) => {
      if (settled) {
        return;
      }
      settled = true;
      session.destroy();
      reject(error);
    };
    session.on("error", fail);
    const requestHeaders: Record<string, string | string[]> = {
      ":method": method,
      ":path": target,
    };
    for (const [name, value] of Object.entries(headers)) {
      if (FORBIDDEN_HTTP2_HEADERS.has(name)) {
        continue;
      }
      if (name === "host") {
        // HTTP/2 uses :authority; keep an explicit host header too for parity
        // with HTTP/1.1 tests that inspect the Host header.
        requestHeaders[":authority"] = Array.isArray(value) ? value[0] : value;
        continue;
      }
      requestHeaders[name] = value;
    }
    const stream = session.request(requestHeaders);
    let status = 0;
    let responseHeaders: TestHeaders = {};
    const chunks: Buffer[] = [];
    stream.on("response", (incoming) => {
      status = Number(incoming[":status"] ?? 0);
      responseHeaders = normalizeHeaders(incoming);
    });
    stream.on("data", (chunk: Buffer | string) => {
      chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
    });
    stream.on("error", fail);
    stream.on("end", () => {
      if (settled) {
        return;
      }
      settled = true;
      session.destroy();
      resolve(new TestResponse(status, responseHeaders, Buffer.concat(chunks)));
    });
    stream.end(body);
    void method;
  });
}

/** A real-listener request builder for a Keldstone server. */
export class TestRequestBuilder {
  readonly #client: TestClient;
  readonly #method: string;
  readonly #target: string;
  readonly #headers: [string, string][] = [];
  #body: Buffer | undefined;

  constructor(client: TestClient, method: string, target: string) {
    this.#client = client;
    this.#method = method;
    this.#target = target;
  }

  /** Add a request header. Repeated names are preserved. */
  header(name: string, value: string): this {
    if (typeof name !== "string" || !HEADER_NAME.test(name)) {
      throw new TypeError("test request header name must be valid");
    }
    if (typeof value !== "string" || !HEADER_VALUE.test(value)) {
      throw new TypeError(
        "test request header value must contain visible ASCII, spaces, or tabs",
      );
    }
    this.#headers.push([name, value]);
    return this;
  }

  /** Set a raw request body. */
  body(value: string | Uint8Array): this {
    this.#body = Buffer.isBuffer(value)
      ? Buffer.from(value)
      : typeof value === "string"
        ? Buffer.from(value, "utf8")
        : Buffer.from(value);
    return this;
  }

  /** Serialize JSON and default the content type when absent. */
  json(value: unknown): this {
    const serialized = JSON.stringify(value);
    if (serialized === undefined) {
      throw new TypeError("test request JSON value is not serializable");
    }
    this.#body = Buffer.from(serialized, "utf8");
    if (
      !this.#headers.some(
        ([name]) => name.toLowerCase() === "content-type",
      )
    ) {
      this.header("content-type", "application/json");
    }
    return this;
  }

  /** Send the request and collect the response. */
  send(): Promise<TestResponse> {
    return this.#client.send(
      this.#method,
      this.#target,
      this.#headers,
      this.#body,
    );
  }
}

/** A convenience client that starts a real loopback listener on demand. */
export class TestClient {
  readonly #server: Server;
  readonly #listenOptions: ListenOptions;
  #started: Promise<ListenResult> | undefined;
  #info: ListenResult | undefined;
  #baseUrl: string | undefined;

  constructor(server: Server, options: ListenOptions = {}) {
    if (typeof server !== "object" || server === null) {
      throw new TypeError("TestClient requires a Server");
    }
    if (typeof options !== "object" || options === null) {
      throw new TypeError("TestClient options must be an object");
    }
    this.#server = server;
    this.#listenOptions = options;
  }

  /** Start the server on a real loopback listener, if not already started. */
  start(): Promise<ListenResult> {
    if (this.#started === undefined) {
      this.#started = this.#server
        .listen({
          host: this.#listenOptions.host ?? "127.0.0.1",
          port: this.#listenOptions.port ?? 0,
        })
        .then((info) => {
          this.#info = info;
          const scheme =
            info.transport === "https" || info.transport === "http2"
              ? "https"
              : "http";
          this.#baseUrl = `${scheme}://${info.address}`;
          return info;
        });
    }
    return this.#started;
  }

  /** Listener information after `start()` or the first request. */
  get info(): ListenResult | undefined {
    return this.#info;
  }

  /** Base URL after the listener has started. */
  get baseUrl(): string | undefined {
    return this.#baseUrl;
  }

  /** Start a request for an arbitrary method. */
  request(method: string, target: string): TestRequestBuilder {
    if (typeof method !== "string" || method.length === 0) {
      throw new TypeError("test request method must be a non-empty string");
    }
    if (typeof target !== "string" || target.length === 0) {
      throw new TypeError("test request target must be a non-empty string");
    }
    return new TestRequestBuilder(
      this,
      method.toUpperCase(),
      target,
    );
  }

  get(target: string): TestRequestBuilder {
    return this.request("GET", target);
  }

  post(target: string): TestRequestBuilder {
    return this.request("POST", target);
  }

  put(target: string): TestRequestBuilder {
    return this.request("PUT", target);
  }

  patch(target: string): TestRequestBuilder {
    return this.request("PATCH", target);
  }

  delete(target: string): TestRequestBuilder {
    return this.request("DELETE", target);
  }

  head(target: string): TestRequestBuilder {
    return this.request("HEAD", target);
  }

  options(target: string): TestRequestBuilder {
    return this.request("OPTIONS", target);
  }

  /** Stop the listener if this client started it. */
  async close(): Promise<void> {
    if (this.#started === undefined) {
      return;
    }
    try {
      await this.#started;
    } catch {
      return;
    }
    await this.#server.close();
  }

  /** @internal */
  async send(
    method: string,
    target: string,
    headerList: RequestHeaders,
    body: Buffer | undefined,
  ): Promise<TestResponse> {
    const info = await this.start();
    const headers = buildRequestHeaders(headerList, body, target);
    if (info.transport === "http" || info.transport === "https") {
      return sendHttp1(info.transport, info, method, target, headers, body);
    }
    return sendHttp2(info, method, target, headers, body);
  }
}

/** A started real-listener test server. */
export class TestServer {
  readonly client: TestClient;
  readonly #info: ListenResult;

  private constructor(client: TestClient, info: ListenResult) {
    this.client = client;
    this.#info = info;
  }

  /** Start a server on 127.0.0.1:0 and wrap it for test requests. */
  static async start(
    server: Server,
    options: ListenOptions = {},
  ): Promise<TestServer> {
    const client = new TestClient(server, options);
    const info = await client.start();
    return new TestServer(client, info);
  }

  get address(): string {
    return this.#info.address;
  }

  get host(): string {
    return this.#info.host;
  }

  get port(): number {
    return this.#info.port;
  }

  get transport(): ServerTransport {
    return this.#info.transport;
  }

  get baseUrl(): string {
    return this.client.baseUrl as string;
  }

  /** Request helpers delegated to the started client. */
  request(method: string, target: string): TestRequestBuilder {
    return this.client.request(method, target);
  }

  get(target: string): TestRequestBuilder {
    return this.client.get(target);
  }

  post(target: string): TestRequestBuilder {
    return this.client.post(target);
  }

  put(target: string): TestRequestBuilder {
    return this.client.put(target);
  }

  patch(target: string): TestRequestBuilder {
    return this.client.patch(target);
  }

  delete(target: string): TestRequestBuilder {
    return this.client.delete(target);
  }

  head(target: string): TestRequestBuilder {
    return this.client.head(target);
  }

  options(target: string): TestRequestBuilder {
    return this.client.options(target);
  }

  /** Stop the server and wait for its listener to close. */
  async shutdown(): Promise<void> {
    await this.client.close();
  }

  async close(): Promise<void> {
    await this.shutdown();
  }
}

/** Create a real-listener test client for a server. */
export function createTestClient(
  server: Server,
  options: ListenOptions = {},
): TestClient {
  return new TestClient(server, options);
}
