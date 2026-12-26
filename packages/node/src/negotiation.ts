import { parse as parseContentType } from "content-type";
import Negotiator from "negotiator";

import type { IncomingHeaders } from "./types.js";

const MEDIA_TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;

/** One configured route media type. Parameters are ignored for matching. */
export interface MediaType {
  readonly value: string;
  readonly essence: string;
}

function configuredMediaType(value: unknown, field: string): MediaType {
  if (typeof value !== "string") {
    throw new TypeError(`${field} media types must be strings`);
  }
  const trimmed = value.trim();
  if (trimmed.length === 0 || trimmed.includes(",")) {
    throw new TypeError(`invalid ${field} media type ${JSON.stringify(value)}`);
  }
  let parsed: ReturnType<typeof parseContentType>;
  try {
    parsed = parseContentType(trimmed);
  } catch {
    throw new TypeError(`invalid ${field} media type ${JSON.stringify(value)}`);
  }
  const essence = parsed.type.toLowerCase();
  const slash = essence.indexOf("/");
  if (slash <= 0 || slash !== essence.lastIndexOf("/")) {
    throw new TypeError(`invalid ${field} media type ${JSON.stringify(value)}`);
  }
  const type = essence.slice(0, slash);
  const subtype = essence.slice(slash + 1);
  if (!MEDIA_TOKEN.test(type) || !MEDIA_TOKEN.test(subtype)) {
    throw new TypeError(`invalid ${field} media type ${JSON.stringify(value)}`);
  }
  return { value: essence, essence };
}

/** Normalize a route `produces` or `consumes` option. */
export function parseRouteMediaTypes(
  value: string | readonly string[] | undefined,
  field: string,
): MediaType[] {
  if (value === undefined) {
    return [];
  }
  const values = typeof value === "string" ? [value] : value;
  if (!Array.isArray(values)) {
    throw new TypeError(`${field} must be a media type or array`);
  }
  return values.map((entry) => configuredMediaType(entry, field));
}

/** Match a configured media type (possibly wildcarded) against an essence. */
export function mediaTypeMatches(
  pattern: MediaType,
  actual: string,
): boolean {
  const [patternType, patternSubtype] = pattern.essence.split("/");
  const [actualType, actualSubtype] = actual.toLowerCase().split("/");
  if (patternType !== "*" && patternType !== actualType) {
    return false;
  }
  if (patternSubtype === "*") {
    return true;
  }
  if (patternSubtype.startsWith("*+")) {
    return actualSubtype?.endsWith(patternSubtype.slice(1)) === true;
  }
  return patternSubtype === actualSubtype;
}

function requestHeader(
  headers: IncomingHeaders,
  name: string,
  separator: string,
): string | undefined {
  const value = headers[name];
  if (value === undefined) {
    return undefined;
  }
  const text =
    typeof value === "string" ? value : value.join(separator);
  return text.length === 0 ? undefined : text;
}

function requestContentType(headers: IncomingHeaders): string | undefined {
  const value = headers["content-type"];
  const text =
    typeof value === "string"
      ? value
      : value !== undefined
        ? value[0]
        : undefined;
  if (text === undefined || text.length === 0) {
    return undefined;
  }
  try {
    return parseContentType(text).type.toLowerCase();
  } catch {
    return undefined;
  }
}

/** Lazily evaluated Accept and Content-Type negotiation for one request. */
export class Accepted {
  readonly accept?: string;
  readonly contentType?: string;
  readonly #accept: string | undefined;

  constructor(accept: string | undefined, contentType: string | undefined) {
    this.#accept = accept;
    this.accept = accept;
    this.contentType = contentType;
  }

  static fromHeaders(headers: IncomingHeaders): Accepted {
    const accept = requestHeader(headers, "accept", ", ");
    return new Accepted(accept, requestContentType(headers));
  }

  /** Pick the most preferred available media type, if any. */
  bestOf(available: readonly string[]): string | undefined {
    if (available.length === 0) {
      return undefined;
    }
    try {
      return new Negotiator({
        headers: { accept: this.#accept },
      }).mediaType([...available]);
    } catch {
      return undefined;
    }
  }

  /** Whether the client accepts a specific media type. */
  accepts(mediaType: string): boolean {
    return this.bestOf([mediaType]) !== undefined;
  }
}
