import type { StandardSchemaV1 } from "@standard-schema/spec";
import type { Buffer } from "node:buffer";

import type { RawMultipartFiles } from "./multipart.js";
import type { CookieJar } from "./cookies.js";
import type { Accepted } from "./negotiation.js";
import type { RequestScheme } from "./proxy.js";
import type { Session } from "./sessions.js";
import type { FlashMessages } from "./flash.js";
import type { CancellationToken } from "./cancellation.js";
import type { AuthExtractor, Principal } from "./auth.js";
import type { RouteContract } from "./contract.js";
import type { RequestBody } from "./request_body.js";
import type { RouteResponse } from "./response.js";

/** Request-scoped values shared by middleware, guards, and handlers. */
export type RequestLocals = Map<unknown, unknown>;

/** Raw path parameters keyed by contract parameter name. */
export type RawParams = Record<string, string>;

/** Raw query parameters. Repeated keys become arrays. */
export type RawQuery = Record<string, string | string[]>;

/** Parsed `Cookie` header values. */
export type RawCookies = Record<string, string>;

/** Request headers with lower-case names. Repeated fields become arrays. */
export type IncomingHeaders = Readonly<
  Record<string, string | readonly string[]>
>;

/** A value accepted as a route handler result. */
export type HandlerResult =
  | RouteResponse
  | void
  | undefined
  | null
  | string
  | number
  | boolean
  | Uint8Array
  | object;

/** The typed context passed to a route handler. */
export interface RouteContext<
  Params = RawParams,
  Query = RawQuery,
  Body = unknown,
  Headers = IncomingHeaders,
  Cookies = RawCookies,
> {
  readonly method: string;
  readonly path: string;
  /** Matched route template, when the route matched a registered pattern. */
  readonly routeTemplate?: string;
  /** Effective scheme after trusted-proxy processing. */
  readonly scheme: RequestScheme;
  /** Effective client IP; the direct peer when no proxy metadata applies. */
  readonly clientIp?: string;
  /** Direct peer IP when the transport exposes one. */
  readonly peerIp?: string;
  readonly params: Params;
  readonly query: Query;
  readonly body: Body;
  /** Raw headers, or the validated output when a headers schema is supplied. */
  readonly headers: Headers;
  /** Raw cookies, or the validated output when a cookies schema is supplied. */
  readonly cookies: Cookies;
  /** Uploaded files for multipart form bodies; empty for other content types. */
  readonly files: RawMultipartFiles;
  /** Lazy Accept and Content-Type negotiation for this request. */
  readonly accepted: Accepted;
  /** Cookie jar when the `cookies` server option is enabled. */
  readonly cookieJar?: CookieJar;
  /** Request-scoped session when the `sessions` server option is enabled. */
  readonly session?: Session;
  /** Current CSRF token when CSRF protection is enabled. */
  readonly csrfToken?: string;
  /** Request-scoped flash messages when flash middleware is enabled. */
  readonly flash?: FlashMessages;
  /** Cooperative cancellation token when the `cancellation` option is enabled. */
  readonly cancellation?: CancellationToken;
  /** Request-scoped authentication extractors. */
  readonly auth: AuthExtractor;
  /** Verified principal, when set by middleware or guards. */
  principal?: Principal;
  /** Request-scoped values shared by middleware, guards, and the handler. */
  readonly locals: RequestLocals;
  /** The resolved request id when request-id generation is enabled. */
  readonly requestId?: string;
  /**
   * Aborts when the request's server-side deadline expires. The controller is
   * created lazily on first access.
   */
  readonly signal: AbortSignal;
}

/** A handler without Standard Schema validators. */
export type Handler = (context: RouteContext) => HandlerResult;

/** Context available to raw request middleware. */
export interface MiddlewareContext {
  readonly method: string;
  readonly path: string;
  /** The raw request target, including path and query. */
  readonly rawUrl: string;
  /** Whether the request carries a body. */
  readonly hasBody: boolean;
  /** Whether the matched route consumes the body as a raw stream. */
  readonly bodyStreaming: boolean;
  /** Buffer the request body once for middleware and downstream handling. */
  readBody(): Promise<Buffer | undefined>;
  readonly scheme: RequestScheme;
  readonly clientIp?: string;
  readonly peerIp?: string;
  readonly headers: IncomingHeaders;
  /** Parsed request cookies. */
  readonly cookies: RawCookies;
  /** Lazy Accept and Content-Type negotiation for this request. */
  readonly accepted: Accepted;
  /** Cookie jar when the `cookies` server option is enabled. */
  readonly cookieJar?: CookieJar;
  /** Request-scoped session when the `sessions` server option is enabled. */
  readonly session?: Session;
  /** Current CSRF token when CSRF protection is enabled. */
  readonly csrfToken?: string;
  /** Request-scoped flash messages when flash middleware is enabled. */
  readonly flash?: FlashMessages;
  /** Cooperative cancellation token when the `cancellation` option is enabled. */
  readonly cancellation?: CancellationToken;
  /** Request-scoped authentication extractors. */
  readonly auth: AuthExtractor;
  /** Verified principal, when set by middleware or guards. */
  principal?: Principal;
  /** Request-scoped values shared with downstream middleware and handlers. */
  readonly locals: RequestLocals;
  /** The resolved request id when request-id generation is enabled. */
  readonly requestId?: string;
  /** Aborts when the request deadline expires or the connection closes. */
  readonly signal: AbortSignal;
}

/**
 * Application, group, or route middleware.
 *
 * Middleware wraps the downstream pipeline by calling `next()` and returning
 * its result, or short-circuits by returning a response itself.
 */
export type Middleware = (
  context: MiddlewareContext,
  next: () => Promise<RouteResponse>,
) => HandlerResult | Promise<HandlerResult>;

/** Context available to raw route handlers and fallback handlers. */
export interface RawContext {
  readonly method: string;
  readonly path: string;
  /** HTTP version, for example `1.1` or `2.0`. */
  readonly version: string;
  /** The request target exactly as received. */
  readonly target: string;
  readonly scheme: RequestScheme;
  readonly clientIp?: string;
  readonly peerIp?: string;
  /** Peer source port when the transport exposes one. */
  readonly peerPort?: number;
  /** Extended-CONNECT protocol name, when present. */
  readonly protocol?: string;
  readonly params: RawParams;
  readonly query: RawQuery;
  /** The raw query string, without the leading `?`. */
  readonly rawQuery?: string;
  readonly headers: IncomingHeaders;
  /** The buffered request body without JSON or form parsing. */
  readonly body: Buffer | undefined;
  /** The streamed body when the server and route opt into streaming. */
  readonly bodyStream?: RequestBody;
  /** The computed method list for a method-not-allowed handler. */
  readonly allowed?: readonly string[];
  /** Trailer fields received after the request body, when available. */
  readonly trailers: IncomingHeaders;
  /** Lazy Accept and Content-Type negotiation for this request. */
  readonly accepted: Accepted;
  /** Cookie jar when the `cookies` server option is enabled. */
  readonly cookieJar?: CookieJar;
  /** Request-scoped session when the `sessions` server option is enabled. */
  readonly session?: Session;
  /** Current CSRF token when CSRF protection is enabled. */
  readonly csrfToken?: string;
  /** Request-scoped flash messages when flash middleware is enabled. */
  readonly flash?: FlashMessages;
  /** Cooperative cancellation token when the `cancellation` option is enabled. */
  readonly cancellation?: CancellationToken;
  /** Request-scoped authentication extractors. */
  readonly auth: AuthExtractor;
  /** Verified principal, when set by middleware or guards. */
  principal?: Principal;
  /** Request-scoped values shared by middleware, guards, and handlers. */
  readonly locals: RequestLocals;
  /** The resolved request id when request-id generation is enabled. */
  readonly requestId?: string;
  /** Aborts when the request deadline expires or the connection closes. */
  readonly signal: AbortSignal;
}

/** A raw route, fallback, or method-not-allowed handler. */
export type RawHandler = (
  context: RawContext,
) => HandlerResult | Promise<HandlerResult>;

/** Options for a raw route. */
export interface RawRouteOptions {
  /** Leave the body unread until the handler consumes `ctx.bodyStream`. */
  streamRequestBodies?: boolean;
  /** Maximum request-body size for this route. Defaults to the server limit. */
  bodyLimitBytes?: number;
  /** Media types this route can produce, checked against `Accept`. */
  produces?: string | readonly string[];
  /** Media types this route accepts, checked against `Content-Type`. */
  consumes?: string | readonly string[];
}

/** Context passed to a custom status handler. */
export interface StatusContext {
  readonly status: number;
  /** The response produced by routing, middleware, guards, or fallback. */
  readonly response: RouteResponse;
  readonly method: string;
  readonly path: string;
  /** The raw query string, without the leading `?`. */
  readonly query?: string;
  readonly headers: IncomingHeaders;
  readonly locals: RequestLocals;
  readonly requestId?: string;
}

/**
 * A custom final response handler for one status code.
 *
 * Return a replacement response, or return the provided `response` (or
 * `undefined`) to preserve the original.
 */
export type StatusHandler = (
  context: StatusContext,
) => HandlerResult | Promise<HandlerResult>;

/**
 * A typed guard that runs after input validation and before a route handler.
 *
 * Throw `HttpError` (or another error) to reject the request.
 */
export type RouteGuard<
  Params = unknown,
  Query = unknown,
  Body = unknown,
  Headers = unknown,
  Cookies = unknown,
> = (
  context: RouteContext<Params, Query, Body, Headers, Cookies>,
) => void | Promise<void>;

/** Infer a Standard Schema output type, or use a raw fallback. */
export type InferSchema<Schema, Fallback> =
  Schema extends StandardSchemaV1 ? StandardSchemaV1.InferOutput<Schema> : Fallback;

/** A route definition with optional Standard Schema validators. */
export interface RouteOptions<
  ParamsSchema extends StandardSchemaV1 | undefined = undefined,
  QuerySchema extends StandardSchemaV1 | undefined = undefined,
  BodySchema extends StandardSchemaV1 | undefined = undefined,
  HeadersSchema extends StandardSchemaV1 | undefined = undefined,
  CookiesSchema extends StandardSchemaV1 | undefined = undefined,
> {
  /** Validator for decoded path parameters. */
  params?: ParamsSchema;
  /** Validator for the decoded query object. */
  query?: QuerySchema;
  /** Validator for the parsed JSON body or raw non-JSON body. */
  body?: BodySchema;
  /** Validator for lower-case request headers. */
  headers?: HeadersSchema;
  /** Validator for parsed request cookies. */
  cookies?: CookiesSchema;
  /** Media types this route can produce, checked against `Accept`. */
  produces?: string | readonly string[];
  /** Media types this route accepts, checked against `Content-Type`. */
  consumes?: string | readonly string[];
  /** Maximum request-body size for this route. Defaults to the server limit. */
  bodyLimitBytes?: number;
  /** Explicit contract metadata for manifests and OpenAPI generation. */
  contract?: RouteContract;
  /** Route-level middleware, applied after group middleware and before handlers. */
  middleware?: readonly Middleware[];
  /** Guards run after validation and before the handler in registration order. */
  guards?: readonly RouteGuard<
    InferSchema<ParamsSchema, RawParams>,
    InferSchema<QuerySchema, RawQuery>,
    InferSchema<BodySchema, unknown>,
    InferSchema<HeadersSchema, IncomingHeaders>,
    InferSchema<CookiesSchema, RawCookies>
  >[];
  /** Handler invoked after validation. */
  handler: (
    context: RouteContext<
      InferSchema<ParamsSchema, RawParams>,
      InferSchema<QuerySchema, RawQuery>,
      InferSchema<BodySchema, unknown>,
      InferSchema<HeadersSchema, IncomingHeaders>,
      InferSchema<CookiesSchema, RawCookies>
    >,
  ) => HandlerResult;
}
