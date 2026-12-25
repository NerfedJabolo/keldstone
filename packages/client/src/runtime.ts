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

/** Low-level description of one request produced by a generated client. */
export interface RequestSpec {
  method: string;
  path: string;
  query?: Record<string, QueryValue | readonly QueryValue[] | undefined>;
  /** Present for routes whose input contract contains a body field. */
  body?: unknown;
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
    if (hasBody && !headers.has("content-type")) {
      headers.set("content-type", "application/json");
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
      const headers = await resolveHeaders(requestOptions, hasBody);

      let body: string | undefined;
      if (hasBody) {
        const serialized = JSON.stringify(spec.body);
        if (serialized === undefined) {
          throw new TypeError("request body is not JSON-serializable");
        }
        body = serialized;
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

