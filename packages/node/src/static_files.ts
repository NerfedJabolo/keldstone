import { createReadStream, realpathSync, statSync } from "node:fs";
import { readdir, realpath, stat } from "node:fs/promises";
import * as path from "node:path";

import Negotiator from "negotiator";
import { lookup } from "mime-types";

import {
  empty,
  problem,
  problemWithHeaders,
  raw,
  redirect,
  stream,
  validateResponseHeaders,
  type ResponseHeaders,
  type RouteResponse,
} from "./response.js";
import type {
  IncomingHeaders,
  RawContext,
  RawHandler,
} from "./types.js";

const DEFAULT_CACHE_CONTROL_VALUE = "public, max-age=0, must-revalidate";
const LISTING_CONTENT_TYPE = "text/html; charset=utf-8";
const X_CONTENT_TYPE_OPTIONS = "x-content-type-options";
const MAX_RANGES = 16;
let nextBoundary = 0n;

/** Static-file mount configuration. */
export interface StaticFilesOptions {
  /** Existing directory to serve; canonicalized at registration. */
  root: string;
  /** Index-file candidates. Defaults to `["index.html"]`. */
  index?: string | readonly string[];
  /** Catch-all route parameter name. Defaults to `"path"`. */
  pathParameter?: string;
  /** Serve the root index for missing paths. */
  spaFallback?: boolean;
  /** Serve `.br`/`.gz` siblings selected by `Accept-Encoding`. Defaults to true. */
  precompressed?: boolean;
  /** Render escaped HTML listings when no index file exists. */
  directoryListing?: boolean;
  /** Response `Cache-Control` value. */
  cacheControl?: string;
}

interface StaticFileConfig {
  root: string;
  indexFiles: readonly string[];
  pathParameter: string;
  spaFallback: boolean;
  precompressed: boolean;
  directoryListing: boolean;
  cacheControl: string;
}

export interface StaticFilesMount {
  handler: RawHandler;
  pathParameter: string;
}

interface FileTarget {
  kind: "file";
  path: string;
}

interface DirectoryTarget {
  kind: "directory";
  path: string;
}

type StaticTarget = FileTarget | DirectoryTarget;

type ByteRange =
  | { kind: "full" }
  | { kind: "partial"; start: number; end: number }
  | { kind: "multiple"; parts: readonly ByteRangePart[] }
  | { kind: "unsatisfiable" };

interface ByteRangePart {
  start: number;
  end: number;
}

function resolveStaticConfig(options: StaticFilesOptions): StaticFileConfig {
  if (
    typeof options !== "object" ||
    options === null ||
    Array.isArray(options)
  ) {
    throw new TypeError("static file options must be an object");
  }
  if (typeof options.root !== "string" || options.root.length === 0) {
    throw new TypeError("static root must be a non-empty path string");
  }
  let root: string;
  try {
    root = realpathSync(options.root);
    if (!statSync(root).isDirectory()) {
      throw new Error(`static root ${JSON.stringify(options.root)} is not a directory`);
    }
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new Error(`invalid static root: ${message}`);
  }
  let indexFiles: string[];
  const rawIndex = options.index ?? ["index.html"];
  if (typeof rawIndex === "string") {
    indexFiles = [rawIndex];
  } else if (Array.isArray(rawIndex)) {
    indexFiles = [];
    for (const entry of rawIndex) {
      if (typeof entry !== "string") {
        throw new TypeError("static index files must be strings");
      }
      indexFiles.push(entry);
    }
  } else {
    throw new TypeError("static index must be a string or array");
  }
  if (
    options.pathParameter !== undefined &&
    (typeof options.pathParameter !== "string" ||
      options.pathParameter.length === 0)
  ) {
    throw new TypeError("static pathParameter must be a non-empty string");
  }
  for (const name of ["spaFallback", "precompressed", "directoryListing"] as const) {
    if (
      options[name] !== undefined &&
      typeof options[name] !== "boolean"
    ) {
      throw new TypeError(`static ${name} must be a boolean`);
    }
  }
  const cacheControl = options.cacheControl ?? DEFAULT_CACHE_CONTROL_VALUE;
  if (typeof cacheControl !== "string") {
    throw new TypeError("static cacheControl must be a string");
  }
  validateResponseHeaders({ "cache-control": cacheControl });
  return {
    root,
    indexFiles,
    pathParameter: options.pathParameter ?? "path",
    spaFallback: options.spaFallback ?? false,
    precompressed: options.precompressed ?? true,
    directoryListing: options.directoryListing ?? false,
    cacheControl,
  };
}

function withinRoot(candidate: string, root: string): boolean {
  if (candidate === root) {
    return true;
  }
  const prefix = root.endsWith(path.sep) ? root : `${root}${path.sep}`;
  return candidate.startsWith(prefix);
}

function parseRelative(relative: string): string[] | undefined {
  if (relative.includes("\\") || relative.includes("\0")) {
    return undefined;
  }
  if (relative.startsWith("/")) {
    return undefined;
  }
  const segments: string[] = [];
  for (const segment of relative.split("/")) {
    if (segment.length === 0 || segment === ".") {
      continue;
    }
    if (segment === "..") {
      return undefined;
    }
    segments.push(segment);
  }
  return segments;
}

function missingFileError(error: unknown): boolean {
  const code = (error as { code?: string }).code;
  return code === "ENOENT" || code === "ENOTDIR";
}

async function resolveIndex(
  directory: string,
  config: StaticFileConfig,
): Promise<string | undefined> {
  for (const index of config.indexFiles) {
    const candidate = path.join(directory, index);
    let resolved: string;
    try {
      resolved = await realpath(candidate);
    } catch (error) {
      if (missingFileError(error)) {
        continue;
      }
      throw error;
    }
    if (!withinRoot(resolved, config.root)) {
      continue;
    }
    try {
      const stats = await stat(resolved);
      if (stats.isFile()) {
        return resolved;
      }
    } catch (error) {
      if (!missingFileError(error)) {
        throw error;
      }
    }
  }
  return undefined;
}

async function resolveTarget(
  config: StaticFileConfig,
  segments: readonly string[],
  trailingSlash: boolean,
): Promise<StaticTarget | undefined> {
  const candidate =
    segments.length === 0
      ? config.root
      : path.join(config.root, ...segments);
  let resolved: string;
  try {
    resolved = await realpath(candidate);
  } catch (error) {
    if (missingFileError(error)) {
      return undefined;
    }
    throw error;
  }
  if (!withinRoot(resolved, config.root)) {
    return undefined;
  }
  let stats;
  try {
    stats = await stat(resolved);
  } catch (error) {
    if (missingFileError(error)) {
      return undefined;
    }
    throw error;
  }
  if (stats.isDirectory()) {
    const index = await resolveIndex(resolved, config);
    if (index !== undefined) {
      return { kind: "file", path: index };
    }
    return config.directoryListing
      ? { kind: "directory", path: resolved }
      : undefined;
  }
  if (!stats.isFile() || trailingSlash) {
    return undefined;
  }
  return { kind: "file", path: resolved };
}

function headerValues(
  headers: IncomingHeaders,
  name: string,
): string[] {
  const value = headers[name];
  if (value === undefined) {
    return [];
  }
  return typeof value === "string" ? [value] : [...value];
}

function headerValue(
  headers: IncomingHeaders,
  name: string,
): string | undefined {
  return headerValues(headers, name)[0];
}

function acceptsEncoding(
  headers: IncomingHeaders,
  encoding: "br" | "gzip",
): boolean {
  const values = headerValues(headers, "accept-encoding");
  const accept = values.length === 0 ? undefined : values.join(", ");
  try {
    return (
      new Negotiator({ headers: { "accept-encoding": accept } }).encodings([
        encoding,
      ]).length > 0
    );
  } catch {
    return false;
  }
}

async function selectEncoding(
  original: string,
  config: StaticFileConfig,
  headers: IncomingHeaders,
): Promise<{ path: string; encoding?: "br" | "gzip" }> {
  if (!config.precompressed) {
    return { path: original };
  }
  for (const [encoding, suffix] of [
    ["br", ".br"],
    ["gzip", ".gz"],
  ] as const) {
    if (!acceptsEncoding(headers, encoding)) {
      continue;
    }
    const candidate = `${original}${suffix}`;
    let resolved: string;
    try {
      resolved = await realpath(candidate);
    } catch (error) {
      if (missingFileError(error)) {
        continue;
      }
      throw error;
    }
    if (!withinRoot(resolved, config.root)) {
      continue;
    }
    try {
      if ((await stat(resolved)).isFile()) {
        return { path: resolved, encoding };
      }
    } catch (error) {
      if (!missingFileError(error)) {
        throw error;
      }
    }
  }
  return { path: original };
}

function parseHttpDate(value: string): number | undefined {
  const parsed = Date.parse(value);
  return Number.isNaN(parsed) ? undefined : parsed;
}

function etagMatches(candidate: string, etag: string): boolean {
  if (candidate === "*") {
    return true;
  }
  const normalizedCandidate = candidate.startsWith("W/")
    ? candidate.slice(2)
    : candidate;
  const normalizedEtag = etag.startsWith("W/") ? etag.slice(2) : etag;
  return normalizedCandidate === normalizedEtag;
}

function notModified(
  ctx: RawContext,
  etag: string,
  modifiedSeconds: number | undefined,
): boolean {
  const ifNoneMatch = headerValues(ctx.headers, "if-none-match");
  if (ifNoneMatch.length > 0) {
    for (const value of ifNoneMatch) {
      for (const candidate of value.split(",")) {
        if (etagMatches(candidate.trim(), etag)) {
          return true;
        }
      }
    }
    return false;
  }
  if (modifiedSeconds === undefined) {
    return false;
  }
  const ifModifiedSince = headerValue(ctx.headers, "if-modified-since");
  if (ifModifiedSince === undefined) {
    return false;
  }
  const since = parseHttpDate(ifModifiedSince);
  if (since === undefined) {
    return false;
  }
  return modifiedSeconds <= Math.floor(since / 1000);
}

function ifRangeMatches(
  ctx: RawContext,
  etag: string,
  modifiedSeconds: number | undefined,
): boolean {
  const ifRange = headerValue(ctx.headers, "if-range");
  if (ifRange === undefined) {
    return true;
  }
  const value = ifRange.trim();
  if (value.startsWith("W/") || value.startsWith("w/")) {
    return false;
  }
  if (value.startsWith('"')) {
    return value === etag;
  }
  const date = parseHttpDate(value);
  if (date === undefined || modifiedSeconds === undefined) {
    return false;
  }
  return modifiedSeconds === Math.floor(date / 1000);
}

function parseDecimal(value: string): number | undefined {
  if (!/^[0-9]+$/.test(value)) {
    return undefined;
  }
  const number = Number(value);
  return Number.isSafeInteger(number) ? number : undefined;
}

function parseRange(value: string, length: number): ByteRange {
  const trimmed = value.trim();
  if (!trimmed.startsWith("bytes=")) {
    return { kind: "full" };
  }
  const parts = trimmed
    .slice("bytes=".length)
    .split(",")
    .map((part) => part.trim());
  if (parts.length === 0 || parts.length > MAX_RANGES) {
    return { kind: "full" };
  }
  const ranges: ByteRangePart[] = [];
  for (const part of parts) {
    if (part.length === 0) {
      return { kind: "full" };
    }
    const dash = part.indexOf("-");
    if (dash === -1) {
      return { kind: "full" };
    }
    const startText = part.slice(0, dash).trim();
    const endText = part.slice(dash + 1).trim();
    if (startText.length === 0) {
      const suffix = parseDecimal(endText);
      if (suffix === undefined) {
        return { kind: "full" };
      }
      if (suffix === 0 || length === 0) {
        continue;
      }
      ranges.push({
        start: Math.max(0, length - suffix),
        end: length - 1,
      });
      continue;
    }
    const start = parseDecimal(startText);
    if (start === undefined) {
      return { kind: "full" };
    }
    if (start >= length) {
      continue;
    }
    if (endText.length === 0) {
      ranges.push({ start, end: length - 1 });
      continue;
    }
    const end = parseDecimal(endText);
    if (end === undefined) {
      return { kind: "full" };
    }
    if (end < start) {
      continue;
    }
    ranges.push({ start, end: Math.min(end, length - 1) });
  }
  if (ranges.length === 0) {
    return { kind: "unsatisfiable" };
  }
  if (ranges.length === 1) {
    const part = ranges[0];
    return { kind: "partial", start: part.start, end: part.end };
  }
  return { kind: "multiple", parts: ranges };
}

function multipartBoundary(): string {
  const counter = nextBoundary;
  nextBoundary += 1n;
  return `keldstone-${process.hrtime.bigint().toString(16)}-${counter.toString(16)}`;
}

function multipartPartHeader(
  boundary: string,
  contentType: string,
  part: ByteRangePart,
  length: number,
): string {
  return (
    `--${boundary}\r\n` +
    `Content-Type: ${contentType}\r\n` +
    `Content-Range: bytes ${part.start}-${part.end}/${length}\r\n\r\n`
  );
}

function multipartLength(
  parts: readonly ByteRangePart[],
  boundary: string,
  contentType: string,
  length: number,
): number {
  let total = 0;
  for (const part of parts) {
    total += Buffer.byteLength(
      multipartPartHeader(boundary, contentType, part, length),
    );
    total += part.end - part.start + 1 + 2;
  }
  return total + Buffer.byteLength(`--${boundary}--\r\n`);
}

async function* multipartStream(
  filePath: string,
  parts: readonly ByteRangePart[],
  boundary: string,
  contentType: string,
  length: number,
): AsyncGenerator<string | Buffer> {
  for (const part of parts) {
    yield multipartPartHeader(boundary, contentType, part, length);
    for await (const chunk of createReadStream(filePath, {
      start: part.start,
      end: part.end,
    })) {
      yield chunk as Buffer;
    }
    yield "\r\n";
  }
  yield `--${boundary}--\r\n`;
}

async function* emptyStream(): AsyncGenerator<Buffer> {
  // Intentionally empty; used for HEAD and zero-length bodies.
}

function percentEncodeSegment(value: string): string {
  let encoded = "";
  for (const byte of Buffer.from(value, "utf8")) {
    if (
      (byte >= 0x30 && byte <= 0x39) ||
      (byte >= 0x41 && byte <= 0x5a) ||
      (byte >= 0x61 && byte <= 0x7a) ||
      byte === 0x2d ||
      byte === 0x2e ||
      byte === 0x5f ||
      byte === 0x7e
    ) {
      encoded += String.fromCharCode(byte);
    } else {
      encoded += `%${byte.toString(16).toUpperCase().padStart(2, "0")}`;
    }
  }
  return encoded;
}

function htmlEscape(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

async function renderDirectory(
  config: StaticFileConfig,
  directory: string,
): Promise<string> {
  const entries: [string, boolean][] = [];
  const dirents = await readdir(directory, { withFileTypes: true });
  for (const entry of dirents) {
    const candidate = path.join(directory, entry.name);
    let resolved: string;
    try {
      resolved = await realpath(candidate);
    } catch {
      continue;
    }
    if (!withinRoot(resolved, config.root)) {
      continue;
    }
    try {
      const stats = await stat(resolved);
      if (stats.isDirectory()) {
        entries.push([entry.name, true]);
      } else if (stats.isFile()) {
        entries.push([entry.name, false]);
      }
    } catch {
      // Skip entries that cannot be inspected.
    }
  }
  entries.sort((left, right) => {
    const leftLower = left[0].toLowerCase();
    const rightLower = right[0].toLowerCase();
    if (leftLower < rightLower) {
      return -1;
    }
    if (leftLower > rightLower) {
      return 1;
    }
    if (left[0] < right[0]) {
      return -1;
    }
    if (left[0] > right[0]) {
      return 1;
    }
    return 0;
  });
  const relative = path.relative(config.root, directory).replaceAll("\\", "/");
  const title = relative.length === 0 ? "/" : `/${relative}/`;
  let html =
    "<!doctype html>\n<html>\n<head><meta charset=\"utf-8\">" +
    `<title>Index of ${htmlEscape(title)}</title></head>\n<body>\n` +
    `<h1>Index of ${htmlEscape(title)}</h1>\n<ul>\n`;
  if (directory !== config.root) {
    html += "<li><a href=\"../\">../</a></li>\n";
  }
  for (const [name, isDirectory] of entries) {
    const suffix = isDirectory ? "/" : "";
    const href = `${percentEncodeSegment(name)}${suffix}`;
    html += `<li><a href="${htmlEscape(href)}">${htmlEscape(name)}${suffix}</a></li>\n`;
  }
  html += "</ul>\n</body>\n</html>\n";
  return html;
}

async function serveDirectory(
  ctx: RawContext,
  directory: string,
  config: StaticFileConfig,
): Promise<RouteResponse> {
  if (!ctx.path.endsWith("/")) {
    let location = `${ctx.path}/`;
    if (ctx.rawQuery !== undefined && ctx.rawQuery.length > 0) {
      location += `?${ctx.rawQuery}`;
    }
    return redirect(location, 308);
  }
  const html = await renderDirectory(config, directory);
  return raw(Buffer.from(html, "utf8"), {
    status: 200,
    headers: {
      "content-type": LISTING_CONTENT_TYPE,
      [X_CONTENT_TYPE_OPTIONS]: "nosniff",
      "cache-control": config.cacheControl,
    },
  });
}

function buildHeaders(
  config: StaticFileConfig,
  contentType: string | undefined,
  etag: string,
  lastModified: string | undefined,
  encoding: "br" | "gzip" | undefined,
  content: boolean,
): ResponseHeaders {
  const headers: ResponseHeaders = {
    etag,
    "cache-control": config.cacheControl,
  };
  if (lastModified !== undefined) {
    headers["last-modified"] = lastModified;
  }
  if (config.precompressed) {
    headers.vary = "Accept-Encoding";
  }
  if (encoding !== undefined) {
    headers["content-encoding"] = encoding;
  }
  if (content) {
    headers["content-type"] = contentType ?? "application/octet-stream";
    headers["accept-ranges"] = "bytes";
    headers[X_CONTENT_TYPE_OPTIONS] = "nosniff";
  }
  return headers;
}

async function serveFile(
  ctx: RawContext,
  original: string,
  config: StaticFileConfig,
): Promise<RouteResponse> {
  const contentType = lookup(original) || "application/octet-stream";
  const selected = await selectEncoding(original, config, ctx.headers);
  let stats;
  try {
    stats = await stat(selected.path, { bigint: true });
  } catch {
    return problem(404, "Not Found");
  }
  if (!stats.isFile()) {
    return problem(404, "Not Found");
  }
  if (stats.size > BigInt(Number.MAX_SAFE_INTEGER)) {
    return problem(500, "Internal Server Error");
  }
  const length = Number(stats.size);
  const mtimeNs = stats.mtimeNs >= 0n ? stats.mtimeNs : 0n;
  const etag = `"${stats.size.toString(16)}-${mtimeNs.toString(16)}"`;
  const lastModified =
    stats.mtimeNs >= 0n
      ? new Date(Number(stats.mtimeNs / 1_000_000n)).toUTCString()
      : undefined;
  const modifiedSeconds =
    stats.mtimeNs >= 0n
      ? Number(stats.mtimeNs / 1_000_000_000n)
      : undefined;

  if (notModified(ctx, etag, modifiedSeconds)) {
    return empty(
      304,
      buildHeaders(
        config,
        contentType,
        etag,
        lastModified,
        selected.encoding,
        false,
      ),
    );
  }

  const rangeHeader = headerValue(ctx.headers, "range");
  const range =
    rangeHeader !== undefined &&
    ifRangeMatches(ctx, etag, modifiedSeconds)
      ? parseRange(rangeHeader, length)
      : ({ kind: "full" } as const);

  if (range.kind === "unsatisfiable") {
    return empty(416, {
      ...buildHeaders(
        config,
        contentType,
        etag,
        lastModified,
        selected.encoding,
        true,
      ),
      "content-range": `bytes */${length}`,
    });
  }

  const validators = buildHeaders(
    config,
    contentType,
    etag,
    lastModified,
    selected.encoding,
    true,
  );

  if (range.kind === "multiple") {
    const boundary = multipartBoundary();
    const total = multipartLength(
      range.parts,
      boundary,
      contentType,
      length,
    );
    const headers: ResponseHeaders = {
      ...validators,
      "content-type": `multipart/byteranges; boundary=${boundary}`,
    };
    const body =
      ctx.method === "HEAD"
        ? stream(emptyStream(), {
            status: 206,
            headers,
            contentLength: total,
          })
        : stream(
            multipartStream(
              selected.path,
              range.parts,
              boundary,
              contentType,
              length,
            ),
            {
              status: 206,
              headers,
              contentLength: total,
            },
          );
    return body;
  }

  let status = 200;
  let start = 0;
  let end = length - 1;
  let bodyLength = length;
  let headers: ResponseHeaders = validators;
  if (range.kind === "partial") {
    status = 206;
    start = range.start;
    end = range.end;
    bodyLength = end - start + 1;
    headers = {
      ...validators,
      "content-range": `bytes ${start}-${end}/${length}`,
    };
  }
  if (ctx.method === "HEAD" || bodyLength === 0) {
    return stream(emptyStream(), {
      status,
      headers,
      contentLength: bodyLength,
    });
  }
  return stream(
    createReadStream(selected.path, { start, end }),
    {
      status,
      headers,
      contentLength: bodyLength,
    },
  );
}

/** Build a raw static-file handler and its configured path-parameter name. */
export function createStaticMount(options: StaticFilesOptions): StaticFilesMount {
  const config = resolveStaticConfig(options);
  const handler: RawHandler = async (ctx: RawContext) => {
    if (ctx.method !== "GET" && ctx.method !== "HEAD") {
      return problemWithHeaders(
        405,
        "Method Not Allowed",
        undefined,
        { Allow: "GET, HEAD" },
      );
    }
    const rawRelative =
      typeof ctx.params[config.pathParameter] === "string"
        ? ctx.params[config.pathParameter]
        : "";
    const relative = rawRelative as string;
    const trailingSlash = relative.endsWith("/");
    const segments = parseRelative(relative);
    if (segments === undefined) {
      return problem(400, "Bad Request", "invalid static path");
    }
    let target = await resolveTarget(config, segments, trailingSlash);
    if (target === undefined && config.spaFallback) {
      const index = await resolveIndex(config.root, config);
      if (index !== undefined) {
        target = { kind: "file", path: index };
      }
    }
    if (target === undefined) {
      return problem(404, "Not Found");
    }
    if (target.kind === "directory") {
      return serveDirectory(ctx, target.path, config);
    }
    return serveFile(ctx, target.path, config);
  };
  return { handler, pathParameter: config.pathParameter };
}
