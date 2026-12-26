/// <reference types="node" />

/** Native TLS SNI certificate mapping. */
export interface NativeSniCertificate {
  name: string;
  cert: string;
  key: string;
}

/** Options for starting one native listener. */
export interface NativeListenOptions {
  timeout?: number;
  cert?: string;
  key?: string;
  http2?: boolean;
  http3?: boolean;
  earlyData?: boolean;
  streaming?: boolean;
  capacity?: number;
  requestStreaming?: boolean;
  sni?: readonly NativeSniCertificate[];
  clientCa?: string;
  ocsp?: Buffer;
}

export interface NativeListenResult {
  address: string;
  host: string;
  port: number;
  server: number;
}

export interface NativeDispatchRequest {
  id?: number;
  requestStreaming?: boolean;
  trailers?: readonly string[];
  method: string;
  target: string;
  headers: readonly string[];
  body?: Buffer;
  peer?: string;
}

export interface NativeDispatchResponse {
  status: number;
  headers: readonly string[];
  body?: Buffer;
  trailers?: readonly string[];
  streaming?: boolean;
}

export type NativeDispatcher = (
  request: NativeDispatchRequest,
) => NativeDispatchResponse | Promise<NativeDispatchResponse>;

export interface NativeAddon {
  listen(
    host: string,
    port: number,
    dispatch: NativeDispatcher,
    options?: NativeListenOptions,
  ): NativeListenResult;
  close(server: number): Promise<void>;
  streamChunk(id: number, chunk: Buffer | Uint8Array): number;
  streamEnd(id: number): boolean;
  streamAbort(id: number): boolean;
  requestChunk(id: number): Promise<Buffer | null>;
  reloadCertificate(
    server: number,
    cert: string,
    key: string,
    ocsp?: Buffer,
  ): boolean;
  reloadSniCertificate(
    server: number,
    name: string,
    cert: string,
    key: string,
  ): boolean;
  removeSniCertificate(server: number, name: string): boolean;
  setOcspResponse(server: number, ocsp: Buffer): boolean;
  clearOcspResponse(server: number): boolean;
}

export interface NativeAddonLoadOptions {
  path?: string;
  env?: NodeJS.ProcessEnv;
}

export interface ResolveNativeAddonOptions extends NativeAddonLoadOptions {}

/** Resolve the native addon binary without loading it. */
export function resolveNativeAddonPath(
  options?: string | ResolveNativeAddonOptions,
): string;

/** Load the optional native transport addon. */
export function loadNativeAddon(
  options?: string | NativeAddonLoadOptions,
): NativeAddon;

export const nativePackageRoot: string;
