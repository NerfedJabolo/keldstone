import type { Buffer } from "node:buffer";

/** One request delivered from a native transport. */
export interface NativeTransportRequest {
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
  body: Buffer;
}

/** Dispatch one native request through the shared TypeScript application layer. */
export type NativeTransportDispatcher = (
  request: NativeTransportRequest,
) =>
  | NativeTransportResponse
  | Promise<NativeTransportResponse>;
