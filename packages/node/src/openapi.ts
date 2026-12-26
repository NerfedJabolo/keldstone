import { text, type RouteResponse } from "./response.js";
import type {
  ContractConstraint,
  ContractSchema,
  NormalizedContractField,
  NormalizedRouteContract,
} from "./contract.js";
import type { Handler } from "./types.js";

/** OpenAPI export failure. */
export class OpenApiError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "OpenApiError";
  }
}

/** A generated OpenAPI 3.1 document. */
export interface OpenApiDocument {
  openapi: "3.1.0";
  info: {
    title: string;
    version: string;
    description?: string;
  };
  tags?: { name: string }[];
  paths: Record<string, Record<string, unknown>>;
  components?: {
    schemas?: Record<string, unknown>;
    securitySchemes?: Record<string, unknown>;
  };
}

/** Where an API key is carried. */
export type OpenApiApiKeyLocation = "header" | "query" | "cookie";

/** An OpenAPI security scheme definition. */
export class OpenApiSecurityScheme {
  readonly #value: Record<string, unknown>;

  private constructor(value: Record<string, unknown>) {
    this.#value = value;
  }

  /** HTTP bearer authentication. */
  static bearer(bearerFormat?: string): OpenApiSecurityScheme {
    return new OpenApiSecurityScheme({
      type: "http",
      scheme: "bearer",
      ...(bearerFormat === undefined ? {} : { bearerFormat }),
    });
  }

  /** HTTP Basic authentication. */
  static basic(): OpenApiSecurityScheme {
    return new OpenApiSecurityScheme({ type: "http", scheme: "basic" });
  }

  /** API-key authentication in a header, query parameter, or cookie. */
  static apiKey(
    name: string,
    location: OpenApiApiKeyLocation,
  ): OpenApiSecurityScheme {
    if (typeof name !== "string" || name.length === 0) {
      throw new TypeError("OpenAPI API key name must be non-empty");
    }
    if (
      location !== "header" &&
      location !== "query" &&
      location !== "cookie"
    ) {
      throw new TypeError("OpenAPI API key location must be header, query, or cookie");
    }
    return new OpenApiSecurityScheme({
      type: "apiKey",
      in: location,
      name,
    });
  }

  /** OAuth2 flows object. */
  static oauth2(flows: Record<string, unknown>): OpenApiSecurityScheme {
    if (typeof flows !== "object" || flows === null || Array.isArray(flows)) {
      throw new TypeError("OpenAPI OAuth2 flows must be an object");
    }
    return new OpenApiSecurityScheme({
      type: "oauth2",
      flows: structuredClone(flows),
    });
  }

  /** OpenID Connect discovery URL. */
  static openIdConnect(url: string): OpenApiSecurityScheme {
    if (typeof url !== "string" || url.length === 0) {
      throw new TypeError("OpenAPI OpenID Connect URL must be non-empty");
    }
    return new OpenApiSecurityScheme({
      type: "openIdConnect",
      openIdConnectUrl: url,
    });
  }

  /** Escape hatch for an application-provided scheme object. */
  static raw(value: Record<string, unknown>): OpenApiSecurityScheme {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
      throw new TypeError("OpenAPI raw security scheme must be an object");
    }
    return new OpenApiSecurityScheme(structuredClone(value));
  }

  /** Internal: return a defensive copy of the scheme object. */
  toValue(): Record<string, unknown> {
    return structuredClone(this.#value);
  }
}

/** OpenAPI `info` and security-scheme configuration. */
export class OpenApiInfo {
  readonly title: string;
  readonly version: string;
  #description: string | undefined;
  readonly #securitySchemes: [string, OpenApiSecurityScheme][] = [];

  constructor(title = "Rustify API", version = "1.0.0") {
    if (typeof title !== "string") {
      throw new TypeError("OpenAPI title must be a string");
    }
    if (typeof version !== "string") {
      throw new TypeError("OpenAPI version must be a string");
    }
    this.title = title;
    this.version = version;
  }

  /** Set the API description. */
  description(value: string): this {
    if (typeof value !== "string") {
      throw new TypeError("OpenAPI description must be a string");
    }
    this.#description = value;
    return this;
  }

  /** Define one named security scheme. */
  securityScheme(
    name: string,
    scheme: OpenApiSecurityScheme,
  ): this {
    if (typeof name !== "string" || name.length === 0) {
      throw new TypeError("OpenAPI security scheme name must be non-empty");
    }
    if (!(scheme instanceof OpenApiSecurityScheme)) {
      throw new TypeError("OpenAPI security scheme must be an OpenApiSecurityScheme");
    }
    this.#securitySchemes.push([name, scheme]);
    return this;
  }

  /** The configured description, when present. */
  get descriptionText(): string | undefined {
    return this.#description;
  }

  /** The configured security schemes in declaration order. */
  get securitySchemeEntries(): readonly (readonly [
    string,
    OpenApiSecurityScheme,
  ])[] {
    return this.#securitySchemes.map(([name, scheme]) => [name, scheme] as const);
  }
}

/** A generated OpenAPI document with an optional route handler. */
export class OpenApi {
  readonly document: OpenApiDocument;
  readonly json: string;

  constructor(document: OpenApiDocument, json: string) {
    this.document = document;
    this.json = json;
  }

  /** Deterministic pretty-printed JSON. */
  toJsonPretty(): string {
    return this.json;
  }

  /** The OpenAPI JSON response. */
  response(): RouteResponse {
    return text(this.json, {
      headers: { "content-type": "application/json" },
    });
  }

  /** A route handler serving the OpenAPI JSON response. */
  handler(): Handler {
    return () => this.response();
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function jsonSchemaFor(schema: ContractSchema): Record<string, unknown> {
  switch (schema.kind) {
    case "string":
      return { type: "string" };
    case "integer":
      return { type: "integer", format: schema.format };
    case "number":
      return { type: "number" };
    case "boolean":
      return { type: "boolean" };
    case "file":
      return { type: "string", format: "binary" };
    case "null":
      return { type: "null" };
    case "enum":
      return { type: "string", enum: [...schema.values] };
    case "array":
      return { type: "array", items: jsonSchemaFor(schema.items) };
    case "object": {
      const properties: Record<string, unknown> = {};
      const required: string[] = [];
      const fields = [...schema.fields].sort((left, right) =>
        left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
      );
      for (const field of fields) {
        properties[field.name] = jsonSchemaFor(field.schema);
        if (!field.optional) {
          required.push(field.name);
        }
      }
      return {
        type: "object",
        properties,
        ...(required.length === 0 ? {} : { required }),
      };
    }
    case "map":
      return {
        type: "object",
        additionalProperties: jsonSchemaFor(schema.values),
      };
    case "union":
      return { anyOf: schema.variants.map(jsonSchemaFor) };
    case "nullable":
      return { anyOf: [jsonSchemaFor(schema.schema), { type: "null" }] };
  }
}

function applyConstraints(
  schema: Record<string, unknown>,
  field: NormalizedContractField,
  location: string,
): void {
  const repeated = field.repeated;
  for (const constraint of field.constraints) {
    if (constraint.kind === "min_length") {
      schema[repeated ? "minItems" : "minLength"] = constraint.value;
    } else if (constraint.kind === "max_length") {
      schema[repeated ? "maxItems" : "maxLength"] = constraint.value;
    }
  }
  const scalarConstraints = field.constraints.filter(
    (constraint) =>
      constraint.kind === "minimum" ||
      constraint.kind === "maximum" ||
      constraint.kind === "pattern" ||
      constraint.kind === "format" ||
      constraint.kind === "in",
  );
  if (scalarConstraints.length === 0) {
    return;
  }
  const target = repeated ? schema.items : schema;
  if (!isRecord(target)) {
    throw new OpenApiError(
      `${location}: field schema has no object target for scalar constraints`,
    );
  }
  let enumeration: string[] | undefined;
  for (const constraint of scalarConstraints) {
    if (constraint.kind === "minimum") {
      target.minimum = constraint.value;
    } else if (constraint.kind === "maximum") {
      target.maximum = constraint.value;
    } else if (constraint.kind === "pattern") {
      target.pattern = constraint.value;
    } else if (constraint.kind === "format") {
      target.format = constraint.value;
    } else if (constraint.kind === "in") {
      enumeration = [...constraint.values];
    }
  }
  if (enumeration !== undefined) {
    const values: (string | null)[] = [...enumeration];
    if (!repeated && field.optional) {
      values.push(null);
    }
    target.enum = values;
  }
}

function buildParameter(
  field: NormalizedContractField,
  location: string,
  required: boolean,
  routeLocation: string,
): Record<string, unknown> {
  const schema = jsonSchemaFor(field.schema);
  applyConstraints(schema, field, `${routeLocation}: ${location} field \`${field.name}\``);
  return {
    name: field.name,
    in: location,
    required,
    schema,
  };
}

function problemResponse(description: string): Record<string, unknown> {
  return {
    description,
    content: {
      "application/problem+json": {
        schema: { $ref: "#/components/schemas/ProblemDetails" },
      },
    },
  };
}

function fileSchema(
  files: readonly NormalizedContractField[],
): Record<string, unknown> {
  const properties: Record<string, unknown> = {};
  const required: string[] = [];
  for (
    const file of [...files].sort((left, right) =>
      left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
    )
  ) {
    const scalar = { type: "string", format: "binary" };
    properties[file.name] = file.repeated
      ? { type: "array", items: scalar }
      : scalar;
    if (!file.optional) {
      required.push(file.name);
    }
  }
  return {
    type: "object",
    properties,
    ...(required.length === 0 ? {} : { required }),
  };
}

function mediaTypeForBody(format: string): string {
  if (format === "urlencoded") {
    return "application/x-www-form-urlencoded";
  }
  if (format === "multipart") {
    return "multipart/form-data";
  }
  return "application/json";
}

function buildOpenApiDocument(
  routes: readonly NormalizedRouteContract[],
  info: OpenApiInfo,
): OpenApiDocument {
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

  const definitions = new Map<string, Record<string, unknown>>();
  for (const [name, scheme] of info.securitySchemeEntries) {
    if (definitions.has(name)) {
      throw new OpenApiError(
        `duplicate OpenAPI security scheme \`${name}\``,
      );
    }
    definitions.set(name, scheme.toValue());
  }

  const operationIds = new Set<string>();
  const tagNames = new Set<string>();
  const paths: Record<string, Record<string, unknown>> = {};
  for (const route of ordered) {
    const location = `${route.method} ${route.path}`;
    if (operationIds.has(route.operationId)) {
      throw new OpenApiError(
        `${location}: duplicate operation id \`${route.operationId}\``,
      );
    }
    operationIds.add(route.operationId);
    const operation: Record<string, unknown> = {
      operationId: route.operationId,
    };
    if (route.summary !== undefined) {
      operation.summary = route.summary;
    }
    if (route.description !== undefined) {
      operation.description = route.description;
    }
    if (route.tags.length > 0) {
      operation.tags = [...route.tags];
      for (const tag of route.tags) {
        tagNames.add(tag);
      }
    }
    if (route.security.length > 0) {
      const requirements: Record<string, string[]>[] = [];
      for (const requirement of route.security) {
        const names = Object.keys(requirement).sort();
        if (names.length === 0) {
          throw new OpenApiError(
            `${location}: explicit security requirement must name at least one scheme`,
          );
        }
        const output: Record<string, string[]> = {};
        for (const name of names) {
          if (!definitions.has(name)) {
            throw new OpenApiError(
              `${location}: unknown security scheme \`${name}\`; define it with OpenApiInfo.securityScheme`,
            );
          }
          output[name] = [...requirement[name]];
        }
        requirements.push(output);
      }
      operation.security = requirements;
    }

    const parameters: Record<string, unknown>[] = [];
    for (const field of route.input.path) {
      parameters.push(
        buildParameter(field, "path", true, location),
      );
    }
    for (const field of route.input.query) {
      parameters.push(
        buildParameter(field, "query", !field.optional, location),
      );
    }
    for (const field of route.input.headers) {
      parameters.push(
        buildParameter(field, "header", !field.optional, location),
      );
    }
    for (const field of route.input.cookies) {
      parameters.push(
        buildParameter(field, "cookie", !field.optional, location),
      );
    }
    if (parameters.length > 0) {
      operation.parameters = parameters;
    }

    if (
      route.input.files.length > 0 &&
      route.input.body?.format !== "multipart"
    ) {
      throw new OpenApiError(
        `${location}: multipart file fields require a multipart body`,
      );
    }
    if (route.input.body !== undefined || route.input.files.length > 0) {
      const textSchema =
        route.input.body === undefined
          ? undefined
          : jsonSchemaFor(route.input.body.schema);
      const files =
        route.input.files.length === 0
          ? undefined
          : fileSchema(route.input.files);
      const schema =
        textSchema !== undefined && files !== undefined
          ? { allOf: [textSchema, files] }
          : (textSchema ?? files);
      const format = route.input.body?.format ?? "multipart";
      operation.requestBody = {
        required: true,
        content: {
          [mediaTypeForBody(format)]: { schema },
        },
      };
    }

    const successStatus = String(route.response.status);
    const success: Record<string, unknown> = { description: "Success" };
    if (route.response.body !== undefined) {
      success.content = {
        [route.response.mediaType]: {
          schema: jsonSchemaFor(route.response.body),
        },
      };
    }
    operation.responses = {
      [successStatus]: success,
      "400": problemResponse("Validation error"),
      default: problemResponse("Error response"),
    };

    const pathItem = paths[route.path] ?? {};
    pathItem[route.method.toLowerCase()] = operation;
    paths[route.path] = pathItem;
  }

  const root: OpenApiDocument = {
    openapi: "3.1.0",
    info: {
      title: info.title,
      version: info.version,
      ...(info.descriptionText === undefined
        ? {}
        : { description: info.descriptionText }),
    },
    ...(tagNames.size === 0
      ? {}
      : {
          tags: [...tagNames]
            .sort()
            .map((name) => ({ name })),
        }),
    paths,
    components: {
      schemas: {
        ProblemDetails: {
          type: "object",
          properties: {
            type: { type: "string" },
            title: { type: "string" },
            status: { type: "integer" },
            detail: { type: "string" },
            errors: {
              type: "array",
              items: { $ref: "#/components/schemas/ValidationIssue" },
            },
          },
          required: ["title", "status"],
        },
        ValidationIssue: {
          type: "object",
          properties: {
            pointer: { type: "string" },
            code: { type: "string" },
            message: { type: "string" },
          },
          required: ["pointer", "code", "message"],
        },
      },
      ...(definitions.size === 0
        ? {}
        : { securitySchemes: Object.fromEntries(definitions) }),
    },
  };
  return root;
}

/** Build an OpenAPI 3.1 document from normalized route contracts. */
export function buildOpenApi(
  routes: readonly NormalizedRouteContract[],
  info: OpenApiInfo = new OpenApiInfo(),
): OpenApi {
  const document = buildOpenApiDocument(routes, info);
  return new OpenApi(document, `${JSON.stringify(document, null, 2)}\n`);
}
