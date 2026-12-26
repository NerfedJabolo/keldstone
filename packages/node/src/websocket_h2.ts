import { Buffer } from "node:buffer";
import { constants as h2Constants, type ServerHttp2Stream } from "node:http2";
import { Duplex } from "node:stream";

const HOP_BY_HOP = new Set([
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
  "sec-websocket-accept",
]);

/**
 * A Duplex that presents an HTTP/1.1 WebSocket upgrade socket to `ws` while
 * carrying the frames over an HTTP/2 extended-CONNECT stream.
 *
 * The first HTTP/1.1 response written by `ws` or the rejection path is
 * translated into an HTTP/2 response; the 101 status becomes 200 and
 * connection-specific WebSocket handshake headers are removed.
 */
export class Http2WebSocketSocket extends Duplex {
  readonly #stream: ServerHttp2Stream;
  #buffer: Buffer = Buffer.alloc(0);
  #responded = false;
  #errorResponse = false;
  #closed = false;

  constructor(stream: ServerHttp2Stream) {
    super();
    this.#stream = stream;
    stream.on("data", (chunk: Buffer | Uint8Array) => {
      if (!this.destroyed) {
        this.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
      }
    });
    stream.on("end", () => {
      if (!this.destroyed) {
        this.push(null);
      }
    });
    stream.on("error", (error) => {
      if (!this.destroyed) {
        this.destroy(error);
      }
    });
    stream.on("close", () => {
      this.#closed = true;
      if (!this.destroyed) {
        this.destroy();
      }
    });
  }

  _read(): void {
    // Data is pushed from the HTTP/2 stream.
  }

  _write(
    chunk: Buffer | Uint8Array | string,
    encoding: BufferEncoding,
    callback: (error?: Error | null) => void,
  ): void {
    const bytes = Buffer.isBuffer(chunk)
      ? chunk
      : typeof chunk === "string"
        ? Buffer.from(chunk, encoding)
        : Buffer.from(chunk);
    if (!this.#responded) {
      this.#buffer =
        this.#buffer.length === 0
          ? bytes
          : Buffer.concat([this.#buffer, bytes]);
      const boundary = this.#buffer.indexOf("\r\n\r\n");
      if (boundary === -1) {
        callback();
        return;
      }
      const headerText = this.#buffer
        .subarray(0, boundary)
        .toString("latin1");
      const remainder = this.#buffer.subarray(boundary + 4);
      this.#buffer = Buffer.alloc(0);
      try {
        this.#respond(headerText);
      } catch (error) {
        callback(error instanceof Error ? error : new Error(String(error)));
        return;
      }
      if (remainder.length > 0 && !this.#errorResponse) {
        this.#writeToStream(remainder, callback);
        return;
      }
      if (remainder.length > 0 && this.#errorResponse) {
        this.#writeToStream(remainder, callback);
        return;
      }
      callback();
      return;
    }
    if (this.#errorResponse) {
      this.#writeToStream(bytes, callback);
      return;
    }
    this.#writeToStream(bytes, callback);
  }

  _final(callback: (error?: Error | null) => void): void {
    try {
      if (!this.#stream.destroyed && !this.#stream.writableEnded) {
        this.#stream.end();
      }
      callback();
    } catch (error) {
      callback(error instanceof Error ? error : new Error(String(error)));
    }
  }

  _destroy(
    error: Error | null,
    callback: (error?: Error | null) => void,
  ): void {
    try {
      if (
        !this.#stream.destroyed &&
        !this.#stream.closed &&
        !this.#stream.writableEnded
      ) {
        this.#stream.close(h2Constants.NGHTTP2_CANCEL);
      }
    } catch {
      // The stream may already be closed by the peer.
    }
    callback(error);
  }

  #writeToStream(
    chunk: Buffer,
    callback: (error?: Error | null) => void,
  ): void {
    if (this.#stream.destroyed || this.#stream.closed) {
      callback();
      return;
    }
    try {
      if (this.#stream.write(chunk)) {
        callback();
      } else {
        this.#stream.once("drain", callback);
      }
    } catch {
      callback();
    }
  }

  #respond(headerText: string): void {
    if (this.#responded) {
      return;
    }
    const lines = headerText.split("\r\n");
    const statusLine = lines.shift() ?? "";
    const match = /^HTTP\/1\.1\s+(\d{3})\b/.exec(statusLine);
    if (match === null) {
      throw new Error("invalid WebSocket handshake response");
    }
    const rawStatus = Number(match[1]);
    const status = rawStatus === 101 ? 200 : rawStatus;
    this.#errorResponse = rawStatus !== 101;
    const headers: Record<string, string | string[]> = {};
    for (const line of lines) {
      const separator = line.indexOf(":");
      if (separator <= 0) {
        continue;
      }
      const name = line.slice(0, separator).trim().toLowerCase();
      const value = line.slice(separator + 1).trim();
      if (HOP_BY_HOP.has(name) || name.length === 0) {
        continue;
      }
      if (name === "set-cookie") {
        const existing = headers[name];
        headers[name] = Array.isArray(existing)
          ? [...existing, value]
          : existing === undefined
            ? [value]
            : [existing, value];
      } else if (headers[name] === undefined) {
        headers[name] = value;
      } else if (Array.isArray(headers[name])) {
        headers[name] = [...headers[name], value];
      } else {
        headers[name] = `${headers[name]}, ${value}`;
      }
    }
    this.#stream.respond({ ":status": status, ...headers });
    this.#responded = true;
  }
}
