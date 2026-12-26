import {
  MANIFEST_VERSION,
  MANIFEST_VERSION_V2,
  MANIFEST_VERSION_V3,
  type ContractManifest,
  type ManifestConstraint,
  type ManifestField,
  type ManifestInput,
  type ManifestRoute,
  type ManifestVersion,
  type Schema,
} from "./manifest.js";

const SAFE_INTEGER_FORMATS = new Set([
  "int8",
  "uint8",
  "int16",
  "uint16",
  "int32",
  "uint32",
]);

const IDENTIFIER = /^[A-Za-z_$][A-Za-z0-9_$]*$/;
const OPERATION_ID = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** A manifest could not be turned into a TypeScript client. */
export class ClientGenerationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ClientGenerationError";
  }
}

/**
 * Generate a typed fetch client from a version 1, 2, or 3 contract manifest.
 *
 * The input is validated before code is emitted. Unsupported schema kinds,
 * malformed manifests, and name collisions throw ClientGenerationError.
 */
export function generateClient(value: unknown): string {
  const manifest = validateManifest(value);
  return generateValidated(manifest);
}

function generateValidated(manifest: ContractManifest): string {
  const methodNames = new Set<string>();
  const typeNames = new Set<string>();
  const typeDeclarations: string[] = [];
  const methodDeclarations: string[] = [];
  const methodImplementations: string[] = [];

  for (const route of manifest.routes) {
    const location = `${route.method} ${route.path}`;
    if (!OPERATION_ID.test(route.operationId)) {
      throw new ClientGenerationError(
        `${location}: operation id ${JSON.stringify(route.operationId)} is not a valid TypeScript identifier`,
      );
    }
    if (methodNames.has(route.operationId)) {
      throw new ClientGenerationError(
        `${location}: duplicate operation id ${JSON.stringify(route.operationId)}`,
      );
    }
    methodNames.add(route.operationId);

    const typeBase = typeNameBase(route.operationId);
    const fields = collectInputFields(route, location);
    const inputTypeName = fields.length > 0 ? `${typeBase}Input` : null;
    const responseTypeName =
      route.response.body !== null ? `${typeBase}Response` : null;

    for (const typeName of [inputTypeName, responseTypeName]) {
      if (typeName === null) {
        continue;
      }
      if (typeNames.has(typeName)) {
        throw new ClientGenerationError(
          `${location}: generated type name ${typeName} collides with another operation`,
        );
      }
      typeNames.add(typeName);
    }

    const pathExpression = compilePath(route, location);
    const queryFields = route.input.query.map((field) => field.name);
    const bodyName = route.input.body?.name ?? null;
    const fileFields = route.input.files;
    const hasBody = bodyName !== null || fileFields.length > 0;
    const bodyFormat =
      route.input.body?.format ?? (fileFields.length > 0 ? "multipart" : "json");
    const expectedStatus = route.response.status;
    const expectBody = route.response.body !== null;
    const returnType =
      responseTypeName === null ? "void" : responseTypeName;
    const inputParameter =
      inputTypeName === null
        ? "options?: RequestOptions"
        : `input: ${inputTypeName}, options?: RequestOptions`;

    methodDeclarations.push(
      `${routeDocumentation(route)}  ${route.operationId}(${inputParameter}): Promise<${returnType}>;`,
    );

    if (inputTypeName !== null) {
      const sortedFields = [...fields].sort((left, right) =>
        left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
      );
      const lines = sortedFields.map((field) => {
        const baseType = renderType(field.schema, "  ");
        const type = field.repeated ? `Array<${baseType}>` : baseType;
        return `  ${propertyName(field.name)}${field.optional ? "?" : ""}: ${type};`;
      });
      typeDeclarations.push(
        `export interface ${inputTypeName} {\n${lines.join("\n")}\n}`,
      );
    }

    if (responseTypeName !== null) {
      typeDeclarations.push(
        `export type ${responseTypeName} = ${renderType(route.response.body as Schema, "")};`,
      );
    }

    const specLines = [
      `        method: ${stringLiteral(route.method)},`,
      `        path: ${pathExpression},`,
    ];
    if (queryFields.length > 0) {
      specLines.push("        query: {");
      for (const name of queryFields) {
        specLines.push(`          ${propertyName(name)}: ${access("input", name)},`);
      }
      specLines.push("        },");
    }
    if (hasBody) {
      const bodyParts: string[] = [];
      if (bodyName !== null) {
        bodyParts.push(`...${access("input", bodyName)}`);
      }
      for (const field of fileFields) {
        bodyParts.push(`${propertyName(field.name)}: ${access("input", field.name)}`);
      }
      const bodyExpression =
        bodyParts.length === 1 && bodyName !== null && fileFields.length === 0
          ? access("input", bodyName)
          : `{ ${bodyParts.join(", ")} }`;
      specLines.push(`        body: ${bodyExpression},`);
      specLines.push(`        bodyFormat: ${stringLiteral(bodyFormat)},`);
    }
    if (route.input.headers.length > 0) {
      specLines.push("        headers: {");
      for (const field of route.input.headers) {
        specLines.push(
          `          ${propertyName(field.name)}: ${access("input", field.name)},`,
        );
      }
      specLines.push("        },");
    }
    if (route.input.cookies.length > 0) {
      specLines.push("        cookies: {");
      for (const field of route.input.cookies) {
        specLines.push(
          `          ${propertyName(field.name)}: ${access("input", field.name)},`,
        );
      }
      specLines.push("        },");
    }
    const validations = validationLines(route);
    if (validations.length > 0) {
      specLines.push("        validations: [");
      for (const validation of validations) {
        specLines.push(`          ${validation},`);
      }
      specLines.push("        ],");
    }
    specLines.push(`        expectedStatus: ${expectedStatus},`);
    specLines.push(`        expectBody: ${expectBody},`);

    const spec = specLines.join("\n");
    methodImplementations.push(
      [
        `    async ${route.operationId}(${inputParameter}): Promise<${returnType}> {`,
        `      return transport.request<${returnType}>({`,
        spec,
        "      }, options);",
        "    },",
      ].join("\n"),
    );
  }

  const output: string[] = [
    "// This file was generated by rustify-client-gen from contract manifest",
    `// version ${manifest.version}. Do not edit it by hand.`,
    "",
    'import { createTransport } from "rustify-client";',
    'import type { ClientOptions, RequestOptions } from "rustify-client";',
    "",
    'export { ClientValidationError, RustifyError } from "rustify-client";',
    "export type {",
    "  ClientOptions,",
    "  ProblemDetails,",
    "  RequestOptions,",
    "  ValidationIssue,",
    '} from "rustify-client";',
  ];

  if (typeDeclarations.length > 0) {
    output.push("", typeDeclarations.join("\n\n"));
  }

  output.push(
    "",
    "export interface ApiClient {",
    ...methodDeclarations,
    "}",
    "",
    "export function createClient(options: ClientOptions): ApiClient {",
    "  const transport = createTransport(options);",
    "",
    "  return {",
    ...methodImplementations.map((method) => `${method}`),
    "  };",
    "}",
    "",
  );

  return output.join("\n");
}

function collectInputFields(
  route: ManifestRoute,
  location: string,
): ManifestField[] {
  const fields: ManifestField[] = [];
  const names = new Set<string>();

  const add = (
    field: ManifestField,
  ) => {
    if (names.has(field.name)) {
      throw new ClientGenerationError(
        `${location}: duplicate input field ${JSON.stringify(field.name)}`,
      );
    }
    names.add(field.name);
    fields.push(field);
  };

  for (const field of route.input.path) {
    add(field);
  }
  for (const field of route.input.query) {
    add(field);
  }
  for (const field of route.input.headers) {
    add(field);
  }
  for (const field of route.input.cookies) {
    add(field);
  }
  for (const field of route.input.files) {
    add(field);
  }
  if (route.input.body !== null) {
    add({
      name: route.input.body.name,
      optional: false,
      repeated: false,
      schema: route.input.body.schema,
      constraints: [],
    });
  }
  return fields;
}

function routeDocumentation(route: ManifestRoute): string {
  const lines: string[] = [];
  if (route.summary !== undefined && route.summary.length > 0) {
    lines.push(route.summary);
  }
  if (route.description !== undefined && route.description.length > 0) {
    lines.push(route.description);
  }
  if (route.tags !== undefined && route.tags.length > 0) {
    lines.push(`Tags: ${route.tags.join(", ")}`);
  }
  if (lines.length === 0) {
    return "";
  }
  const escaped = lines.flatMap((line) =>
    line
      .replace(/\*\//g, "*\\/")
      .split(/\r?\n/)
      .map((part) => `   * ${part}`),
  );
  return `  /**\n${escaped.join("\n")}\n   */\n`;
}

function validationLines(route: ManifestRoute): string[] {
  const lines: string[] = [];
  const fields = [
    ...route.input.path,
    ...route.input.query,
    ...route.input.headers,
    ...route.input.cookies,
  ];
  for (const field of fields) {
    if (field.constraints.length === 0) {
      continue;
    }
    const constraints = field.constraints.map(renderConstraint).join(", ");
    lines.push(
      `{ name: ${stringLiteral(field.name)}, value: ${access("input", field.name)}, ${constraints} }`,
    );
  }
  return lines;
}

function renderConstraint(constraint: ManifestConstraint): string {
  switch (constraint.kind) {
    case "minimum":
      return `minimum: ${constraint.value}`;
    case "maximum":
      return `maximum: ${constraint.value}`;
    case "min_length":
      return `minLength: ${constraint.value}`;
    case "max_length":
      return `maxLength: ${constraint.value}`;
    case "pattern":
      return `pattern: ${stringLiteral(constraint.value)}`;
    case "format":
      return `format: ${stringLiteral(constraint.value)}`;
    case "in":
      return `allowedValues: ${JSON.stringify(constraint.values)}`;
  }
}

function compilePath(route: ManifestRoute, location: string): string {
  const expected = new Set(route.input.path.map((field) => field.name));
  if (route.path === "/") {
    if (expected.size !== 0) {
      throw new ClientGenerationError(
        `${location}: root route declares path input fields`,
      );
    }
    return stringLiteral("/");
  }
  if (!route.path.startsWith("/")) {
    throw new ClientGenerationError(
      `${location}: path must start with "/"`,
    );
  }

  type Piece = { kind: "text"; value: string } | { kind: "code"; value: string };
  const pieces: Piece[] = [];
  const addText = (text: string) => {
    const previous = pieces[pieces.length - 1];
    if (previous?.kind === "text") {
      previous.value += text;
    } else {
      pieces.push({ kind: "text", value: text });
    }
  };
  const addCode = (code: string) => {
    pieces.push({ kind: "code", value: code });
  };

  const seen = new Set<string>();
  for (const segment of route.path.slice(1).split("/")) {
    if (segment.startsWith("{") && segment.endsWith("}")) {
      const inner = segment.slice(1, -1);
      const name = inner.startsWith("*") ? inner.slice(1) : inner;
      if (name.length === 0) {
        throw new ClientGenerationError(
          `${location}: empty path parameter name`,
        );
      }
      if (seen.has(name)) {
        throw new ClientGenerationError(
          `${location}: duplicate path parameter ${JSON.stringify(name)}`,
        );
      }
      if (!expected.has(name)) {
        throw new ClientGenerationError(
          `${location}: path parameter ${JSON.stringify(name)} has no input field`,
        );
      }
      seen.add(name);
      addText("/");
      addCode(`transport.encodePathValue(${access("input", name)})`);
    } else {
      if (segment.includes("{") || segment.includes("}")) {
        throw new ClientGenerationError(
          `${location}: malformed path segment ${JSON.stringify(segment)}`,
        );
      }
      addText(`/${segment}`);
    }
  }

  for (const name of expected) {
    if (!seen.has(name)) {
      throw new ClientGenerationError(
        `${location}: path input field ${JSON.stringify(name)} is not present in the path`,
      );
    }
  }

  return pieces
    .map((piece) =>
      piece.kind === "text" ? stringLiteral(piece.value) : piece.value,
    )
    .join(" + ");
}

function typeNameBase(operationId: string): string {
  const parts = operationId.split(/[^A-Za-z0-9]+/).filter(Boolean);
  let base = parts
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join("");
  if (base.length === 0 || !/^[A-Za-z]/.test(base)) {
    base = `Operation${base}`;
  }
  return base;
}

function renderType(schema: Schema, indent: string): string {
  switch (schema.kind) {
    case "string":
      return "string";
    case "integer":
      return "number";
    case "number":
      return "number";
    case "boolean":
      return "boolean";
    case "null":
      return "null";
    case "file":
      return "Blob";
    case "enum":
      return schema.values.map(stringLiteral).join(" | ");
    case "array":
      return `Array<${renderType(schema.items, indent)}>`;
    case "map":
      return `Record<string, ${renderType(schema.values, indent)}>`;
    case "nullable":
      return `${renderType(schema.schema, indent)} | null`;
    case "union":
      return schema.variants
        .map((variant) => renderType(variant, indent))
        .join(" | ");
    case "object": {
      if (schema.fields.length === 0) {
        return "{}";
      }
      const fieldIndent = `${indent}  `;
      const fields = schema.fields.map((field) => {
        return `${fieldIndent}${propertyName(field.name)}${field.optional ? "?" : ""}: ${renderType(field.schema, fieldIndent)};`;
      });
      return `{\n${fields.join("\n")}\n${indent}}`;
    }
  }
}

function propertyName(name: string): string {
  return IDENTIFIER.test(name) ? name : stringLiteral(name);
}

function access(base: string, name: string): string {
  return IDENTIFIER.test(name)
    ? `${base}.${name}`
    : `${base}[${stringLiteral(name)}]`;
}

function stringLiteral(value: string): string {
  const encoded = JSON.stringify(value);
  if (encoded === undefined) {
    throw new ClientGenerationError("value cannot be encoded as a string");
  }
  return encoded;
}

function validateManifest(value: unknown): ContractManifest {
  if (!isRecord(value)) {
    throw new ClientGenerationError("manifest must be a JSON object");
  }
  if (
    value.version !== MANIFEST_VERSION &&
    value.version !== MANIFEST_VERSION_V2 &&
    value.version !== MANIFEST_VERSION_V3
  ) {
    throw new ClientGenerationError(
      `unsupported manifest version ${String(value.version)}; expected ${MANIFEST_VERSION}, ${MANIFEST_VERSION_V2}, or ${MANIFEST_VERSION_V3}`,
    );
  }
  const version: ManifestVersion = value.version;
  if (!Array.isArray(value.routes)) {
    throw new ClientGenerationError("manifest routes must be an array");
  }
  const routes = value.routes.map((route, index) =>
    validateRoute(route, `routes[${index}]`, version),
  );
  return { version, routes };
}

function validateRoute(
  value: unknown,
  location: string,
  version: ManifestVersion,
): ManifestRoute {
  if (!isRecord(value)) {
    throw new ClientGenerationError(`${location} must be an object`);
  }
  const method = requireString(value.method, `${location}.method`);
  const path = requireString(value.path, `${location}.path`);
  const operationId = requireString(
    value.operationId,
    `${location}.operationId`,
  );
  const input = validateInput(value.input, `${location}.input`, version);
  const response = validateResponse(value.response, `${location}.response`);
  const summary = optionalString(value.summary, `${location}.summary`);
  const description = optionalString(
    value.description,
    `${location}.description`,
  );
  const tags = optionalStringArray(value.tags, `${location}.tags`);

  if (method === "HEAD" || method === "OPTIONS") {
    throw new ClientGenerationError(
      `${method} ${path}: HEAD and OPTIONS are not generated as client operations`,
    );
  }
  if (method === "GET" && (input.body !== null || input.files.length > 0)) {
    throw new ClientGenerationError(
      `${method} ${path}: GET routes with a request body are not supported`,
    );
  }
  return {
    method,
    path,
    operationId,
    ...(summary === undefined ? {} : { summary }),
    ...(description === undefined ? {} : { description }),
    ...(tags === undefined ? {} : { tags }),
    input,
    response,
  };
}

function validateInput(
  value: unknown,
  location: string,
  version: ManifestVersion,
): ManifestInput {
  if (!isRecord(value)) {
    throw new ClientGenerationError(`${location} must be an object`);
  }
  if (!Array.isArray(value.path) || !Array.isArray(value.query)) {
    throw new ClientGenerationError(
      `${location}.path and ${location}.query must be arrays`,
    );
  }

  const path = value.path.map((field, index) =>
    validateField(field, `${location}.path[${index}]`, true, version),
  );
  const query = value.query.map((field, index) =>
    validateField(field, `${location}.query[${index}]`, false, version),
  );
  const headers =
    version !== MANIFEST_VERSION
      ? requireFieldArray(value.headers, `${location}.headers`).map((field, index) =>
          validateField(field, `${location}.headers[${index}]`, false, version),
        )
      : [];
  const cookies =
    version !== MANIFEST_VERSION
      ? requireFieldArray(value.cookies, `${location}.cookies`).map((field, index) =>
          validateField(field, `${location}.cookies[${index}]`, false, version),
        )
      : [];

  let body: ManifestInput["body"] = null;
  if (value.body !== null && value.body !== undefined) {
    if (!isRecord(value.body)) {
      throw new ClientGenerationError(`${location}.body must be an object or null`);
    }
    const bodyFormat = value.body.format;
    if (
      bodyFormat !== undefined &&
      bodyFormat !== "json" &&
      bodyFormat !== "urlencoded" &&
      bodyFormat !== "multipart"
    ) {
      throw new ClientGenerationError(
        `${location}.body.format must be "json", "urlencoded", or "multipart"`,
      );
    }
    body = {
      name: requireString(value.body.name, `${location}.body.name`),
      ...(bodyFormat === undefined ? {} : { format: bodyFormat }),
      schema: validateSchema(value.body.schema, `${location}.body.schema`),
    };
  }

  const files =
    version === MANIFEST_VERSION_V3
      ? requireFieldArray(value.files, `${location}.files`).map((field, index) => {
          const validated = validateField(
            field,
            `${location}.files[${index}]`,
            false,
            version,
          );
          if (validated.schema.kind !== "file") {
            throw new ClientGenerationError(
              `${location}.files[${index}]: file fields must use the file schema kind`,
            );
          }
          return validated;
        })
      : [];
  if (version !== MANIFEST_VERSION_V3 && (value.files as unknown[] | undefined)?.length) {
    throw new ClientGenerationError(
      `${location}: file fields require manifest version 3`,
    );
  }

  return { path, query, headers, cookies, body, files };
}

function validateField(
  value: unknown,
  location: string,
  isPath: boolean,
  version: ManifestVersion,
): ManifestField {
  if (!isRecord(value)) {
    throw new ClientGenerationError(`${location} must be an object`);
  }
  const name = requireString(value.name, `${location}.name`);
  const optional = requireBoolean(value.optional, `${location}.optional`);
  const repeated = requireBoolean(value.repeated, `${location}.repeated`);
  if (isPath && (optional || repeated)) {
    throw new ClientGenerationError(
      `${location}: path fields must be required and non-repeated`,
    );
  }
  return {
    name,
    optional,
    repeated,
    schema: validateSchema(value.schema, `${location}.schema`),
    constraints:
      version !== MANIFEST_VERSION
        ? validateConstraints(value.constraints, `${location}.constraints`)
        : [],
  };
}

function requireFieldArray(value: unknown, location: string): unknown[] {
  if (!Array.isArray(value)) {
    throw new ClientGenerationError(`${location} must be an array`);
  }
  return value;
}

function validateConstraints(
  value: unknown,
  location: string,
): ManifestConstraint[] {
  if (!Array.isArray(value)) {
    throw new ClientGenerationError(`${location} must be an array`);
  }
  return value.map((entry, index) => {
    const entryLocation = `${location}[${index}]`;
    if (!isRecord(entry)) {
      throw new ClientGenerationError(`${entryLocation} must be an object`);
    }
    const kind = requireString(entry.kind, `${entryLocation}.kind`);
    switch (kind) {
      case "minimum":
        return {
          kind,
          value: requireFiniteNumber(entry.value, `${entryLocation}.value`),
        };
      case "maximum":
        return {
          kind,
          value: requireFiniteNumber(entry.value, `${entryLocation}.value`),
        };
      case "min_length": {
        const length = requireInteger(entry.value, `${entryLocation}.value`);
        if (length < 0) {
          throw new ClientGenerationError(
            `${entryLocation}.value must not be negative`,
          );
        }
        return { kind, value: length };
      }
      case "max_length": {
        const length = requireInteger(entry.value, `${entryLocation}.value`);
        if (length < 0) {
          throw new ClientGenerationError(
            `${entryLocation}.value must not be negative`,
          );
        }
        return { kind, value: length };
      }
      case "pattern":
        return {
          kind,
          value: requireString(entry.value, `${entryLocation}.value`),
        };
      case "format":
        return {
          kind,
          value: requireString(entry.value, `${entryLocation}.value`),
        };
      case "in": {
        if (!Array.isArray(entry.values) || entry.values.length === 0) {
          throw new ClientGenerationError(
            `${entryLocation}.values must be a non-empty array`,
          );
        }
        return {
          kind,
          values: entry.values.map((item, itemIndex) =>
            requireString(item, `${entryLocation}.values[${itemIndex}]`),
          ),
        };
      }
      default:
        throw new ClientGenerationError(
          `${entryLocation}: unsupported constraint kind ${JSON.stringify(kind)}`,
        );
    }
  });
}

function optionalString(
  value: unknown,
  location: string,
): string | undefined {
  if (value === undefined || value === null) {
    return undefined;
  }
  return requireString(value, location);
}

function optionalStringArray(
  value: unknown,
  location: string,
): string[] | undefined {
  if (value === undefined || value === null) {
    return undefined;
  }
  if (!Array.isArray(value)) {
    throw new ClientGenerationError(`${location} must be an array`);
  }
  return value.map((item, index) =>
    requireString(item, `${location}[${index}]`),
  );
}

function validateResponse(
  value: unknown,
  location: string,
): ManifestRoute["response"] {
  if (!isRecord(value)) {
    throw new ClientGenerationError(`${location} must be an object`);
  }
  const status = requireInteger(value.status, `${location}.status`);
  if (status < 200 || status > 299) {
    throw new ClientGenerationError(
      `${location}: success status must be a 2xx status`,
    );
  }
  let body: Schema | null = null;
  if (value.body !== null && value.body !== undefined) {
    body = validateSchema(value.body, `${location}.body`);
  }
  return { status, body };
}

function validateSchema(value: unknown, location: string): Schema {
  if (!isRecord(value)) {
    throw new ClientGenerationError(`${location} must be an object`);
  }
  const kind = requireString(value.kind, `${location}.kind`);
  switch (kind) {
    case "string":
      return { kind: "string" };
    case "integer": {
      const format = requireString(value.format, `${location}.format`);
      if (!SAFE_INTEGER_FORMATS.has(format)) {
        throw new ClientGenerationError(
          `${location}: integer format ${JSON.stringify(format)} is outside the JavaScript safe integer range`,
        );
      }
      return { kind: "integer", format };
    }
    case "number":
      return { kind: "number" };
    case "boolean":
      return { kind: "boolean" };
    case "null":
      return { kind: "null" };
    case "file":
      return { kind: "file" };
    case "enum": {
      if (!Array.isArray(value.values) || value.values.length === 0) {
        throw new ClientGenerationError(
          `${location}.values must be a non-empty array`,
        );
      }
      const values = value.values.map((entry, index) =>
        requireString(entry, `${location}.values[${index}]`),
      );
      return { kind: "enum", values };
    }
    case "array":
      return {
        kind: "array",
        items: validateSchema(value.items, `${location}.items`),
      };
    case "map":
      return {
        kind: "map",
        values: validateSchema(value.values, `${location}.values`),
      };
    case "nullable":
      return {
        kind: "nullable",
        schema: validateSchema(value.schema, `${location}.schema`),
      };
    case "union": {
      if (!Array.isArray(value.variants) || value.variants.length === 0) {
        throw new ClientGenerationError(
          `${location}.variants must be a non-empty array`,
        );
      }
      return {
        kind: "union",
        variants: value.variants.map((variant, index) =>
          validateSchema(variant, `${location}.variants[${index}]`),
        ),
      };
    }
    case "object": {
      if (!Array.isArray(value.fields)) {
        throw new ClientGenerationError(`${location}.fields must be an array`);
      }
      const seen = new Set<string>();
      const fields = value.fields.map((field, index) => {
        const fieldLocation = `${location}.fields[${index}]`;
        if (!isRecord(field)) {
          throw new ClientGenerationError(`${fieldLocation} must be an object`);
        }
        const name = requireString(field.name, `${fieldLocation}.name`);
        if (seen.has(name)) {
          throw new ClientGenerationError(
            `${fieldLocation}: duplicate object field ${JSON.stringify(name)}`,
          );
        }
        seen.add(name);
        return {
          name,
          optional: requireBoolean(field.optional, `${fieldLocation}.optional`),
          schema: validateSchema(field.schema, `${fieldLocation}.schema`),
        };
      });
      return { kind: "object", fields };
    }
    default:
      throw new ClientGenerationError(
        `${location}: unsupported schema kind ${JSON.stringify(kind)}`,
      );
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function requireString(value: unknown, location: string): string {
  if (typeof value !== "string") {
    throw new ClientGenerationError(`${location} must be a string`);
  }
  return value;
}

function requireBoolean(value: unknown, location: string): boolean {
  if (typeof value !== "boolean") {
    throw new ClientGenerationError(`${location} must be a boolean`);
  }
  return value;
}

function requireInteger(value: unknown, location: string): number {
  if (typeof value !== "number" || !Number.isInteger(value)) {
    throw new ClientGenerationError(`${location} must be an integer`);
  }
  return value;
}

function requireFiniteNumber(value: unknown, location: string): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new ClientGenerationError(`${location} must be a finite number`);
  }
  return value;
}
