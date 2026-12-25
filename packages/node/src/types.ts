import type { StandardSchemaV1 } from "@standard-schema/spec";

import type { RouteResponse } from "./response.js";

/** Raw path parameters keyed by contract parameter name. */
export type RawParams = Record<string, string>;

/** Raw query parameters. Repeated keys become arrays. */
export type RawQuery = Record<string, string | string[]>;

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
export interface RouteContext<Params = RawParams, Query = RawQuery, Body = unknown> {
  readonly method: string;
  readonly path: string;
  readonly params: Params;
  readonly query: Query;
  readonly body: Body;
  readonly headers: IncomingHeaders;
  /**
   * Aborts when the request's server-side deadline expires. The controller is
   * created lazily on first access.
   */
  readonly signal: AbortSignal;
}

/** A handler without Standard Schema validators. */
export type Handler = (context: RouteContext) => HandlerResult;

/** Infer a Standard Schema output type, or use a raw fallback. */
export type InferSchema<Schema, Fallback> =
  Schema extends StandardSchemaV1 ? StandardSchemaV1.InferOutput<Schema> : Fallback;

/** A route definition with optional Standard Schema validators. */
export interface RouteOptions<
  ParamsSchema extends StandardSchemaV1 | undefined = undefined,
  QuerySchema extends StandardSchemaV1 | undefined = undefined,
  BodySchema extends StandardSchemaV1 | undefined = undefined,
> {
  /** Validator for decoded path parameters. */
  params?: ParamsSchema;
  /** Validator for the decoded query object. */
  query?: QuerySchema;
  /** Validator for the parsed JSON body or raw non-JSON body. */
  body?: BodySchema;
  /** Handler invoked after validation. */
  handler: (
    context: RouteContext<
      InferSchema<ParamsSchema, RawParams>,
      InferSchema<QuerySchema, RawQuery>,
      InferSchema<BodySchema, unknown>
    >,
  ) => HandlerResult;
}
