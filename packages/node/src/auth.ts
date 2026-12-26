import { Buffer } from "node:buffer";

import type {
  IncomingHeaders,
  RawCookies,
  RawQuery,
  RouteContext,
  RouteGuard,
} from "./types.js";

/** A parsed bearer token. */
export class BearerToken {
  readonly #token: string;

  constructor(token: string) {
    this.#token = token;
  }

  /** The bearer token value. */
  get token(): string {
    return this.#token;
  }

  toString(): string {
    return "BearerToken([redacted])";
  }

  toJSON(): string {
    return "BearerToken([redacted])";
  }
}

/** Parsed HTTP Basic credentials. */
export class BasicCredentials {
  readonly #username: string;
  readonly #password: string;

  constructor(username: string, password: string) {
    this.#username = username;
    this.#password = password;
  }

  get username(): string {
    return this.#username;
  }

  get password(): string {
    return this.#password;
  }

  toString(): string {
    return `BasicCredentials { username: ${JSON.stringify(this.#username)}, password: [redacted] }`;
  }

  toJSON(): Record<string, string> {
    return { username: this.#username, password: "[redacted]" };
  }
}

/** A non-empty API key. */
export class ApiKey {
  readonly #value: string;

  constructor(value: string) {
    this.#value = value;
  }

  get value(): string {
    return this.#value;
  }

  toString(): string {
    return "ApiKey([redacted])";
  }

  toJSON(): string {
    return "ApiKey([redacted])";
  }
}

/** Authentication input extraction failures, surfaced as validation errors. */
export class AuthInputError extends Error {
  readonly pointer: string;
  readonly code: "missing" | "invalid" | "duplicate";

  constructor(
    pointer: string,
    code: "missing" | "invalid" | "duplicate",
    message: string,
  ) {
    super(message);
    this.name = "AuthInputError";
    this.pointer = pointer;
    this.code = code;
  }
}

/** Where an API key is read from. A string is shorthand for a header name. */
export type ApiKeySource =
  | string
  | {
      header?: string;
      query?: string;
      cookie?: string;
    };

interface AuthSources {
  headers: IncomingHeaders;
  query: RawQuery;
  cookies: RawCookies;
}

const BASE64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;
const UTF8 = new TextDecoder("utf-8", { fatal: true });

function parseBearer(value: string): BearerToken {
  const parts = value.trim().split(/\s+/);
  if (parts.length !== 2 || parts[0].toLowerCase() !== "bearer") {
    throw new AuthInputError(
      "",
      "invalid",
      "expected `Bearer <token>`",
    );
  }
  if (parts[1].length === 0) {
    throw new AuthInputError(
      "",
      "invalid",
      "expected `Bearer <token>`",
    );
  }
  return new BearerToken(parts[1]);
}

function parseBasic(value: string): BasicCredentials {
  const parts = value.trim().split(/\s+/);
  if (parts.length !== 2 || parts[0].toLowerCase() !== "basic") {
    throw new AuthInputError(
      "",
      "invalid",
      "expected `Basic <base64>`",
    );
  }
  const encoded = parts[1];
  if (encoded.length === 0 || !BASE64.test(encoded)) {
    throw new AuthInputError(
      "",
      "invalid",
      "invalid base64 Basic credentials",
    );
  }
  let decoded: string;
  try {
    decoded = UTF8.decode(Buffer.from(encoded, "base64"));
  } catch {
    throw new AuthInputError(
      "",
      "invalid",
      "Basic credentials are not valid UTF-8",
    );
  }
  const separator = decoded.indexOf(":");
  if (separator === -1) {
    throw new AuthInputError(
      "",
      "invalid",
      "Basic credentials must contain `username:password`",
    );
  }
  return new BasicCredentials(
    decoded.slice(0, separator),
    decoded.slice(separator + 1),
  );
}

function parseApiKey(value: string): ApiKey {
  if (value.length === 0) {
    throw new AuthInputError("", "invalid", "API key must not be empty");
  }
  return new ApiKey(value);
}

/** Request-scoped authentication extractors. */
export class AuthExtractor {
  readonly #sources: AuthSources;

  constructor(sources: AuthSources) {
    this.#sources = sources;
  }

  #header(name: string): { present: boolean; value?: string } {
    const lower = name.toLowerCase();
    const raw = this.#sources.headers[lower];
    if (raw === undefined) {
      return { present: false };
    }
    if (typeof raw === "string") {
      return { present: true, value: raw };
    }
    if (raw.length === 1) {
      return { present: true, value: raw[0] };
    }
    if (raw.length === 0) {
      return { present: false };
    }
    throw new AuthInputError(
      `#/headers/${lower}`,
      "duplicate",
      "value appears more than once",
    );
  }

  #query(name: string): { present: boolean; value?: string } {
    const raw = this.#sources.query[name];
    if (raw === undefined) {
      return { present: false };
    }
    if (Array.isArray(raw)) {
      throw new AuthInputError(
        `#/query/${name}`,
        "duplicate",
        "value appears more than once",
      );
    }
    return { present: true, value: raw };
  }

  #cookie(name: string): { present: boolean; value?: string } {
    const raw = this.#sources.cookies[name];
    return raw === undefined
      ? { present: false }
      : { present: true, value: raw };
  }

  #required(
    pointer: string,
    source: { present: boolean; value?: string },
  ): string {
    if (!source.present || source.value === undefined) {
      throw new AuthInputError(pointer, "missing", "required value is missing");
    }
    return source.value;
  }

  #withPointer<T>(pointer: string, parser: () => T): T {
    try {
      return parser();
    } catch (error) {
      if (error instanceof AuthInputError) {
        throw new AuthInputError(pointer, error.code, error.message);
      }
      throw error;
    }
  }

  /** Parse `Authorization: Bearer <token>`. */
  bearer(headerName = "authorization"): BearerToken {
    const source = this.#header(headerName);
    const value = this.#required(
      `#/headers/${headerName.toLowerCase()}`,
      source,
    );
    return this.#withPointer(
      `#/headers/${headerName.toLowerCase()}`,
      () => parseBearer(value),
    );
  }

  /** Parse an optional `Authorization: Bearer <token>`. */
  optionalBearer(headerName = "authorization"): BearerToken | undefined {
    const source = this.#header(headerName);
    if (!source.present || source.value === undefined) {
      return undefined;
    }
    return this.#withPointer(
      `#/headers/${headerName.toLowerCase()}`,
      () => parseBearer(source.value as string),
    );
  }

  /** Parse `Authorization: Basic <base64>`. */
  basic(headerName = "authorization"): BasicCredentials {
    const source = this.#header(headerName);
    const value = this.#required(
      `#/headers/${headerName.toLowerCase()}`,
      source,
    );
    return this.#withPointer(
      `#/headers/${headerName.toLowerCase()}`,
      () => parseBasic(value),
    );
  }

  /** Parse an optional `Authorization: Basic <base64>`. */
  optionalBasic(
    headerName = "authorization",
  ): BasicCredentials | undefined {
    const source = this.#header(headerName);
    if (!source.present || source.value === undefined) {
      return undefined;
    }
    return this.#withPointer(
      `#/headers/${headerName.toLowerCase()}`,
      () => parseBasic(source.value as string),
    );
  }

  #apiKeySource(source: ApiKeySource): {
    kind: "header" | "query" | "cookie";
    name: string;
  } {
    if (typeof source === "string") {
      if (source.length === 0) {
        throw new TypeError("API key source names must be non-empty");
      }
      return { kind: "header", name: source };
    }
    if (typeof source !== "object" || source === null) {
      throw new TypeError("API key source must be a name or object");
    }
    const entries = [
      ["header", source.header],
      ["query", source.query],
      ["cookie", source.cookie],
    ].filter((entry) => entry[1] !== undefined) as [
      "header" | "query" | "cookie",
      string,
    ][];
    if (entries.length !== 1 || typeof entries[0][1] !== "string") {
      throw new TypeError(
        "API key source must set exactly one of header, query, or cookie",
      );
    }
    return { kind: entries[0][0], name: entries[0][1] };
  }

  #apiKeyLookup(source: ApiKeySource): {
    pointer: string;
    value?: string;
    present: boolean;
  } {
    const selected = this.#apiKeySource(source);
    const pointer =
      selected.kind === "header"
        ? `#/headers/${selected.name.toLowerCase()}`
        : selected.kind === "query"
          ? `#/query/${selected.name}`
          : `#/cookies/${selected.name}`;
    const found =
      selected.kind === "header"
        ? this.#header(selected.name)
        : selected.kind === "query"
          ? this.#query(selected.name)
          : this.#cookie(selected.name);
    return { pointer, ...found };
  }

  /** Parse a non-empty API key from a header, query field, or cookie. */
  apiKey(source: ApiKeySource): ApiKey {
    const lookup = this.#apiKeyLookup(source);
    const value = this.#required(lookup.pointer, lookup);
    return this.#withPointer(lookup.pointer, () => parseApiKey(value));
  }

  /** Parse an optional non-empty API key. */
  optionalApiKey(source: ApiKeySource): ApiKey | undefined {
    const lookup = this.#apiKeyLookup(source);
    if (!lookup.present || lookup.value === undefined) {
      return undefined;
    }
    return this.#withPointer(lookup.pointer, () =>
      parseApiKey(lookup.value as string),
    );
  }
}

/** A verified authenticated principal. */
export interface PrincipalOptions {
  issuer?: string;
  roles?: readonly string[];
  scopes?: readonly string[];
  claims?: Record<string, unknown>;
}

export class Principal {
  readonly subject: string;
  readonly issuer?: string;
  readonly roles: readonly string[];
  readonly scopes: readonly string[];
  readonly claims: Record<string, unknown>;

  constructor(subject: string, options: PrincipalOptions = {}) {
    if (typeof subject !== "string") {
      throw new TypeError("principal subject must be a string");
    }
    if (options.issuer !== undefined && typeof options.issuer !== "string") {
      throw new TypeError("principal issuer must be a string");
    }
    for (const name of ["roles", "scopes"] as const) {
      const values = options[name];
      if (
        values !== undefined &&
        (!Array.isArray(values) ||
          values.some((value) => typeof value !== "string"))
      ) {
        throw new TypeError(`principal ${name} must be an array of strings`);
      }
    }
    this.subject = subject;
    this.issuer = options.issuer;
    this.roles = [...(options.roles ?? [])];
    this.scopes = [...(options.scopes ?? [])];
    this.claims = { ...(options.claims ?? {}) };
  }

  hasRole(role: string): boolean {
    return this.roles.includes(role);
  }

  hasScope(scope: string): boolean {
    return this.scopes.includes(scope);
  }
}

/** An authorization denial that maps to 401 or 403 Problem Details. */
export class AuthorizationError extends Error {
  readonly status: 401 | 403;
  readonly title: string;
  readonly detail: string;
  readonly challenge?: string;

  constructor(
    status: 401 | 403,
    detail: string,
    challenge?: string,
  ) {
    super(detail);
    this.name = "AuthorizationError";
    this.status = status;
    this.title = status === 401 ? "Unauthorized" : "Forbidden";
    this.detail = detail;
    this.challenge = challenge;
  }

  static unauthenticated(
    detail = "authentication is required",
    challenge?: string,
  ): AuthorizationError {
    return new AuthorizationError(401, detail, challenge);
  }

  static forbidden(
    detail = "authorization denied",
  ): AuthorizationError {
    return new AuthorizationError(403, detail);
  }
}

export interface AuthorizationGuardOptions {
  detail?: string;
  challenge?: string;
}

/** Require any authenticated principal. */
export function requireAuthenticated(
  options: AuthorizationGuardOptions = {},
): RouteGuard {
  const guard: RouteGuard = (context) => {
    if (context.principal === undefined) {
      throw AuthorizationError.unauthenticated(
        options.detail,
        options.challenge,
      );
    }
  };
  return guard;
}

/** Require a principal with at least one of the listed roles. */
export function requireRole(
  roles: string | readonly string[],
  options: AuthorizationGuardOptions = {},
): RouteGuard {
  const required = typeof roles === "string" ? [roles] : [...roles];
  const guard: RouteGuard = (context) => {
    const principal = context.principal;
    if (principal === undefined) {
      throw AuthorizationError.unauthenticated(
        options.detail,
        options.challenge,
      );
    }
    if (!required.some((role) => principal.hasRole(role))) {
      throw AuthorizationError.forbidden(options.detail);
    }
  };
  return guard;
}

/** Require a principal with at least one of the listed scopes. */
export function requireScope(
  scopes: string | readonly string[],
  options: AuthorizationGuardOptions = {},
): RouteGuard {
  const required = typeof scopes === "string" ? [scopes] : [...scopes];
  const guard: RouteGuard = (context) => {
    const principal = context.principal;
    if (principal === undefined) {
      throw AuthorizationError.unauthenticated(
        options.detail,
        options.challenge,
      );
    }
    if (!required.some((scope) => principal.hasScope(scope))) {
      throw AuthorizationError.forbidden(options.detail);
    }
  };
  return guard;
}
