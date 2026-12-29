import { Buffer, isUtf8 } from "node:buffer";
import { randomUUID } from "node:crypto";
import { rm } from "node:fs/promises";
import { EventEmitter } from "node:events";
import {
  createServer as createHttpServer,
  STATUS_CODES,
  type IncomingHttpHeaders,
  type IncomingMessage,
} from "node:http";
import {
  createServer as createHttpsServer,
  type ServerOptions as HttpsServerOptions,
} from "node:https";
import {
  createServer as createHttp2Server,
  createSecureServer as createSecureHttp2Server,
  type ServerHttp2Session,
  type ServerHttp2Stream,
} from "node:http2";

import { PassThrough, Readable, type Duplex } from "node:stream";

import { decode as decodeMessagePack } from "@msgpack/msgpack";
import type { StandardSchemaV1 } from "@standard-schema/spec";
import { parseCookie } from "cookie";
import { XMLParser } from "fast-xml-parser";
import { parse as parseYaml } from "yaml";

import {
  empty,
  errorResponse,
  HttpError,
  isPromiseLike,
  problem,
  problemWithHeaders,
  RESERVED_RESPONSE_HEADERS,
  responseParts,
  toRouteResponse,
  validationProblem,
  withHeaders,
  withResponseHeaders,
} from "./response.js";
import type { ResponseHeaders, RouteResponse } from "./response.js";
import {
  expandAllowedMethods,
  parsePattern,
  Router,
  RouteConflictError,
  RoutePatternError,
} from "./router.js";
import type { ParsedPattern } from "./router.js";
import {
  addValue,
  decodePathParams,
  parseQuery,
  parseTarget,
} from "./target.js";
import type {
  Handler,
  HandlerResult,
  IncomingHeaders,
  Middleware,
  MiddlewareContext,
  RawContext,
  RawCookies,
  RawHandler,
  RawParams,
  RawQuery,
  RawRouteOptions,
  RequestLocals,
  RouteContext,
  RouteGuard,
  RouteOptions,
  StatusContext,
  StatusHandler,
} from "./types.js";
import {
  isStandardSchema,
  validateRouteInputs,
  type SchemaSet,
} from "./validation.js";
import {
  RequestBody,
  RequestBodyTooLargeError,
} from "./request_body.js";
import {
  Accepted,
  mediaTypeMatches,
  parseRouteMediaTypes,
  type MediaType,
} from "./negotiation.js";
import {
  createStaticMount,
  type StaticFilesOptions,
} from "./static_files.js";
import {
  resolveRequestNetwork,
  resolveTrustedProxies,
  type RequestScheme,
  type ResolvedTrustedProxies,
  type TrustedProxiesSetting,
} from "./proxy.js";
import {
  appendSetCookieHeaders,
  CookieJar,
  resolveCookieManagerOptions,
  type CookieManagerOptions,
  type ResolvedCookieManagerOptions,
} from "./cookies.js";
import {
  SessionManager,
  type Session,
  type SessionsOptions,
} from "./sessions.js";
import {
  checkCsrf,
  resolveCsrfOptions,
  type CsrfSetting,
  type ResolvedCsrfOptions,
} from "./csrf.js";
import {
  FlashManager,
  type FlashMessages,
  type FlashSetting,
} from "./flash.js";
import { CancellationToken } from "./cancellation.js";
import {
  RateLimiter,
  RateLimitStoreError,
  type RateLimitOptions,
} from "./rate_limit.js";
import {
  AuthExtractor,
  AuthInputError,
  AuthorizationError,
} from "./auth.js";
import { Health } from "./health.js";
import { Metrics } from "./metrics.js";
import type { RequestTraceEvent, RequestTracer } from "./tracing.js";
import { TestClient } from "./testing.js";
import type {
  NativeTransportDispatcher,
  NativeTransportDispatcherOptions,
  NativeTransportRequest,
  NativeTransportResponse,
} from "./native_transport.js";
import {
  buildOpenApi,
  type OpenApi as OpenApiDocument,
  OpenApiInfo,
} from "./openapi.js";
import {
  contractManifest as buildContractManifest,
  contractManifestV2 as buildContractManifestV2,
  contractManifestV3 as buildContractManifestV3,
  manifestJson,
  normalizeRouteContract,
  type ContractManifest,
  type NormalizedRouteContract,
  type RouteMetadata,
} from "./contract.js";
import {
  createWebSocketEndpoint,
  resolveWebSocketOptions,
  type ResolvedWebSocketOptions,
  type WebSocketContext,
  type WebSocketEndpoint,
  type WebSocketHandler,
  type WebSocketOptions,
} from "./websocket.js";
import { Http2WebSocketSocket } from "./websocket_h2.js";
import {
  applyCorsHeaders,
  corsPreflightResponse,
  isCorsPreflight,
  resolveCorsOptions,
  type CorsOptions,
  type ResolvedCorsOptions,
} from "./cors.js";
import {
  applySecurityHeaders,
  resolveSecurityHeadersOptions,
  type ResolvedSecurityHeadersOptions,
  type SecurityHeadersSetting,
} from "./security_headers.js";
import {
  compressResponse,
  createStreamCompressor,
  decompressRequestBody,
  decompressRequestBodyStream,
  prepareStreamCompression,
  RequestDecompressionError,
  resolveCompressionOptions,
  resolveRequestDecompressionOptions,
  resolveRequestEncoding,
  type CompressionEncoding,
  type CompressionOptions,
  type RequestDecompressionOptions,
  type ResolvedCompressionOptions,
  type ResolvedRequestDecompressionOptions,
} from "./compression.js";
import {
  MultipartError,
  parseMultipart,
  parseMultipartStream,
  resolveMultipartLimits,
  type MultipartLimits,
  type RawMultipartFiles,
  type ResolvedMultipartLimits,
} from "./multipart.js";

/** Per-server options. */
export interface ServerOptions {
  /** Request budget in milliseconds. Defaults to 30,000. */
  requestTimeoutMs?: number;
  /** Maximum requests queued or running in Node. Defaults to 1024. */
  maxInFlight?: number;
  /** Called for unexpected handler and validation failures. */
  onError?: (error: unknown) => void;
  /** Maximum buffered request-body size in bytes. Defaults to 16 MiB. */
  bodyLimitBytes?: number;
  /** Limits for multipart file and field parsing. */
  multipartLimits?: MultipartLimits;
  /** Allow raw routes to opt into streaming request bodies. */
  streamRequestBodies?: boolean;
  /** Compress eligible buffered responses. */
  compression?: CompressionOptions;
  /** Decode encoded buffered request bodies before dispatch. */
  requestDecompression?: RequestDecompressionOptions;
  /** Cross-origin resource sharing policy. */
  cors?: CorsOptions;
  /** Security response headers; `true` enables the secure defaults. */
  securityHeaders?: SecurityHeadersSetting;
  /** Trust peer addresses or CIDRs for `Forwarded`/`X-Forwarded-*` handling. */
  trustedProxies?: TrustedProxiesSetting;
  /** Enable a request-scoped cookie jar and signed/private cookie keys. */
  cookies?: CookieManagerOptions;
  /** Enable server-side sessions. */
  sessions?: SessionsOptions;
  /** Enable session-backed CSRF protection. */
  csrf?: CsrfSetting;
  /** Enable session-backed one-shot flash messages. */
  flash?: FlashSetting;
  /** Enable cooperative cancellation tokens on request contexts. */
  cancellation?: boolean;
  /** Apply one or more rate-limit policies before routing. */
  rateLimit?: RateLimitOptions | readonly RateLimitOptions[];
  /** Record low-cardinality route metrics for completed requests. */
  metrics?: Metrics;
  /** Receive one final trace event per completed request. */
  tracing?: RequestTracer;
  /**
   * Generate or accept a request id and add it to responses.
   *
   * The default header is `x-request-id`. Client values are ignored unless
   * `trustIncoming` is enabled.
   */
  requestId?: boolean | RequestIdOptions;
  /**
   * TLS listener options. Enables HTTPS. With `http2: true` it enables secure
   * HTTP/2 with an HTTP/1.1 ALPN fallback.
   */
  https?: HttpsOptions;
  /**
   * DER OCSP response stapled by a Node-native HTTPS/secure HTTP/2 listener.
   * Requires `https`.
   */
  ocspResponse?: Buffer | Uint8Array;
  /**
   * Enable HTTP/2. With `https` the listener is secure HTTP/2; without it the
   * listener is prior-knowledge h2c (no HTTP/1.1 fallback).
   */
  http2?: boolean;
}

/** TLS options passed to `node:https` or `node:http2`. */
export type HttpsOptions = HttpsServerOptions;

/** Configuration for generated request ids. */
export interface RequestIdOptions {
  /** Header to read or write. Defaults to `x-request-id`. */
  header?: string;
  /** Accept an incoming header value instead of always generating one. */
  trustIncoming?: boolean;
  /** Id generator. Defaults to `crypto.randomUUID()`. */
  generate?: () => string;
}

/** Options for `Server.listen()`. */
export interface ListenOptions {
  host?: string;
  port?: number;
}

/** The bound address returned by `Server.listen()`. */
export interface ListenResult {
  address: string;
  host: string;
  port: number;
  /** The transport the server is using: HTTP/1.1, TLS, h2c, or TLS HTTP/2. */
  transport: ServerTransport;
}

/** The Node transport selected by server options. */
export type ServerTransport = "http" | "https" | "h2c" | "http2";

type InternalHandler = (
  context: RouteContext<unknown, unknown, unknown, unknown, unknown>,
) => HandlerResult;

interface InternalRoute extends SchemaSet {
  method: string;
  path: string;
  paramNames: string[];
  handler: InternalHandler | RawHandler;
  raw: boolean;
  streamRequestBodies: boolean;
  produces: readonly MediaType[];
  consumes: readonly MediaType[];
  bodyLimitBytes?: number;
  contract?: NormalizedRouteContract;
  hasSchemas: boolean;
  middleware: readonly Middleware[];
  guards: readonly RouteGuard[];
}

interface WebSocketRoute {
  path: string;
  paramNames: string[];
  endpoint: WebSocketEndpoint;
  middleware: readonly Middleware[];
}

interface RequestState {
  aborted: boolean;
  controller?: AbortController;
  finished: boolean;
  method: string;
  response: AdapterResponse;
  deadline: number;
  locals: RequestLocals;
  requestId?: string;
  request: AdapterRequest;
  tempDirectories: string[];
  accepted?: Accepted;
  varyAccept: boolean;
  requestHeaders?: IncomingHeaders;
  decodedRequest: boolean;
  scheme: RequestScheme;
  clientIp?: string;
  peerIp?: string;
  cookieJar?: CookieJar;
  session?: Session;
  csrfToken?: string;
  flash?: FlashMessages;
  cancellation?: CancellationToken;
  auth?: AuthExtractor;
  principal?: import("./auth.js").Principal;
  hasBody: boolean;
  bodyStreaming: boolean;
  bodyLimitBytes: number;
  bodyRead: boolean;
  bufferedBody?: Buffer;
}

interface AdapterRequest {
  readonly method?: string;
  readonly url?: string;
  readonly httpVersion?: string;
  readonly headers: IncomingHttpHeaders;
  readonly rawHeaders: readonly string[];
  readonly trailers?: IncomingHttpHeaders;
  readonly protocol?: string;
  readonly socket?: {
    readonly remoteAddress?: string;
    readonly remotePort?: number;
  };
  readonly aborted: boolean;
  readonly destroyed: boolean;
  readonly readableEnded: boolean;
  readonly stream?: {
    readonly endAfterHeaders?: boolean;
  };
  on(event: "data", listener: (chunk: Buffer) => void): unknown;
  on(event: "error", listener: (error: Error) => void): unknown;
  once(event: "end", listener: () => void): unknown;
  once(event: "error", listener: (error: Error) => void): unknown;
  once(event: "aborted", listener: () => void): unknown;
  off(event: "data", listener: (chunk: Buffer) => void): unknown;
  off(event: "end", listener: () => void): unknown;
  off(event: "error", listener: (error: Error) => void): unknown;
  off(event: "aborted", listener: () => void): unknown;
  resume(): unknown;
  pause(): unknown;
}

interface AdapterResponse {
  readonly writableEnded: boolean;
  readonly destroyed: boolean;
  writeHead(
    status: number,
    headers: Record<string, string | string[]>,
  ): unknown;
  write(chunk: Uint8Array | string): boolean;
  addTrailers?(headers: Record<string, string | string[]>): void;
  end(): unknown;
  end(body: Buffer): unknown;
  once(event: "close", listener: () => void): unknown;
  once(event: "drain", listener: () => void): unknown;
  off(event: "close", listener: () => void): unknown;
  off(event: "drain", listener: () => void): unknown;
  destroy(): unknown;
}

interface AdapterServer extends EventEmitter {
  listen(port: number, host: string): unknown;
  address(): { address: string; port: number } | string | null;
  close(callback?: (error?: Error) => void): unknown;
  closeIdleConnections?: () => void;
}

interface ParsedBody {
  value?: unknown;
  error?: RouteResponse;
}

interface RequestMeta {
  requestId?: string;
  decoded?: boolean;
  prebufferedBody?: Buffer;
  prebufferedBodyRead?: boolean;
  scheme?: RequestScheme;
  clientIp?: string;
  peerIp?: string;
  cookieJar?: CookieJar;
  session?: Session;
  csrfToken?: string;
  flash?: FlashMessages;
  rateLimitHeaders?: ResponseHeaders;
  startedAt?: number;
}

interface NormalizedRequestId {
  header: string;
  trustIncoming: boolean;
  generate: () => string;
}

const METHOD_TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const HEADER_VALUE = /^[\t\x20-\x7e]*$/;
const EMPTY_HEADERS: IncomingHeaders = Object.freeze({});
const EMPTY_FILES = Object.freeze({}) as RawMultipartFiles;
const DEFAULT_BODY_LIMIT_BYTES = 16 * 1024 * 1024;
const DEFAULT_REQUEST_ID_HEADER = "x-request-id";

/**
 * A TypeScript-only Keldstone server. Routes are registered before `listen()`;
 * the route table is frozen once the HTTP server starts.
 */
export class Server {
  readonly #requestTimeoutMs: number;
  readonly #maxInFlight: number;
  readonly #onError: ((error: unknown) => void) | undefined;
  readonly #bodyLimitBytes: number;
  readonly #multipartLimits: ResolvedMultipartLimits;
  readonly #streamRequestBodies: boolean;
  readonly #compression: ResolvedCompressionOptions | undefined;
  readonly #requestDecompression:
    | ResolvedRequestDecompressionOptions
    | undefined;
  readonly #cors: ResolvedCorsOptions | undefined;
  readonly #securityHeaders:
    | ResolvedSecurityHeadersOptions
    | undefined;
  readonly #trustedProxies: ResolvedTrustedProxies | undefined;
  readonly #cookieOptions: ResolvedCookieManagerOptions | undefined;
  readonly #sessionManager: SessionManager | undefined;
  readonly #csrfOptions: ResolvedCsrfOptions | undefined;
  readonly #flashManager: FlashManager | undefined;
  readonly #cancellation: boolean;
  readonly #rateLimiters: readonly RateLimiter[];
  readonly #metrics: Metrics | undefined;
  readonly #tracing: RequestTracer | undefined;
  readonly #requestId: NormalizedRequestId | undefined;
  readonly #transport: ServerTransport;
  #schemeOverride: RequestScheme | undefined;
  readonly #https: HttpsOptions | undefined;
  readonly #ocspResponse: Buffer | undefined;
  readonly #middleware: Middleware[] = [];
  readonly #routes: InternalRoute[] = [];
  readonly #webSocketRoutes: WebSocketRoute[] = [];
  readonly #requestMeta = new WeakMap<AdapterResponse, RequestMeta>();
  readonly #statusHandlers = new Map<number, StatusHandler>();
  #fallback: RawHandler | undefined;
  #methodNotAllowed: RawHandler | undefined;
  #listening = false;
  #frozen = false;
  #httpServer: AdapterServer | undefined;
  #h2Sessions = new Set<ServerHttp2Session>();
  #router: Router<number> | undefined;
  #webSocketRouter: Router<number> | undefined;
  #allowedMethods: string[] = [];
  #inFlight = 0;
  #active = new Set<RequestState>();
  #timeoutSweep: NodeJS.Timeout | undefined;
  #closing: Promise<void> | undefined;

  constructor(options: ServerOptions = {}) {
    if (typeof options !== "object" || options === null) {
      throw new TypeError("server options must be an object");
    }
    this.#requestTimeoutMs = normalizeTimeout(options.requestTimeoutMs);
    this.#maxInFlight = normalizeLimit(options.maxInFlight);
    this.#bodyLimitBytes = normalizeBodyLimit(options.bodyLimitBytes);
    this.#multipartLimits = resolveMultipartLimits(
      options.multipartLimits,
      this.#bodyLimitBytes,
    );
    if (
      options.streamRequestBodies !== undefined &&
      typeof options.streamRequestBodies !== "boolean"
    ) {
      throw new TypeError("streamRequestBodies must be a boolean");
    }
    this.#streamRequestBodies = options.streamRequestBodies ?? false;
    this.#compression =
      options.compression === undefined
        ? undefined
        : resolveCompressionOptions(options.compression);
    this.#requestDecompression =
      options.requestDecompression === undefined
        ? undefined
        : resolveRequestDecompressionOptions(
            options.requestDecompression,
          );
    this.#cors =
      options.cors === undefined
        ? undefined
        : resolveCorsOptions(options.cors);
    this.#securityHeaders =
      options.securityHeaders === undefined ||
      options.securityHeaders === false
        ? undefined
        : resolveSecurityHeadersOptions(options.securityHeaders);
    this.#trustedProxies =
      options.trustedProxies === undefined ||
      options.trustedProxies === false
        ? undefined
        : resolveTrustedProxies(options.trustedProxies);
    this.#cookieOptions =
      options.cookies === undefined
        ? undefined
        : resolveCookieManagerOptions(options.cookies);
    this.#sessionManager =
      options.sessions === undefined
        ? undefined
        : new SessionManager(options.sessions);
    this.#csrfOptions =
      options.csrf === undefined || options.csrf === false
        ? undefined
        : resolveCsrfOptions(options.csrf);
    this.#flashManager =
      options.flash === undefined || options.flash === false
        ? undefined
        : new FlashManager(options.flash);
    if (
      options.cancellation !== undefined &&
      typeof options.cancellation !== "boolean"
    ) {
      throw new TypeError("cancellation must be a boolean");
    }
    this.#cancellation = options.cancellation ?? false;
    if (options.rateLimit === undefined) {
      this.#rateLimiters = [];
    } else {
      const rateLimitOptions = Array.isArray(options.rateLimit)
        ? options.rateLimit
        : [options.rateLimit];
      this.#rateLimiters = rateLimitOptions.map(
        (limit) => new RateLimiter(limit as RateLimitOptions),
      );
    }
    if (options.metrics !== undefined && !(options.metrics instanceof Metrics)) {
      throw new TypeError("metrics must be a Metrics instance");
    }
    this.#metrics = options.metrics;
    if (options.tracing !== undefined && typeof options.tracing !== "function") {
      throw new TypeError("tracing must be a function");
    }
    this.#tracing = options.tracing;
    this.#requestId = normalizeRequestId(options.requestId);
    if (options.onError !== undefined && typeof options.onError !== "function") {
      throw new TypeError("onError must be a function");
    }
    if (
      options.https !== undefined &&
      (typeof options.https !== "object" ||
        options.https === null ||
        Array.isArray(options.https))
    ) {
      throw new TypeError("https options must be an object");
    }
    if (options.http2 !== undefined && typeof options.http2 !== "boolean") {
      throw new TypeError("http2 must be a boolean");
    }
    if (options.ocspResponse !== undefined) {
      if (
        !Buffer.isBuffer(options.ocspResponse) &&
        !(options.ocspResponse instanceof Uint8Array)
      ) {
        throw new TypeError("ocspResponse must be a Buffer or Uint8Array");
      }
      if (options.https === undefined) {
        throw new TypeError("ocspResponse requires https TLS options");
      }
    }
    this.#onError = options.onError;
    this.#https = options.https;
    this.#ocspResponse =
      options.ocspResponse === undefined
        ? undefined
        : Buffer.from(options.ocspResponse);
    this.#transport =
      options.http2 === true
        ? options.https === undefined
          ? "h2c"
          : "http2"
        : options.https === undefined
          ? "http"
          : "https";
  }

  /** Whether the server is currently accepting connections. */
  get listening(): boolean {
    return this.#listening;
  }

  /** Create a real-listener test client for this server. */
  testClient(options: ListenOptions = {}): TestClient {
    return new TestClient(this, options);
  }

  /**
   * Compile the route table for an external transport and return its request
   * dispatcher. The native transport calls this before binding its listener.
   */
  createNativeDispatcher(
    options: NativeTransportDispatcherOptions = {},
  ): NativeTransportDispatcher {
    if (typeof options !== "object" || options === null) {
      throw new TypeError("native dispatcher options must be an object");
    }
    if (
      options.scheme !== undefined &&
      options.scheme !== "http" &&
      options.scheme !== "https"
    ) {
      throw new TypeError("native dispatcher scheme must be http or https");
    }
    if (options.streaming !== undefined) {
      if (
        typeof options.streaming !== "object" ||
        options.streaming === null ||
        typeof options.streaming.writeChunk !== "function" ||
        typeof options.streaming.endStream !== "function"
      ) {
        throw new TypeError(
          "native streaming hooks must implement writeChunk() and endStream()",
        );
      }
    }
    if (options.requestStreaming !== undefined) {
      if (
        typeof options.requestStreaming !== "object" ||
        options.requestStreaming === null ||
        typeof options.requestStreaming.readChunk !== "function"
      ) {
        throw new TypeError(
          "native request-streaming hooks must implement readChunk()",
        );
      }
    }
    if (this.#listening) {
      throw new Error("the server has already been started");
    }
    if (this.#router === undefined) {
      this.#prepareRouting();
    }
    this.#schemeOverride = options.scheme ?? "http";
    this.#frozen = true;
    this.#startTimeoutSweep();
    return (
      request: NativeTransportRequest,
    ): NativeTransportResponse | Promise<NativeTransportResponse> => {
      if (
        request.requestStreaming === true &&
        options.requestStreaming === undefined
      ) {
        return {
          status: 500,
          headers: ["content-type", "application/problem+json"],
          body: Buffer.from(
            '{"type":"about:blank","title":"Internal Server Error","status":500}',
          ),
        };
      }
      const body =
        request.body === undefined
          ? undefined
          : Buffer.from(request.body);
      let bodySource: AsyncIterable<Buffer> | undefined;
      if (
        request.requestStreaming === true &&
        request.id !== undefined &&
        options.requestStreaming !== undefined
      ) {
        const id = request.id;
        const readChunk = options.requestStreaming.readChunk;
        bodySource = (async function* () {
          for (;;) {
            const chunk = await readChunk(id);
            if (chunk === null || chunk === undefined) {
              return;
            }
            yield Buffer.from(chunk);
          }
        })();
      }
      const syntheticRequest = new SyntheticRequest(
        request.method,
        request.target,
        request.headers,
        body,
        request.peer,
        bodySource,
        request.trailers,
        {
          version: request.version,
          peerPort: request.peerPort,
          protocol: request.protocol,
        },
      );
      const syntheticResponse = new SyntheticResponse(
        options.streaming !== undefined &&
          request.id !== undefined &&
          request.id > 0
          ? { id: request.id, hooks: options.streaming }
          : undefined,
      );
      try {
        this.#handleRequest(
          syntheticRequest as unknown as AdapterRequest,
          syntheticResponse as unknown as AdapterResponse,
        );
      } catch (error) {
        this.#reportError(error);
        return {
          status: 500,
          headers: ["content-type", "application/problem+json"],
          body: Buffer.from(
            '{"type":"about:blank","title":"Internal Server Error","status":500}',
          ),
        };
      }
      const toNative = (result: {
        status: number;
        headers: Record<string, string | string[]>;
        body: Buffer;
        trailers?: Record<string, string | string[]>;
        streaming?: boolean;
      }): NativeTransportResponse => {
        const headers: string[] = [];
        for (const [name, value] of Object.entries(result.headers)) {
          const values = Array.isArray(value) ? value : [value];
          for (const entry of values) {
            headers.push(name, String(entry));
          }
        }
        const trailers: string[] = [];
        for (const [name, value] of Object.entries(result.trailers ?? {})) {
          const values = Array.isArray(value) ? value : [value];
          for (const entry of values) {
            trailers.push(name, String(entry));
          }
        }
        const common = {
          status: result.status,
          headers,
          ...(trailers.length === 0 ? {} : { trailers }),
        };
        return result.streaming === true
          ? { ...common, streaming: true }
          : { ...common, body: result.body };
      };
      const settled = syntheticResponse.snapshot();
      if (settled !== undefined) {
        return toNative(settled);
      }
      return syntheticResponse.result.then(toNative);
    };
  }

  /** Explicit contract route metadata for documentation and tooling. */
  routeMetadata(): readonly RouteMetadata[] {
    return this.#routes
      .filter((route) => !route.raw && route.contract !== undefined)
      .map((route) => {
        const contract = route.contract as NormalizedRouteContract;
        return {
          method: route.method,
          path: route.path,
          operationId: contract.operationId,
          ...(contract.name === undefined ? {} : { name: contract.name }),
          ...(contract.summary === undefined
            ? {}
            : { summary: contract.summary }),
          ...(contract.description === undefined
            ? {}
            : { description: contract.description }),
          tags: [...contract.tags],
        };
      });
  }

  /** Export the version 1 client contract manifest. */
  contractManifest(): ContractManifest {
    return buildContractManifest(this.#contractRoutes());
  }

  /** Export deterministic version 1 manifest JSON. */
  contractManifestJson(): string {
    return manifestJson(this.contractManifest());
  }

  /** Export the version 2 client contract manifest. */
  contractManifestV2(): ContractManifest {
    return buildContractManifestV2(this.#contractRoutes());
  }

  /** Export deterministic version 2 manifest JSON. */
  contractManifestV2Json(): string {
    return manifestJson(this.contractManifestV2());
  }

  /** Export the version 3 client contract manifest. */
  contractManifestV3(): ContractManifest {
    return buildContractManifestV3(this.#contractRoutes());
  }

  /** Export deterministic version 3 manifest JSON. */
  contractManifestV3Json(): string {
    return manifestJson(this.contractManifestV3());
  }

  /** Generate an OpenAPI 3.1 document from explicit route contracts. */
  openapi(info: OpenApiInfo = new OpenApiInfo()): OpenApiDocument {
    return buildOpenApi(this.#contractRoutes(), info);
  }

  /** Generate deterministic OpenAPI 3.1 JSON. */
  openapiJson(info: OpenApiInfo = new OpenApiInfo()): string {
    return this.openapi(info).json;
  }

  #contractRoutes(): NormalizedRouteContract[] {
    return this.#routes
      .filter((route) => route.contract !== undefined)
      .map((route) => route.contract as NormalizedRouteContract);
  }

  /** Register a GET route. */
  get<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    return this.#register("GET", path, target);
  }

  /** Register a POST route. */
  post<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    return this.#register("POST", path, target);
  }

  /** Register a PUT route. */
  put<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    return this.#register("PUT", path, target);
  }

  /** Register a PATCH route. */
  patch<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    return this.#register("PATCH", path, target);
  }

  /** Register a DELETE route. */
  delete<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    return this.#register("DELETE", path, target);
  }

  /** Register a HEAD route. */
  head<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    return this.#register("HEAD", path, target);
  }

  /** Register an OPTIONS route. */
  options<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    return this.#register("OPTIONS", path, target);
  }

  /** Register a route for an arbitrary HTTP method. */
  route<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    method: string,
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    if (typeof method !== "string" || !METHOD_TOKEN.test(method)) {
      throw new TypeError(`invalid HTTP method ${JSON.stringify(method)}`);
    }
    return this.#register(method.toUpperCase(), path, target);
  }

  /**
   * Add application middleware. Application middleware runs for matched and
   * unmatched requests in registration order and wraps group/route middleware.
   */
  use(middleware: Middleware): this {
    if (this.#frozen) {
      throw new Error("middleware cannot be registered after listen()");
    }
    if (typeof middleware !== "function") {
      throw new TypeError("middleware must be a function");
    }
    this.#middleware.push(middleware);
    return this;
  }

  /** Register routes behind a shared path prefix and middleware chain. */
  group(prefix: string, configure: (group: RouteGroup) => void): this {
    if (this.#frozen) {
      throw new Error("groups cannot be registered after listen()");
    }
    if (typeof configure !== "function") {
      throw new TypeError("group configure callback must be a function");
    }
    const group = new RouteGroup(
      (method, path, target, middleware, raw, rawOptions) => {
        if (raw) {
          this.#registerRaw(
            method,
            path,
            target,
            middleware,
            rawOptions,
          );
        } else {
          this.#register(method, path, target, middleware);
        }
      },
      (path, handler, options, middleware) =>
        this.#registerWebSocket(path, handler, options, middleware),
      validateGroupPrefix(prefix),
      [],
      () => this.#assertOpen(),
    );
    configure(group);
    return this;
  }

  /** Register a raw route that receives buffered bytes without JSON parsing. */
  raw(
    method: string,
    path: string,
    handler: RawHandler,
    options?: RawRouteOptions,
  ): this {
    if (this.#frozen) {
      throw new Error("the route table is frozen after listen()");
    }
    if (typeof method !== "string" || !METHOD_TOKEN.test(method)) {
      throw new TypeError(`invalid HTTP method ${JSON.stringify(method)}`);
    }
    const routeOptions = rawRouteOptions(options);
    this.#registerRaw(
      method.toUpperCase(),
      path,
      handler,
      [],
      routeOptions,
    );
    return this;
  }

  /** Mount a static-file service at an exact prefix and catch-all route. */
  serveStatic(prefix: string, options: StaticFilesOptions): this {
    if (this.#frozen) {
      throw new Error("static routes cannot be registered after listen()");
    }
    const normalizedPrefix = validateGroupPrefix(prefix);
    const mount = createStaticMount(options);
    const [exact, catchAll] = staticRoutePaths(
      normalizedPrefix,
      mount.pathParameter,
    );
    parsePattern(catchAll);
    this.#registerRaw("GET", exact, mount.handler, []);
    this.#registerRaw("GET", catchAll, mount.handler, []);
    return this;
  }

  /** Register a liveness endpoint returning `{"status":"ok"}`. */
  serveLiveness(path: string): this {
    this.get(path, () => Health.livenessResponse());
    return this;
  }

  /** Register a readiness endpoint running the supplied health checks. */
  serveReadiness(path: string, health: Health = new Health()): this {
    if (!(health instanceof Health)) {
      throw new TypeError("readiness requires a Health instance");
    }
    this.get(path, () => health.readinessResponse());
    return this;
  }

  /** Register an HTTP/1.1 WebSocket route. */
  websocket(
    path: string,
    handler: WebSocketHandler,
    options?: WebSocketOptions,
  ): this {
    this.#registerWebSocket(path, handler, options);
    return this;
  }

  /** Set the raw handler for unmatched paths. */
  fallback(handler: RawHandler): this {
    if (this.#frozen) {
      throw new Error("fallback handlers cannot be registered after listen()");
    }
    if (typeof handler !== "function") {
      throw new TypeError("fallback handler must be a function");
    }
    this.#fallback = handler;
    return this;
  }

  /** Set the raw handler for unsupported methods on matched paths. */
  methodNotAllowed(handler: RawHandler): this {
    if (this.#frozen) {
      throw new Error(
        "method-not-allowed handlers cannot be registered after listen()",
      );
    }
    if (typeof handler !== "function") {
      throw new TypeError("method-not-allowed handler must be a function");
    }
    this.#methodNotAllowed = handler;
    return this;
  }

  /**
   * Replace the final response for `status` after routing, handlers,
   * fallbacks, timeouts, and error recovery.
   *
   * A returned status is not handled recursively. Returning the provided
   * response (or `undefined`) preserves it.
   */
  status(status: number, handler: StatusHandler): this {
    if (this.#frozen) {
      throw new Error("status handlers cannot be registered after listen()");
    }
    if (!Number.isInteger(status) || status < 200 || status > 599) {
      throw new RangeError("status must be an integer from 200 to 599");
    }
    if (typeof handler !== "function") {
      throw new TypeError("status handler must be a function");
    }
    this.#statusHandlers.set(status, handler);
    return this;
  }

  #prepareRouting(): void {
    if (this.#router !== undefined) {
      return;
    }
    const router = new Router<number>();
    const compiledParams: string[][] = [];
    for (const [index, route] of this.#routes.entries()) {
      let pattern: ParsedPattern;
      try {
        pattern = parsePattern(route.path);
      } catch (error) {
        if (error instanceof RoutePatternError) {
          throw new Error(
            `invalid route pattern ${JSON.stringify(route.path)}: ${error.message}`,
          );
        }
        throw error;
      }
      try {
        router.insert(route.method, pattern, index);
      } catch (error) {
        if (error instanceof RouteConflictError) {
          throw new Error(
            `route conflict at ${JSON.stringify(route.method)} ${route.path}: ${error.message}`,
          );
        }
        throw error;
      }
      compiledParams.push(pattern.params);
    }

    const webSocketRouter = new Router<number>();
    const compiledWebSocketParams: string[][] = [];
    for (const [index, route] of this.#webSocketRoutes.entries()) {
      let pattern: ParsedPattern;
      try {
        pattern = parsePattern(route.path);
      } catch (error) {
        if (error instanceof RoutePatternError) {
          throw new Error(
            `invalid WebSocket route pattern ${JSON.stringify(route.path)}: ${error.message}`,
          );
        }
        throw error;
      }
      try {
        webSocketRouter.insert("GET", pattern, index);
      } catch (error) {
        if (error instanceof RouteConflictError) {
          throw new Error(
            `WebSocket route conflict at ${JSON.stringify(route.path)}: ${error.message}`,
          );
        }
        throw error;
      }
      compiledWebSocketParams.push(pattern.params);
    }

    this.#router = router;
    this.#webSocketRouter = webSocketRouter;
    this.#allowedMethods = expandAllowedMethods(
      this.#routes.map((route) => route.method),
    );
    this.#routes.forEach((route, index) => {
      route.paramNames = compiledParams[index];
    });
    this.#webSocketRoutes.forEach((route, index) => {
      route.paramNames = compiledWebSocketParams[index];
    });
  }

  #startTimeoutSweep(): void {
    if (this.#timeoutSweep !== undefined) {
      return;
    }
    const sweepInterval = Math.max(
      1,
      Math.min(25, Math.floor(this.#requestTimeoutMs / 4)),
    );
    this.#timeoutSweep = setInterval(() => {
      this.#expireRequests();
    }, sweepInterval);
    this.#timeoutSweep.unref();
  }

  /**
   * Bind the HTTP listener and start serving. The route table is frozen after
   * this succeeds.
   */
  async listen(options: ListenOptions = {}): Promise<ListenResult> {
    if (typeof options !== "object" || options === null) {
      throw new TypeError("listen options must be an object");
    }
    if (this.#frozen || this.#listening) {
      throw new Error("the server has already been started");
    }
    const host = options.host ?? "127.0.0.1";
    const port = options.port ?? 3000;
    if (typeof host !== "string" || host.length === 0) {
      throw new TypeError("host must be a nonempty string");
    }
    if (!Number.isInteger(port) || port < 0 || port > 65_535) {
      throw new RangeError("port must be an integer from 0 to 65535");
    }

    this.#prepareRouting();

    const listener = (request: unknown, response: unknown) => {
      this.#handleRequest(
        request as AdapterRequest,
        response as AdapterResponse,
      );
    };
    let server: AdapterServer;
    switch (this.#transport) {
      case "http":
        server = createHttpServer(listener) as unknown as AdapterServer;
        break;
      case "https":
        server = createHttpsServer(
          this.#https ?? {},
          listener,
        ) as unknown as AdapterServer;
        break;
      case "h2c":
        server = (
          this.#webSocketRoutes.length > 0
            ? createHttp2Server(
                { settings: { enableConnectProtocol: true } } as never,
                listener,
              )
            : createHttp2Server(listener)
        ) as unknown as AdapterServer;
        break;
      case "http2":
        server = createSecureHttp2Server(
          {
            ...(this.#https ?? {}),
            allowHTTP1: true,
            ...(this.#webSocketRoutes.length > 0
              ? {
                  settings: {
                    ...((this.#https as { settings?: Record<string, unknown> } | undefined)
                      ?.settings ?? {}),
                    enableConnectProtocol: true,
                  },
                }
              : {}),
          } as never,
          listener,
        ) as unknown as AdapterServer;
        break;
    }
    if (
      this.#webSocketRoutes.length > 0 &&
      (this.#transport === "h2c" || this.#transport === "http2")
    ) {
      const h2Server = server as unknown as {
        listeners(event: "stream"): Array<
          (
            stream: ServerHttp2Stream,
            headers: Record<string, string | string[] | undefined>,
          ) => void
        >;
        removeAllListeners(event: "stream"): unknown;
        on(
          event: "stream",
          listener: (
            stream: ServerHttp2Stream,
            headers: Record<string, string | string[] | undefined>,
          ) => void,
        ): unknown;
      };
      const [compatStreamListener] = h2Server.listeners("stream");
      if (compatStreamListener !== undefined) {
        h2Server.removeAllListeners("stream");
        h2Server.on("stream", (stream, headers) => {
          if (
            headers[":method"] === "CONNECT" &&
            headers[":protocol"] === "websocket"
          ) {
            this.#handleHttp2Upgrade(stream, headers);
            return;
          }
          compatStreamListener.call(server, stream, headers);
        });
      }
    }
    if (this.#transport === "h2c" || this.#transport === "http2") {
      const serverWithSessions = server as unknown as {
        on(
          event: "session",
          listener: (session: ServerHttp2Session) => void,
        ): unknown;
      };
      serverWithSessions.on("session", (session) => {
        this.#h2Sessions.add(session);
        session.once("close", () => {
          this.#h2Sessions.delete(session);
        });
      });
    }
    if (this.#ocspResponse !== undefined) {
      const serverWithOcsp = server as unknown as {
        on(
          event: "OCSPRequest",
          listener: (
            certificate: Buffer,
            issuer: Buffer,
            callback: (error: Error | null, response: Buffer | null) => void,
          ) => void,
        ): unknown;
      };
      const response = this.#ocspResponse;
      serverWithOcsp.on("OCSPRequest", (_certificate, _issuer, callback) => {
        callback(null, response);
      });
    }
    if (this.#webSocketRoutes.length > 0) {
      server.on(
        "upgrade",
        (request: unknown, socket: unknown, head: Buffer) => {
          void this.#handleUpgrade(
            request as AdapterRequest,
            socket as Duplex,
            head,
          ).catch((error: unknown) => {
            this.#reportError(error);
            if ((socket as Duplex).writable) {
              (socket as Duplex).destroy();
            }
          });
        },
      );
    }
    this.#httpServer = server;

    try {
      await new Promise<void>((resolve, reject) => {
        const onError = (error: Error) => {
          server.off("listening", onListening);
          reject(error);
        };
        const onListening = () => {
          server.off("error", onError);
          resolve();
        };
        server.once("error", onError);
        server.once("listening", onListening);
        server.listen(port, host);
      });
    } catch (error) {
      this.#httpServer = undefined;
      this.#router = undefined;
      this.#webSocketRouter = undefined;
      this.#allowedMethods = [];
      try {
        server.close();
      } catch {
        // The listener never started.
      }
      throw error;
    }

    const address = server.address();
    if (address === null || typeof address === "string") {
      this.#httpServer = undefined;
      this.#router = undefined;
      this.#webSocketRouter = undefined;
      this.#allowedMethods = [];
      await new Promise<void>((resolve) => server.close(() => resolve()));
      throw new Error("the server did not bind a TCP address");
    }
    this.#startTimeoutSweep();
    this.#listening = true;
    this.#frozen = true;
    const formattedHost = address.address.includes(":")
      ? `[${address.address}]`
      : address.address;
    return {
      address: `${formattedHost}:${address.port}`,
      host: address.address,
      port: address.port,
      transport: this.#transport,
    };
  }

  /**
   * Stop accepting connections and wait for active requests to finish.
   */
  async close(): Promise<void> {
    if (this.#closing !== undefined) {
      return this.#closing;
    }
    const server = this.#httpServer;
    if (!this.#listening || server === undefined) {
      if (this.#timeoutSweep !== undefined) {
        clearInterval(this.#timeoutSweep);
        this.#timeoutSweep = undefined;
      }
      return;
    }
    this.#listening = false;
    this.#httpServer = undefined;
    this.#closing = (async () => {
      try {
        for (const route of this.#webSocketRoutes) {
          route.endpoint.closeAll();
        }
        for (const session of this.#h2Sessions) {
          try {
            session.close();
          } catch {
            // The session may already be closing.
          }
        }
        const closed = new Promise<void>((resolve, reject) => {
          server.close((error) => {
            if (error !== undefined) {
              reject(error);
            } else {
              resolve();
            }
          });
        });
        server.closeIdleConnections?.();
        await closed;
      } finally {
        server.closeIdleConnections?.();
        if (this.#timeoutSweep !== undefined) {
          clearInterval(this.#timeoutSweep);
          this.#timeoutSweep = undefined;
        }
        this.#closing = undefined;
      }
    })();
    return this.#closing;
  }

  /**
   * Replace the TLS context of a listening Node-native HTTPS/secure HTTP/2
   * server. Existing connections keep their negotiated context.
   */
  setSecureContext(options: HttpsOptions): void {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new TypeError("secure context options must be an object");
    }
    if (this.#transport !== "https" && this.#transport !== "http2") {
      throw new Error("setSecureContext requires a TLS listener");
    }
    const server = this.#httpServer as unknown as
      | { setSecureContext?: (options: HttpsOptions) => void }
      | undefined;
    if (server === undefined || typeof server.setSecureContext !== "function") {
      throw new Error("the TLS listener does not support certificate rotation");
    }
    server.setSecureContext(options);
  }

  #assertOpen(): void {
    if (this.#frozen) {
      throw new Error("the route table is frozen after listen()");
    }
  }

  #register(
    method: string,
    path: string,
    target: unknown,
    groupMiddleware: readonly Middleware[] = [],
  ): this {
    if (this.#frozen) {
      throw new Error("the route table is frozen after listen()");
    }
    if (typeof path !== "string") {
      throw new TypeError("route path must be a string");
    }
    if (typeof method !== "string" || !METHOD_TOKEN.test(method)) {
      throw new TypeError(`invalid HTTP method ${JSON.stringify(method)}`);
    }

    let handler: InternalHandler;
    let paramsSchema: StandardSchemaV1 | undefined;
    let querySchema: StandardSchemaV1 | undefined;
    let bodySchema: StandardSchemaV1 | undefined;
    let headersSchema: StandardSchemaV1 | undefined;
    let cookiesSchema: StandardSchemaV1 | undefined;
    let produces: MediaType[] = [];
    let consumes: MediaType[] = [];
    let bodyLimitBytes: number | undefined;
    let contract: NormalizedRouteContract | undefined;
    let routeMiddleware: readonly Middleware[] = [];
    let guards: readonly RouteGuard[] = [];

    if (typeof target === "function") {
      handler = target as InternalHandler;
    } else if (
      typeof target === "object" &&
      target !== null &&
      typeof (target as { handler?: unknown }).handler === "function"
    ) {
      const options = target as {
        handler: InternalHandler;
        params?: unknown;
        query?: unknown;
        body?: unknown;
        headers?: unknown;
        cookies?: unknown;
        produces?: unknown;
        consumes?: unknown;
        bodyLimitBytes?: unknown;
        contract?: unknown;
        middleware?: unknown;
        guards?: unknown;
      };
      paramsSchema = schemaOrUndefined(options.params, "params", method, path);
      querySchema = schemaOrUndefined(options.query, "query", method, path);
      bodySchema = schemaOrUndefined(options.body, "body", method, path);
      headersSchema = schemaOrUndefined(options.headers, "headers", method, path);
      cookiesSchema = schemaOrUndefined(options.cookies, "cookies", method, path);
      produces = parseRouteMediaTypes(
        options.produces as string | readonly string[] | undefined,
        "produces",
      );
      consumes = parseRouteMediaTypes(
        options.consumes as string | readonly string[] | undefined,
        "consumes",
      );
      bodyLimitBytes = routeBodyLimit(options.bodyLimitBytes);
      if (options.contract !== undefined) {
        contract = normalizeRouteContract(
          method,
          path,
          options.contract,
          parsePattern(path).params,
        );
      }
      routeMiddleware = middlewareList(
        options.middleware,
        method,
        path,
      );
      guards = guardList(options.guards, method, path);
      handler = options.handler;
    } else {
      throw new TypeError(
        `route ${method} ${path} needs a handler function or { handler }`,
      );
    }

    this.#routes.push({
      method,
      path,
      paramNames: [],
      handler,
      params: paramsSchema,
      query: querySchema,
      body: bodySchema,
      headers: headersSchema,
      cookies: cookiesSchema,
      hasSchemas:
        paramsSchema !== undefined ||
        querySchema !== undefined ||
        bodySchema !== undefined ||
        headersSchema !== undefined ||
        cookiesSchema !== undefined,
      raw: false,
      streamRequestBodies: false,
      produces,
      consumes,
      bodyLimitBytes,
      ...(contract === undefined ? {} : { contract }),
      middleware: [...groupMiddleware, ...routeMiddleware],
      guards,
    });
    return this;
  }

  #registerWebSocket(
    path: string,
    handler: WebSocketHandler,
    options: WebSocketOptions | undefined,
    groupMiddleware: readonly Middleware[] = [],
  ): void {
    if (this.#frozen) {
      throw new Error("the route table is frozen after listen()");
    }
    if (typeof path !== "string") {
      throw new TypeError("WebSocket path must be a string");
    }
    parsePattern(path);
    if (typeof handler !== "function") {
      throw new TypeError("WebSocket route needs a handler function");
    }
    const resolved = resolveWebSocketOptions(options);
    const routeMiddleware = middlewareList(
      options?.middleware,
      "GET",
      path,
    );
    this.#webSocketRoutes.push({
      path,
      paramNames: [],
      endpoint: createWebSocketEndpoint(handler, resolved),
      middleware: [...groupMiddleware, ...routeMiddleware],
    });
  }

  #registerRaw(
    method: string,
    path: string,
    handler: unknown,
    groupMiddleware: readonly Middleware[] = [],
    rawOptions: NormalizedRawRouteOptions = EMPTY_RAW_ROUTE_OPTIONS,
  ): this {
    if (this.#frozen) {
      throw new Error("the route table is frozen after listen()");
    }
    if (typeof path !== "string") {
      throw new TypeError("route path must be a string");
    }
    if (typeof method !== "string" || !METHOD_TOKEN.test(method)) {
      throw new TypeError(`invalid HTTP method ${JSON.stringify(method)}`);
    }
    if (typeof handler !== "function") {
      throw new TypeError(
        `raw route ${method} ${path} needs a handler function`,
      );
    }
    this.#routes.push({
      method,
      path,
      paramNames: [],
      handler: handler as RawHandler,
      raw: true,
      streamRequestBodies: rawOptions.streamRequestBodies,
      produces: rawOptions.produces,
      consumes: rawOptions.consumes,
      bodyLimitBytes: rawOptions.bodyLimitBytes,
      hasSchemas: false,
      middleware: [...groupMiddleware],
      guards: [],
    });
    return this;
  }

  #handleRequest(request: AdapterRequest, response: AdapterResponse): void {
    try {
      const requestId = this.#resolveRequestId(request);
      const network = resolveRequestNetwork(
        request.rawHeaders,
        request.socket?.remoteAddress,
        this.#directScheme(),
        this.#trustedProxies,
      );
      const meta: RequestMeta = {
        requestId,
        ...network,
        startedAt: performance.now(),
      };
      this.#requestMeta.set(response, meta);
      if (
        this.#sessionManager !== undefined ||
        this.#csrfOptions !== undefined ||
        this.#flashManager !== undefined ||
        this.#rateLimiters.length > 0
      ) {
        void this.#prepareRequestAndRoute(request, response, meta);
      } else {
        void this.#predecodeBeforeMiddleware(request, response, meta).then(
          (proceed) => {
            if (proceed) {
              this.#routeRequest(request, response);
            }
          },
          (error: unknown) => {
            if (request.aborted || response.destroyed) {
              return;
            }
            this.#discardBody(request);
            this.#finalize(
              request,
              response,
              request.method ?? "GET",
              this.#handleError(error),
              new Map(),
            );
          },
        );
      }
    } catch (error) {
      request.on("error", () => {});
      request.resume();
      this.#finalize(
        request,
        response,
        request.method ?? "GET",
        this.#handleError(error),
        new Map(),
      );
    }
  }

  #handleHttp2Upgrade(
    stream: ServerHttp2Stream,
    headers: Record<string, string | string[] | undefined>,
  ): void {
    const requestHeaders: Record<string, string | string[]> = {};
    const rawHeaders: string[] = [];
    for (const [name, value] of Object.entries(headers)) {
      if (name.startsWith(":") || value === undefined) {
        continue;
      }
      requestHeaders[name] = value;
      if (Array.isArray(value)) {
        for (const entry of value) {
          rawHeaders.push(name, entry);
        }
      } else {
        rawHeaders.push(name, value);
      }
    }
    const authority = headers[":authority"];
    if (typeof authority === "string" && requestHeaders.host === undefined) {
      requestHeaders.host = authority;
      rawHeaders.push("host", authority);
    }
    const path = typeof headers[":path"] === "string" ? headers[":path"] : "";
    const sessionSocket = stream.session?.socket;
    const request = {
      method: "GET",
      url: path,
      httpVersion: "2.0",
      headers: requestHeaders,
      rawHeaders,
      protocol:
        typeof headers[":protocol"] === "string"
          ? headers[":protocol"]
          : undefined,
      socket: {
        remoteAddress: sessionSocket?.remoteAddress,
        remotePort: sessionSocket?.remotePort,
      },
      aborted: false,
      destroyed: false,
      readableEnded: true,
      stream: { endAfterHeaders: true },
      on: () => request,
      once: () => request,
      off: () => request,
      pause: () => request,
      resume: () => request,
    } as AdapterRequest;
    const socket = new Http2WebSocketSocket(stream);
    void this.#handleUpgrade(request, socket, Buffer.alloc(0), true).catch(
      (error: unknown) => {
        this.#reportError(error);
        if (socket.writable) {
          socket.destroy();
        }
      },
    );
  }

  async #handleUpgrade(
    request: AdapterRequest,
    socket: Duplex,
    head: Buffer,
    http2 = false,
  ): Promise<void> {
    try {
      const target = parseTarget(request.url ?? "");
      if (
        target === undefined ||
        target.asterisk ||
        this.#webSocketRouter === undefined
      ) {
        rejectUpgrade(socket, problem(400, "Bad Request"));
        return;
      }
      const match = this.#webSocketRouter.match("GET", target.path);
      if (match.kind !== "found") {
        rejectUpgrade(socket, problem(404, "Not Found"));
        return;
      }
      const route = this.#webSocketRoutes[match.endpoint];
      if (route === undefined) {
        rejectUpgrade(socket, problem(404, "Not Found"));
        return;
      }
      if ((request.method ?? "GET") !== "GET") {
        rejectUpgrade(
          socket,
          problemWithHeaders(
            405,
            "Method Not Allowed",
            "WebSocket upgrade requires GET",
            { Allow: "GET" },
          ),
        );
        return;
      }
      if (!http2 && request.httpVersion !== "1.1") {
        rejectUpgrade(
          socket,
          problem(
            400,
            "Bad Request",
            "WebSocket upgrade requires HTTP/1.1; HTTP/2 extended CONNECT is not enabled",
          ),
        );
        return;
      }
      if (
        !http2 &&
        (!headerContainsToken(request.rawHeaders, "connection", "upgrade") ||
          !headerContainsToken(request.rawHeaders, "upgrade", "websocket"))
      ) {
        rejectUpgrade(
          socket,
          problem(400, "Bad Request", "invalid WebSocket upgrade request"),
        );
        return;
      }
      const contentLength = rawHeaderValues(
        request.rawHeaders,
        "content-length",
      );
      if (
        !http2 &&
        (contentLength.some((value) => value.trim() !== "0") ||
          rawHeaderValues(request.rawHeaders, "transfer-encoding").length > 0)
      ) {
        rejectUpgrade(
          socket,
          problem(400, "Bad Request", "invalid WebSocket upgrade request"),
        );
        return;
      }
      const version = rawHeaderValues(
        request.rawHeaders,
        "sec-websocket-version",
      )[0]
        ?.trim();
      if (version !== "13") {
        rejectUpgrade(
          socket,
          problemWithHeaders(
            426,
            "Upgrade Required",
            "WebSocket version 13 is required",
            { "sec-websocket-version": "13" },
          ),
        );
        return;
      }
      const keys = rawHeaderValues(
        request.rawHeaders,
        "sec-websocket-key",
      );
      if (!http2 && (keys.length !== 1 || !validWebSocketKey(keys[0]))) {
        rejectUpgrade(
          socket,
          problem(400, "Bad Request", "invalid WebSocket upgrade request"),
        );
        return;
      }
      const paramsResult = decodePathParams(route.paramNames, match.captures);
      if (paramsResult.issue !== undefined) {
        rejectUpgrade(socket, problem(400, "Bad Request"));
        return;
      }
      let query: RawQuery = {};
      if (target.query !== undefined && target.query.length > 0) {
        const queryResult = parseQuery(target.query);
        if (queryResult.issue !== undefined) {
          rejectUpgrade(socket, problem(400, "Bad Request"));
          return;
        }
        query = queryResult.query;
      }
      const controller = new AbortController();
      const upgradeResponse = new EventEmitter() as unknown as AdapterResponse &
        EventEmitter;
      Object.assign(upgradeResponse, {
        writableEnded: false,
        destroyed: false,
      });
      const headers = buildHeaders(request.rawHeaders);
      const network = resolveRequestNetwork(
        request.rawHeaders,
        request.socket?.remoteAddress,
        this.#directScheme(),
        this.#trustedProxies,
      );
      const meta: RequestMeta = {
        requestId: this.#resolveRequestId(request),
        scheme: network.scheme,
        clientIp: network.clientIp,
        peerIp: network.peerIp,
        startedAt: performance.now(),
      };
      this.#requestMeta.set(upgradeResponse, meta);
      socket.once("close", () => {
        upgradeResponse.emit("close");
        controller.abort();
      });
      if (this.#sessionManager !== undefined) {
        meta.session = await this.#sessionManager.open(buildCookies(request));
      }
      if (this.#csrfOptions !== undefined) {
        const csrf = checkCsrf(
          meta.session,
          "GET",
          request.headers,
          this.#csrfOptions,
        );
        if (csrf.response !== undefined) {
          rejectUpgrade(socket, csrf.response);
          return;
        }
        meta.csrfToken = csrf.token;
      }
      if (this.#flashManager !== undefined) {
        if (meta.session === undefined) {
          rejectUpgrade(
            socket,
            problem(
              500,
              "Internal Server Error",
              "flash middleware requires sessions middleware outside it",
            ),
          );
          return;
        }
        meta.flash = this.#flashManager.open(meta.session);
      }
      const state = this.#newState("GET", upgradeResponse, request);
      const marker = randomUUID();
      let result: RouteResponse;
      try {
        result = await runMiddlewareChain(
          [...this.#middleware, ...route.middleware],
          new MiddlewareRequestContext(state, request, "GET", target.path),
          async () => withHeaders(empty(204), { "x-keldstone-upgrade": marker }),
        );
      } catch (error) {
        rejectUpgrade(socket, this.#handleError(error));
        return;
      }
      const response = responseParts(result);
      const markerEntry = response.headers.find(
        (entry) => entry.name.toLowerCase() === "x-keldstone-upgrade",
      );
      if (markerEntry?.value !== marker) {
        try {
          if (
            this.#flashManager !== undefined &&
            meta.session !== undefined &&
            meta.flash !== undefined
          ) {
            this.#flashManager.finish(meta.session, meta.flash);
          }
          if (this.#sessionManager !== undefined && meta.session !== undefined) {
            const cookie = await this.#sessionManager.finish(meta.session);
            if (cookie !== undefined) {
              result = appendSetCookieHeaders(result, [cookie]);
            }
          }
          const cookies = meta.cookieJar?.takeSetCookieHeaders() ?? [];
          if (cookies.length > 0) {
            result = appendSetCookieHeaders(result, cookies);
          }
        } catch (error) {
          this.#reportError(error);
        }
        rejectUpgrade(socket, result);
        return;
      }
      const extraHeaders: Record<string, string | string[]> = {};
      for (const entry of response.headers) {
        if (entry.name.toLowerCase() === "x-keldstone-upgrade") {
          continue;
        }
        addValue(extraHeaders, entry.name.toLowerCase(), entry.value);
      }
      try {
        if (
          this.#flashManager !== undefined &&
          meta.session !== undefined &&
          meta.flash !== undefined
        ) {
          this.#flashManager.finish(meta.session, meta.flash);
        }
        if (this.#sessionManager !== undefined && meta.session !== undefined) {
          const cookie = await this.#sessionManager.issue(meta.session);
          addValue(extraHeaders, "set-cookie", cookie);
        }
        for (const cookie of meta.cookieJar?.takeSetCookieHeaders() ?? []) {
          addValue(extraHeaders, "set-cookie", cookie);
        }
      } catch (error) {
        this.#reportError(error);
        rejectUpgrade(socket, problem(500, "Internal Server Error"));
        return;
      }
      const session = meta.session;
      if (this.#sessionManager !== undefined && session !== undefined) {
        socket.once("close", () => {
          void this.#sessionManager?.finish(session).catch((error: unknown) => {
            this.#reportError(error);
          });
        });
      }
      const context: WebSocketContext = {
        method: "GET",
        path: target.path,
        params: paramsResult.params,
        query,
        rawQuery: target.query,
        headers,
        cookies: buildCookies(request),
        accepted: Accepted.fromHeaders(headers),
        locals: state.locals,
        requestId: meta.requestId,
        clientIp: network.clientIp,
        peerIp: network.peerIp,
        scheme: network.scheme,
        signal: controller.signal,
        session: meta.session,
        cookieJar: meta.cookieJar,
        csrfToken: meta.csrfToken,
        flash: meta.flash,
        auth: requestAuth(state, request),
        principal: state.principal,
        cancellation: state.cancellation,
      };
      route.endpoint.accept(
        (http2
          ? makeWebSocketUpgradeRequest(request)
          : request) as unknown as IncomingMessage,
        socket,
        head,
        context,
        (error) => this.#reportError(error),
        extraHeaders,
      );
    } catch (error) {
      this.#reportError(error);
      if (socket.writable) {
        socket.destroy();
      }
    }
  }

  async #rateLimitRequest(
    request: AdapterRequest,
    meta: RequestMeta,
  ): Promise<RouteResponse | undefined> {
    let headers: ResponseHeaders = {};
    for (const limiter of this.#rateLimiters) {
      const key = this.#rateLimitKey(request, meta, limiter.keyHeader);
      let decision;
      try {
        decision = await limiter.decide(key);
      } catch (error) {
        if (
          error instanceof RateLimitStoreError &&
          error.kind === "unsupported"
        ) {
          meta.rateLimitHeaders = headers;
          return problem(500, "Internal Server Error");
        }
        throw error;
      }
      if (decision === undefined) {
        continue;
      }
      headers = {
        ...headers,
        "ratelimit-limit": String(limiter.limit),
        "ratelimit-remaining": String(decision.remaining),
        "ratelimit-reset": String(decision.resetSeconds),
      };
      if (!decision.allowed) {
        headers["retry-after"] = String(decision.resetSeconds);
        meta.rateLimitHeaders = headers;
        return problem(
          429,
          "Too Many Requests",
          "rate limit exceeded; retry later",
        );
      }
    }
    meta.rateLimitHeaders = headers;
    return undefined;
  }

  #rateLimitKey(
    request: AdapterRequest,
    meta: RequestMeta,
    keyHeader: string | undefined,
  ): string {
    if (keyHeader !== undefined) {
      const raw = request.headers[keyHeader];
      const value = Array.isArray(raw) ? raw[0] : raw;
      if (value !== undefined && value.length > 0) {
        return `header:${value}`;
      }
    }
    const ip = meta.clientIp ?? meta.peerIp;
    return ip === undefined ? "unknown" : `ip:${ip}`;
  }

  async #prepareRequestAndRoute(
    request: AdapterRequest,
    response: AdapterResponse,
    meta: RequestMeta,
  ): Promise<void> {
    try {
      const method = request.method ?? "GET";
      if (this.#rateLimiters.length > 0) {
        const denied = await this.#rateLimitRequest(request, meta);
        if (request.aborted || response.destroyed) {
          return;
        }
        if (denied !== undefined) {
          this.#discardBody(request);
          this.#finalize(
            request,
            response,
            method,
            denied,
            new Map(),
          );
          return;
        }
      }
      if (this.#sessionManager !== undefined) {
        const session = await this.#sessionManager.open(
          buildCookies(request),
        );
        if (request.aborted || response.destroyed) {
          return;
        }
        meta.session = session;
      }
      if (this.#csrfOptions !== undefined) {
        const result = checkCsrf(
          meta.session,
          method,
          request.headers,
          this.#csrfOptions,
        );
        if (result.response !== undefined) {
          this.#discardBody(request);
          this.#finalize(
            request,
            response,
            method,
            result.response,
            new Map(),
          );
          return;
        }
        meta.csrfToken = result.token;
      }
      if (this.#flashManager !== undefined) {
        if (meta.session === undefined) {
          this.#discardBody(request);
          this.#finalize(
            request,
            response,
            method,
            problem(
              500,
              "Internal Server Error",
              "flash middleware requires sessions middleware outside it",
            ),
            new Map(),
          );
          return;
        }
        meta.flash = this.#flashManager.open(meta.session);
      }
      const proceed = await this.#predecodeBeforeMiddleware(
        request,
        response,
        meta,
      );
      if (proceed) {
        this.#routeRequest(request, response);
      }
    } catch (error) {
      if (request.aborted || response.destroyed) {
        return;
      }
      this.#discardBody(request);
      this.#finalize(
        request,
        response,
        request.method ?? "GET",
        this.#handleError(error),
        new Map(),
      );
    }
  }

  async #predecodeBeforeMiddleware(
    request: AdapterRequest,
    response: AdapterResponse,
    meta: RequestMeta,
  ): Promise<boolean> {
    if (
      this.#requestDecompression === undefined ||
      request.headers["content-encoding"] === undefined ||
      !requestHasBody(request)
    ) {
      return true;
    }
    const target = parseTarget(request.url ?? "");
    if (target === undefined || target.asterisk || this.#router === undefined) {
      return true;
    }
    const match = this.#router.match(request.method ?? "GET", target.path);
    let route: InternalRoute | undefined;
    if (match.kind === "found") {
      route = this.#routes[match.endpoint];
      if (route === undefined) {
        return true;
      }
    } else if (
      this.#fallback === undefined ||
      (match.kind !== "not-found" && match.kind !== "method-not-allowed")
    ) {
      return true;
    }
    const hasMiddleware =
      this.#middleware.length > 0 ||
      (route?.middleware.length ?? 0) > 0;
    const streamRaw =
      route !== undefined &&
      route.raw &&
      route.streamRequestBodies &&
      this.#streamRequestBodies;
    if (!hasMiddleware || streamRaw) {
      return true;
    }
    const method = request.method ?? "GET";
    let encoding;
    try {
      encoding = resolveRequestEncoding(
        request.headers["content-encoding"],
        this.#requestDecompression,
      );
    } catch (error) {
      if (error instanceof RequestDecompressionError) {
        this.#discardBody(request);
        this.#finalize(
          request,
          response,
          method,
          problem(error.status, error.title, error.detail),
          new Map(),
        );
        return false;
      }
      throw error;
    }
    if (encoding === undefined) {
      return true;
    }
    let rawBody: Buffer | undefined;
    try {
      rawBody = await readRequestBody(
        request,
        route?.bodyLimitBytes ?? this.#bodyLimitBytes,
      );
    } catch (error) {
      if (error instanceof BodyTooLargeError) {
        this.#discardBody(request);
        this.#finalize(
          request,
          response,
          method,
          problem(413, "Payload Too Large"),
          new Map(),
        );
        return false;
      }
      throw error;
    }
    if (request.aborted || response.destroyed) {
      return false;
    }
    if (rawBody === undefined) {
      return true;
    }
    try {
      const decoded = await decompressRequestBody(
        rawBody,
        encoding,
        this.#requestDecompression.maxBodyBytes,
      );
      meta.prebufferedBody = decoded;
      meta.prebufferedBodyRead = true;
      meta.decoded = true;
    } catch (error) {
      if (error instanceof RequestDecompressionError) {
        this.#finalize(
          request,
          response,
          method,
          problem(error.status, error.title, error.detail),
          new Map(),
        );
        return false;
      }
      throw error;
    }
    return true;
  }

  #routeRequest(request: AdapterRequest, response: AdapterResponse): void {
    const method = request.method ?? "GET";
    const rawUrl = request.url ?? "";
    const target = parseTarget(rawUrl);
    if (target === undefined) {
      this.#discardBody(request);
      this.#finalize(
        request,
        response,
        method,
        problem(400, "Bad Request"),
        new Map(),
      );
      return;
    }
    if (target.asterisk) {
      if (method === "OPTIONS") {
        this.#respondImmediate(
          request,
          response,
          method,
          "*",
          empty(204, { allow: this.#allowedMethods.join(", ") }),
        );
      } else {
        this.#respondImmediate(
          request,
          response,
          method,
          "*",
          validationProblem([
            {
              pointer: "#/path",
              code: "invalid_target",
              message: "asterisk-form is only valid for OPTIONS",
            },
          ]),
        );
      }
      return;
    }

    if (
      this.#cors !== undefined &&
      isCorsPreflight(method, request.headers)
    ) {
      this.#respondImmediate(
        request,
        response,
        method,
        target.path,
        corsPreflightResponse(
          this.#cors,
          method,
          request.headers,
        ),
      );
      return;
    }

    const router = this.#router;
    if (router === undefined) {
      this.#respondImmediate(
        request,
        response,
        method,
        target.path,
        problem(500, "Internal Server Error"),
      );
      return;
    }
    const match = router.match(method, target.path);
    if (match.kind === "not-found") {
      if (this.#fallback !== undefined) {
        this.#startRawGenerated(
          request,
          response,
          method,
          target.path,
          target.query,
          this.#fallback,
        );
      } else {
        this.#respondImmediate(
          request,
          response,
          method,
          target.path,
          problem(404, "Not Found"),
        );
      }
      return;
    }
    if (match.kind === "method-not-allowed") {
      if (this.#methodNotAllowed !== undefined) {
        this.#startRawGenerated(
          request,
          response,
          method,
          target.path,
          target.query,
          this.#methodNotAllowed,
          match.allowed,
        );
      } else {
        this.#respondImmediate(
          request,
          response,
          method,
          target.path,
          problemWithHeaders(
            405,
            "Method Not Allowed",
            undefined,
            { Allow: match.allowed.join(", ") },
          ),
        );
      }
      return;
    }
    if (match.kind === "options") {
      this.#respondImmediate(
        request,
        response,
        method,
        target.path,
        empty(204, { Allow: match.allowed.join(", ") }),
      );
      return;
    }

    const route = this.#routes[match.endpoint];
    if (route === undefined) {
      this.#respondImmediate(
        request,
        response,
        method,
        target.path,
        problem(500, "Internal Server Error"),
      );
      return;
    }
    if (this.#inFlight >= this.#maxInFlight) {
      this.#discardBody(request);
      this.#finalize(
        request,
        response,
        method,
        problem(
          503,
          "Service Unavailable",
          "the Node handler queue is saturated",
        ),
        new Map(),
      );
      return;
    }

    const hasMiddleware =
      this.#middleware.length > 0 || route.middleware.length > 0;
    let routeRequest = request;
    if (
      hasMiddleware &&
      this.#requestDecompression !== undefined &&
      route.raw &&
      route.streamRequestBodies &&
      this.#streamRequestBodies &&
      requestHasBody(request)
    ) {
      let encoding;
      try {
        encoding = resolveRequestEncoding(
          request.headers["content-encoding"],
          this.#requestDecompression,
        );
      } catch (error) {
        if (error instanceof RequestDecompressionError) {
          this.#discardBody(request);
          this.#finalize(
            request,
            response,
            method,
            problem(error.status, error.title, error.detail),
            new Map(),
          );
          return;
        }
        throw error;
      }
      if (encoding !== undefined) {
        routeRequest = createDecodedRequest(
          request,
          encoding,
          this.#requestDecompression.maxBodyBytes,
        );
        const meta = this.#requestMeta.get(response);
        if (meta !== undefined) {
          meta.decoded = true;
        }
      }
    }
    if (hasMiddleware) {
      this.#startPipeline(
        routeRequest,
        response,
        method,
        target.path,
        [
          ...this.#middleware,
          ...route.middleware,
        ],
        async (state) => {
          try {
            const result = await this.#processFound(
              routeRequest,
              route,
              target.path,
              target.query,
              match.captures,
              state,
            );
            return this.#withRouteVary(result ?? empty(204), state);
          } catch (error) {
            if (request.aborted || response.destroyed) {
              throw error;
            }
            return this.#withRouteVary(this.#handleError(error), state);
          }
        },
        {
          streaming:
            route.raw &&
            route.streamRequestBodies &&
            this.#streamRequestBodies,
          limit: route.bodyLimitBytes ?? this.#bodyLimitBytes,
        },
      );
    } else if (
      !route.raw &&
      route.guards.length === 0 &&
      !route.hasSchemas &&
      route.produces.length === 0 &&
      route.consumes.length === 0 &&
      !requestHasBody(request)
    ) {
      this.#startBodylessRequest(
        request,
        response,
        method,
        target.path,
        target.query,
        route,
        match.captures,
      );
    } else {
      this.#startRequest(
        request,
        response,
        method,
        target.path,
        target.query,
        route,
        match.captures,
      );
    }
  }

  #newState(
    method: string,
    response: AdapterResponse,
    request: AdapterRequest,
  ): RequestState {
    const meta = this.#requestMeta.get(response);
    let controller: AbortController | undefined;
    let cancellation: CancellationToken | undefined;
    if (this.#cancellation) {
      controller = new AbortController();
      cancellation = new CancellationToken(controller);
    }
    let cookieJar: CookieJar | undefined;
    if (this.#cookieOptions !== undefined) {
      cookieJar = new CookieJar(
        buildCookies(request),
        this.#cookieOptions,
      );
      if (meta !== undefined) {
        meta.cookieJar = cookieJar;
      }
    }
    const state: RequestState = {
      aborted: false,
      controller,
      finished: false,
      method,
      response,
      deadline: performance.now() + this.#requestTimeoutMs,
      locals: new Map(),
      requestId: meta?.requestId,
      request,
      tempDirectories: [],
      varyAccept: false,
      decodedRequest: meta?.decoded === true,
      scheme: meta?.scheme ?? this.#directScheme(),
      clientIp: meta?.clientIp,
      peerIp: meta?.peerIp,
      cookieJar,
      session: meta?.session,
      csrfToken: meta?.csrfToken,
      flash: meta?.flash,
      cancellation,
      hasBody: requestHasBody(request),
      bodyStreaming: false,
      bodyLimitBytes: this.#bodyLimitBytes,
      bodyRead: meta?.prebufferedBodyRead === true,
      ...(meta?.prebufferedBody === undefined
        ? {}
        : { bufferedBody: meta.prebufferedBody }),
    };
    if (controller !== undefined) {
      const onAbort = () => controller?.abort();
      request.once("aborted", onAbort);
      response.once("close", onAbort);
    }
    return state;
  }

  #directScheme(): RequestScheme {
    if (this.#schemeOverride !== undefined) {
      return this.#schemeOverride;
    }
    return this.#transport === "https" || this.#transport === "http2"
      ? "https"
      : "http";
  }

  #respondImmediate(
    request: AdapterRequest,
    response: AdapterResponse,
    method: string,
    path: string,
    result: RouteResponse,
  ): void {
    if (this.#middleware.length === 0) {
      this.#discardBody(request);
      this.#finalize(request, response, method, result, new Map());
      return;
    }
    if (this.#inFlight >= this.#maxInFlight) {
      this.#discardBody(request);
      this.#finalize(
        request,
        response,
        method,
        problem(
          503,
          "Service Unavailable",
          "the Node handler queue is saturated",
        ),
        new Map(),
      );
      return;
    }
    this.#startPipeline(
      request,
      response,
      method,
      path,
      [...this.#middleware],
      async () => result,
    );
  }

  #startPipeline(
    request: AdapterRequest,
    response: AdapterResponse,
    method: string,
    path: string,
    middleware: readonly Middleware[],
    final: (state: RequestState) => Promise<RouteResponse>,
    bodyContext?: { streaming: boolean; limit: number },
  ): void {
    this.#inFlight += 1;
    const state = this.#newState(method, response, request);
    if (bodyContext !== undefined) {
      state.bodyStreaming = bodyContext.streaming;
      state.bodyLimitBytes = bodyContext.limit;
    }
    this.#active.add(state);
    const context = new MiddlewareRequestContext(state, request, method, path);
    void runMiddlewareChain(middleware, context, () => final(state)).then(
      (result) => {
        if (state.finished) {
          return;
        }
        if (request.aborted || response.destroyed) {
          state.aborted = true;
          state.controller?.abort();
          this.#cancel(state);
          return;
        }
        this.#discardBody(request);
        this.#finish(state, result);
      },
      (error: unknown) => {
        if (state.finished) {
          return;
        }
        if (request.aborted || response.destroyed) {
          state.aborted = true;
          state.controller?.abort();
          this.#cancel(state);
        } else {
          this.#discardBody(request);
          this.#finish(state, this.#handleError(error));
        }
      },
    );
  }

  #startRawGenerated(
    request: AdapterRequest,
    response: AdapterResponse,
    method: string,
    path: string,
    rawQuery: string | undefined,
    handler: RawHandler,
    allowed?: readonly string[],
  ): void {
    if (this.#inFlight >= this.#maxInFlight) {
      this.#discardBody(request);
      this.#finalize(
        request,
        response,
        method,
        problem(
          503,
          "Service Unavailable",
          "the Node handler queue is saturated",
        ),
        new Map(),
      );
      return;
    }
    this.#startPipeline(
      request,
      response,
      method,
      path,
      [...this.#middleware],
      async (state) => {
        try {
          const result = await this.#processFallback(
            request,
            handler,
            path,
            rawQuery,
            state,
            allowed,
          );
          return result ?? empty(204);
        } catch (error) {
          if (request.aborted || response.destroyed) {
            throw error;
          }
          return this.#handleError(error);
        }
      },
    );
  }

  async #processFallback(
    request: AdapterRequest,
    handler: RawHandler,
    path: string,
    rawQuery: string | undefined,
    state: RequestState,
    allowed?: readonly string[],
  ): Promise<RouteResponse | undefined> {
    if (state.finished) {
      return undefined;
    }
    let query: RawQuery = {};
    if (rawQuery !== undefined && rawQuery.length > 0) {
      const queryResult = parseQuery(rawQuery);
      if (queryResult.issue !== undefined) {
        this.#discardBody(request);
        return validationProblem([queryResult.issue]);
      }
      query = queryResult.query;
    }
    let bodyBuffer: Buffer | undefined;
    if (state.bodyRead) {
      bodyBuffer = state.bufferedBody;
    } else if (requestHasBody(request)) {
      try {
        bodyBuffer = await readRequestBody(request, this.#bodyLimitBytes);
      } catch (error) {
        if (error instanceof BodyTooLargeError) {
          this.#discardBody(request);
          return problem(413, "Payload Too Large");
        }
        throw error;
      }
    }
    if (state.finished) {
      return undefined;
    }
    return this.#callRawHandler(
      request,
      state,
      request.method ?? "GET",
      path,
      rawQuery,
      {},
      query,
      bodyBuffer,
      undefined,
      allowed,
      handler,
    );
  }

  async #callRawHandler(
    request: AdapterRequest,
    state: RequestState,
    method: string,
    path: string,
    rawQuery: string | undefined,
    params: RawParams,
    query: RawQuery,
    body: Buffer | undefined,
    bodyStream: RequestBody | undefined,
    allowed: readonly string[] | undefined,
    handler: RawHandler,
  ): Promise<RouteResponse | undefined> {
    const context = new RawRequestContext(
      state,
      request,
      method,
      path,
      rawQuery,
      params,
      query,
      body,
      bodyStream,
      allowed,
    );
    const result = await handler(context);
    if (state.finished) {
      return undefined;
    }
    let response = toRouteResponse(result);
    if (allowed !== undefined && responseParts(response).status === 405) {
      const hasAllow = responseParts(response).headers.some(
        (entry) => entry.name.toLowerCase() === "allow",
      );
      if (!hasAllow) {
        response = withHeaders(response, { Allow: allowed.join(", ") });
      }
    }
    return response;
  }

  #startBodylessRequest(
    request: AdapterRequest,
    response: AdapterResponse,
    method: string,
    path: string,
    rawQuery: string | undefined,
    route: InternalRoute,
    captures: readonly string[],
  ): void {
    this.#inFlight += 1;
    const state = this.#newState(method, response, request);

    let params: unknown;
    let paramsReady = true;
    if (route.paramNames.length === 0) {
      paramsReady = false;
    } else {
      const paramsResult = decodePathParams(route.paramNames, captures);
      if (paramsResult.issue !== undefined) {
        this.#finish(state, validationProblem([paramsResult.issue]));
        return;
      }
      params = paramsResult.params;
    }
    let query: unknown;
    let queryReady = true;
    if (rawQuery === undefined || rawQuery.length === 0) {
      queryReady = false;
    } else {
      const queryResult = parseQuery(rawQuery);
      if (queryResult.issue !== undefined) {
        this.#finish(state, validationProblem([queryResult.issue]));
        return;
      }
      query = queryResult.query;
    }

    const context = new RequestContext(
      state,
      method,
      path,
      params,
      paramsReady,
      query,
      queryReady,
      undefined,
      request,
    );
    let result: HandlerResult;
    try {
      result = (route.handler as InternalHandler)(context);
    } catch (error) {
      this.#finish(state, this.#handleError(error));
      return;
    }
    if (!isPromiseLike(result)) {
      try {
        this.#finish(state, toRouteResponse(result));
      } catch (error) {
        this.#finish(state, this.#handleError(error));
      }
      return;
    }

    this.#active.add(state);
    void Promise.resolve(result).then(
      (resolved) => {
        if (state.finished) {
          return;
        }
        if (request.aborted || response.destroyed) {
          state.aborted = true;
          state.controller?.abort();
          this.#cancel(state);
          return;
        }
        try {
          this.#finish(state, toRouteResponse(resolved));
        } catch (error) {
          this.#finish(state, this.#handleError(error));
        }
      },
      (error: unknown) => {
        if (state.finished) {
          return;
        }
        if (request.aborted || response.destroyed) {
          state.aborted = true;
          state.controller?.abort();
          this.#cancel(state);
        } else {
          this.#finish(state, this.#handleError(error));
        }
      },
    );
  }

  #startRequest(
    request: AdapterRequest,
    response: AdapterResponse,
    method: string,
    path: string,
    rawQuery: string | undefined,
    route: InternalRoute,
    captures: readonly string[],
  ): void {
    this.#inFlight += 1;
    const state = this.#newState(method, response, request);
    this.#active.add(state);

    void this.#processFound(request, route, path, rawQuery, captures, state).then(
      (result) => {
        if (result !== undefined) {
          this.#finish(state, result);
        }
      },
      (error: unknown) => {
        if (!state.finished) {
          if (request.aborted || response.destroyed) {
            state.aborted = true;
            state.controller?.abort();
            this.#cancel(state);
          } else {
            this.#finish(state, this.#handleError(error));
          }
        }
      },
    );
  }

  #withRouteVary(
    response: RouteResponse,
    state: RequestState,
  ): RouteResponse {
    if (!state.varyAccept) {
      return response;
    }
    return appendVaryHeader(response);
  }

  #finish(state: RequestState, result: RouteResponse): void {
    if (state.finished) {
      return;
    }
    state.finished = true;
    this.#active.delete(state);
    this.#inFlight -= 1;
    this.#finalize(
      state.request,
      state.response,
      state.method,
      result,
      state.locals,
      () => this.#cleanupState(state),
      state.varyAccept,
    );
  }

  async #cleanupState(state: RequestState): Promise<void> {
    const directories = state.tempDirectories.splice(0);
    await Promise.all(directories.map(removeTempDirectory));
  }

  #finalize(
    request: AdapterRequest,
    response: AdapterResponse,
    method: string,
    result: RouteResponse,
    locals: RequestLocals,
    cleanup?: () => Promise<void>,
    varyAccept = false,
  ): void {
    const write = (final: RouteResponse): void => {
      void this.#writeFinal(
        request,
        response,
        method,
        final,
        cleanup,
        varyAccept,
      );
    };
    const parts = responseParts(result);
    const handler = this.#statusHandlers.get(parts.status);
    if (handler === undefined) {
      write(result);
      return;
    }
    const target = parseTarget(request.url ?? "");
    const context: StatusContext = {
      status: parts.status,
      response: result,
      method,
      path: target?.path ?? request.url ?? "",
      query: target?.query,
      headers: buildRequestHeaders(
        request,
        this.#requestMeta.get(response)?.decoded === true,
      ),
      locals,
      requestId: this.#requestMeta.get(response)?.requestId,
    };
    void Promise.resolve()
      .then(() => handler(context))
      .then(
        (replacement) => {
          const final =
            replacement === undefined ? result : toRouteResponse(replacement);
          write(final);
        },
        (error: unknown) => {
          write(this.#handleError(error));
        },
      );
  }

  async #writeFinal(
    request: AdapterRequest,
    response: AdapterResponse,
    method: string,
    result: RouteResponse,
    cleanup: (() => Promise<void>) | undefined,
    varyAccept: boolean,
  ): Promise<void> {
    let final = result;
    const meta = this.#requestMeta.get(response);
    if (
      this.#flashManager !== undefined &&
      meta?.session !== undefined &&
      meta.flash !== undefined
    ) {
      try {
        this.#flashManager.finish(meta.session, meta.flash);
      } catch (error) {
        this.#reportError(error);
        final = problem(500, "Internal Server Error");
      }
    }
    if (this.#sessionManager !== undefined && meta?.session !== undefined) {
      try {
        const cookie = await this.#sessionManager.finish(meta.session);
        if (cookie !== undefined) {
          final = appendSetCookieHeaders(final, [cookie]);
        }
      } catch (error) {
        this.#reportError(error);
        final = problem(500, "Internal Server Error");
      }
    }
    const cookieJar = meta?.cookieJar;
    if (cookieJar !== undefined) {
      final = appendSetCookieHeaders(
        final,
        cookieJar.takeSetCookieHeaders(),
      );
    }
    if (this.#metrics !== undefined) {
      this.#metrics.record(
        method,
        this.#metricsRouteLabel(request),
        responseParts(final).status,
        performance.now() - (meta?.startedAt ?? performance.now()),
      );
    }
    if (this.#tracing !== undefined) {
      const target = parseTarget(request.url ?? "");
      const event: RequestTraceEvent = {
        method,
        path: target?.path ?? (request.url ?? ""),
        status: responseParts(final).status,
        latencyMs: performance.now() - (meta?.startedAt ?? performance.now()),
      };
      if (meta?.requestId !== undefined) {
        event.requestId = meta.requestId;
      }
      try {
        const result = this.#tracing(event);
        if (isPromiseLike(result)) {
          void Promise.resolve(result).catch(() => {});
        }
      } catch {
        // A tracing or logging failure must not affect the response.
      }
    }
    if (meta?.rateLimitHeaders !== undefined) {
      final = withResponseHeaders(final, meta.rateLimitHeaders);
    }
    if (this.#cors !== undefined) {
      final = applyCorsHeaders(
        final,
        method,
        request.headers,
        this.#cors,
      );
    }
    if (this.#securityHeaders !== undefined) {
      final = applySecurityHeaders(
        final,
        this.#securityHeaders,
        (this.#requestMeta.get(response)?.scheme ?? this.#directScheme()) ===
          "https",
      );
    }
    let streamEncoding: CompressionEncoding | undefined;
    if (this.#compression !== undefined) {
      try {
        final = await compressResponse(
          final,
          this.#compression,
          request.headers["accept-encoding"],
        );
      } catch (error) {
        this.#reportError(error);
      }
      try {
        const prepared = prepareStreamCompression(
          final,
          this.#compression,
          request.headers["accept-encoding"],
        );
        final = prepared.response;
        streamEncoding = prepared.encoding;
      } catch (error) {
        this.#reportError(error);
      }
    }
    this.#writeResponse(response, method, final, varyAccept, streamEncoding);
    if (cleanup !== undefined) {
      void cleanup();
    }
  }

  #cancel(state: RequestState): void {
    if (state.finished) {
      return;
    }
    state.finished = true;
    this.#active.delete(state);
    this.#inFlight -= 1;
  }

  #expireRequests(): void {
    if (this.#active.size === 0) {
      return;
    }
    const now = performance.now();
    for (const state of this.#active) {
      if (state.deadline <= now) {
        state.aborted = true;
        state.controller?.abort();
        this.#finish(
          state,
          problem(
            504,
            "Gateway Timeout",
            "the application handler exceeded its execution budget",
          ),
        );
      }
    }
  }

  async #processFound(
    request: AdapterRequest,
    route: InternalRoute,
    path: string,
    rawQuery: string | undefined,
    captures: readonly string[],
    state: RequestState,
  ): Promise<RouteResponse | undefined> {
    if (state.finished) {
      return undefined;
    }
    const streamRaw =
      route.raw &&
      route.streamRequestBodies &&
      this.#streamRequestBodies;
    const decompression = this.#requestDecompression;
    let requestEncoding: CompressionEncoding | undefined;
    if (!state.decodedRequest && decompression !== undefined) {
      try {
        requestEncoding = resolveRequestEncoding(
          request.headers["content-encoding"],
          decompression,
        );
      } catch (error) {
        if (error instanceof RequestDecompressionError) {
          this.#discardBody(request);
          return problem(error.status, error.title, error.detail);
        }
        throw error;
      }
    }
    state.varyAccept = route.produces.length > 0;
    if (route.consumes.length > 0 && requestHasBody(request)) {
      const accepted = requestAccepted(state, request);
      if (
        accepted.contentType === undefined ||
        !route.consumes.some((pattern) =>
          mediaTypeMatches(pattern, accepted.contentType as string),
        )
      ) {
        this.#discardBody(request);
        return problem(415, "Unsupported Media Type");
      }
    }
    if (route.produces.length > 0) {
      const accepted = requestAccepted(state, request);
      if (
        accepted.bestOf(route.produces.map((mediaType) => mediaType.value)) ===
        undefined
      ) {
        this.#discardBody(request);
        return problem(406, "Not Acceptable");
      }
    }
    let params: unknown;
    if (route.paramNames.length === 0) {
      params = {};
    } else {
      const paramsResult = decodePathParams(route.paramNames, captures);
      if (paramsResult.issue !== undefined) {
        this.#discardBody(request);
        return validationProblem([paramsResult.issue]);
      }
      params = paramsResult.params;
    }
    let query: unknown;
    if (rawQuery === undefined || rawQuery.length === 0) {
      query = {};
    } else {
      const queryResult = parseQuery(rawQuery);
      if (queryResult.issue !== undefined) {
        this.#discardBody(request);
        return validationProblem([queryResult.issue]);
      }
      query = queryResult.query;
    }

    let bodyBuffer: Buffer | undefined;
    let bodyStream: RequestBody | undefined;
    let body: unknown;
    let files: RawMultipartFiles = EMPTY_FILES;
    const bodyLimitBytes = route.bodyLimitBytes ?? this.#bodyLimitBytes;
    const contentTypeHeader = request.headers["content-type"];
    const requestContentType = Array.isArray(contentTypeHeader)
      ? contentTypeHeader[0]
      : contentTypeHeader;
    const streamMultipart =
      !route.raw &&
      !streamRaw &&
      !state.bodyRead &&
      isMultipartFormData(requestContentType) &&
      requestHasBody(request);
    if (streamRaw) {
      if (state.bodyRead) {
        if (state.bufferedBody !== undefined) {
          let buffered = state.bufferedBody;
          if (requestEncoding !== undefined && decompression !== undefined) {
            try {
              buffered = await decompressRequestBody(
                buffered,
                requestEncoding,
                decompression.maxBodyBytes,
              );
            } catch (error) {
              if (error instanceof RequestDecompressionError) {
                this.#discardBody(request);
                return problem(error.status, error.title, error.detail);
              }
              throw error;
            }
            this.#markDecoded(state);
          }
          bodyStream = new RequestBody(
            (async function* () {
              yield buffered;
            })(),
            bodyLimitBytes,
          );
        }
      } else if (requestHasBody(request)) {
        let source = request as unknown as AsyncIterable<Buffer>;
        if (requestEncoding !== undefined && decompression !== undefined) {
          source = decompressRequestBodyStream(
            source,
            requestEncoding,
            decompression.maxBodyBytes,
          );
          this.#markDecoded(state);
        }
        bodyStream = new RequestBody(source, bodyLimitBytes);
      }
    } else if (state.bodyRead) {
      bodyBuffer = state.bufferedBody;
    } else if (!streamMultipart && requestHasBody(request)) {
      try {
        bodyBuffer = await readRequestBody(request, bodyLimitBytes);
      } catch (error) {
        if (error instanceof BodyTooLargeError) {
          this.#discardBody(request);
          return problem(413, "Payload Too Large");
        }
        throw error;
      }
    }
    if (
      !streamRaw &&
      !streamMultipart &&
      requestEncoding !== undefined &&
      decompression !== undefined
    ) {
      if (bodyBuffer === undefined) {
        this.#discardBody(request);
        return problem(
          400,
          "Bad Request",
          "request body is not valid for its Content-Encoding",
        );
      }
      try {
        bodyBuffer = await decompressRequestBody(
          bodyBuffer,
          requestEncoding,
          decompression.maxBodyBytes,
        );
      } catch (error) {
        if (error instanceof RequestDecompressionError) {
          this.#discardBody(request);
          return problem(error.status, error.title, error.detail);
        }
        throw error;
      }
      this.#markDecoded(state);
    }
    if (state.finished) {
      return undefined;
    }
    if (streamMultipart) {
      try {
        let source = request as unknown as AsyncIterable<Buffer>;
        if (requestEncoding !== undefined && decompression !== undefined) {
          source = decompressRequestBodyStream(
            source,
            requestEncoding,
            decompression.maxBodyBytes,
          );
        }
        const parsed = await parseMultipartStream(
          source,
          requestContentType ?? "",
          this.#multipartLimits,
          Math.min(this.#multipartLimits.maxTotalBytes, bodyLimitBytes),
        );
        if (requestEncoding !== undefined && decompression !== undefined) {
          this.#markDecoded(state);
        }
        if (state.finished) {
          if (parsed.tempDirectory !== undefined) {
            await removeTempDirectory(parsed.tempDirectory);
          }
          return undefined;
        }
        if (parsed.tempDirectory !== undefined) {
          state.tempDirectories.push(parsed.tempDirectory);
        }
        body = parsed.fields;
        files = parsed.files;
      } catch (error) {
        if (error instanceof RequestDecompressionError) {
          this.#discardBody(request);
          return problem(error.status, error.title, error.detail);
        }
        if (error instanceof MultipartError) {
          this.#discardBody(request);
          return problem(error.status, error.title, error.message);
        }
        throw error;
      }
    }
    if (state.finished) {
      return undefined;
    }
    if (route.raw) {
      try {
        return await this.#callRawHandler(
          request,
          state,
          request.method ?? route.method,
          path,
          rawQuery,
          params as RawParams,
          query as RawQuery,
          bodyBuffer,
          bodyStream,
          undefined,
          route.handler as RawHandler,
        );
      } finally {
        this.#discardBody(request);
      }
    }
    if (bodyBuffer !== undefined) {
      if (isMultipartFormData(requestContentType)) {
        try {
          const parsed = await parseMultipart(
            bodyBuffer,
            requestContentType ?? "",
            this.#multipartLimits,
          );
          if (state.finished) {
            if (parsed.tempDirectory !== undefined) {
              await removeTempDirectory(parsed.tempDirectory);
            }
            return undefined;
          }
          if (parsed.tempDirectory !== undefined) {
            state.tempDirectories.push(parsed.tempDirectory);
          }
          body = parsed.fields;
          files = parsed.files;
        } catch (error) {
          if (error instanceof MultipartError) {
            this.#discardBody(request);
            return problem(error.status, error.title, error.message);
          }
          throw error;
        }
      } else {
        const parsedBody = parseBody(bodyBuffer, requestContentType);
        if (parsedBody.error !== undefined) {
          return parsedBody.error;
        }
        body = parsedBody.value;
      }
    }

    let headersValue: unknown;
    let headersValidated = false;
    let cookiesValue: unknown;
    let cookiesValidated = false;
    if (route.hasSchemas) {
      const rawHeaders =
        route.headers === undefined
          ? EMPTY_HEADERS
          : requestHeaders(state, request);
      const rawCookies =
        route.cookies === undefined ? {} : buildCookies(request);
      const validated = await validateRouteInputs(route, {
        params,
        query,
        body,
        headers: rawHeaders,
        cookies: rawCookies,
      });
      if (state.finished) {
        return undefined;
      }
      if (validated.issues.length > 0) {
        return validationProblem(validated.issues);
      }
      params = validated.values.params;
      query = validated.values.query;
      body = validated.values.body;
      if (route.headers !== undefined) {
        headersValue = validated.values.headers;
        headersValidated = true;
      }
      if (route.cookies !== undefined) {
        cookiesValue = validated.values.cookies;
        cookiesValidated = true;
      }
    }

    const context = new RequestContext(
      state,
      request.method ?? "GET",
      path,
      params,
      true,
      query,
      true,
      body,
      request,
      headersValue,
      headersValidated,
      cookiesValue,
      cookiesValidated,
      files,
      route.path,
    );
    for (const guard of route.guards) {
      await guard(context);
      if (state.finished) {
        return undefined;
      }
    }
    const result = (route.handler as InternalHandler)(context);
    if (isPromiseLike(result)) {
      const resolved = await result;
      if (state.finished) {
        return undefined;
      }
      return toRouteResponse(resolved);
    }
    return toRouteResponse(result);
  }

  #discardBody(request: AdapterRequest): void {
    request.on("error", () => {});
    if (!request.readableEnded) {
      request.resume();
    }
  }

  #markDecoded(state: RequestState): void {
    state.decodedRequest = true;
    state.requestHeaders = undefined;
    const meta = this.#requestMeta.get(state.response);
    if (meta !== undefined) {
      meta.decoded = true;
    }
  }

  #metricsRouteLabel(request: AdapterRequest): string {
    const target = parseTarget(request.url ?? "");
    if (target === undefined) {
      return "<invalid-target>";
    }
    if (target.asterisk) {
      return (request.method ?? "GET") === "OPTIONS"
        ? "<options-star>"
        : "<invalid-target>";
    }
    const path = target.path.length === 0 ? "/" : target.path;
    if (this.#router === undefined) {
      return "<not-found>";
    }
    const match = this.#router.match(request.method ?? "GET", path);
    if (match.kind === "found") {
      return this.#routes[match.endpoint]?.path ?? "<not-found>";
    }
    if (match.kind === "options") {
      return "<auto-options>";
    }
    if (match.kind === "method-not-allowed") {
      return "<method-not-allowed>";
    }
    return "<not-found>";
  }

  #writeResponse(
    response: AdapterResponse,
    method: string,
    result: RouteResponse,
    varyAccept = false,
    streamEncoding?: CompressionEncoding,
  ): void {
    if (response.writableEnded || response.destroyed) {
      return;
    }
    try {
      const parts = responseParts(result);
      const noBody =
        method === "HEAD" ||
        parts.status === 204 ||
        parts.status === 205 ||
        parts.status === 304;
      let writeHeaders: Record<string, string | string[]> = {
        ...parts.writeHeaders,
      };
      const requestId = this.#requestMeta.get(response)?.requestId;
      if (
        requestId !== undefined &&
        this.#requestId !== undefined &&
        writeHeaders[this.#requestId.header] === undefined
      ) {
        writeHeaders[this.#requestId.header] = requestId;
      }
      if (varyAccept) {
        appendVaryAccept(writeHeaders);
      }
      if (streamEncoding !== undefined || parts.trailers.length > 0) {
        delete writeHeaders["content-length"];
      }
      if (this.#transport === "http2" || this.#transport === "h2c") {
        writeHeaders = filterHttp2ResponseHeaders(writeHeaders);
      }
      response.writeHead(parts.status, writeHeaders);
      if (!noBody && parts.trailers.length > 0) {
        response.addTrailers?.(headerEntriesToRecord(parts.trailers));
      }
      if (noBody) {
        cancelStream(parts.stream);
        response.end();
      } else if (parts.stream !== undefined) {
        void this.#streamResponse(response, parts.stream, streamEncoding);
      } else if (parts.body === undefined) {
        response.end();
      } else {
        response.end(parts.body);
      }
    } catch {
      response.destroy();
    }
  }

  async #streamResponse(
    response: AdapterResponse,
    body: AsyncIterable<string | Uint8Array>,
    encoding?: CompressionEncoding,
  ): Promise<void> {
    try {
      if (encoding !== undefined && this.#compression !== undefined) {
        const source = Readable.from(body, { objectMode: false });
        const compressor = createStreamCompressor(encoding, this.#compression);
        source.on("error", (error) => compressor.destroy(error));
        const compressed = source.pipe(compressor);
        try {
          for await (const chunk of compressed) {
            if (response.destroyed || response.writableEnded) {
              cancelStream(body);
              source.destroy();
              compressor.destroy();
              return;
            }
            const buffer = Buffer.isBuffer(chunk)
              ? chunk
              : Buffer.from(chunk as Uint8Array);
            if (buffer.length === 0) {
              continue;
            }
            if (!response.write(buffer)) {
              await waitForDrain(response);
              if (response.destroyed || response.writableEnded) {
                cancelStream(body);
                source.destroy();
                compressor.destroy();
                return;
              }
            }
          }
        } catch (error) {
          cancelStream(body);
          source.destroy();
          compressor.destroy();
          throw error;
        }
        if (!response.destroyed && !response.writableEnded) {
          response.end();
        }
        return;
      }
      for await (const chunk of body) {
        if (response.destroyed || response.writableEnded) {
          return;
        }
        const buffer =
          typeof chunk === "string" ? Buffer.from(chunk) : Buffer.from(chunk);
        if (buffer.length === 0) {
          continue;
        }
        if (!response.write(buffer)) {
          await waitForDrain(response);
        }
      }
      if (!response.destroyed && !response.writableEnded) {
        response.end();
      }
    } catch (error) {
      this.#reportError(error);
      if (!response.destroyed) {
        response.destroy();
      }
    }
  }

  #handleError(error: unknown): RouteResponse {
    if (error instanceof AuthInputError) {
      return validationProblem([
        {
          pointer: error.pointer,
          code: error.code,
          message: error.message,
        },
      ]);
    }
    if (error instanceof AuthorizationError) {
      let response = problem(error.status, error.title, error.detail);
      if (error.challenge !== undefined) {
        try {
          response = withHeaders(response, {
            "www-authenticate": error.challenge,
          });
        } catch {
          // An invalid challenge is omitted rather than masking the denial.
        }
      }
      return response;
    }
    if (error instanceof RequestDecompressionError) {
      return problem(error.status, error.title, error.detail);
    }
    if (
      error instanceof RequestBodyTooLargeError ||
      error instanceof BodyTooLargeError
    ) {
      return problem(
        413,
        "Payload Too Large",
        "request body exceeds the configured limit",
      );
    }
    if (!(error instanceof HttpError)) {
      this.#reportError(error);
    }
    return errorResponse(error);
  }

  #resolveRequestId(request: AdapterRequest): string | undefined {
    const config = this.#requestId;
    if (config === undefined) {
      return undefined;
    }
    if (config.trustIncoming) {
      const incoming = request.headers[config.header];
      const candidate = Array.isArray(incoming) ? incoming[0] : incoming;
      if (candidate !== undefined) {
        const value = candidate.trim();
        if (value.length > 0 && HEADER_VALUE.test(value)) {
          return value;
        }
      }
    }
    const generated = config.generate();
    if (typeof generated !== "string") {
      throw new TypeError("requestId.generate must return a string");
    }
    const value = generated.trim();
    if (value.length === 0 || !HEADER_VALUE.test(value)) {
      throw new TypeError(
        "requestId.generate must return a valid header value",
      );
    }
    return value;
  }

  #reportError(error: unknown): void {
    const onError = this.#onError;
    if (onError === undefined) {
      return;
    }
    try {
      onError(error);
    } catch {
      // User error handlers must not take down the server.
    }
  }
}

/** Create a TypeScript-only Keldstone server. */
export function createServer(options?: ServerOptions): Server {
  return new Server(options);
}

function normalizeTimeout(value: number | undefined): number {
  if (value === undefined) {
    return 30_000;
  }
  if (!Number.isInteger(value) || value <= 0 || value > 0xffff_ffff) {
    throw new RangeError(
      "requestTimeoutMs must be an integer greater than zero",
    );
  }
  return value;
}

function normalizeLimit(value: number | undefined): number {
  if (value === undefined) {
    return 1024;
  }
  if (!Number.isInteger(value) || value < 1 || value > 1024) {
    throw new RangeError("maxInFlight must be an integer from 1 to 1024");
  }
  return value;
}

function schemaOrUndefined(
  value: unknown,
  part: "params" | "query" | "body" | "headers" | "cookies",
  method: string,
  path: string,
): StandardSchemaV1 | undefined {
  if (value === undefined) {
    return undefined;
  }
  if (!isStandardSchema(value)) {
    throw new TypeError(
      `route ${method} ${path} ${part} must be a Standard Schema v1 validator`,
    );
  }
  return value;
}

class SyntheticRequest extends EventEmitter {
  readonly method: string;
  readonly url: string;
  readonly httpVersion: string;
  readonly headers: Record<string, string | string[]>;
  readonly rawHeaders: string[];
  readonly trailers: IncomingHeaders;
  readonly protocol?: string;
  readonly socket?: { readonly remoteAddress?: string; readonly remotePort?: number };
  readonly stream?: { readonly endAfterHeaders?: boolean };
  aborted = false;
  destroyed = false;
  readableEnded = false;
  readonly #body: Buffer;
  readonly #bodySource: AsyncIterable<Buffer> | undefined;
  #started = false;
  #ended = false;

  constructor(
    method: string,
    target: string,
    flatHeaders: readonly string[],
    body: Buffer | undefined,
    peer: string | undefined,
    bodySource?: AsyncIterable<Buffer>,
    trailers?: readonly string[],
    details?: { version?: string; peerPort?: number; protocol?: string },
  ) {
    super();
    if (flatHeaders.length % 2 !== 0) {
      throw new TypeError("native request headers must be name/value pairs");
    }
    this.method = method;
    this.url = target;
    this.#body = body ?? Buffer.alloc(0);
    this.#bodySource = bodySource;
    this.httpVersion = details?.version ?? "1.1";
    this.protocol = details?.protocol;
    this.socket =
      peer === undefined
        ? undefined
        : {
            remoteAddress: peer,
            ...(details?.peerPort === undefined
              ? {}
              : { remotePort: details.peerPort }),
          };
    this.stream =
      this.#body.length > 0 || bodySource !== undefined
        ? { endAfterHeaders: false }
        : undefined;
    const headers: Record<string, string | string[]> = {};
    const rawHeaders: string[] = [];
    for (let index = 0; index < flatHeaders.length; index += 2) {
      const name = flatHeaders[index];
      const value = flatHeaders[index + 1] ?? "";
      rawHeaders.push(name, value);
      const lower = name.toLowerCase();
      const existing = headers[lower];
      if (existing === undefined) {
        headers[lower] = value;
      } else if (Array.isArray(existing)) {
        existing.push(value);
      } else {
        headers[lower] = [existing, value];
      }
    }
    this.headers = headers;
    this.rawHeaders = rawHeaders;
    this.trailers = trailers === undefined ? {} : buildHeaders(trailers);
  }

  override on(
    eventName: string | symbol,
    listener: (...args: unknown[]) => void,
  ): this {
    const result = super.on(eventName, listener);
    this.#maybeStart();
    return result;
  }

  override once(
    eventName: string | symbol,
    listener: (...args: unknown[]) => void,
  ): this {
    const result = super.once(eventName, listener);
    this.#maybeStart();
    return result;
  }

  resume(): this {
    return this;
  }

  pause(): this {
    return this;
  }

  abort(): void {
    if (this.aborted) {
      return;
    }
    this.aborted = true;
    this.destroyed = true;
    this.emit("aborted");
  }

  #maybeStart(): void {
    if (this.#started) {
      return;
    }
    if (
      this.listenerCount("data") > 0 ||
      this.listenerCount("end") > 0
    ) {
      this.#started = true;
      if (this.#bodySource !== undefined) {
        void this.#pumpSource();
      } else {
        queueMicrotask(() => {
          this.#pump();
        });
      }
    }
  }

  async #pumpSource(): Promise<void> {
    try {
      for await (const chunk of this.#bodySource as AsyncIterable<Buffer>) {
        if (this.aborted || this.destroyed) {
          return;
        }
        this.emit("data", Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
      }
      if (this.aborted || this.destroyed || this.#ended) {
        return;
      }
      this.#ended = true;
      this.readableEnded = true;
      this.emit("end");
    } catch (error) {
      if (!this.aborted && !this.destroyed) {
        this.emit("error", error as Error);
      }
    }
  }

  #pump(): void {
    if (this.aborted || this.#ended) {
      return;
    }
    this.#ended = true;
    if (this.#body.length > 0) {
      this.emit("data", this.#body);
    }
    this.readableEnded = true;
    this.emit("end");
  }

  async *[Symbol.asyncIterator](): AsyncIterator<Buffer> {
    if (this.#started || this.#ended) {
      return;
    }
    this.#started = true;
    if (this.#bodySource !== undefined) {
      for await (const chunk of this.#bodySource) {
        if (this.aborted || this.destroyed) {
          return;
        }
        yield Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      }
    } else if (this.#body.length > 0) {
      yield this.#body;
    }
    this.#ended = true;
    this.readableEnded = true;
  }
}

class SyntheticResponse extends EventEmitter {
  writableEnded = false;
  destroyed = false;
  readonly #streaming:
    | { id: number; hooks: NonNullable<NativeTransportDispatcherOptions["streaming"]> }
    | undefined;
  #streamingStarted = false;
  #streamingPending: Buffer[] = [];
  #streamingEndPending = false;
  #flushScheduled = false;
  #status = 500;
  #headers: Record<string, string | string[]> = {};
  #trailers: Record<string, string | string[]> = {};
  readonly #chunks: Buffer[] = [];
  #settled:
    | {
        status: number;
        headers: Record<string, string | string[]>;
        trailers: Record<string, string | string[]>;
        body: Buffer;
        streaming?: boolean;
      }
    | undefined;
  readonly result: Promise<{
    status: number;
    headers: Record<string, string | string[]>;
    trailers: Record<string, string | string[]>;
    body: Buffer;
    streaming?: boolean;
  }>;
  readonly #resolve: (value: {
    status: number;
    headers: Record<string, string | string[]>;
    trailers: Record<string, string | string[]>;
    body: Buffer;
    streaming?: boolean;
  }) => void;

  constructor(
    streaming?:
      | { id: number; hooks: NonNullable<NativeTransportDispatcherOptions["streaming"]> }
      | undefined,
  ) {
    super();
    this.#streaming = streaming;
    let resolve!: (value: {
      status: number;
      headers: Record<string, string | string[]>;
      trailers: Record<string, string | string[]>;
      body: Buffer;
      streaming?: boolean;
    }) => void;
    this.result = new Promise((resolvePromise) => {
      resolve = resolvePromise;
    });
    this.#resolve = resolve;
  }

  snapshot():
    | {
        status: number;
        headers: Record<string, string | string[]>;
        trailers: Record<string, string | string[]>;
        body: Buffer;
        streaming?: boolean;
      }
    | undefined {
    return this.#settled;
  }

  addTrailers(headers: Record<string, string | string[]>): void {
    for (const [name, value] of Object.entries(headers)) {
      const values = Array.isArray(value) ? value : [value];
      for (const entry of values) {
        addValue(this.#trailers, name.toLowerCase(), String(entry));
      }
    }
  }

  #settle(streaming = false): void {
    if (this.#settled !== undefined) {
      return;
    }
    this.#settled = {
      status: this.#status,
      headers: this.#headers,
      trailers: { ...this.#trailers },
      body: streaming ? Buffer.alloc(0) : Buffer.concat(this.#chunks),
      ...(streaming ? { streaming: true } : {}),
    };
    this.#resolve(this.#settled);
  }

  writeHead(
    status: number,
    headers: Record<string, string | string[]>,
  ): this {
    this.#status = status;
    const copied: Record<string, string | string[]> = {};
    for (const [name, value] of Object.entries(headers)) {
      copied[name] = Array.isArray(value) ? [...value] : value;
    }
    this.#headers = copied;
    return this;
  }

  #streamStatus(result: boolean | number | void): "accepted" | "full" | "closed" {
    if (result === -1) {
      return "closed";
    }
    if (result === false || result === 0) {
      return "full";
    }
    return "accepted";
  }

  #scheduleFlush(): void {
    if (this.#flushScheduled) {
      return;
    }
    this.#flushScheduled = true;
    setImmediate(() => {
      this.#flushScheduled = false;
      this.#flushStreaming();
    });
  }

  #flushStreaming(): void {
    const streaming = this.#streaming;
    if (streaming === undefined || this.destroyed) {
      return;
    }
    while (this.#streamingPending.length > 0) {
      const chunk = this.#streamingPending[0];
      const status = this.#streamStatus(
        streaming.hooks.writeChunk(streaming.id, chunk),
      );
      if (status === "closed") {
        this.#streamClosed();
        return;
      }
      if (status === "full") {
        this.#scheduleFlush();
        return;
      }
      this.#streamingPending.shift();
    }
    if (this.#streamingEndPending) {
      this.#streamingEndPending = false;
      streaming.hooks.endStream(streaming.id);
      this.writableEnded = true;
      this.emit("close");
      return;
    }
    this.emit("drain");
  }

  #streamClosed(): void {
    this.#streamingPending.length = 0;
    this.#streamingEndPending = false;
    this.destroyed = true;
    this.writableEnded = true;
    this.emit("drain");
    this.emit("close");
  }

  write(chunk: Uint8Array | string): boolean {
    if (this.destroyed || this.writableEnded) {
      return false;
    }
    const buffer = Buffer.from(chunk);
    if (this.#streaming !== undefined) {
      if (!this.#streamingStarted) {
        this.#streamingStarted = true;
        this.#settle(true);
      }
      if (this.#streamingPending.length > 0) {
        this.#streamingPending.push(buffer);
        this.#scheduleFlush();
        return false;
      }
      const status = this.#streamStatus(
        this.#streaming.hooks.writeChunk(this.#streaming.id, buffer),
      );
      if (status === "accepted") {
        return true;
      }
      if (status === "closed") {
        this.#streamClosed();
        return true;
      }
      this.#streamingPending.push(buffer);
      this.#scheduleFlush();
      return false;
    }
    this.#chunks.push(buffer);
    return true;
  }

  end(body?: Buffer): this {
    if (this.writableEnded) {
      return this;
    }
    if (this.#streaming !== undefined && this.#streamingStarted) {
      if (body !== undefined && body.length > 0) {
        this.#streamingPending.push(body);
      }
      if (this.#streamingPending.length > 0) {
        this.#streamingEndPending = true;
        this.writableEnded = true;
        this.#scheduleFlush();
        return this;
      }
      this.#streaming.hooks.endStream(this.#streaming.id);
      this.writableEnded = true;
      this.emit("close");
      return this;
    }
    if (body !== undefined) {
      this.#chunks.push(body);
    }
    this.writableEnded = true;
    this.#settle();
    this.emit("close");
    return this;
  }

  destroy(): this {
    if (this.destroyed) {
      return this;
    }
    this.destroyed = true;
    this.#streamingPending.length = 0;
    this.#streamingEndPending = false;
    if (this.#streaming !== undefined && this.#streamingStarted) {
      this.#streaming.hooks.abortStream?.(this.#streaming.id);
      this.writableEnded = true;
    } else if (!this.writableEnded) {
      this.writableEnded = true;
      this.#settle();
    }
    this.emit("close");
    return this;
  }
}

class BodyTooLargeError extends Error {}

async function readMiddlewareBody(
  state: RequestState,
  request: AdapterRequest,
): Promise<Buffer | undefined> {
  if (state.bodyRead) {
    return state.bufferedBody;
  }
  if (!requestHasBody(request)) {
    state.bodyRead = true;
    return undefined;
  }
  const body = await readRequestBody(request, state.bodyLimitBytes);
  state.bodyRead = true;
  state.bufferedBody = body;
  return body;
}

function createDecodedRequest(
  request: AdapterRequest,
  encoding: CompressionEncoding,
  maxBodyBytes: number,
): AdapterRequest {
  const decoded = new PassThrough();
  decoded.on("error", () => undefined);
  let started = false;
  const start = (): void => {
    if (started) {
      return;
    }
    started = true;
    void (async () => {
      try {
        for await (const chunk of decompressRequestBodyStream(
          request as unknown as AsyncIterable<Buffer>,
          encoding,
          maxBodyBytes,
        )) {
          if (!decoded.write(chunk)) {
            await new Promise<void>((resolve) => {
              decoded.once("drain", resolve);
            });
          }
        }
        decoded.end();
      } catch (error) {
        decoded.destroy(
          error instanceof Error ? error : new Error(String(error)),
        );
      }
    })();
  };
  let proxy: AdapterRequest;
  proxy = new Proxy(request, {
    get(target, property) {
      if (property === Symbol.asyncIterator) {
        return () => {
          start();
          return decoded[Symbol.asyncIterator]();
        };
      }
      if (property === "readableEnded") {
        return decoded.readableEnded;
      }
      if (property === "on") {
        return (event: string, listener: (...args: unknown[]) => void) => {
          if (event === "data") {
            start();
            decoded.on("data", listener as (chunk: Buffer) => void);
          } else if (event === "end") {
            decoded.on("end", listener as () => void);
          } else if (event === "error") {
            decoded.on("error", listener as (error: Error) => void);
            target.on("error", listener as (error: Error) => void);
          } else if (event === "aborted") {
            (target as unknown as EventEmitter).on(
              "aborted",
              listener as (...args: any[]) => void,
            );
          } else {
            (target as unknown as EventEmitter).on(
              event,
              listener as (...args: any[]) => void,
            );
          }
          return proxy;
        };
      }
      if (property === "once") {
        return (event: string, listener: (...args: unknown[]) => void) => {
          if (event === "data") {
            start();
            decoded.once("data", listener as (chunk: Buffer) => void);
          } else if (event === "end") {
            decoded.once("end", listener as () => void);
          } else if (event === "error") {
            decoded.once("error", listener as (error: Error) => void);
            target.once("error", listener as (error: Error) => void);
          } else if (event === "aborted") {
            (target as unknown as EventEmitter).once(
              "aborted",
              listener as (...args: any[]) => void,
            );
          } else {
            (target as unknown as EventEmitter).once(
              event,
              listener as (...args: any[]) => void,
            );
          }
          return proxy;
        };
      }
      if (property === "off") {
        return (event: string, listener: (...args: unknown[]) => void) => {
          if (event === "data" || event === "end") {
            decoded.off(event, listener as never);
          } else if (event === "error") {
            decoded.off(event, listener as never);
            target.off(event, listener as never);
          } else if (event === "aborted") {
            target.off(event, listener as never);
          } else {
            target.off(event as never, listener as never);
          }
          return proxy;
        };
      }
      if (property === "pause") {
        return () => {
          decoded.pause();
          target.pause();
          return proxy;
        };
      }
      if (property === "resume") {
        return () => {
          decoded.resume();
          target.resume();
          return proxy;
        };
      }
      const value = Reflect.get(target, property, target) as unknown;
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
  return proxy;
}

function requestHasBody(request: AdapterRequest): boolean {
  if (request.headers["transfer-encoding"] !== undefined) {
    return true;
  }
  const length = request.headers["content-length"];
  if (length !== undefined) {
    const parsed = Number(length);
    if (Number.isFinite(parsed) && parsed > 0) {
      return true;
    }
  }
  return request.stream?.endAfterHeaders === false;
}

function readRequestBody(
  request: AdapterRequest,
  limit: number,
): Promise<Buffer | undefined> {
  return new Promise((resolve, reject) => {
    const lengthHeader = request.headers["content-length"];
    if (lengthHeader !== undefined) {
      const length = Number(lengthHeader);
      if (Number.isFinite(length) && length > limit) {
        reject(new BodyTooLargeError());
        return;
      }
    }
    const chunks: Buffer[] = [];
    let total = 0;
    let settled = false;
    const cleanup = () => {
      request.off("data", onData);
      request.off("end", onEnd);
      request.off("error", onError);
      request.off("aborted", onAborted);
    };
    const settle = (action: () => void) => {
      if (settled) {
        return;
      }
      settled = true;
      cleanup();
      action();
    };
    const onData = (chunk: Buffer) => {
      total += chunk.length;
      if (total > limit) {
        request.pause();
        settle(() => reject(new BodyTooLargeError()));
        return;
      }
      chunks.push(chunk);
    };
    const onEnd = () => {
      settle(() => {
        resolve(
          total === 0
            ? undefined
            : chunks.length === 1
              ? chunks[0]
              : Buffer.concat(chunks, total),
        );
      });
    };
    const onError = (error: Error) => {
      settle(() => reject(error));
    };
    const onAborted = () => {
      settle(() => reject(new Error("request aborted")));
    };
    request.on("data", onData);
    request.once("end", onEnd);
    request.once("error", onError);
    request.once("aborted", onAborted);
  });
}

function buildCookies(request: AdapterRequest): RawCookies {
  const header = request.headers["cookie"];
  const value = Array.isArray(header) ? header.join("; ") : header;
  if (value === undefined || value.length === 0) {
    return {};
  }
  const parsed = parseCookie(value);
  const cookies = Object.create(null) as RawCookies;
  for (const [name, cookie] of Object.entries(parsed)) {
    if (cookie !== undefined) {
      cookies[name] = cookie;
    }
  }
  return cookies;
}

function buildRequestTrailers(
  trailers: IncomingHttpHeaders | undefined,
): IncomingHeaders {
  if (trailers === undefined) {
    return EMPTY_HEADERS;
  }
  const headers: Record<string, string | string[]> = {};
  for (const [name, raw] of Object.entries(trailers)) {
    if (raw === undefined) {
      continue;
    }
    const values = Array.isArray(raw) ? raw : [raw];
    for (const value of values) {
      addValue(headers, name.toLowerCase(), String(value));
    }
  }
  return headers;
}

function headerEntriesToRecord(
  entries: readonly { name: string; value: string }[],
): Record<string, string | string[]> {
  const headers: Record<string, string | string[]> = {};
  for (const entry of entries) {
    addValue(headers, entry.name.toLowerCase(), entry.value);
  }
  return headers;
}

function buildHeaders(rawHeaders: readonly string[]): IncomingHeaders {
  if (rawHeaders.length === 0) {
    return EMPTY_HEADERS;
  }
  const headers: Record<string, string | string[]> = {};
  for (let index = 0; index + 1 < rawHeaders.length; index += 2) {
    const name = rawHeaders[index];
    if (name.startsWith(":")) {
      continue;
    }
    addValue(
      headers,
      name.toLowerCase(),
      rawHeaders[index + 1],
    );
  }
  return headers;
}

const HTTP2_FORBIDDEN_RESPONSE_HEADERS = new Set([
  "connection",
  "keep-alive",
  "proxy-connection",
  "transfer-encoding",
  "upgrade",
  "te",
  "trailer",
  "http2-settings",
]);

function filterHttp2ResponseHeaders(
  headers: Record<string, string | string[]>,
): Record<string, string | string[]> {
  const filtered = { ...headers };
  for (const name of HTTP2_FORBIDDEN_RESPONSE_HEADERS) {
    delete filtered[name];
  }
  return filtered;
}

function mediaTypeEssence(contentType: string | undefined): string {
  return contentType?.split(";", 1)[0].trim().toLowerCase() ?? "";
}

function isMultipartFormData(contentType: string | undefined): boolean {
  return mediaTypeEssence(contentType) === "multipart/form-data";
}

function containsJsonSubtype(contentType: string | undefined): boolean {
  if (contentType === undefined) {
    return false;
  }
  const mediaType = mediaTypeEssence(contentType);
  if (mediaType === "application/json") {
    return true;
  }
  const slash = mediaType.indexOf("/");
  return slash !== -1 && mediaType.slice(slash + 1).endsWith("+json");
}

function isXmlMediaType(contentType: string | undefined): boolean {
  if (contentType === undefined) {
    return false;
  }
  const mediaType = mediaTypeEssence(contentType);
  if (mediaType === "application/xml" || mediaType === "text/xml") {
    return true;
  }
  const slash = mediaType.indexOf("/");
  return slash !== -1 && mediaType.slice(slash + 1).endsWith("+xml");
}

function isYamlMediaType(contentType: string | undefined): boolean {
  const mediaType = mediaTypeEssence(contentType);
  return (
    mediaType === "application/yaml" ||
    mediaType === "text/yaml" ||
    mediaType === "application/x-yaml"
  );
}

function isMessagePackMediaType(contentType: string | undefined): boolean {
  const mediaType = mediaTypeEssence(contentType);
  return mediaType === "application/msgpack" || mediaType === "application/x-msgpack";
}

function bodyFormatProblem(message: string): ParsedBody {
  return {
    error: validationProblem([
      {
        pointer: "#/body",
        code: "invalid_body",
        message,
      },
    ]),
  };
}

function parseBody(
  body: Buffer | undefined,
  contentType: string | undefined,
): ParsedBody {
  if (body === undefined || body.length === 0) {
    return { value: undefined };
  }
  if (mediaTypeEssence(contentType) === "application/x-www-form-urlencoded") {
    if (!isUtf8(body)) {
      return {
        error: validationProblem([
          {
            pointer: "#/body",
            code: "invalid_encoding",
            message: "request body is not valid UTF-8 form data",
          },
        ]),
      };
    }
    const parsed = parseQuery(body.toString("utf8"));
    if (parsed.issue !== undefined) {
      return {
        error: validationProblem([
          {
            pointer: "#/body",
            code: parsed.issue.code,
            message: parsed.issue.message,
          },
        ]),
      };
    }
    return { value: parsed.query };
  }
  if (isXmlMediaType(contentType)) {
    if (!isUtf8(body)) {
      return bodyFormatProblem("XML body is not valid UTF-8");
    }
    const text = body.toString("utf8").replace(/^\uFEFF/, "");
    const lower = text.toLowerCase();
    if (lower.includes("<!doctype") || lower.includes("<!entity")) {
      return bodyFormatProblem("XML DTD and entity declarations are not allowed");
    }
    try {
      const parsed = new XMLParser({
        ignoreAttributes: false,
        attributeNamePrefix: "@_",
        textNodeName: "#text",
        parseTagValue: true,
        parseAttributeValue: true,
        trimValues: true,
        processEntities: false,
      }).parse(text) as Record<string, unknown>;
      const keys = Object.keys(parsed);
      return {
        value: keys.length === 1 ? parsed[keys[0]] : parsed,
      };
    } catch (error) {
      return bodyFormatProblem(
        `request body is not valid XML${error instanceof Error ? `: ${error.message}` : ""}`,
      );
    }
  }
  if (isYamlMediaType(contentType)) {
    if (!isUtf8(body)) {
      return bodyFormatProblem("YAML body is not valid UTF-8");
    }
    try {
      return {
        value: parseYaml(body.toString("utf8").replace(/^\uFEFF/, "")),
      };
    } catch (error) {
      return bodyFormatProblem(
        `request body is not valid YAML${error instanceof Error ? `: ${error.message}` : ""}`,
      );
    }
  }
  if (isMessagePackMediaType(contentType)) {
    try {
      return { value: decodeMessagePack(body) };
    } catch (error) {
      return bodyFormatProblem(
        `request body is not valid MessagePack${error instanceof Error ? `: ${error.message}` : ""}`,
      );
    }
  }
  if (!containsJsonSubtype(contentType)) {
    return { value: body };
  }
  if (!isUtf8(body)) {
    return {
      error: validationProblem([
        {
          pointer: "#/body",
          code: "invalid_json",
          message: "request body is not valid UTF-8 JSON",
        },
      ]),
    };
  }
  try {
    return { value: JSON.parse(body.toString("utf8")) };
  } catch {
    return {
      error: validationProblem([
        {
          pointer: "#/body",
          code: "invalid_json",
          message: "request body is not valid JSON",
        },
      ]),
    };
  }
}

class RequestContext
  implements RouteContext<unknown, unknown, unknown, unknown, unknown>
{
  readonly method: string;
  readonly path: string;
  readonly routeTemplate?: string;
  readonly body: unknown;
  readonly files: RawMultipartFiles;
  #params: unknown;
  #paramsReady: boolean;
  #query: unknown;
  #queryReady: boolean;
  readonly #state: RequestState;
  readonly #request: AdapterRequest;
  readonly #headersValue: unknown;
  readonly #headersValidated: boolean;
  readonly #cookiesValue: unknown;
  readonly #cookiesValidated: boolean;
  #headers: IncomingHeaders | undefined;
  #cookies: RawCookies | undefined;

  constructor(
    state: RequestState,
    method: string,
    path: string,
    params: unknown,
    paramsReady: boolean,
    query: unknown,
    queryReady: boolean,
    body: unknown,
    request: AdapterRequest,
    headersValue?: unknown,
    headersValidated = false,
    cookiesValue?: unknown,
    cookiesValidated = false,
    files: RawMultipartFiles = EMPTY_FILES,
    routeTemplate?: string,
  ) {
    this.#state = state;
    this.#request = request;
    this.method = method;
    this.path = path;
    this.routeTemplate = routeTemplate;
    this.#params = params;
    this.#paramsReady = paramsReady;
    this.#query = query;
    this.#queryReady = queryReady;
    this.body = body;
    this.#headersValue = headersValue;
    this.#headersValidated = headersValidated;
    this.#cookiesValue = cookiesValue;
    this.#cookiesValidated = cookiesValidated;
    this.files = files;
  }

  get params(): unknown {
    if (!this.#paramsReady) {
      this.#params = {};
      this.#paramsReady = true;
    }
    return this.#params;
  }

  get query(): unknown {
    if (!this.#queryReady) {
      this.#query = {};
      this.#queryReady = true;
    }
    return this.#query;
  }

  get headers(): unknown {
    if (this.#headersValidated) {
      return this.#headersValue;
    }
    if (this.#headers === undefined) {
      this.#headers = requestHeaders(this.#state, this.#request);
    }
    return this.#headers;
  }

  get cookies(): unknown {
    if (this.#cookiesValidated) {
      return this.#cookiesValue;
    }
    if (this.#cookies === undefined) {
      this.#cookies = buildCookies(this.#request);
    }
    return this.#cookies;
  }

  get locals(): RequestLocals {
    return this.#state.locals;
  }

  get requestId(): string | undefined {
    return this.#state.requestId;
  }

  get scheme(): RequestScheme {
    return this.#state.scheme;
  }

  get clientIp(): string | undefined {
    return this.#state.clientIp;
  }

  get peerIp(): string | undefined {
    return this.#state.peerIp;
  }

  get cookieJar(): CookieJar | undefined {
    return this.#state.cookieJar;
  }

  get session(): Session | undefined {
    return this.#state.session;
  }

  get csrfToken(): string | undefined {
    return this.#state.csrfToken;
  }

  get flash(): FlashMessages | undefined {
    return this.#state.flash;
  }

  get cancellation(): CancellationToken | undefined {
    return this.#state.cancellation;
  }

  get auth(): AuthExtractor {
    return requestAuth(this.#state, this.#request);
  }

  get principal(): import("./auth.js").Principal | undefined {
    return this.#state.principal;
  }

  set principal(value: import("./auth.js").Principal | undefined) {
    this.#state.principal = value;
  }

  get accepted(): Accepted {
    return requestAccepted(this.#state, this.#request);
  }

  get signal(): AbortSignal {
    return requestSignal(this.#state, this.#request);
  }
}

class MiddlewareRequestContext implements MiddlewareContext {
  readonly method: string;
  readonly path: string;
  readonly rawUrl: string;
  readonly #state: RequestState;
  readonly #request: AdapterRequest;
  #headers: IncomingHeaders | undefined;
  #cookies: RawCookies | undefined;

  constructor(
    state: RequestState,
    request: AdapterRequest,
    method: string,
    path: string,
  ) {
    this.#state = state;
    this.#request = request;
    this.method = method;
    this.path = path;
    this.rawUrl = request.url ?? "";
  }

  get headers(): IncomingHeaders {
    return requestHeaders(this.#state, this.#request);
  }

  get cookies(): RawCookies {
    if (this.#cookies === undefined) {
      this.#cookies = buildCookies(this.#request);
    }
    return this.#cookies;
  }

  get hasBody(): boolean {
    return this.#state.hasBody;
  }

  get bodyStreaming(): boolean {
    return this.#state.bodyStreaming;
  }

  readBody(): Promise<Buffer | undefined> {
    return readMiddlewareBody(this.#state, this.#request);
  }

  get locals(): RequestLocals {
    return this.#state.locals;
  }

  get requestId(): string | undefined {
    return this.#state.requestId;
  }

  get scheme(): RequestScheme {
    return this.#state.scheme;
  }

  get clientIp(): string | undefined {
    return this.#state.clientIp;
  }

  get peerIp(): string | undefined {
    return this.#state.peerIp;
  }

  get cookieJar(): CookieJar | undefined {
    return this.#state.cookieJar;
  }

  get session(): Session | undefined {
    return this.#state.session;
  }

  get csrfToken(): string | undefined {
    return this.#state.csrfToken;
  }

  get flash(): FlashMessages | undefined {
    return this.#state.flash;
  }

  get cancellation(): CancellationToken | undefined {
    return this.#state.cancellation;
  }

  get auth(): AuthExtractor {
    return requestAuth(this.#state, this.#request);
  }

  get principal(): import("./auth.js").Principal | undefined {
    return this.#state.principal;
  }

  set principal(value: import("./auth.js").Principal | undefined) {
    this.#state.principal = value;
  }

  get accepted(): Accepted {
    return requestAccepted(this.#state, this.#request);
  }

  get signal(): AbortSignal {
    return requestSignal(this.#state, this.#request);
  }
}

class RawRequestContext implements RawContext {
  readonly method: string;
  readonly path: string;
  readonly version: string;
  readonly target: string;
  readonly peerPort?: number;
  readonly protocol?: string;
  readonly params: RawParams;
  readonly query: RawQuery;
  readonly rawQuery?: string;
  readonly body: Buffer | undefined;
  readonly bodyStream?: RequestBody;
  readonly allowed?: readonly string[];
  readonly #state: RequestState;
  readonly #request: AdapterRequest;
  #headers: IncomingHeaders | undefined;
  #trailers: IncomingHeaders | undefined;

  constructor(
    state: RequestState,
    request: AdapterRequest,
    method: string,
    path: string,
    rawQuery: string | undefined,
    params: RawParams,
    query: RawQuery,
    body: Buffer | undefined,
    bodyStream: RequestBody | undefined,
    allowed: readonly string[] | undefined,
  ) {
    this.#state = state;
    this.#request = request;
    this.method = method;
    this.path = path;
    this.version = request.httpVersion ?? "1.1";
    this.target = request.url ?? "";
    this.peerPort = request.socket?.remotePort;
    this.protocol = request.protocol;
    this.params = params;
    this.query = query;
    this.rawQuery = rawQuery;
    this.body = body;
    this.bodyStream = bodyStream;
    this.allowed = allowed;
  }

  get headers(): IncomingHeaders {
    return requestHeaders(this.#state, this.#request);
  }

  get trailers(): IncomingHeaders {
    if (this.#trailers === undefined) {
      this.#trailers = buildRequestTrailers(this.#request.trailers);
    }
    return this.#trailers;
  }

  get locals(): RequestLocals {
    return this.#state.locals;
  }

  get requestId(): string | undefined {
    return this.#state.requestId;
  }

  get scheme(): RequestScheme {
    return this.#state.scheme;
  }

  get clientIp(): string | undefined {
    return this.#state.clientIp;
  }

  get peerIp(): string | undefined {
    return this.#state.peerIp;
  }

  get cookieJar(): CookieJar | undefined {
    return this.#state.cookieJar;
  }

  get session(): Session | undefined {
    return this.#state.session;
  }

  get csrfToken(): string | undefined {
    return this.#state.csrfToken;
  }

  get flash(): FlashMessages | undefined {
    return this.#state.flash;
  }

  get cancellation(): CancellationToken | undefined {
    return this.#state.cancellation;
  }

  get auth(): AuthExtractor {
    return requestAuth(this.#state, this.#request);
  }

  get principal(): import("./auth.js").Principal | undefined {
    return this.#state.principal;
  }

  set principal(value: import("./auth.js").Principal | undefined) {
    this.#state.principal = value;
  }

  get accepted(): Accepted {
    return requestAccepted(this.#state, this.#request);
  }

  get signal(): AbortSignal {
    return requestSignal(this.#state, this.#request);
  }
}

function cancelStream(
  stream: AsyncIterable<unknown> | undefined,
): void {
  if (stream === undefined) {
    return;
  }
  const iterator = stream[Symbol.asyncIterator]();
  void iterator.return?.();
  const destroy = (stream as { destroy?: () => void }).destroy;
  if (typeof destroy === "function") {
    destroy.call(stream);
  }
}

function waitForDrain(response: AdapterResponse): Promise<void> {
  if (response.destroyed || response.writableEnded) {
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    const finish = () => {
      response.off("drain", finish);
      response.off("close", finish);
      resolve();
    };
    response.once("drain", finish);
    response.once("close", finish);
  });
}

async function removeTempDirectory(path: string): Promise<void> {
  await rm(path, { recursive: true, force: true }).catch(() => {});
}

function buildRequestHeaders(
  request: AdapterRequest,
  decoded: boolean,
): IncomingHeaders {
  const headers = buildHeaders(request.rawHeaders);
  if (!decoded) {
    return headers;
  }
  const filtered: Record<string, string | readonly string[]> = {};
  for (const [name, value] of Object.entries(headers)) {
    if (name === "content-encoding" || name === "content-length") {
      continue;
    }
    filtered[name] = value;
  }
  return filtered;
}

function requestHeaders(
  state: RequestState,
  request: AdapterRequest,
): IncomingHeaders {
  if (state.requestHeaders === undefined) {
    state.requestHeaders = buildRequestHeaders(
      request,
      state.decodedRequest,
    );
  }
  return state.requestHeaders;
}

function requestAuth(
  state: RequestState,
  request: AdapterRequest,
): AuthExtractor {
  if (state.auth === undefined) {
    const target = parseTarget(request.url ?? "");
    let query: RawQuery = {};
    if (target?.query !== undefined && target.query.length > 0) {
      query = parseQuery(target.query).query;
    }
    state.auth = new AuthExtractor({
      headers: requestHeaders(state, request),
      query,
      cookies: buildCookies(request),
    });
  }
  return state.auth;
}

function requestAccepted(
  state: RequestState,
  request: AdapterRequest,
): Accepted {
  if (state.accepted === undefined) {
    state.accepted = Accepted.fromHeaders(
      buildHeaders(request.rawHeaders),
    );
  }
  return state.accepted;
}

function appendVaryHeader(response: RouteResponse): RouteResponse {
  const parts = responseParts(response);
  const existing = parts.headers
    .filter((header) => header.name.toLowerCase() === "vary")
    .flatMap((header) => header.value.split(","))
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
  if (
    existing.includes("*") ||
    existing.some((value) => value.toLowerCase() === "accept")
  ) {
    return response;
  }
  return withResponseHeaders(response, {
    vary: existing.length === 0 ? "Accept" : `${existing.join(", ")}, Accept`,
  });
}

function appendVaryAccept(
  headers: Record<string, string | string[]>,
): void {
  const current = headers.vary;
  const values = (Array.isArray(current) ? current : current === undefined ? [] : [current])
    .flatMap((value) => value.split(","))
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
  if (
    values.includes("*") ||
    values.some((value) => value.toLowerCase() === "accept")
  ) {
    return;
  }
  if (current === undefined) {
    headers.vary = "Accept";
  } else {
    headers.vary = `${Array.isArray(current) ? current.join(", ") : current}, Accept`;
  }
}

function rawHeaderValues(
  rawHeaders: readonly string[],
  name: string,
): string[] {
  const lower = name.toLowerCase();
  const values: string[] = [];
  for (let index = 0; index + 1 < rawHeaders.length; index += 2) {
    if (rawHeaders[index]?.toLowerCase() === lower) {
      values.push(rawHeaders[index + 1] ?? "");
    }
  }
  return values;
}

function headerContainsToken(
  rawHeaders: readonly string[],
  name: string,
  token: string,
): boolean {
  const expected = token.toLowerCase();
  return rawHeaderValues(rawHeaders, name).some((value) =>
    value
      .split(",")
      .some((part) => part.trim().toLowerCase() === expected),
  );
}

function makeWebSocketUpgradeRequest(
  request: AdapterRequest,
): AdapterRequest {
  return {
    ...request,
    method: "GET",
    httpVersion: "1.1",
    headers: {
      ...request.headers,
      connection: "Upgrade",
      upgrade: "websocket",
      "sec-websocket-key": Buffer.alloc(16, 1).toString("base64"),
    },
  } as AdapterRequest;
}

function validWebSocketKey(value: string): boolean {
  const key = value.trim();
  if (!/^[A-Za-z0-9+/]{22}==$/.test(key)) {
    return false;
  }
  return Buffer.from(key, "base64").length === 16;
}

function rejectUpgrade(socket: Duplex, response: RouteResponse): void {
  if (!socket.writable) {
    socket.destroy();
    return;
  }
  try {
    const parts = responseParts(response);
    const reason = STATUS_CODES[parts.status] ?? "";
    let head = `HTTP/1.1 ${parts.status} ${reason}\r\n`;
    for (const [name, value] of Object.entries(parts.writeHeaders)) {
      if (Array.isArray(value)) {
        for (const entry of value) {
          head += `${name}: ${entry}\r\n`;
        }
      } else {
        head += `${name}: ${value}\r\n`;
      }
    }
    head += "Connection: close\r\n\r\n";
    socket.on("error", () => socket.destroy());
    socket.write(head);
    if (parts.body !== undefined) {
      socket.write(parts.body);
    }
    socket.end();
  } catch {
    socket.destroy();
  }
}

function requestSignal(
  state: RequestState,
  request: AdapterRequest,
): AbortSignal {
  if (state.controller === undefined) {
    state.controller = new AbortController();
    if (state.aborted || request.aborted || state.response.destroyed) {
      state.aborted = true;
      state.controller.abort();
    } else {
      const onAbort = () => {
        if (state.finished) {
          return;
        }
        state.aborted = true;
        state.controller?.abort();
      };
      request.once("aborted", onAbort);
      state.response.once("close", onAbort);
    }
  }
  return state.controller.signal;
}

async function runMiddlewareChain(
  middleware: readonly Middleware[],
  context: MiddlewareContext,
  final: () => Promise<RouteResponse>,
): Promise<RouteResponse> {
  let index = -1;
  const dispatch = async (position: number): Promise<RouteResponse> => {
    if (position <= index) {
      throw new Error("next() called multiple times");
    }
    index = position;
    if (position === middleware.length) {
      return final();
    }
    const result = await middleware[position](
      context,
      () => dispatch(position + 1),
    );
    return toRouteResponse(result);
  };
  return dispatch(0);
}

interface NormalizedRawRouteOptions {
  streamRequestBodies: boolean;
  bodyLimitBytes?: number;
  produces: MediaType[];
  consumes: MediaType[];
}

const EMPTY_RAW_ROUTE_OPTIONS: NormalizedRawRouteOptions = {
  streamRequestBodies: false,
  produces: [],
  consumes: [],
};

function rawRouteOptions(
  value: RawRouteOptions | undefined,
): NormalizedRawRouteOptions {
  if (value === undefined) {
    return EMPTY_RAW_ROUTE_OPTIONS;
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new TypeError("raw route options must be an object");
  }
  if (
    value.streamRequestBodies !== undefined &&
    typeof value.streamRequestBodies !== "boolean"
  ) {
    throw new TypeError(
      "raw route streamRequestBodies must be a boolean",
    );
  }
  return {
    streamRequestBodies: value.streamRequestBodies ?? false,
    bodyLimitBytes: routeBodyLimit(value.bodyLimitBytes),
    produces: parseRouteMediaTypes(value.produces, "produces"),
    consumes: parseRouteMediaTypes(value.consumes, "consumes"),
  };
}

function routeBodyLimit(value: unknown): number | undefined {
  if (value === undefined) {
    return undefined;
  }
  if (
    typeof value !== "number" ||
    !Number.isSafeInteger(value) ||
    value < 1
  ) {
    throw new RangeError("route bodyLimitBytes must be a positive safe integer");
  }
  return value;
}

function normalizeBodyLimit(value: number | undefined): number {
  if (value === undefined) {
    return DEFAULT_BODY_LIMIT_BYTES;
  }
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new RangeError("bodyLimitBytes must be a positive safe integer");
  }
  return value;
}

function normalizeRequestId(
  value: boolean | RequestIdOptions | undefined,
): NormalizedRequestId | undefined {
  if (value === undefined || value === false) {
    return undefined;
  }
  if (
    value !== true &&
    (typeof value !== "object" || value === null || Array.isArray(value))
  ) {
    throw new TypeError("requestId must be a boolean or options object");
  }
  const options = value === true ? {} : value;
  const header = options.header ?? DEFAULT_REQUEST_ID_HEADER;
  if (
    typeof header !== "string" ||
    !METHOD_TOKEN.test(header) ||
    RESERVED_RESPONSE_HEADERS.has(header.toLowerCase())
  ) {
    throw new TypeError("requestId.header must be a valid non-reserved header name");
  }
  if (
    options.trustIncoming !== undefined &&
    typeof options.trustIncoming !== "boolean"
  ) {
    throw new TypeError("requestId.trustIncoming must be a boolean");
  }
  if (
    options.generate !== undefined &&
    typeof options.generate !== "function"
  ) {
    throw new TypeError("requestId.generate must be a function");
  }
  return {
    header: header.toLowerCase(),
    trustIncoming: options.trustIncoming ?? false,
    generate: options.generate ?? randomUUID,
  };
}

function middlewareList(
  value: unknown,
  method: string,
  path: string,
): readonly Middleware[] {
  if (value === undefined) {
    return [];
  }
  if (!Array.isArray(value) || value.some((item) => typeof item !== "function")) {
    throw new TypeError(
      `route ${method} ${path} middleware must be an array of functions`,
    );
  }
  return [...value] as Middleware[];
}

function guardList(
  value: unknown,
  method: string,
  path: string,
): readonly RouteGuard[] {
  if (value === undefined) {
    return [];
  }
  if (!Array.isArray(value) || value.some((item) => typeof item !== "function")) {
    throw new TypeError(
      `route ${method} ${path} guards must be an array of functions`,
    );
  }
  return [...value] as RouteGuard[];
}

function validateGroupPrefix(prefix: string): string {
  if (typeof prefix !== "string") {
    throw new TypeError("group prefix must be a string");
  }
  if (prefix.length === 0 || !prefix.startsWith("/")) {
    throw new Error("group prefix must start with `/`");
  }
  if (prefix.length > 1 && prefix.endsWith("/")) {
    throw new Error(
      "group prefix must not end with `/` unless it is exactly `/`",
    );
  }
  if (prefix.includes("{*")) {
    throw new Error("group prefixes cannot contain catch-all parameters");
  }
  try {
    parsePattern(prefix);
  } catch (error) {
    if (error instanceof RoutePatternError) {
      throw new Error(
        `invalid group prefix ${JSON.stringify(prefix)}: ${error.message}`,
      );
    }
    throw error;
  }
  return prefix;
}

function staticRoutePaths(
  prefix: string,
  parameter: string,
): [string, string] {
  if (prefix === "/") {
    return ["/", `/{*${parameter}}`];
  }
  return [prefix, `${prefix}/{*${parameter}}`];
}

function joinGroupPrefix(parent: string, child: string): string {
  const childPrefix = validateGroupPrefix(child);
  if (childPrefix === "/") {
    return parent;
  }
  if (parent === "/") {
    return childPrefix;
  }
  return `${parent}${childPrefix}`;
}

function joinRoutePath(prefix: string, path: string): string {
  return prefix === "/" ? path : `${prefix}${path}`;
}

type RegisterGroupWebSocket = (
  path: string,
  handler: WebSocketHandler,
  options?: WebSocketOptions,
  middleware?: readonly Middleware[],
) => void;

type RegisterGroupRoute = (
  method: string,
  path: string,
  target: unknown,
  middleware: readonly Middleware[],
  raw: boolean,
  rawOptions: NormalizedRawRouteOptions | undefined,
) => void;

/** A route group with a shared prefix and middleware chain. */
export class RouteGroup {
  readonly #register: RegisterGroupRoute;
  readonly #registerWebSocket: RegisterGroupWebSocket;
  readonly #prefix: string;
  readonly #assertOpen: () => void;
  #middleware: readonly Middleware[];

  constructor(
    register: RegisterGroupRoute,
    registerWebSocket: RegisterGroupWebSocket,
    prefix: string,
    middleware: readonly Middleware[],
    assertOpen: () => void,
  ) {
    this.#register = register;
    this.#registerWebSocket = registerWebSocket;
    this.#prefix = prefix;
    this.#middleware = middleware;
    this.#assertOpen = assertOpen;
  }

  /** Add middleware for routes subsequently registered in this group. */
  use(middleware: Middleware): this {
    this.#assertOpen();
    if (typeof middleware !== "function") {
      throw new TypeError("middleware must be a function");
    }
    this.#middleware = [...this.#middleware, middleware];
    return this;
  }

  /** Create a nested group under this group's prefix. */
  group(prefix: string, configure: (group: RouteGroup) => void): this {
    this.#assertOpen();
    if (typeof configure !== "function") {
      throw new TypeError("group configure callback must be a function");
    }
    const child = new RouteGroup(
      this.#register,
      this.#registerWebSocket,
      joinGroupPrefix(this.#prefix, prefix),
      [...this.#middleware],
      this.#assertOpen,
    );
    configure(child);
    return this;
  }

  get<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    this.#registerRoute("GET", path, target);
    return this;
  }

  post<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    this.#registerRoute("POST", path, target);
    return this;
  }

  put<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    this.#registerRoute("PUT", path, target);
    return this;
  }

  patch<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    this.#registerRoute("PATCH", path, target);
    return this;
  }

  delete<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    this.#registerRoute("DELETE", path, target);
    return this;
  }

  head<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    this.#registerRoute("HEAD", path, target);
    return this;
  }

  options<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    this.#registerRoute("OPTIONS", path, target);
    return this;
  }

  route<
    ParamsSchema extends StandardSchemaV1 | undefined = undefined,
    QuerySchema extends StandardSchemaV1 | undefined = undefined,
    BodySchema extends StandardSchemaV1 | undefined = undefined,
    HeadersSchema extends StandardSchemaV1 | undefined = undefined,
    CookiesSchema extends StandardSchemaV1 | undefined = undefined,
  >(
    method: string,
    path: string,
    target: RouteOptions<ParamsSchema, QuerySchema, BodySchema, HeadersSchema, CookiesSchema> | Handler,
  ): this {
    if (typeof method !== "string" || !METHOD_TOKEN.test(method)) {
      throw new TypeError(`invalid HTTP method ${JSON.stringify(method)}`);
    }
    this.#registerRoute(method.toUpperCase(), path, target);
    return this;
  }

  /** Register a raw route inside this group. */
  raw(
    method: string,
    path: string,
    handler: RawHandler,
    options?: RawRouteOptions,
  ): this {
    this.#assertOpen();
    if (typeof method !== "string" || !METHOD_TOKEN.test(method)) {
      throw new TypeError(`invalid HTTP method ${JSON.stringify(method)}`);
    }
    if (typeof path !== "string") {
      throw new TypeError("route path must be a string");
    }
    if (typeof handler !== "function") {
      throw new TypeError(
        `raw route ${method} ${path} needs a handler function`,
      );
    }
    const routeOptions = rawRouteOptions(options);
    this.#register(
      method.toUpperCase(),
      joinRoutePath(this.#prefix, path),
      handler,
      this.#middleware,
      true,
      routeOptions,
    );
    return this;
  }

  /** Register an HTTP/1.1 WebSocket route under this group's prefix. */
  websocket(
    path: string,
    handler: WebSocketHandler,
    options?: WebSocketOptions,
  ): this {
    this.#assertOpen();
    if (typeof path !== "string") {
      throw new TypeError("WebSocket path must be a string");
    }
    this.#registerWebSocket(
      joinRoutePath(this.#prefix, path),
      handler,
      options,
      this.#middleware,
    );
    return this;
  }

  /** Mount a static-file service under this group's prefix. */
  serveStatic(prefix: string, options: StaticFilesOptions): this {
    this.#assertOpen();
    const normalizedPrefix = joinGroupPrefix(this.#prefix, prefix);
    const mount = createStaticMount(options);
    const [exact, catchAll] = staticRoutePaths(
      normalizedPrefix,
      mount.pathParameter,
    );
    parsePattern(catchAll);
    this.#register(
      "GET",
      exact,
      mount.handler,
      this.#middleware,
      true,
      undefined,
    );
    this.#register(
      "GET",
      catchAll,
      mount.handler,
      this.#middleware,
      true,
      undefined,
    );
    return this;
  }

  #registerRoute(method: string, path: string, target: unknown): void {
    this.#assertOpen();
    if (typeof path !== "string") {
      throw new TypeError("route path must be a string");
    }
    this.#register(
      method,
      joinRoutePath(this.#prefix, path),
      target,
      this.#middleware,
      false,
      undefined,
    );
  }
}
