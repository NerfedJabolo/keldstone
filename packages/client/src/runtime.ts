/**
 * Fetch transport and typed error handling for generated Rustify clients.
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

/** RFC 9457 Problem Details with Rustify's validation extension. */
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
}

/** Per-call overrides. */
export interface RequestOptions {
  /** Abort signal forwarded to fetch. */
  signal?: AbortSignal;
  /** Headers merged over the client defaults. */
  headers?: HeadersInit;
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
  bodyFormat?: "json" | "urlencoded" | "multipart";
  /** Exact success status declared by the contract. */
  expectedStatus: number;
  /** Whether the success response carries a JSON body. */
  expectBody: boolean;
}

/** The runtime transport used by generated clients. */
export interface Transport {
  request<T>(spec: RequestSpec, options?: RequestOptions): Promise<T>;
  encodePathValue(value: unknown): string;
}

/** An error response, or a response that did not match the declared contract. */
export class RustifyError extends Error {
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
    this.name = "RustifyError";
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
    throw new TypeError("Rustify client requires a string baseUrl");
  }
  const baseUrl = options.baseUrl.replace(/\/+$/, "");
  const fetchImpl =
    options.fetch ??
    (typeof globalThis.fetch === "function"
      ? globalThis.fetch.bind(globalThis)
      : undefined);
  if (fetchImpl === undefined) {
    throw new TypeError(
      "Rustify client requires a fetch implementation; pass options.fetch",
    );
  }

  async function resolveHeaders(
    requestOptions: RequestOptions | undefined,
    hasBody: boolean,
    bodyFormat: "json" | "urlencoded" | "multipart",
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
          : "application/json",
      );
    }
    return headers;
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

      let body: BodyInit | undefined;
      if (hasBody) {
        if (bodyFormat === "json") {
          const serialized = JSON.stringify(spec.body);
          if (serialized === undefined) {
            throw new TypeError("request body is not JSON-serializable");
          }
          body = serialized;
        } else {
          const fields = spec.body;
          if (
            fields === null ||
            typeof fields !== "object" ||
            Array.isArray(fields)
          ) {
            throw new TypeError(
              `${bodyFormat} request bodies must be form objects`,
            );
          }
          if (bodyFormat === "urlencoded") {
            const params = new URLSearchParams();
            for (const [name, value] of Object.entries(
              fields as Record<string, unknown>,
            )) {
              if (value === undefined) {
                continue;
              }
              if (Array.isArray(value)) {
                for (const item of value) {
                  if (item !== undefined) {
                    params.append(name, formScalar(item, name));
                  }
                }
              } else {
                params.append(name, formScalar(value, name));
              }
            }
            body = params.toString();
          } else {
            const form = new FormData();
            const append = (name: string, value: unknown) => {
              if (value instanceof Blob) {
                form.append(name, value);
              } else {
                form.append(name, formScalar(value, name));
              }
            };
            for (const [name, value] of Object.entries(
              fields as Record<string, unknown>,
            )) {
              if (value === undefined) {
                continue;
              }
              if (Array.isArray(value)) {
                for (const item of value) {
                  if (item !== undefined) {
                    append(name, item);
                  }
                }
              } else {
                append(name, value);
              }
            }
            body = form;
          }
        }
      }

      const init: RequestInit = {
        method: spec.method,
        headers,
        signal: requestOptions?.signal,
      };
      if (body !== undefined) {
        init.body = body;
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
        throw new RustifyError(
          "expected a JSON response body, but the body was empty",
          response.status,
          undefined,
          text,
        );
      }
      try {
        return JSON.parse(text) as T;
      } catch {
        throw new RustifyError(
          "failed to parse the response body as JSON",
          response.status,
          undefined,
          text,
        );
      }
    },
  };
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

async function errorFromResponse(response: Response): Promise<RustifyError> {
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

  return new RustifyError(message, response.status, problem, body);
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
