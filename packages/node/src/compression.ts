import { Buffer } from "node:buffer";
import { Readable, type Transform } from "node:stream";
import * as zlib from "node:zlib";

import Negotiator from "negotiator";

import {
  responseParts,
  withResponseBody,
  withResponseHeaders,
  type RouteResponse,
} from "./response.js";

/** Content codings supported by the Node adapter. */
export type CompressionEncoding = "gzip" | "deflate" | "br" | "zstd";

/** Response compression configuration. */
export interface CompressionOptions {
  /** Minimum response body size to compress. Defaults to 1024 bytes. */
  minSize?: number;
  /** Server preference order of response codings. Defaults to `["gzip"]`. */
  encodings?: readonly CompressionEncoding[];
  /** gzip level, clamped to 0–9. Defaults to 6. */
  gzipLevel?: number;
  /** zlib-wrapped deflate level, clamped to 0–9. Defaults to 6. */
  deflateLevel?: number;
  /** Brotli quality, clamped to 0–11. Defaults to 4. */
  brotliQuality?: number;
  /** Zstandard level, clamped to -7–22. Defaults to 3. */
  zstdLevel?: number;
  /** Compress eligible streaming responses as well as buffered bodies. Defaults to false. */
  streaming?: boolean;
}

/** Fully resolved response compression configuration. */
export interface ResolvedCompressionOptions {
  minSize: number;
  encodings: CompressionEncoding[];
  gzipLevel: number;
  deflateLevel: number;
  brotliQuality: number;
  zstdLevel: number;
  streaming: boolean;
}

/** Request decompression configuration. */
export interface RequestDecompressionOptions {
  /** Accepted request content codings. Defaults to every available codec. */
  encodings?: readonly CompressionEncoding[];
  /** Maximum decoded request-body size. Defaults to 1 MiB. */
  maxBodyBytes?: number;
}

/** Fully resolved request decompression configuration. */
export interface ResolvedRequestDecompressionOptions {
  encodings: CompressionEncoding[];
  maxBodyBytes: number;
}

const ENCODINGS: ReadonlySet<CompressionEncoding> = new Set([
  "gzip",
  "deflate",
  "br",
  "zstd",
]);

function hasFunction(name: string): boolean {
  return typeof (zlib as unknown as Record<string, unknown>)[name] === "function";
}

/** Whether the current Node runtime provides a content coding. */
export function encodingAvailable(encoding: CompressionEncoding): boolean {
  switch (encoding) {
    case "gzip":
      return hasFunction("gzip") && hasFunction("gunzip");
    case "deflate":
      return hasFunction("deflate") && hasFunction("inflate");
    case "br":
      return (
        hasFunction("brotliCompress") &&
        hasFunction("brotliDecompress")
      );
    case "zstd":
      return (
        hasFunction("zstdCompress") &&
        hasFunction("zstdDecompress")
      );
  }
}

function encodingList(
  value: unknown,
  fallback: readonly CompressionEncoding[],
  field: string,
): CompressionEncoding[] {
  if (value === undefined) {
    return [...fallback];
  }
  if (!Array.isArray(value)) {
    throw new TypeError(`${field} must be an array of encodings`);
  }
  const result: CompressionEncoding[] = [];
  for (const entry of value) {
    if (typeof entry !== "string" || !ENCODINGS.has(entry as CompressionEncoding)) {
      throw new TypeError(`${field} contains an unknown encoding`);
    }
    if (!result.includes(entry as CompressionEncoding)) {
      result.push(entry as CompressionEncoding);
    }
  }
  return result;
}

function integerOption(
  value: number | undefined,
  fallback: number,
  minimum: number,
  maximum: number,
  name: string,
  positive = false,
): number {
  if (value === undefined) {
    return fallback;
  }
  if (!Number.isSafeInteger(value) || (positive && value < 1)) {
    throw new RangeError(`${name} must be a safe integer`);
  }
  return Math.min(maximum, Math.max(minimum, value));
}

/** Normalize response compression options. */
export function resolveCompressionOptions(
  input: CompressionOptions,
): ResolvedCompressionOptions {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("compression must be an object");
  }
  if (input.streaming !== undefined && typeof input.streaming !== "boolean") {
    throw new TypeError("compression.streaming must be a boolean");
  }
  const requested = encodingList(
    input.encodings,
    ["gzip"],
    "compression.encodings",
  );
  return {
    minSize: integerOption(
      input.minSize,
      1024,
      0,
      Number.MAX_SAFE_INTEGER,
      "compression.minSize",
    ),
    encodings: requested.filter(encodingAvailable),
    gzipLevel: integerOption(
      input.gzipLevel,
      6,
      0,
      9,
      "compression.gzipLevel",
    ),
    deflateLevel: integerOption(
      input.deflateLevel,
      6,
      0,
      9,
      "compression.deflateLevel",
    ),
    brotliQuality: integerOption(
      input.brotliQuality,
      4,
      0,
      11,
      "compression.brotliQuality",
    ),
    zstdLevel: integerOption(
      input.zstdLevel,
      3,
      -7,
      22,
      "compression.zstdLevel",
    ),
    streaming: input.streaming ?? false,
  };
}

const DEFAULT_DECOMPRESSION_ENCODINGS: readonly CompressionEncoding[] = [
  "gzip",
  "deflate",
  "br",
  "zstd",
];

/** Normalize request decompression options. */
export function resolveRequestDecompressionOptions(
  input: RequestDecompressionOptions,
): ResolvedRequestDecompressionOptions {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("requestDecompression must be an object");
  }
  const fallback = DEFAULT_DECOMPRESSION_ENCODINGS.filter(
    encodingAvailable,
  );
  return {
    encodings: encodingList(
      input.encodings,
      fallback,
      "requestDecompression.encodings",
    ),
    maxBodyBytes: integerOption(
      input.maxBodyBytes,
      1024 * 1024,
      1,
      Number.MAX_SAFE_INTEGER,
      "requestDecompression.maxBodyBytes",
      true,
    ),
  };
}

function compressibleContentType(value: string | undefined): boolean {
  if (value === undefined) {
    return false;
  }
  const mediaType = value.split(";", 1)[0].trim().toLowerCase();
  if (mediaType.length === 0) {
    return false;
  }
  return (
    mediaType.startsWith("text/") ||
    mediaType === "application/json" ||
    mediaType === "application/problem+json" ||
    mediaType === "application/javascript" ||
    mediaType === "application/xml" ||
    mediaType === "image/svg+xml" ||
    (mediaType.startsWith("application/") &&
      (mediaType.endsWith("+json") || mediaType.endsWith("+xml")))
  );
}

function appendVary(
  current: string | string[] | undefined,
  token: string,
): string {
  const values = (Array.isArray(current) ? current : current === undefined ? [] : [current])
    .flatMap((value) => value.split(","))
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
  const lower = token.toLowerCase();
  if (
    values.includes("*") ||
    values.some((value) => value.toLowerCase() === lower)
  ) {
    return Array.isArray(current) ? current.join(", ") : (current ?? "");
  }
  if (current === undefined) {
    return token;
  }
  return `${Array.isArray(current) ? current.join(", ") : current}, ${token}`;
}

function headerValues(
  headers: readonly { name: string; value: string }[],
  name: string,
): string[] {
  const lower = name.toLowerCase();
  return headers
    .filter((header) => header.name.toLowerCase() === lower)
    .map((header) => header.value);
}

function selectEncoding(
  options: ResolvedCompressionOptions,
  acceptEncoding: string | readonly string[] | undefined,
): CompressionEncoding | undefined {
  if (options.encodings.length === 0) {
    return undefined;
  }
  const header =
    typeof acceptEncoding === "string"
      ? acceptEncoding
      : acceptEncoding === undefined
        ? undefined
        : acceptEncoding.join(", ");
  try {
    const preferred = new Negotiator({
      headers: { "accept-encoding": header },
    }).encodings([...options.encodings]);
    return options.encodings.find((encoding) =>
      preferred.includes(encoding),
    );
  } catch {
    return undefined;
  }
}

function writeCompressed(
  promise: Promise<Buffer>,
): Promise<Buffer> {
  return promise;
}

function asyncCompress(
  encoding: CompressionEncoding,
  body: Buffer,
  options: ResolvedCompressionOptions,
): Promise<Buffer> {
  return writeCompressed(
    new Promise<Buffer>((resolve, reject) => {
      const done = (error: Error | null, result?: Buffer) => {
        if (error !== null) {
          reject(error);
        } else {
          resolve(result as Buffer);
        }
      };
      switch (encoding) {
        case "gzip":
          zlib.gzip(body, { level: options.gzipLevel }, done);
          break;
        case "deflate":
          zlib.deflate(body, { level: options.deflateLevel }, done);
          break;
        case "br":
          zlib.brotliCompress(
            body,
            {
              params: {
                [zlib.constants.BROTLI_PARAM_QUALITY]:
                  options.brotliQuality,
              },
            },
            done,
          );
          break;
        case "zstd":
          zlib.zstdCompress(
            body,
            {
              params: {
                [zlib.constants.ZSTD_c_compressionLevel]:
                  options.zstdLevel,
              },
            },
            done,
          );
          break;
      }
    }),
  );
}

function encodeHeader(encoding: CompressionEncoding): string {
  return encoding;
}

/** Result of preparing a streaming response for compression. */
export interface PreparedStreamCompression {
  response: RouteResponse;
  encoding?: CompressionEncoding;
}

/**
 * Prepare an eligible streaming response for compression. The caller owns
 * piping the body through {@link createStreamCompressor} and must remove any
 * original content length before writing headers.
 */
export function prepareStreamCompression(
  response: RouteResponse,
  options: ResolvedCompressionOptions,
  acceptEncoding: string | readonly string[] | undefined,
): PreparedStreamCompression {
  if (!options.streaming || options.encodings.length === 0) {
    return { response };
  }
  const parts = responseParts(response);
  if (parts.stream === undefined) {
    return { response };
  }
  if (
    parts.status === 204 ||
    parts.status === 205 ||
    parts.status === 304 ||
    parts.status < 200
  ) {
    return { response };
  }
  if (headerValues(parts.headers, "content-encoding").length > 0) {
    return { response };
  }
  const contentType = headerValues(parts.headers, "content-type")[0];
  if (
    !compressibleContentType(contentType) ||
    contentType?.split(";", 1)[0].trim().toLowerCase() === "text/event-stream"
  ) {
    return { response };
  }
  const vary = appendVary(parts.writeHeaders.vary, "Accept-Encoding");
  const encoding = selectEncoding(options, acceptEncoding);
  if (encoding === undefined) {
    return { response: withResponseHeaders(response, { vary }) };
  }
  return {
    response: withResponseHeaders(response, {
      "content-encoding": encodeHeader(encoding),
      vary,
    }),
    encoding,
  };
}

/** Create a zlib transform for one selected response coding. */
export function createStreamCompressor(
  encoding: CompressionEncoding,
  options: ResolvedCompressionOptions,
): Transform {
  switch (encoding) {
    case "gzip":
      return zlib.createGzip({ level: options.gzipLevel });
    case "deflate":
      return zlib.createDeflate({ level: options.deflateLevel });
    case "br":
      return zlib.createBrotliCompress({
        params: {
          [zlib.constants.BROTLI_PARAM_QUALITY]: options.brotliQuality,
        },
      });
    case "zstd":
      return zlib.createZstdCompress({
        params: {
          [zlib.constants.ZSTD_c_compressionLevel]: options.zstdLevel,
        },
      });
  }
}

/**
 * Compress eligible buffered responses. Streaming responses and SSE are
 * returned unchanged.
 */
export async function compressResponse(
  response: RouteResponse,
  options: ResolvedCompressionOptions,
  acceptEncoding: string | readonly string[] | undefined,
): Promise<RouteResponse> {
  if (options.encodings.length === 0) {
    return response;
  }
  const parts = responseParts(response);
  if (parts.stream !== undefined || parts.body === undefined) {
    return response;
  }
  if (
    parts.status === 204 ||
    parts.status === 205 ||
    parts.status === 304 ||
    parts.status < 200
  ) {
    return response;
  }
  if (headerValues(parts.headers, "content-encoding").length > 0) {
    return response;
  }
  if (!compressibleContentType(headerValues(parts.headers, "content-type")[0])) {
    return response;
  }
  const original = parts.body;
  if (original.length === 0 || original.length < options.minSize) {
    return response;
  }
  const vary = appendVary(parts.writeHeaders.vary, "Accept-Encoding");
  const encoding = selectEncoding(options, acceptEncoding);
  if (encoding === undefined) {
    return withResponseHeaders(response, { vary });
  }
  try {
    const compressed = await asyncCompress(encoding, original, options);
    if (compressed.length >= original.length) {
      return withResponseHeaders(response, { vary });
    }
    return withResponseBody(response, compressed, {
      "content-encoding": encodeHeader(encoding),
      vary,
    });
  } catch {
    return withResponseHeaders(response, { vary });
  }
}

/** A malformed, unsupported, or oversized encoded request body. */
export class RequestDecompressionError extends Error {
  readonly status: 400 | 413 | 415;
  readonly title: string;
  readonly detail: string;

  constructor(
    status: 400 | 413 | 415,
    title: string,
    detail: string,
  ) {
    super(detail);
    this.name = "RequestDecompressionError";
    this.status = status;
    this.title = title;
    this.detail = detail;
  }
}

function decompressionError(
  status: 400 | 413 | 415,
  title: string,
  detail: string,
): RequestDecompressionError {
  return new RequestDecompressionError(status, title, detail);
}

/** Resolve a request `Content-Encoding` header against the configured policy. */
export function resolveRequestEncoding(
  header: string | readonly string[] | undefined,
  options: ResolvedRequestDecompressionOptions,
): CompressionEncoding | undefined {
  if (header === undefined) {
    return undefined;
  }
  const values = typeof header === "string" ? [header] : header;
  let selected: CompressionEncoding | undefined;
  for (const value of values) {
    for (const rawToken of value.split(",")) {
      const token = rawToken.trim();
      if (token.length === 0) {
        continue;
      }
      if (token.toLowerCase() === "identity") {
        continue;
      }
      const encoding =
        token.toLowerCase() === "gzip"
          ? "gzip"
          : token.toLowerCase() === "deflate"
            ? "deflate"
            : token.toLowerCase() === "br"
              ? "br"
              : token.toLowerCase() === "zstd"
                ? "zstd"
                : undefined;
      if (encoding === undefined) {
        throw decompressionError(
          415,
          "Unsupported Media Type",
          "unsupported request Content-Encoding",
        );
      }
      if (
        !options.encodings.includes(encoding) ||
        !encodingAvailable(encoding)
      ) {
        throw decompressionError(
          415,
          "Unsupported Media Type",
          "unsupported request Content-Encoding",
        );
      }
      if (selected !== undefined) {
        throw decompressionError(
          415,
          "Unsupported Media Type",
          "stacked request Content-Encoding values are not supported",
        );
      }
      selected = encoding;
    }
  }
  return selected;
}

function decompressAsync(
  encoding: CompressionEncoding,
  body: Buffer,
  maxBodyBytes: number,
): Promise<Buffer> {
  return new Promise<Buffer>((resolve, reject) => {
    const done = (error: Error | null, result?: Buffer) => {
      if (error !== null) {
        if (
          (error as Error & { code?: string }).code ===
          "ERR_BUFFER_TOO_LARGE"
        ) {
          reject(
            decompressionError(
              413,
              "Payload Too Large",
              "decoded request body exceeds the configured limit",
            ),
          );
        } else {
          reject(
            decompressionError(
              400,
              "Bad Request",
              "request body is not valid for its Content-Encoding",
            ),
          );
        }
        return;
      }
      resolve(result as Buffer);
    };
    switch (encoding) {
      case "gzip":
        zlib.gunzip(body, { maxOutputLength: maxBodyBytes }, done);
        break;
      case "deflate":
        zlib.inflate(body, { maxOutputLength: maxBodyBytes }, done);
        break;
      case "br":
        zlib.brotliDecompress(
          body,
          { maxOutputLength: maxBodyBytes },
          done,
        );
        break;
      case "zstd":
        zlib.zstdDecompress(
          body,
          { maxOutputLength: maxBodyBytes },
          done,
        );
        break;
    }
  });
}

/** Decode a buffered request body with the configured bounded codec. */
export async function decompressRequestBody(
  body: Buffer,
  encoding: CompressionEncoding,
  maxBodyBytes: number,
): Promise<Buffer> {
  if (!encodingAvailable(encoding)) {
    throw decompressionError(
      415,
      "Unsupported Media Type",
      "unsupported request Content-Encoding",
    );
  }
  return decompressAsync(encoding, body, maxBodyBytes);
}

/** Create a zlib transform for one supported request content coding. */
export function createStreamDecompressor(
  encoding: CompressionEncoding,
): Transform {
  switch (encoding) {
    case "gzip":
      return zlib.createGunzip();
    case "deflate":
      return zlib.createInflate();
    case "br":
      return zlib.createBrotliDecompress();
    case "zstd":
      return zlib.createZstdDecompress();
  }
}

/**
 * Decode one streamed request body with a bounded codec and decoded-size cap.
 * Codec failures become 400 RequestDecompressionError values; exceeding the
 * decoded cap becomes 413.
 */
export async function* decompressRequestBodyStream(
  source: AsyncIterable<Buffer | Uint8Array>,
  encoding: CompressionEncoding,
  maxBodyBytes: number,
): AsyncGenerator<Buffer> {
  if (!encodingAvailable(encoding)) {
    throw decompressionError(
      415,
      "Unsupported Media Type",
      "unsupported request Content-Encoding",
    );
  }
  const readable = Readable.from(source, { objectMode: false });
  const decoder = createStreamDecompressor(encoding);
  readable.on("error", (error) => decoder.destroy(error));
  const decoded = readable.pipe(decoder);
  let total = 0;
  try {
    for await (const chunk of decoded) {
      const buffer = Buffer.isBuffer(chunk)
        ? chunk
        : Buffer.from(chunk as Uint8Array);
      total += buffer.length;
      if (total > maxBodyBytes) {
        throw decompressionError(
          413,
          "Payload Too Large",
          "decoded request body exceeds the configured limit",
        );
      }
      if (buffer.length > 0) {
        yield buffer;
      }
    }
  } catch (error) {
    if (error instanceof RequestDecompressionError) {
      throw error;
    }
    throw decompressionError(
      400,
      "Bad Request",
      "request body is not valid for its Content-Encoding",
    );
  } finally {
    readable.destroy();
    decoder.destroy();
  }
}
