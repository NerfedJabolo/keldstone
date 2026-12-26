/**
 * Versioned Rustify contract manifest types.
 *
 * These types mirror the JSON produced by `App::contract_manifest`,
 * `App::contract_manifest_v2`, and `App::contract_manifest_v3`. The generator
 * validates version 1, 2, and 3 manifests before emitting code.
 */

export const MANIFEST_VERSION = 1;
export const MANIFEST_VERSION_V2 = 2;
export const MANIFEST_VERSION_V3 = 3;
export type ManifestVersion = 1 | 2 | 3;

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

export interface ManifestRoute {
  method: string;
  path: string;
  operationId: string;
  summary?: string;
  description?: string;
  tags?: string[];
  input: ManifestInput;
  response: ManifestResponse;
}

export interface ContractManifest {
  version: ManifestVersion;
  routes: ManifestRoute[];
}
