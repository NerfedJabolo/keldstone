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
  schema: ContractSchema;
}

/** The declared success response. */
export interface ContractResponse {
  status: number;
  body?: ContractSchema | null;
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
}

export interface NormalizedContractBody {
  name: string;
  format: ContractBodyFormat;
  schema: ContractSchema;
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

/** Derive the same deterministic operation id as Rustify route registration. */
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

function normalizeSchema(value: unknown, location: string): ContractSchema {
  if (!isRecord(value)) {
    fail(location, "schema must be an object");
  }
  const kind = requireString(value.kind, `${location}.kind`);
  switch (kind) {
    case "string":
    case "number":
    case "boolean":
    case "file":
    case "null":
      return { kind };
    case "integer":
      return {
        kind,
        format: requireString(value.format, `${location}.format`),
      };
    case "enum": {
      if (
        !Array.isArray(value.values) ||
        value.values.some((item) => typeof item !== "string")
      ) {
        fail(`${location}.values`, "must be an array of strings");
      }
      return { kind, values: [...value.values] as string[] };
    }
    case "array":
      return {
        kind,
        items: normalizeSchema(value.items, `${location}.items`),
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
      return { kind, fields };
    }
    case "map":
      return {
        kind,
        values: normalizeSchema(value.values, `${location}.values`),
      };
    case "union": {
      if (!Array.isArray(value.variants)) {
        fail(`${location}.variants`, "must be an array");
      }
      return {
        kind,
        variants: value.variants.map((variant, index) =>
          normalizeSchema(variant, `${location}.variants[${index}]`),
        ),
      };
    }
    case "nullable":
      return {
        kind,
        schema: normalizeSchema(value.schema, `${location}.schema`),
      };
    default:
      fail(`${location}.kind`, `unsupported schema kind \`${kind}\``);
  }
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
    fields.push({
      name,
      optional: raw.optional ?? false,
      repeated: raw.repeated ?? false,
      schema: normalizeSchema(raw.schema, `${fieldLocation}.schema`),
      constraints,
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
    body = {
      name: bodyName,
      format: rawFormat as ContractBodyFormat,
      schema: normalizeSchema(
        input.body.schema,
        `${location}.input.body.schema`,
      ),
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
      : normalizeSchema(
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
      ...(responseBody === undefined ? {} : { body: responseBody }),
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
