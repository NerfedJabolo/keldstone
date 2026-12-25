/**
 * Versioned Rustify contract manifest types.
 *
 * These types mirror the JSON produced by `App::contract_manifest`. The
 * generator validates version 1 manifests before emitting code.
 */

export const MANIFEST_VERSION = 1;

export type Schema =
  | { kind: "string" }
  | { kind: "integer"; format: string }
  | { kind: "number" }
  | { kind: "boolean" }
  | { kind: "null" }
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
}

export interface ManifestBody {
  name: string;
  schema: Schema;
}

export interface ManifestInput {
  path: ManifestField[];
  query: ManifestField[];
  body: ManifestBody | null;
}

export interface ManifestResponse {
  status: number;
  body: Schema | null;
}

export interface ManifestRoute {
  method: string;
  path: string;
  operationId: string;
  input: ManifestInput;
  response: ManifestResponse;
}

export interface ContractManifest {
  version: number;
  routes: ManifestRoute[];
}

