import { Buffer } from "node:buffer";
import { TextDecoder } from "node:util";

import type { ValidationIssue } from "./response.js";
import type { RawQuery } from "./types.js";

const UTF8 = new TextDecoder("utf-8", { fatal: true });

/** A parsed request target. */
export interface ParsedTarget {
  asterisk: boolean;
  path: string;
  query?: string;
}

/** Parse an origin-form, absolute-form, or asterisk target. */
export function parseTarget(raw: string): ParsedTarget | undefined {
  if (raw === "*") {
    return { asterisk: true, path: "*" };
  }
  if (raw.startsWith("/")) {
    const queryIndex = raw.indexOf("?");
    return queryIndex === -1
      ? { asterisk: false, path: raw }
      : {
          asterisk: false,
          path: raw.slice(0, queryIndex),
          query: raw.slice(queryIndex + 1),
        };
  }
  const scheme = /^[A-Za-z][A-Za-z0-9+.-]*:\/\//.exec(raw);
  if (scheme === null) {
    return undefined;
  }
  const afterScheme = raw.slice(scheme[0].length);
  const delimiter = afterScheme.search(/[/?]/);
  if (delimiter === -1) {
    return { asterisk: false, path: "/" };
  }
  if (afterScheme[delimiter] === "?") {
    return {
      asterisk: false,
      path: "/",
      query: afterScheme.slice(delimiter + 1),
    };
  }
  const queryIndex = afterScheme.indexOf("?", delimiter);
  if (queryIndex === -1) {
    return { asterisk: false, path: afterScheme.slice(delimiter) };
  }
  return {
    asterisk: false,
    path: afterScheme.slice(delimiter, queryIndex),
    query: afterScheme.slice(queryIndex + 1),
  };
}

/** Defensively define an own property, including `__proto__`. */
export function defineValue(
  target: Record<string, unknown>,
  name: string,
  value: unknown,
): void {
  if (name === "__proto__") {
    Object.defineProperty(target, name, {
      value,
      enumerable: true,
      configurable: true,
      writable: true,
    });
  } else {
    target[name] = value;
  }
}

/** Add a possibly repeated field value, producing arrays for duplicates. */
export function addValue(
  target: Record<string, string | string[]>,
  name: string,
  value: string,
): void {
  if (Object.hasOwn(target, name)) {
    const existing = target[name];
    if (Array.isArray(existing)) {
      existing.push(value);
    } else {
      defineValue(target, name, [existing, value]);
    }
  } else {
    defineValue(target, name, value);
  }
}

function percentDecode(
  input: string,
  plusAsSpace: boolean,
): string | undefined {
  if (!input.includes("%") && !(plusAsSpace && input.includes("+"))) {
    return input;
  }
  const source = Buffer.from(input, "latin1");
  const bytes: number[] = [];
  for (let index = 0; index < source.length; index += 1) {
    const byte = source[index];
    if (byte === 0x25) {
      const high = source[index + 1];
      const low = source[index + 2];
      const highValue = hexValue(high);
      const lowValue = hexValue(low);
      if (highValue === undefined || lowValue === undefined) {
        return undefined;
      }
      bytes.push((highValue << 4) | lowValue);
      index += 2;
    } else if (plusAsSpace && byte === 0x2b) {
      bytes.push(0x20);
    } else {
      bytes.push(byte);
    }
  }
  try {
    return UTF8.decode(Uint8Array.from(bytes));
  } catch {
    return undefined;
  }
}

function hexValue(byte: number | undefined): number | undefined {
  if (byte === undefined) {
    return undefined;
  }
  if (byte >= 0x30 && byte <= 0x39) {
    return byte - 0x30;
  }
  if (byte >= 0x41 && byte <= 0x46) {
    return byte - 0x41 + 10;
  }
  if (byte >= 0x61 && byte <= 0x66) {
    return byte - 0x61 + 10;
  }
  return undefined;
}

function pointerSegment(name: string): string {
  return name.replaceAll("~", "~0").replaceAll("/", "~1");
}

/** Decode path captures into a parameter object. */
export function decodePathParams(
  names: readonly string[],
  captures: readonly string[],
): { params: Record<string, string>; issue?: ValidationIssue } {
  if (names.length !== captures.length) {
    return {
      params: {},
      issue: {
        pointer: "#/path",
        code: "invalid_path_mapping",
        message: "path parameter names do not match captured values",
      },
    };
  }
  const params: Record<string, string> = {};
  for (let index = 0; index < names.length; index += 1) {
    const name = names[index];
    const decoded = percentDecode(captures[index], false);
    if (decoded === undefined) {
      return {
        params: {},
        issue: {
          pointer: `#/path/${pointerSegment(name)}`,
          code: "invalid_encoding",
          message: "path parameter is not valid percent-encoded UTF-8",
        },
      };
    }
    defineValue(params, name, decoded);
  }
  return { params };
}

/** Parse a raw query string with Keldstone's form-style semantics. */
export function parseQuery(raw: string | undefined): {
  query: RawQuery;
  issue?: ValidationIssue;
} {
  const query: RawQuery = {};
  if (raw === undefined || raw.length === 0) {
    return { query };
  }
  for (const pair of raw.split("&")) {
    if (pair.length === 0) {
      continue;
    }
    const equals = pair.indexOf("=");
    const rawKey = equals === -1 ? pair : pair.slice(0, equals);
    const rawValue = equals === -1 ? "" : pair.slice(equals + 1);
    const key = percentDecode(rawKey, true);
    const value = percentDecode(rawValue, true);
    if (key === undefined || value === undefined) {
      return {
        query,
        issue: {
          pointer: "#/query",
          code: "invalid_encoding",
          message: "query string contains invalid percent-encoded UTF-8",
        },
      };
    }
    addValue(query, key, value);
  }
  return { query };
}
