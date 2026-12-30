/** Current contract manifest format version. */
export const MANIFEST_VERSION = 1;
/** Richer manifest format version with headers, cookies, and constraints. */
export const MANIFEST_VERSION_V2 = 2;
/** Manifest format version adding multipart file fields. */
export const MANIFEST_VERSION_V3 = 3;

/** A contract metadata or manifest export failure. */
export class ContractError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ContractError";
  }
}

/** Explicit narrow schema model consumed by manifests and client generation. */
export type ContractJsonSchema = Readonly<Record<string, unknown>>;

/** Explicit narrow schema or a raw JSON Schema document. */
export type ContractSchemaInput = ContractSchema | ContractJsonSchema;

export type ContractSchema =
  | { kind: "string" }
  | { kind: "integer"; format: string }
  | { kind: "number" }
  | { kind: "boolean" }
  | { kind: "file" }
  | { kind: "null" }
  | { kind: "enum"; values: readonly string[] }
  | { kind: "array"; items: ContractSchema }
  | { kind: "object"; fields: readonly ContractSchemaField[] }
  | { kind: "map"; values: ContractSchema }
  | { kind: "union"; variants: readonly ContractSchema[] }
  | { kind: "nullable"; schema: ContractSchema };

/** One object field in an explicit contract schema. */
export interface ContractSchemaField {
  name: string;
  optional?: boolean;
  schema: ContractSchema;
}

/** One runtime input constraint. */
export type ContractConstraint =
  | { kind: "minimum"; value: number }
  | { kind: "maximum"; value: number }
  | { kind: "min_length"; value: number }
  | { kind: "max_length"; value: number }
  | { kind: "pattern"; value: string }
  | { kind: "format"; value: string }
  | { kind: "in"; values: readonly string[] };

/** One path, query, header, or cookie field. */
export interface ContractField {
  name: string;
  optional?: boolean;
  repeated?: boolean;
  schema: ContractSchema;
  constraints?: readonly ContractConstraint[];
}

/** One multipart file field. Its manifest schema is always `file`. */
export interface ContractFileField {
  name: string;
  optional?: boolean;
  repeated?: boolean;
}

export type ContractBodyFormat =
  | "json"
  | "urlencoded"
  | "multipart"
  | "xml"
  | "yaml"
  | "messagepack";

/** The declared request body. */
export interface ContractBody {
  name?: string;
  format?: ContractBodyFormat;
  schema: ContractSchemaInput;
}

/** The declared success response. */
export interface ContractResponse {
  status: number;
  body?: ContractSchemaInput | null;
  /** Response media type; generated manifests require application/json. */
  mediaType?: string;
}

/** Typed input metadata for a contract route. */
export interface ContractInput {
  path?: readonly ContractField[];
  query?: readonly ContractField[];
  headers?: readonly ContractField[];
  cookies?: readonly ContractField[];
  body?: ContractBody | null;
  files?: readonly ContractFileField[];
}

/** One OpenAPI security requirement alternative. */
export type ContractSecurityRequirement = Readonly<
  Record<string, readonly string[]>
>;

/** Explicit route contract metadata. */
export interface RouteContract {
  operationId?: string;
  name?: string;
  summary?: string;
  description?: string;
  tags?: readonly string[];
  input?: ContractInput;
  response: ContractResponse;
  /** Explicit OR alternatives for OpenAPI; multiple schemes in one object are ANDed. */
  security?: readonly ContractSecurityRequirement[];
}

/** Normalized field metadata used by manifest and OpenAPI builders. */
export interface NormalizedContractField {
  name: string;
  optional: boolean;
  repeated: boolean;
  schema: ContractSchema;
  constraints: ContractConstraint[];
  /** Original raw JSON Schema, when supplied, preserved for OpenAPI. */
  jsonSchema?: ContractJsonSchema;
}

export interface NormalizedContractBody {
  name: string;
  format: ContractBodyFormat;
  schema: ContractSchema;
  /** Original raw JSON Schema, when supplied, preserved for OpenAPI. */
  jsonSchema?: ContractJsonSchema;
}

export interface NormalizedRouteContract {
  method: string;
  path: string;
  operationId: string;
  name?: string;
  summary?: string;
  description?: string;
  tags: string[];
  input: {
    path: NormalizedContractField[];
    query: NormalizedContractField[];
    headers: NormalizedContractField[];
    cookies: NormalizedContractField[];
    body?: NormalizedContractBody;
    files: NormalizedContractField[];
  };
  response: {
    status: number;
    body?: ContractSchema;
    jsonSchema?: ContractJsonSchema;
    mediaType: string;
  };
  security: ContractSecurityRequirement[];
}

/** Public route metadata used by documentation and tooling. */
export interface RouteMetadata {
  method: string;
  path: string;
  operationId?: string;
  name?: string;
  summary?: string;
  description?: string;
  tags: readonly string[];
}

/** One manifest route field. */
export interface ManifestField {
  name: string;
  optional: boolean;
  repeated: boolean;
  schema: ContractSchema;
  constraints?: readonly ContractConstraint[];
}

export interface ManifestBody {
  name: string;
  format?: ContractBodyFormat;
  schema: ContractSchema;
}

export interface ManifestInput {
  path: ManifestField[];
  query: ManifestField[];
  body: ManifestBody | null;
  headers?: ManifestField[];
  cookies?: ManifestField[];
  files?: ManifestField[];
}

export interface ManifestResponse {
  status: number;
  body: ContractSchema | null;
}

export interface ManifestRoute {
  method: string;
  path: string;
  operationId: string;
  summary?: string | null;
  description?: string | null;
  tags?: string[];
  input: ManifestInput;
  response: ManifestResponse;
}

/** A versioned deterministic client contract manifest. */
export interface ContractManifest {
  version: 1 | 2 | 3;
  routes: ManifestRoute[];
}

const OPERATION_ID = /^[A-Za-z_][A-Za-z0-9_]*$/;
const BODY_FORMATS = new Set([
  "json",
  "urlencoded",
  "multipart",
  "xml",
  "yaml",
  "messagepack",
]);
const FORM_BODY_FORMATS = new Set(["urlencoded", "multipart"]);
const CLIENT_BODY_FORMATS = new Set(["json", "urlencoded", "multipart"]);
const SCALAR_SCHEMAS = new Set([
  "string",
  "integer",
  "number",
  "boolean",
  "enum",
]);

function fail(location: string, message: string): never {
  throw new ContractError(`${location}: ${message}`);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function requireString(value: unknown, location: string): string {
  if (typeof value !== "string") {
    fail(location, "must be a string");
  }
  return value;
}

function validateOperationId(operationId: string): void {
  if (!OPERATION_ID.test(operationId)) {
    throw new ContractError(
      `operation id \`${operationId}\` must start with an ASCII letter or underscore and contain only ASCII letters, digits, and underscores`,
    );
  }
}

function capitalize(word: string): string {
  return word.length === 0
    ? word
    : word[0].toUpperCase() + word.slice(1);
}

function words(value: string): string[] {
  return value
    .split(/[^A-Za-z0-9]+/)
    .filter((word) => word.length > 0);
}

/** Derive the same deterministic operation id as Keldstone route registration. */
export function autoOperationId(method: string, path: string): string {
  const methodParts = method
    .toLowerCase()
    .split(/[^A-Za-z0-9]+/)
    .filter((part) => part.length > 0)
    .map((part, index) => (index === 0 ? part : capitalize(part)));
  let methodId = methodParts.join("");
  if (methodId.length === 0) {
    methodId = "call";
  }
  if (!/^[A-Za-z]/.test(methodId)) {
    methodId = `m${methodId}`;
  }
  let suffix = "";
  if (path !== "/") {
    const stripped = path.startsWith("/") ? path.slice(1) : path;
    for (const segment of stripped.split("/")) {
      if (segment.length === 0) {
        continue;
      }
      if (segment.startsWith("{") && segment.endsWith("}")) {
        let name = segment.slice(1, -1);
        if (name.startsWith("*")) {
          name = name.slice(1);
        }
        suffix += "By";
        for (const word of words(name)) {
          suffix += capitalize(word);
        }
      } else {
        for (const word of words(segment)) {
          suffix += capitalize(word);
        }
      }
    }
  }
  if (suffix.length === 0) {
    suffix = "Root";
  }
  return `${methodId}${suffix}`;
}

function normalizeConstraint(
  value: unknown,
  location: string,
): ContractConstraint {
  if (!isRecord(value)) {
    fail(location, "constraint must be an object");
  }
  const kind = requireString(value.kind, `${location}.kind`);
  switch (kind) {
    case "minimum":
    case "maximum": {
      const bound = value.value;
      if (typeof bound !== "number" || !Number.isFinite(bound)) {
        fail(`${location}.value`, "must be a finite number");
      }
      return { kind, value: bound };
    }
    case "min_length":
    case "max_length": {
      const bound = value.value;
      if (
        typeof bound !== "number" ||
        !Number.isSafeInteger(bound) ||
        bound < 0
      ) {
        fail(`${location}.value`, "must be a non-negative safe integer");
      }
      return { kind, value: bound };
    }
    case "pattern":
    case "format":
      return { kind, value: requireString(value.value, `${location}.value`) };
    case "in": {
      if (
        !Array.isArray(value.values) ||
        value.values.some((item) => typeof item !== "string")
      ) {
        fail(`${location}.values`, "must be an array of strings");
      }
      return { kind, values: [...value.values] as string[] };
    }
    default:
      fail(`${location}.kind`, `unsupported constraint \`${kind}\``);
  }
}

interface NormalizedSchemaSource {
  schema: ContractSchema;
  rawSchema?: ContractJsonSchema;
}

function normalizeSchema(value: unknown, location: string): ContractSchema {
  return normalizeSchemaSource(value, location).schema;
}

function normalizeSchemaSource(
  value: unknown,
  location: string,
): NormalizedSchemaSource {
  if (!isRecord(value)) {
    fail(location, "schema must be an object");
  }
  if (value.kind === undefined) {
    return {
      schema: lowerJsonSchema(value, value, [], location),
      rawSchema: value,
    };
  }
  const kind = requireString(value.kind, `${location}.kind`);
  switch (kind) {
    case "string":
    case "number":
    case "boolean":
    case "file":
    case "null":
      return { schema: { kind } };
    case "integer":
      return {
        schema: {
          kind,
          format: requireString(value.format, `${location}.format`),
        },
      };
    case "enum": {
      if (
        !Array.isArray(value.values) ||
        value.values.some((item) => typeof item !== "string")
      ) {
        fail(`${location}.values`, "must be an array of strings");
      }
      return { schema: { kind, values: [...value.values] as string[] } };
    }
    case "array":
      return {
        schema: {
          kind,
          items: normalizeSchema(value.items, `${location}.items`),
        },
      };
    case "object": {
      if (!Array.isArray(value.fields)) {
        fail(`${location}.fields`, "must be an array");
      }
      const names = new Set<string>();
      const fields: ContractSchemaField[] = [];
      for (let index = 0; index < value.fields.length; index += 1) {
        const raw = value.fields[index];
        const fieldLocation = `${location}.fields[${index}]`;
        if (!isRecord(raw)) {
          fail(fieldLocation, "field must be an object");
        }
        const name = requireString(raw.name, `${fieldLocation}.name`);
        if (name.length === 0) {
          fail(`${fieldLocation}.name`, "must not be empty");
        }
        if (names.has(name)) {
          fail(`${fieldLocation}.name`, `duplicate field \`${name}\``);
        }
        names.add(name);
        if (raw.optional !== undefined && typeof raw.optional !== "boolean") {
          fail(`${fieldLocation}.optional`, "must be a boolean");
        }
        fields.push({
          name,
          optional: raw.optional ?? false,
          schema: normalizeSchema(
            raw.schema,
            `${fieldLocation}.schema`,
          ),
        });
      }
      fields.sort((left, right) =>
        left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
      );
      return { schema: { kind, fields } };
    }
    case "map":
      return {
        schema: {
          kind,
          values: normalizeSchema(value.values, `${location}.values`),
        },
      };
    case "union": {
      if (!Array.isArray(value.variants)) {
        fail(`${location}.variants`, "must be an array");
      }
      return {
        schema: {
          kind,
          variants: value.variants.map((variant, index) =>
            normalizeSchema(variant, `${location}.variants[${index}]`),
          ),
        },
      };
    }
    case "nullable":
      return {
        schema: {
          kind,
          schema: normalizeSchema(value.schema, `${location}.schema`),
        },
      };
    default:
      fail(`${location}.kind`, `unsupported schema kind \`${kind}\``);
  }
}

const RAW_SCHEMA_KEYWORDS = new Set([
  "$schema",
  "$id",
  "$defs",
  "definitions",
  "$comment",
  "title",
  "description",
  "default",
  "examples",
  "deprecated",
  "readOnly",
  "writeOnly",
  "$ref",
  "type",
  "properties",
  "required",
  "additionalProperties",
  "items",
  "anyOf",
  "oneOf",
  "const",
  "enum",
  "format",
  "minimum",
  "maximum",
  "exclusiveMinimum",
  "exclusiveMaximum",
  "multipleOf",
  "minLength",
  "maxLength",
  "pattern",
  "minItems",
  "maxItems",
  "uniqueItems",
  "minProperties",
  "maxProperties",
  "contentEncoding",
  "contentMediaType",
]);

const RAW_STRUCTURAL_KEYWORDS = [
  "$ref",
  "type",
  "properties",
  "required",
  "additionalProperties",
  "items",
  "anyOf",
  "oneOf",
  "const",
  "enum",
  "format",
];

function lowerJsonSchema(
  node: unknown,
  root: ContractJsonSchema,
  references: string[],
  location: string,
): ContractSchema {
  if (!isRecord(node)) {
    fail(location, "schemas of any value (boolean schemas) are not supported");
  }
  for (const key of Object.keys(node)) {
    if (!RAW_SCHEMA_KEYWORDS.has(key)) {
      fail(location, `unsupported schema keyword \`${key}\``);
    }
  }
  if (node.$ref !== undefined) {
    ensureRawStructural(node, "$ref", ["$ref"], location);
    if (typeof node.$ref !== "string") {
      fail(location, "`$ref` must be a string");
    }
    if (references.includes(node.$ref)) {
      fail(location, `recursive schema reference \`${node.$ref}\` is not supported`);
    }
    const target = resolveRawReference(root, node.$ref, location);
    return lowerJsonSchema(
      target,
      root,
      [...references, node.$ref],
      location,
    );
  }
  if (node.anyOf !== undefined) {
    ensureRawStructural(node, "anyOf", ["anyOf"], location);
    return lowerRawAnyOf(node, root, references, location);
  }
  if (node.oneOf !== undefined) {
    ensureRawStructural(node, "oneOf", ["oneOf"], location);
    return lowerRawOneOf(node, root, references, location);
  }
  if (node.type === undefined) {
    fail(location, "schema has no supported `type`");
  }
  const { typeName, nullable } = parseRawType(node.type, location);
  const schema = lowerRawTyped(node, typeName, root, references, location);
  return nullable ? { kind: "nullable", schema } : schema;
}

function ensureRawStructural(
  object: Record<string, unknown>,
  form: string,
  allowed: readonly string[],
  location: string,
): void {
  for (const key of RAW_STRUCTURAL_KEYWORDS) {
    if (object[key] !== undefined && !allowed.includes(key)) {
      fail(location, `\`${key}\` is not supported alongside \`${form}\``);
    }
  }
}

function resolveRawReference(
  root: ContractJsonSchema,
  reference: string,
  location: string,
): unknown {
  if (!reference.startsWith("#")) {
    fail(location, `external schema reference \`${reference}\` is not supported`);
  }
  const fragment = reference.slice(1);
  if (fragment.length === 0) {
    return root;
  }
  if (!fragment.startsWith("/")) {
    fail(location, `schema reference \`${reference}\` must be a local JSON Pointer`);
  }
  let current: unknown = root;
  for (const rawPart of fragment.slice(1).split("/")) {
    const part = rawPart.replaceAll("~1", "/").replaceAll("~0", "~");
    if (Array.isArray(current)) {
      const index = Number(part);
      if (!Number.isInteger(index) || index < 0 || index >= current.length) {
        fail(location, `schema reference \`${reference}\` cannot be resolved`);
      }
      current = current[index];
    } else if (isRecord(current)) {
      if (!(part in current)) {
        fail(location, `schema reference \`${reference}\` cannot be resolved`);
      }
      current = current[part];
    } else {
      fail(location, `schema reference \`${reference}\` cannot be resolved`);
    }
  }
  return current;
}

function lowerRawAnyOf(
  node: Record<string, unknown>,
  root: ContractJsonSchema,
  references: string[],
  location: string,
): ContractSchema {
  if (!Array.isArray(node.anyOf) || node.anyOf.length === 0) {
    fail(location, "`anyOf` must be a non-empty array");
  }
  const variants = node.anyOf.map((variant) =>
    lowerJsonSchema(variant, root, references, location),
  );
  const nonNull = variants.filter((variant) => variant.kind !== "null");
  const nullCount = variants.length - nonNull.length;
  if (nullCount === 1 && nonNull.length === 1) {
    return { kind: "nullable", schema: nonNull[0] };
  }
  if (nullCount === 0 && nonNull.length > 0) {
    fail(
      location,
      "untagged unions (anyOf) are not supported; use a tagged enum",
    );
  }
  fail(location, "`anyOf` is supported only as a nullable wrapper around one schema");
}

function lowerRawOneOf(
  node: Record<string, unknown>,
  root: ContractJsonSchema,
  references: string[],
  location: string,
): ContractSchema {
  if (!Array.isArray(node.oneOf) || node.oneOf.length === 0) {
    fail(location, "`oneOf` must be a non-empty array");
  }
  const variants = node.oneOf.map((variant) =>
    lowerJsonSchema(variant, root, references, location),
  );
  const nonNull = variants.filter((variant) => variant.kind !== "null");
  const nullCount = variants.length - nonNull.length;
  if (nullCount === 0) {
    return { kind: "union", variants: nonNull };
  }
  if (nullCount === 1 && nonNull.length === 1) {
    return { kind: "nullable", schema: nonNull[0] };
  }
  fail(location, "`oneOf` with null is supported only around one non-null variant");
}

function parseRawType(
  value: unknown,
  location: string,
): { typeName: string; nullable: boolean } {
  if (typeof value === "string") {
    return { typeName: value, nullable: false };
  }
  if (!Array.isArray(value) || value.length === 0) {
    fail(location, "`type` must be a string or a non-empty array of strings");
  }
  if (value.some((item) => typeof item !== "string")) {
    fail(location, "`type` array entries must be strings");
  }
  const names = value as string[];
  const nullable = names.includes("null");
  const nonNull = names.filter((name) => name !== "null");
  if (nonNull.length === 1) {
    return { typeName: nonNull[0], nullable };
  }
  if (nonNull.length === 0 && nullable) {
    return { typeName: "null", nullable: false };
  }
  fail(location, "unions of JSON Schema types are not supported; use a tagged enum");
}

function lowerRawTyped(
  node: Record<string, unknown>,
  typeName: string,
  root: ContractJsonSchema,
  references: string[],
  location: string,
): ContractSchema {
  switch (typeName) {
    case "object":
      return lowerRawObject(node, root, references, location);
    case "array":
      return lowerRawArray(node, root, references, location);
    case "string":
      return lowerRawString(node, location);
    case "integer":
      return lowerRawInteger(node, location);
    case "number":
    case "boolean":
    case "null": {
      ensureRawScalarShape(node, typeName, location);
      if (node.enum !== undefined || node.const !== undefined) {
        fail(location, `literal values are not supported for \`${typeName}\` schemas`);
      }
      return { kind: typeName };
    }
    default:
      fail(location, `unsupported JSON Schema type \`${typeName}\``);
  }
}

function ensureRawScalarShape(
  node: Record<string, unknown>,
  typeName: string,
  location: string,
): void {
  if (
    node.properties !== undefined ||
    node.required !== undefined ||
    node.additionalProperties !== undefined ||
    node.items !== undefined
  ) {
    fail(location, `object/array keywords are not supported on a \`${typeName}\` schema`);
  }
}

function lowerRawObject(
  node: Record<string, unknown>,
  root: ContractJsonSchema,
  references: string[],
  location: string,
): ContractSchema {
  if (node.items !== undefined) {
    fail(location, "`items` is not supported on an object schema");
  }
  if (node.enum !== undefined || node.const !== undefined) {
    fail(location, "`enum` and `const` object schemas are not supported");
  }
  if (node.format !== undefined) {
    fail(location, "`format` is not supported on an object schema");
  }
  if (node.patternProperties !== undefined || node.propertyNames !== undefined) {
    fail(location, "map keys other than JSON strings are not supported");
  }
  const properties = node.properties;
  if (properties !== undefined && !isRecord(properties)) {
    fail(location, "`properties` must be an object");
  }
  const propertyMap = (properties ?? {}) as Record<string, unknown>;
  if (node.required !== undefined && !Array.isArray(node.required)) {
    fail(location, "`required` must be an array");
  }
  const required = new Set<string>();
  for (const name of (node.required ?? []) as unknown[]) {
    if (typeof name !== "string") {
      fail(location, "`required` entries must be strings");
    }
    required.add(name);
  }
  for (const name of required) {
    if (!(name in propertyMap)) {
      fail(location, `required property \`${name}\` has no property schema`);
    }
  }
  if (Object.keys(propertyMap).length === 0) {
    const additional = node.additionalProperties;
    if (additional === undefined || additional === false) {
      return { kind: "object", fields: [] };
    }
    if (additional === true) {
      fail(location, "untyped additional properties are not supported; use a typed map or object schema");
    }
    if (isRecord(additional)) {
      return {
        kind: "map",
        values: lowerJsonSchema(additional, root, references, location),
      };
    }
    fail(location, "`additionalProperties` must be a boolean or schema");
  }
  if (node.additionalProperties !== undefined && node.additionalProperties !== false) {
    fail(
      location,
      "objects with both named properties and an additional-properties schema are not supported",
    );
  }
  const names = Object.keys(propertyMap).sort();
  return {
    kind: "object",
    fields: names.map((name) => ({
      name,
      optional: !required.has(name),
      schema: lowerJsonSchema(propertyMap[name], root, references, location),
    })),
  };
}

function lowerRawArray(
  node: Record<string, unknown>,
  root: ContractJsonSchema,
  references: string[],
  location: string,
): ContractSchema {
  if (
    node.properties !== undefined ||
    node.required !== undefined ||
    node.additionalProperties !== undefined
  ) {
    fail(location, "object keywords are not supported on an `array` schema");
  }
  if (node.enum !== undefined || node.const !== undefined) {
    fail(location, "`enum` and `const` array schemas are not supported");
  }
  if (node.format !== undefined) {
    fail(location, "`format` is not supported on an array schema");
  }
  if (!isRecord(node.items)) {
    fail(location, "array schemas must declare typed `items`");
  }
  return {
    kind: "array",
    items: lowerJsonSchema(node.items, root, references, location),
  };
}

function lowerRawString(
  node: Record<string, unknown>,
  location: string,
): ContractSchema {
  ensureRawScalarShape(node, "string", location);
  if (node.const !== undefined && node.enum !== undefined) {
    fail(location, "`const` and `enum` cannot both be used on a string schema");
  }
  if (node.const !== undefined) {
    if (typeof node.const !== "string") {
      fail(location, "only string literal constants are supported");
    }
    return { kind: "enum", values: [node.const] };
  }
  if (node.enum !== undefined) {
    if (!Array.isArray(node.enum) || node.enum.length === 0) {
      fail(location, "`enum` must be a non-empty array");
    }
    const values: string[] = [];
    let nullable = false;
    for (const value of node.enum) {
      if (typeof value === "string") {
        if (!values.includes(value)) {
          values.push(value);
        }
      } else if (value === null) {
        nullable = true;
      } else {
        fail(location, "string enum schemas may contain only strings or null");
      }
    }
    if (values.length === 0) {
      return { kind: "null" };
    }
    return nullable
      ? { kind: "nullable", schema: { kind: "enum", values } }
      : { kind: "enum", values };
  }
  return { kind: "string" };
}

function lowerRawInteger(
  node: Record<string, unknown>,
  location: string,
): ContractSchema {
  ensureRawScalarShape(node, "integer", location);
  if (node.enum !== undefined || node.const !== undefined) {
    fail(location, "literal values are not supported for `integer` schemas");
  }
  let format = typeof node.format === "string" ? node.format : undefined;
  if (format === undefined) {
    const minimum = node.minimum;
    const maximum = node.maximum;
    if (
      typeof minimum === "number" &&
      Number.isInteger(minimum) &&
      typeof maximum === "number" &&
      Number.isInteger(maximum)
    ) {
      if (
        minimum >= 0 &&
        maximum <= 4_294_967_295
      ) {
        format = "uint32";
      } else if (
        minimum >= -2_147_483_648 &&
        maximum <= 2_147_483_647
      ) {
        format = "int32";
      }
    }
  }
  if (format === undefined) {
    fail(location, "integer schemas must declare a 32-bit or smaller format or bounded 32-bit minimum/maximum; larger values must be encoded as strings");
  }
  if (["int8", "uint8", "int16", "uint16", "int32", "uint32", "int53", "uint53"].includes(format)) {
    return { kind: "integer", format };
  }
  if (["int64", "uint64", "int", "uint"].includes(format)) {
    fail(location, `integer format \`${format}\` is outside the JavaScript safe integer range; use a 32-bit or 53-bit integer or encode the value as a string`);
  }
  fail(location, `unsupported integer format \`${format}\`; use a 32-bit or 53-bit integer or encode larger values as strings`);
}

function normalizeFields(
  value: unknown,
  location: string,
  fileField = false,
): NormalizedContractField[] {
  if (value === undefined) {
    return [];
  }
  if (!Array.isArray(value)) {
    fail(location, "must be an array");
  }
  const names = new Set<string>();
  const fields: NormalizedContractField[] = [];
  for (let index = 0; index < value.length; index += 1) {
    const raw = value[index];
    const fieldLocation = `${location}[${index}]`;
    if (!isRecord(raw)) {
      fail(fieldLocation, "field must be an object");
    }
    const name = requireString(raw.name, `${fieldLocation}.name`);
    if (name.length === 0) {
      fail(`${fieldLocation}.name`, "must not be empty");
    }
    if (names.has(name)) {
      fail(fieldLocation, `duplicate field \`${name}\``);
    }
    names.add(name);
    if (raw.optional !== undefined && typeof raw.optional !== "boolean") {
      fail(`${fieldLocation}.optional`, "must be a boolean");
    }
    if (raw.repeated !== undefined && typeof raw.repeated !== "boolean") {
      fail(`${fieldLocation}.repeated`, "must be a boolean");
    }
    if (fileField) {
      if (raw.schema !== undefined) {
        fail(`${fieldLocation}.schema`, "file fields require the file schema");
      }
      fields.push({
        name,
        optional: raw.optional ?? false,
        repeated: raw.repeated ?? false,
        schema: { kind: "file" },
        constraints: [],
      });
      continue;
    }
    let constraints: ContractConstraint[] = [];
    if (raw.constraints !== undefined) {
      if (!Array.isArray(raw.constraints)) {
        fail(`${fieldLocation}.constraints`, "must be an array");
      }
      constraints = raw.constraints.map((constraint, constraintIndex) =>
        normalizeConstraint(
          constraint,
          `${fieldLocation}.constraints[${constraintIndex}]`,
        ),
      );
    }
    const schemaSource = normalizeSchemaSource(
      raw.schema,
      `${fieldLocation}.schema`,
    );
    fields.push({
      name,
      optional: raw.optional ?? false,
      repeated: raw.repeated ?? false,
      schema: schemaSource.schema,
      constraints,
      ...(schemaSource.rawSchema === undefined
        ? {}
        : { jsonSchema: schemaSource.rawSchema }),
    });
  }
  return fields;
}

function normalizeSecurity(
  value: unknown,
): ContractSecurityRequirement[] {
  if (value === undefined) {
    return [];
  }
  if (!Array.isArray(value)) {
    fail("contract.security", "must be an array");
  }
  return value.map((requirement, index) => {
    if (!isRecord(requirement)) {
      fail(`contract.security[${index}]`, "must be an object");
    }
    const normalized: Record<string, readonly string[]> = {};
    for (const [scheme, scopes] of Object.entries(requirement)) {
      if (
        !Array.isArray(scopes) ||
        scopes.some((scope) => typeof scope !== "string")
      ) {
        fail(
          `contract.security[${index}].${scheme}`,
          "must be an array of strings",
        );
      }
      normalized[scheme] = [...scopes] as string[];
    }
    return normalized;
  });
}

/** Validate and normalize explicit route contract metadata at registration. */
export function normalizeRouteContract(
  method: string,
  path: string,
  value: unknown,
  paramNames: readonly string[],
): NormalizedRouteContract {
  const location = `${method} ${path}`;
  if (!isRecord(value)) {
    fail(location, "contract must be an object");
  }
  const contract = value;
  const operationId =
    contract.operationId === undefined
      ? autoOperationId(method, path)
      : requireString(contract.operationId, `${location}.operationId`);
  validateOperationId(operationId);
  if (contract.name !== undefined && typeof contract.name !== "string") {
    fail(`${location}.name`, "must be a string");
  }
  if (
    contract.summary !== undefined &&
    typeof contract.summary !== "string"
  ) {
    fail(`${location}.summary`, "must be a string");
  }
  if (
    contract.description !== undefined &&
    typeof contract.description !== "string"
  ) {
    fail(`${location}.description`, "must be a string");
  }
  if (
    contract.tags !== undefined &&
    (!Array.isArray(contract.tags) ||
      contract.tags.some((tag) => typeof tag !== "string"))
  ) {
    fail(`${location}.tags`, "must be an array of strings");
  }

  const inputRaw = contract.input;
  if (inputRaw !== undefined && !isRecord(inputRaw)) {
    fail(`${location}.input`, "must be an object");
  }
  const input = (inputRaw ?? {}) as Record<string, unknown>;
  const inputPath = normalizeFields(input.path, `${location}.input.path`);
  const inputQuery = normalizeFields(input.query, `${location}.input.query`);
  const inputHeaders = normalizeFields(
    input.headers,
    `${location}.input.headers`,
  );
  const inputCookies = normalizeFields(
    input.cookies,
    `${location}.input.cookies`,
  );
  const inputFiles = normalizeFields(
    input.files,
    `${location}.input.files`,
    true,
  );

  const providedPath = inputPath.map((field) => field.name);
  const expected = new Set(paramNames);
  const provided = new Set(providedPath);
  if (provided.size !== providedPath.length) {
    const duplicate = providedPath.find(
      (name, index) => providedPath.indexOf(name) !== index,
    );
    fail(location, `duplicate path field \`${duplicate}\``);
  }
  const missing = [...expected]
    .filter((name) => !provided.has(name))
    .sort();
  const unexpected = [...provided]
    .filter((name) => !expected.has(name))
    .sort();
  if (missing.length > 0 || unexpected.length > 0) {
    const parts: string[] = [];
    if (missing.length > 0) {
      parts.push(`missing: ${missing.join(", ")}`);
    }
    if (unexpected.length > 0) {
      parts.push(`unexpected: ${unexpected.join(", ")}`);
    }
    fail(location, `path fields do not match route parameters (${parts.join("; ")})`);
  }

  let body: NormalizedContractBody | undefined;
  if (input.body !== undefined && input.body !== null) {
    if (!isRecord(input.body)) {
      fail(`${location}.input.body`, "must be an object");
    }
    const rawFormat = input.body.format ?? "json";
    if (
      typeof rawFormat !== "string" ||
      !BODY_FORMATS.has(rawFormat)
    ) {
      fail(
        `${location}.input.body.format`,
        "must be json, urlencoded, multipart, xml, yaml, or messagepack",
      );
    }
    const bodyName = input.body.name ?? "body";
    if (typeof bodyName !== "string" || bodyName.length === 0) {
      fail(`${location}.input.body.name`, "must be a non-empty string");
    }
    const bodySchema = normalizeSchemaSource(
      input.body.schema,
      `${location}.input.body.schema`,
    );
    body = {
      name: bodyName,
      format: rawFormat as ContractBodyFormat,
      schema: bodySchema.schema,
      ...(bodySchema.rawSchema === undefined
        ? {}
        : { jsonSchema: bodySchema.rawSchema }),
    };
  }

  const responseRaw = contract.response;
  if (!isRecord(responseRaw)) {
    fail(`${location}.response`, "must be an object");
  }
  const responseStatus = responseRaw.status;
  if (
    typeof responseStatus !== "number" ||
    !Number.isInteger(responseStatus)
  ) {
    fail(`${location}.response.status`, "must be an integer");
  }
  if (
    responseRaw.mediaType !== undefined &&
    typeof responseRaw.mediaType !== "string"
  ) {
    fail(`${location}.response.mediaType`, "must be a string");
  }
  const responseBody =
    responseRaw.body === undefined || responseRaw.body === null
      ? undefined
      : normalizeSchemaSource(
          responseRaw.body,
          `${location}.response.body`,
        );

  return {
    method,
    path,
    operationId,
    name: contract.name as string | undefined,
    summary: contract.summary as string | undefined,
    description: contract.description as string | undefined,
    tags: [...((contract.tags as string[] | undefined) ?? [])],
    input: {
      path: inputPath,
      query: inputQuery,
      headers: inputHeaders,
      cookies: inputCookies,
      ...(body === undefined ? {} : { body }),
      files: inputFiles,
    },
    response: {
      status: responseStatus,
      ...(responseBody === undefined
        ? {}
        : {
            body: responseBody.schema,
            ...(responseBody.rawSchema === undefined
              ? {}
              : { jsonSchema: responseBody.rawSchema }),
          }),
      mediaType:
        (responseRaw.mediaType as string | undefined) ?? "application/json",
    },
    security: normalizeSecurity(contract.security),
  };
}

function schemaIsScalar(schema: ContractSchema): boolean {
  return SCALAR_SCHEMAS.has(schema.kind);
}

function normalizeQueryValue(
  field: NormalizedContractField,
  location: string,
): ContractSchema {
  let schema = field.schema;
  if (field.optional && schema.kind === "nullable") {
    schema = schema.schema;
  }
  if (field.repeated) {
    if (schema.kind !== "array") {
      fail(location, "repeated query fields must have an array schema");
    }
    schema = schema.items;
  }
  if (schema.kind === "nullable") {
    fail(
      location,
      "nullable query values are not supported; express optionality with optional",
    );
  }
  if (!schemaIsScalar(schema)) {
    fail(location, "query values must be scalars or string enums");
  }
  return schema;
}

function normalizeHeaderOrCookieValue(
  field: NormalizedContractField,
  location: string,
): ContractSchema {
  let schema = field.schema;
  if (field.optional && schema.kind === "nullable") {
    schema = schema.schema;
  }
  if (field.repeated) {
    if (schema.kind !== "array") {
      fail(location, "repeated fields must have an array schema");
    }
    schema = schema.items;
  }
  if (schema.kind === "nullable") {
    fail(location, "nullable values are not supported");
  }
  if (!schemaIsScalar(schema)) {
    fail(location, "values must be scalars or string enums");
  }
  return schema;
}

function isFormScalar(schema: ContractSchema): boolean {
  if (
    schema.kind === "string" ||
    schema.kind === "integer" ||
    schema.kind === "number" ||
    schema.kind === "boolean" ||
    schema.kind === "enum" ||
    schema.kind === "null"
  ) {
    return true;
  }
  if (schema.kind === "nullable") {
    return isFormScalar(schema.schema);
  }
  if (schema.kind === "array") {
    return isFormScalar(schema.items);
  }
  return false;
}

function validateFormBody(
  route: NormalizedRouteContract,
  schema: ContractSchema,
): void {
  if (!FORM_BODY_FORMATS.has(route.input.body?.format ?? "json")) {
    return;
  }
  if (schema.kind !== "object") {
    throw new ContractError(
      `${route.method} ${route.path}: form bodies must be flat JSON objects of scalar or repeated scalar fields`,
    );
  }
  for (const field of schema.fields) {
    if (!isFormScalar(field.schema)) {
      throw new ContractError(
        `${route.method} ${route.path}: form body field \`${field.name}\` must be a scalar, enum, nullable scalar, or array of scalars`,
      );
    }
  }
}

function publicField(field: NormalizedContractField): ManifestField {
  return {
    name: field.name,
    optional: field.optional,
    repeated: field.repeated,
    schema: field.schema,
  };
}

function constraintField(
  route: NormalizedRouteContract,
  field: NormalizedContractField,
  schema: ContractSchema,
): ManifestField {
  return {
    name: field.name,
    optional: field.optional,
    repeated: field.repeated,
    schema,
    constraints: field.constraints,
  };
}

function validateManifestRoute(
  route: NormalizedRouteContract,
  operationIds: Set<string>,
): void {
  validateOperationId(route.operationId);
  if (operationIds.has(route.operationId)) {
    throw new ContractError(
      `${route.method} ${route.path}: duplicate operation id \`${route.operationId}\``,
    );
  }
  operationIds.add(route.operationId);
  if (
    route.method === "GET" &&
    route.input.body !== undefined
  ) {
    throw new ContractError(
      `${route.method} ${route.path}: GET routes with a JSON body are not supported by the generated fetch client`,
    );
  }
  if (route.response.status < 200 || route.response.status > 299) {
    throw new ContractError(
      `${route.method} ${route.path}: success status ${route.response.status} is not a 2xx status`,
    );
  }
  if (route.response.mediaType !== "application/json") {
    throw new ContractError(
      `${route.method} ${route.path}: response media type \`${route.response.mediaType}\` is not supported by generated clients`,
    );
  }
}

function buildInput(
  route: NormalizedRouteContract,
  version: 1 | 2 | 3,
  names: Set<string>,
): ManifestInput {
  const location = `${route.method} ${route.path}`;
  for (const field of route.input.path) {
    if (field.optional || field.repeated) {
      throw new ContractError(
        `${location}: path field \`${field.name}\` must be a required scalar`,
      );
    }
    if (field.schema.kind === "nullable" || !schemaIsScalar(field.schema)) {
      throw new ContractError(
        `${location}: path field \`${field.name}\` must be a scalar or string enum`,
      );
    }
  }
  for (const field of route.input.query) {
    normalizeQueryValue(field, `${location}: query field \`${field.name}\``);
    if (!names.add(field.name)) {
      throw new ContractError(
        `${location}: duplicate input field name \`${field.name}\``,
      );
    }
  }
  for (const field of route.input.path) {
    if (!names.add(field.name)) {
      throw new ContractError(
        `${location}: duplicate input field name \`${field.name}\``,
      );
    }
  }
  let body: ManifestBody | null = null;
  if (route.input.body !== undefined) {
    if (!names.add(route.input.body.name)) {
      throw new ContractError(
        `${location}: duplicate input field name \`${route.input.body.name}\``,
      );
    }
    body = {
      name: route.input.body.name,
      ...(version === 1 ? {} : { format: route.input.body.format }),
      schema: route.input.body.schema,
    };
    validateFormBody(route, route.input.body.schema);
  }
  const path = route.input.path
    .map((field) =>
      version === 1
        ? publicField(field)
        : constraintField(route, field, field.schema),
    )
    .sort((left, right) =>
      left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
    );
  const query = route.input.query
    .map((field) => {
      const schema = normalizeQueryValue(
        field,
        `${location}: query field \`${field.name}\``,
      );
      return version === 1
        ? publicField({ ...field, schema })
        : constraintField(route, field, schema);
    })
    .sort((left, right) =>
      left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
    );
  if (version === 1) {
    return { path, query, body };
  }
  const headers = route.input.headers
    .map((field) => {
      const schema = normalizeHeaderOrCookieValue(
        field,
        `${location}: header field \`${field.name}\``,
      );
      return constraintField(route, field, schema);
    })
    .sort((left, right) =>
      left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
    );
  const cookies = route.input.cookies
    .map((field) => {
      const schema = normalizeHeaderOrCookieValue(
        field,
        `${location}: cookie field \`${field.name}\``,
      );
      return constraintField(route, field, schema);
    })
    .sort((left, right) =>
      left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
    );
  if (version === 2) {
    return { path, query, headers, cookies, body };
  }
  const files = route.input.files
    .map((field) => ({
      name: field.name,
      optional: field.optional,
      repeated: field.repeated,
      schema: { kind: "file" } as ContractSchema,
      constraints: [],
    }))
    .sort((left, right) =>
      left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
    );
  return { path, query, headers, cookies, body, files };
}

function buildManifest(
  routes: readonly NormalizedRouteContract[],
  version: 1 | 2 | 3,
): ContractManifest {
  const ordered = routes
    .filter(
      (route) => route.method !== "HEAD" && route.method !== "OPTIONS",
    )
    .sort((left, right) => {
      if (left.path !== right.path) {
        return left.path < right.path ? -1 : 1;
      }
      return left.method < right.method ? -1 : left.method > right.method ? 1 : 0;
    });
  const operationIds = new Set<string>();
  const manifestRoutes: ManifestRoute[] = [];
  for (const route of ordered) {
    validateManifestRoute(route, operationIds);
    if (
      route.input.body !== undefined &&
      !CLIENT_BODY_FORMATS.has(route.input.body.format)
    ) {
      throw new ContractError(
        `${route.method} ${route.path}: request body format \`${route.input.body.format}\` is not supported by generated clients`,
      );
    }
    if (version !== 3 && route.input.files.length > 0) {
      throw new ContractError(
        `${route.method} ${route.path}: multipart file fields require manifest version 3`,
      );
    }
    if (
      version === 3 &&
      route.input.files.length > 0 &&
      route.input.body?.format !== "multipart"
    ) {
      throw new ContractError(
        `${route.method} ${route.path}: multipart file fields require a multipart body`,
      );
    }
    const names = new Set<string>();
    const input = buildInput(route, version, names);
    if (version === 3) {
      const allNames = new Set<string>();
      for (const field of [
        ...input.path,
        ...input.query,
        ...(input.headers ?? []),
        ...(input.cookies ?? []),
      ]) {
        if (allNames.has(field.name)) {
          throw new ContractError(
            `${route.method} ${route.path}: duplicate input field name \`${field.name}\``,
          );
        }
        allNames.add(field.name);
      }
      if (input.body !== null) {
        if (allNames.has(input.body.name)) {
          throw new ContractError(
            `${route.method} ${route.path}: duplicate input field name \`${input.body.name}\``,
          );
        }
        allNames.add(input.body.name);
      }
      const formFields =
        input.body?.schema.kind === "object"
          ? input.body.schema.fields.map((field) => field.name)
          : [];
      for (const file of input.files ?? []) {
        if (allNames.has(file.name)) {
          throw new ContractError(
            `${route.method} ${route.path}: duplicate input field name \`${file.name}\``,
          );
        }
        allNames.add(file.name);
        if (
          input.body?.format === "multipart" &&
          formFields.includes(file.name)
        ) {
          throw new ContractError(
            `${route.method} ${route.path}: file field \`${file.name}\` collides with a form body field`,
          );
        }
      }
    }
    const response: ManifestResponse = {
      status: route.response.status,
      body: route.response.body ?? null,
    };
    if (version === 1) {
      manifestRoutes.push({
        method: route.method,
        path: route.path,
        operationId: route.operationId,
        input,
        response,
      });
    } else {
      manifestRoutes.push({
        method: route.method,
        path: route.path,
        operationId: route.operationId,
        summary: route.summary ?? null,
        description: route.description ?? null,
        tags: [...route.tags],
        input,
        response,
      });
    }
  }
  return { version, routes: manifestRoutes };
}

/** Build the version 1 client contract manifest. */
export function contractManifest(
  routes: readonly NormalizedRouteContract[],
): ContractManifest {
  return buildManifest(routes, MANIFEST_VERSION);
}

/** Build the version 2 client contract manifest. */
export function contractManifestV2(
  routes: readonly NormalizedRouteContract[],
): ContractManifest {
  return buildManifest(routes, MANIFEST_VERSION_V2);
}

/** Build the version 3 client contract manifest. */
export function contractManifestV3(
  routes: readonly NormalizedRouteContract[],
): ContractManifest {
  return buildManifest(routes, MANIFEST_VERSION_V3);
}

/** Serialize a manifest deterministically. */
export function manifestJson(manifest: ContractManifest): string {
  return `${JSON.stringify(manifest, null, 2)}\n`;
}
