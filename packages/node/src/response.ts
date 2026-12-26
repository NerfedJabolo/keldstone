import { Buffer } from "node:buffer";

import { encode as encodeMessagePack } from "@msgpack/msgpack";
import { XMLBuilder } from "fast-xml-parser";
import { stringify as stringifyYaml } from "yaml";

declare const responseBrand: unique symbol;

/** One response header field. */
export interface HeaderEntry {
  name: string;
  value: string;
}

/** A response header value accepted by the route response helpers. */
export type HeaderValue = string | number | readonly (string | number)[];

/** Response headers accepted by the route response helpers. */
export type ResponseHeaders = Record<string, HeaderValue>;

/** One chunk accepted by the streaming response helper. */
export type StreamChunk = string | Uint8Array;

/** A streaming response body. */
export type StreamBody = AsyncIterable<StreamChunk>;

/** Options for a route response helper. */
export interface ResponseOptions {
  status?: number;
  headers?: ResponseHeaders;
}

/** Options for a streaming response with an optional known length. */
export interface StreamOptions extends ResponseOptions {
  /** Advertise a known byte length with `Content-Length`. */
  contentLength?: number;
}

/** Options for an XML response with an optional root element. */
export interface XmlOptions extends ResponseOptions {
  /** Root wrapper element. Defaults to `root`. */
  root?: string;
}

/** One validation issue in a Problem Details `errors` array. */
export interface ValidationIssue {
  pointer: string;
  code: string;
  message: string;
}

/** An opaque response descriptor returned by the response helpers. */
export interface RouteResponse {
  readonly [responseBrand]: true;
}

interface InternalResponse {
  status: number;
  headers: HeaderEntry[];
  trailers: HeaderEntry[];
  body?: Buffer;
  stream?: StreamBody;
  streamLength?: number;
  writeHeaders: Record<string, string | string[]>;
}

/** Headers owned by the HTTP transport rather than route handlers. */
export const RESERVED_RESPONSE_HEADERS: ReadonlySet<string> = new Set([
  "connection",
  "content-length",
  "date",
  "keep-alive",
  "trailer",
  "transfer-encoding",
  "upgrade",
]);

const responses = new WeakSet<object>();
const HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const HEADER_VALUE = /^[\t\x20-\x7e]*$/;

/**
 * Whether a value is a response descriptor created by a helper. Only objects
 * returned by this module are recognized; plain objects are JSON values.
 */
export function isRouteResponse(value: unknown): value is RouteResponse {
  return typeof value === "object" && value !== null && responses.has(value);
}

function validateStatus(status: number): void {
  if (!Number.isInteger(status) || status < 200 || status > 599) {
    throw new RangeError(
      `response status must be an integer from 200 to 599, got ${status}`,
    );
  }
}

function validateHeaderName(name: string): void {
  if (!HEADER_NAME.test(name)) {
    throw new TypeError(`invalid response header name ${JSON.stringify(name)}`);
  }
}

function validateHeaderValue(value: string): void {
  if (!HEADER_VALUE.test(value)) {
    throw new TypeError(
      "response header values must contain only visible ASCII, spaces, or tabs",
    );
  }
}

/** Validate response headers against the transport header rules. */
export function validateResponseHeaders(headers: ResponseHeaders): void {
  normalizeHeaders(headers);
}

function normalizeHeaders(headers: ResponseHeaders | undefined): HeaderEntry[] {
  const entries: HeaderEntry[] = [];
  if (headers === undefined) {
    return entries;
  }
  for (const [name, raw] of Object.entries(headers)) {
    validateHeaderName(name);
    const values = Array.isArray(raw) ? raw : [raw];
    for (const candidate of values) {
      const value = String(candidate);
      validateHeaderValue(value);
      entries.push({ name, value });
    }
  }
  return entries;
}

function makeResponse(
  status: number,
  headers: HeaderEntry[],
  body: Buffer | undefined,
  defaults: Readonly<Record<string, string>> = {},
  stream?: StreamBody,
  streamLength?: number,
  trailers: HeaderEntry[] = [],
): RouteResponse {
  validateStatus(status);
  for (const [name, value] of Object.entries(defaults)) {
    if (
      !headers.some(
        (entry) => entry.name.toLowerCase() === name.toLowerCase(),
      )
    ) {
      headers.push({ name, value });
    }
  }
  const groups = new Map<string, string[]>();
  for (const header of headers) {
    const name = header.name.toLowerCase();
    if (RESERVED_RESPONSE_HEADERS.has(name)) {
      continue;
    }
    const existing = groups.get(name);
    if (existing === undefined) {
      groups.set(name, [header.value]);
    } else {
      existing.push(header.value);
    }
  }
  const writeHeaders = Object.create(null) as Record<
    string,
    string | string[]
  >;
  for (const [name, values] of groups) {
    writeHeaders[name] = values.length === 1 ? values[0] : values;
  }
  if (status !== 204 && status !== 205 && status !== 304) {
    if (stream !== undefined) {
      if (streamLength !== undefined) {
        writeHeaders["content-length"] = String(streamLength);
      }
    } else {
      writeHeaders["content-length"] = String(body?.length ?? 0);
    }
  }
  const response: InternalResponse = { status, headers, trailers, writeHeaders };
  if (body !== undefined) {
    response.body = body;
  }
  if (stream !== undefined) {
    response.stream = stream;
    if (streamLength !== undefined) {
      response.streamLength = streamLength;
    }
  }
  responses.add(response);
  return response as unknown as RouteResponse;
}

/** Return a JSON response. The default status is 200. */
export function json(value: unknown, options: ResponseOptions = {}): RouteResponse {
  const serialized = JSON.stringify(value);
  if (serialized === undefined) {
    throw new TypeError("JSON response value is not serializable");
  }
  return makeResponse(
    options.status ?? 200,
    normalizeHeaders(options.headers),
    Buffer.from(serialized, "utf8"),
    { "content-type": "application/json" },
  );
}

/** Return a UTF-8 text response. The default status is 200. */
export function text(value: string, options: ResponseOptions = {}): RouteResponse {
  return makeResponse(
    options.status ?? 200,
    normalizeHeaders(options.headers),
    Buffer.from(value, "utf8"),
    { "content-type": "text/plain; charset=utf-8" },
  );
}

/** Return a binary response. The default status is 200. */
export function raw(
  value: Uint8Array,
  options: ResponseOptions = {},
): RouteResponse {
  const body = Buffer.isBuffer(value) ? value : Buffer.from(value);
  return makeResponse(
    options.status ?? 200,
    normalizeHeaders(options.headers),
    body,
    { "content-type": "application/octet-stream" },
  );
}

/** Return a YAML response. The default status is 200. */
export function yaml(
  value: unknown,
  options: ResponseOptions = {},
): RouteResponse {
  if (value === undefined) {
    throw new TypeError("YAML response value is not serializable");
  }
  let body: string;
  try {
    body = stringifyYaml(value);
  } catch {
    throw new TypeError("YAML response value is not serializable");
  }
  if (typeof body !== "string") {
    throw new TypeError("YAML response value is not serializable");
  }
  return makeResponse(
    options.status ?? 200,
    normalizeHeaders(options.headers),
    Buffer.from(body, "utf8"),
    { "content-type": "application/yaml" },
  );
}

/** Return an XML response wrapped in a root element. The default status is 200. */
export function xml(
  value: unknown,
  options: XmlOptions = {},
): RouteResponse {
  const root = options.root ?? "root";
  if (
    typeof root !== "string" ||
    !/^[A-Za-z_][A-Za-z0-9._-]*$/.test(root)
  ) {
    throw new RangeError("XML root name must be a valid element name");
  }
  let body: string;
  try {
    body = new XMLBuilder({
      ignoreAttributes: false,
      attributeNamePrefix: "@_",
      textNodeName: "#text",
      format: true,
      suppressEmptyNode: true,
    }).build({ [root]: value });
  } catch {
    throw new TypeError("XML response value is not serializable");
  }
  if (typeof body !== "string") {
    throw new TypeError("XML response value is not serializable");
  }
  return makeResponse(
    options.status ?? 200,
    normalizeHeaders(options.headers),
    Buffer.from(body, "utf8"),
    { "content-type": "application/xml" },
  );
}

/** Return a MessagePack response. The default status is 200. */
export function msgpack(
  value: unknown,
  options: ResponseOptions = {},
): RouteResponse {
  let body: Buffer;
  try {
    body = Buffer.from(encodeMessagePack(value));
  } catch {
    throw new TypeError("MessagePack response value is not serializable");
  }
  return makeResponse(
    options.status ?? 200,
    normalizeHeaders(options.headers),
    body,
    { "content-type": "application/msgpack" },
  );
}

/** Alias for {@link msgpack} using the Rust helper spelling. */
export const messagePack = msgpack;

/** Return a streaming response. The default status is 200. */
export function stream(
  body: StreamBody,
  options: StreamOptions = {},
): RouteResponse {
  if (
    typeof body !== "object" ||
    body === null ||
    typeof (body as { [Symbol.asyncIterator]?: unknown })[
      Symbol.asyncIterator
    ] !== "function"
  ) {
    throw new TypeError("stream body must be async iterable");
  }
  if (
    options.contentLength !== undefined &&
    (!Number.isSafeInteger(options.contentLength) ||
      options.contentLength < 0)
  ) {
    throw new RangeError(
      "stream contentLength must be a non-negative safe integer",
    );
  }
  return makeResponse(
    options.status ?? 200,
    normalizeHeaders(options.headers),
    undefined,
    {},
    body,
    options.contentLength,
  );
}

/** Return a bodyless response. The default status is 204. */
export function empty(status = 204, headers?: ResponseHeaders): RouteResponse {
  return makeResponse(status, normalizeHeaders(headers), undefined);
}

/** Return a redirect response. The default status is 302. */
export function redirect(
  location: string,
  status = 302,
  headers?: ResponseHeaders,
): RouteResponse {
  if (status < 300 || status > 399) {
    throw new RangeError(`redirect status must be from 300 to 399, got ${status}`);
  }
  validateHeaderValue(location);
  const entries = normalizeHeaders(headers).filter(
    (entry) => entry.name.toLowerCase() !== "location",
  );
  entries.unshift({ name: "location", value: location });
  return makeResponse(status, entries, undefined);
}

function problemResponse(
  status: number,
  title: string,
  detail: string | undefined,
  errors: readonly ValidationIssue[] | undefined,
  extraHeaders?: ResponseHeaders,
): RouteResponse {
  if (!Number.isInteger(status) || status < 400 || status > 599) {
    throw new RangeError(
      `problem status must be an integer from 400 to 599, got ${status}`,
    );
  }
  const body: Record<string, unknown> = {
    type: "about:blank",
    title,
    status,
  };
  if (detail !== undefined) {
    body.detail = detail;
  }
  if (errors !== undefined) {
    body.errors = errors;
  }
  return makeResponse(
    status,
    normalizeHeaders(extraHeaders),
    Buffer.from(JSON.stringify(body), "utf8"),
    { "content-type": "application/problem+json" },
  );
}

/** Return an RFC 9457 Problem Details response. */
export function problem(
  status: number,
  title: string,
  detail?: string,
): RouteResponse {
  return problemResponse(status, title, detail, undefined);
}

/** Internal: build a Problem Details response with additional headers. */
export function problemWithHeaders(
  status: number,
  title: string,
  detail: string | undefined,
  headers: ResponseHeaders,
): RouteResponse {
  return problemResponse(status, title, detail, undefined, headers);
}

/** Build the shared validation Problem Details shape for input failures. */
export function validationProblem(
  issues: readonly ValidationIssue[],
): RouteResponse {
  return problemResponse(400, "Bad Request", undefined, issues);
}

/** The fields of a helper-built response, for the HTTP transport. */
export interface ResponseParts {
  readonly status: number;
  readonly headers: readonly HeaderEntry[];
  readonly trailers: readonly HeaderEntry[];
  readonly body?: Buffer;
  readonly stream?: StreamBody;
  readonly streamLength?: number;
  readonly writeHeaders: Record<string, string | string[]>;
}

/** Internal: read the response descriptor fields without exposing them publicly. */
export function responseParts(response: RouteResponse): ResponseParts {
  return response as unknown as ResponseParts;
}

/** Internal: build a buffered response from copied header entries. */
export function responseFromSnapshot(
  status: number,
  headers: readonly HeaderEntry[],
  body: Buffer | undefined,
): RouteResponse {
  return makeResponse(
    status,
    headers.map((entry) => ({ ...entry })),
    body,
  );
}

function mergedHeaderEntries(
  existing: readonly HeaderEntry[],
  overrides: HeaderEntry[],
): HeaderEntry[] {
  const replaced = new Set(
    overrides.map((entry) => entry.name.toLowerCase()),
  );
  return [
    ...existing
      .filter((entry) => !replaced.has(entry.name.toLowerCase()))
      .map((entry) => ({ ...entry })),
    ...overrides,
  ];
}

/** Internal: replace selected headers while preserving the response body. */
export function withResponseHeaders(
  response: RouteResponse,
  headers: ResponseHeaders,
): RouteResponse {
  const parts = responseParts(response);
  return makeResponse(
    parts.status,
    mergedHeaderEntries(parts.headers, normalizeHeaders(headers)),
    parts.body,
    {},
    parts.stream,
    parts.streamLength,
    [...parts.trailers],
  );
}

/**
 * Attach one or more HTTP trailer fields to a response. Trailer names are
 * validated and transport-owned fields are rejected.
 */
export function withTrailers(
  response: RouteResponse,
  trailers: ResponseHeaders,
): RouteResponse {
  const entries = normalizeHeaders(trailers);
  for (const entry of entries) {
    if (RESERVED_RESPONSE_HEADERS.has(entry.name.toLowerCase())) {
      throw new TypeError(
        `trailer field ${JSON.stringify(entry.name)} is reserved by the transport`,
      );
    }
  }
  const parts = responseParts(response);
  return makeResponse(
    parts.status,
    parts.headers.map((entry) => ({ ...entry })),
    parts.body,
    {},
    parts.stream,
    parts.streamLength,
    mergedHeaderEntries(parts.trailers, entries),
  );
}

/** Internal: replace the buffered response body and selected headers. */
export function withResponseBody(
  response: RouteResponse,
  body: Buffer,
  headers: ResponseHeaders,
): RouteResponse {
  const parts = responseParts(response);
  return makeResponse(
    parts.status,
    mergedHeaderEntries(parts.headers, normalizeHeaders(headers)),
    body,
    {},
    parts.stream,
    parts.streamLength,
    [...parts.trailers],
  );
}

/**
 * An error a handler can throw to return a controlled Problem Details
 * response without constructing a helper value.
 */
export class HttpError extends Error {
  readonly status: number;
  readonly title: string;
  readonly detail?: string;

  constructor(status: number, title: string, detail?: string) {
    super(title);
    if (!Number.isInteger(status) || status < 400 || status > 599) {
      throw new RangeError(
        `HttpError status must be an integer from 400 to 599, got ${status}`,
      );
    }
    this.name = "HttpError";
    this.status = status;
    this.title = title;
    this.detail = detail;
  }
}

/** Convert a handler's ordinary return value to a response descriptor. */
export function toRouteResponse(value: unknown): RouteResponse {
  if (isRouteResponse(value)) {
    return value;
  }
  if (value === undefined) {
    return empty();
  }
  if (typeof value === "string") {
    return text(value);
  }
  if (Buffer.isBuffer(value)) {
    return raw(value);
  }
  if (value instanceof Uint8Array) {
    return raw(value);
  }
  return json(value);
}

/**
 * Return a copy of a response with additional headers.
 *
 * Existing headers are preserved and the new headers are appended. Reserved
 * transport headers continue to be ignored by the response formatter.
 */
export function withHeaders(
  response: RouteResponse,
  headers: ResponseHeaders,
): RouteResponse {
  const parts = responseParts(response);
  return makeResponse(
    parts.status,
    [
      ...parts.headers.map((entry) => ({ ...entry })),
      ...normalizeHeaders(headers),
    ],
    parts.body,
    {},
    parts.stream,
  );
}

/**
 * Convert a thrown handler error to a response. Unknown errors are sanitized
 * to a generic 500 Problem Details response.
 */
export function errorResponse(error: unknown): RouteResponse {
  if (error instanceof HttpError) {
    return problem(error.status, error.title, error.detail);
  }
  return problem(500, "Internal Server Error");
}

/** Whether an unknown value looks like a handler promise. */
export function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as { then?: unknown }).then === "function"
  );
}
