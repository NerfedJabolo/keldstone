import type { Buffer } from "node:buffer";

/** One request delivered from a native transport. */
export interface NativeTransportRequest {
  /** Native request/stream id, when the transport provides one. */
  id?: number;
  /** Whether the body is delivered through the request-streaming hook. */
  requestStreaming?: boolean;
  /** Flattened lower-case request trailer name/value pairs. */
  trailers?: string[];
  /** HTTP version, for example `1.1` or `2.0`. */
  version?: string;
  /** Peer source port, when available. */
  peerPort?: number;
  /** Extended-CONNECT protocol name, when present. */
  protocol?: string;
  method: string;
  /** The raw request target, including path and query. */
  target: string;
  /** Flattened lower-case header name/value pairs. */
  headers: readonly string[];
  body?: Uint8Array;
  /** Peer IP address, when the transport exposes one. */
  peer?: string;
}

/** One response returned to a native transport. */
export interface NativeTransportResponse {
  status: number;
  /** Flattened lower-case header name/value pairs. */
  headers: string[];
  body?: Buffer;
  /** Flattened lower-case response trailer name/value pairs. */
  trailers?: string[];
  /** The response body will be delivered through streaming callbacks. */
  streaming?: boolean;
}

/** Callbacks used by a native transport to receive streamed response chunks. */
export interface NativeTransportStreaming {
  /**
   * Returns true or 1 when accepted, false or 0 when the stream buffer is
   * full and the chunk must be retried, and -1 when the stream is closed.
   */
  writeChunk(id: number, chunk: Uint8Array): boolean | number | void;
  endStream(id: number): void;
  abortStream?(id: number): void;
}

/** Callbacks used by a native transport to pull streamed request chunks. */
export interface NativeTransportRequestStreaming {
  readChunk(id: number): Uint8Array | null | undefined | Promise<Uint8Array | null | undefined>;
}

/** Options for a native transport dispatcher. */
export interface NativeTransportDispatcherOptions {
  scheme?: "http" | "https";
  streaming?: NativeTransportStreaming;
  requestStreaming?: NativeTransportRequestStreaming;
}

/** Dispatch one native request through the shared TypeScript application layer. */
export type NativeTransportDispatcher = (
  request: NativeTransportRequest,
) =>
  | NativeTransportResponse
  | Promise<NativeTransportResponse>;
