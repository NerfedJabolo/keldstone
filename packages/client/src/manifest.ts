/**
 * Versioned Keldstone contract manifest types.
 *
 * These types mirror the JSON produced by `App::contract_manifest`,
 * `App::contract_manifest_v2`, `App::contract_manifest_v3`,
 * `App::contract_manifest_v4`, `App::contract_manifest_v5`, and
 * `App::contract_manifest_v6`. The generator validates versions 1 through 6
 * before emitting code.
 */

export const MANIFEST_VERSION = 1;
export const MANIFEST_VERSION_V2 = 2;
export const MANIFEST_VERSION_V3 = 3;
export const MANIFEST_VERSION_V4 = 4;
export const MANIFEST_VERSION_V5 = 5;
export const MANIFEST_VERSION_V6 = 6;
export type ManifestVersion = 1 | 2 | 3 | 4 | 5 | 6;

export type ManifestResponseKind = "json" | "sse" | "ndjson" | "bytes";
export type ManifestRouteKind = "http" | "websocket";
export type ManifestStreamingFormat = "ndjson";

export type ManifestConstraint =
  | { kind: "minimum"; value: number }
  | { kind: "maximum"; value: number }
  | { kind: "min_length"; value: number }
  | { kind: "max_length"; value: number }
  | { kind: "pattern"; value: string }
  | { kind: "format"; value: string }
  | { kind: "in"; values: string[] };

export type Schema =
  | { kind: "string" }
  | { kind: "integer"; format: string }
  | { kind: "number" }
  | { kind: "boolean" }
  | { kind: "null" }
  | { kind: "file" }
  | { kind: "enum"; values: string[] }
  | { kind: "array"; items: Schema }
  | { kind: "object"; fields: SchemaField[] }
  | { kind: "map"; values: Schema }
  | { kind: "union"; variants: Schema[] }
  | { kind: "nullable"; schema: Schema };

export interface SchemaField {
  name: string;
  optional: boolean;
  schema: Schema;
}

export interface ManifestField {
  name: string;
  optional: boolean;
  repeated: boolean;
  schema: Schema;
  constraints: ManifestConstraint[];
}

export interface ManifestBody {
  name: string;
  /** Body serialization format; version 1 defaults to JSON. */
  format?: "json" | "urlencoded" | "multipart";
  schema: Schema;
}

export interface ManifestInput {
  path: ManifestField[];
  query: ManifestField[];
  headers: ManifestField[];
  cookies: ManifestField[];
  body: ManifestBody | null;
  /** Multipart file fields (manifest v3). */
  files: ManifestField[];
}

export interface ManifestResponse {
  status: number;
  body: Schema | null;
}

export interface ManifestRequestStream {
  name: string;
  format: ManifestStreamingFormat;
  schema: Schema;
}

export interface ManifestWebSocket {
  clientMessage: Schema;
  serverMessage: Schema;
  subprotocols: string[];
}

/** Declared Problem Details error response (manifest v6). */
export interface ManifestErrorResponse {
  status: number;
  type: string;
  title: string;
  description?: string;
}

export interface ManifestRoute {
  method: string;
  path: string;
  operationId: string;
  summary?: string;
  description?: string;
  tags?: string[];
  input: ManifestInput;
  /** Required for HTTP routes; omitted for WebSocket routes in v5. */
  response?: ManifestResponse;
  /** v5 transport kind; absent means HTTP for v1-v4. */
  kind?: ManifestRouteKind;
  /** v4 explicit success-response framing kind. */
  responseKind?: ManifestResponseKind;
  /** v4 success-response media type. */
  mediaType?: string;
  /** v5 typed streaming request body. */
  requestStream?: ManifestRequestStream | null;
  /** v5 typed WebSocket message contract. */
  websocket?: ManifestWebSocket | null;
  /** v6 declared error responses. */
  errors?: ManifestErrorResponse[];
  /** v6 deprecation marker. */
  deprecated?: boolean;
  /** v6 Sunset metadata. */
  sunset?: string;
}

export interface ContractManifest {
  version: ManifestVersion;
  routes: ManifestRoute[];
}
