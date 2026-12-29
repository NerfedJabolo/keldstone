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

  constructor(title = "Keldstone API", version = "1.0.0") {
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

function cloneJsonSchema(
  schema: Readonly<Record<string, unknown>>,
): Record<string, unknown> {
  return JSON.parse(JSON.stringify(schema)) as Record<string, unknown>;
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
  const schema =
    field.jsonSchema !== undefined
      ? cloneJsonSchema(field.jsonSchema)
      : jsonSchemaFor(field.schema);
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
  switch (format) {
    case "urlencoded":
      return "application/x-www-form-urlencoded";
    case "multipart":
      return "multipart/form-data";
    case "xml":
      return "application/xml";
    case "yaml":
      return "application/yaml";
    case "messagepack":
      return "application/msgpack";
    default:
      return "application/json";
  }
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
          : route.input.body.jsonSchema !== undefined
            ? cloneJsonSchema(route.input.body.jsonSchema)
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
          schema:
            route.response.jsonSchema !== undefined
              ? cloneJsonSchema(route.response.jsonSchema)
              : jsonSchemaFor(route.response.body),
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

/** Default Scalar standalone bundle URL. */
export const SCALAR_SCRIPT_URL =
  "https://cdn.jsdelivr.net/npm/@scalar/api-reference";
/** Default ReDoc standalone bundle URL. */
export const REDOC_SCRIPT_URL =
  "https://cdn.jsdelivr.net/npm/redoc@2/bundles/redoc.standalone.js";
/** Default Swagger UI stylesheet URL. */
export const SWAGGER_UI_CSS_URL =
  "https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui.css";
/** Default Swagger UI bundle URL. */
export const SWAGGER_UI_SCRIPT_URL =
  "https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui-bundle.js";

/** The viewer used by `OpenApiDocs`. */
export class OpenApiUi {
  readonly kind: "self-contained" | "scalar" | "redoc" | "swagger-ui";
  readonly scriptUrl?: string;
  readonly cssUrl?: string;

  private constructor(
    kind: "self-contained" | "scalar" | "redoc" | "swagger-ui",
    urls: { scriptUrl?: string; cssUrl?: string } = {},
  ) {
    this.kind = kind;
    this.scriptUrl = urls.scriptUrl;
    this.cssUrl = urls.cssUrl;
  }

  /** Built-in self-contained viewer with no external assets. */
  static selfContained(): OpenApiUi {
    return new OpenApiUi("self-contained");
  }

  /** Scalar with the default CDN script. */
  static scalar(scriptUrl = SCALAR_SCRIPT_URL): OpenApiUi {
    return new OpenApiUi("scalar", { scriptUrl });
  }

  /** Scalar with a custom script URL. */
  static scalarWithScript(scriptUrl: string): OpenApiUi {
    return new OpenApiUi("scalar", { scriptUrl });
  }

  /** ReDoc with the default CDN bundle. */
  static redoc(scriptUrl = REDOC_SCRIPT_URL): OpenApiUi {
    return new OpenApiUi("redoc", { scriptUrl });
  }

  /** ReDoc with a custom script URL. */
  static redocWithScript(scriptUrl: string): OpenApiUi {
    return new OpenApiUi("redoc", { scriptUrl });
  }

  /** Swagger UI with the default CDN assets. */
  static swaggerUi(
    cssUrl = SWAGGER_UI_CSS_URL,
    scriptUrl = SWAGGER_UI_SCRIPT_URL,
  ): OpenApiUi {
    return new OpenApiUi("swagger-ui", { cssUrl, scriptUrl });
  }

  /** Swagger UI with custom asset URLs. */
  static swaggerUiWithAssets(
    cssUrl: string,
    scriptUrl: string,
  ): OpenApiUi {
    return new OpenApiUi("swagger-ui", { cssUrl, scriptUrl });
  }
}

function htmlEscape(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function jsString(value: string): string {
  return JSON.stringify(value).replace(/</g, "\\u003c");
}

function integrityAttr(integrity: string | undefined): string {
  return integrity === undefined
    ? ""
    : ` integrity="${htmlEscape(integrity)}" crossorigin="anonymous"`;
}

function nonceAttr(nonce: string | undefined): string {
  return nonce === undefined ? "" : ` nonce="${htmlEscape(nonce)}"`;
}

function selfContainedHtml(jsonUrl: string, nonce: string | undefined): string {
  const nonceAttribute = nonceAttr(nonce);
  const url = jsString(jsonUrl);
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>API docs</title><style${nonceAttribute}>body{font-family:system-ui,sans-serif;margin:0;background:#f7f8fa;color:#17202a}main{max-width:1000px;margin:0 auto;padding:2rem 1rem}h1{margin:0 0 .25rem}#meta{color:#566573;margin-top:0}section{background:#fff;border:1px solid #d5dbdb;border-radius:8px;padding:1rem;margin:1rem 0}section h2{font-size:1rem;margin:0 0 .5rem}.method{display:inline-block;min-width:4rem;text-align:center;border-radius:4px;padding:.15rem .4rem;margin-right:.5rem;color:#fff;font-size:.8rem;text-transform:uppercase}.get{background:#2471a3}.post{background:#1e8449}.put{background:#b9770e}.patch{background:#7d3c98}.delete{background:#a93226}.head,.options,.trace{background:#566573}.meta{color:#566573;font-size:.9rem}details{margin:.5rem 0}pre{overflow:auto;background:#f4f6f7;padding:.75rem;border-radius:4px;font-size:.8rem}</style></head><body><main><h1 id="title">API docs</h1><p id="meta">Loading OpenAPI document…</p><div id="operations"></div></main><script${nonceAttribute}>
const specUrl = ${url};
const operations = document.getElementById('operations');
const methods = ['get','post','put','patch','delete','head','options','trace'];
function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}
fetch(specUrl).then(response => {
  if (!response.ok) throw new Error('HTTP ' + response.status);
  return response.json();
}).then(doc => {
  const info = doc.info || {};
  document.getElementById('title').textContent = info.title || 'API docs';
  document.getElementById('meta').textContent = [info.version, info.description]
    .filter(Boolean).join(' — ');
  for (const [path, item] of Object.entries(doc.paths || {})) {
    for (const method of methods) {
      const operation = item[method];
      if (!operation) continue;
      const section = el('section');
      const heading = el('h2');
      heading.appendChild(el('span', method, 'method ' + method));
      heading.appendChild(document.createTextNode(' ' + path));
      section.appendChild(heading);
      if (operation.summary) section.appendChild(el('p', operation.summary));
      if (operation.description) section.appendChild(el('p', operation.description, 'meta'));
      const security = (operation.security || [])
        .map(requirement => Object.keys(requirement).join(' & ') || 'none')
        .join(' | ');
      const metadata = [operation.operationId ? 'operationId: ' + operation.operationId : null,
        (operation.tags || []).length ? 'tags: ' + operation.tags.join(', ') : null,
        security ? 'security: ' + security : null]
        .filter(Boolean).join(' · ');
      if (metadata) section.appendChild(el('p', metadata, 'meta'));
      const parameters = operation.parameters || [];
      if (parameters.length) {
        const details = el('details'); details.open = true;
        details.appendChild(el('summary', 'Parameters (' + parameters.length + ')'));
        const list = el('ul');
        for (const parameter of parameters) {
          const flags = [parameter.in, parameter.required ? 'required' : 'optional'].join(', ');
          list.appendChild(el('li', parameter.name + ' (' + flags + ')'));
        }
        details.appendChild(list); section.appendChild(details);
      }
      const responses = operation.responses || {};
      const details = el('details'); details.open = true;
      details.appendChild(el('summary', 'Responses'));
      const list = el('ul');
      for (const [status, response] of Object.entries(responses)) {
        list.appendChild(el('li', status + ': ' + (response.description || 'response')));
      }
      details.appendChild(list); section.appendChild(details);
      operations.appendChild(section);
    }
  }
}).catch(error => {
  document.getElementById('meta').textContent = 'Failed to load OpenAPI document: ' + error;
});
</script></body></html>`;
}

function docsHtmlFor(
  jsonUrl: string,
  ui: OpenApiUi,
  scriptIntegrity: string | undefined,
  styleIntegrity: string | undefined,
  nonce: string | undefined,
): string {
  const nonceAttribute = nonceAttr(nonce);
  const scriptSri = integrityAttr(scriptIntegrity);
  const styleSri = integrityAttr(styleIntegrity);
  switch (ui.kind) {
    case "self-contained":
      return selfContainedHtml(jsonUrl, nonce);
    case "scalar":
      return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>API docs</title></head><body><script id="api-reference" data-url="${htmlEscape(jsonUrl)}"${nonceAttribute}></script><script src="${htmlEscape(ui.scriptUrl ?? "")}"${scriptSri}${nonceAttribute}></script></body></html>`;
    case "redoc":
      return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>API docs</title></head><body><redoc spec-url="${htmlEscape(jsonUrl)}"></redoc><script src="${htmlEscape(ui.scriptUrl ?? "")}"${scriptSri}${nonceAttribute}></script></body></html>`;
    case "swagger-ui":
      return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>API docs</title><link rel="stylesheet" href="${htmlEscape(ui.cssUrl ?? "")}"${styleSri}></head><body><div id="swagger-ui"></div><script src="${htmlEscape(ui.scriptUrl ?? "")}"${scriptSri}${nonceAttribute}></script><script${nonceAttribute}>window.ui = SwaggerUIBundle({ url: ${jsString(jsonUrl)}, dom_id: "#swagger-ui" });</script></body></html>`;
  }
}

/** A generated HTML viewer for an OpenAPI JSON URL. */
export class OpenApiDocs {
  readonly #jsonUrl: string;
  readonly #ui: OpenApiUi;
  #scriptIntegrity: string | undefined;
  #styleIntegrity: string | undefined;
  #nonce: string | undefined;

  constructor(
    jsonUrl = "/openapi.json",
    ui: OpenApiUi = OpenApiUi.selfContained(),
  ) {
    if (typeof jsonUrl !== "string") {
      throw new TypeError("OpenAPI docs URL must be a string");
    }
    if (!(ui instanceof OpenApiUi)) {
      throw new TypeError("OpenAPI docs UI must be an OpenApiUi");
    }
    this.#jsonUrl = jsonUrl;
    this.#ui = ui;
  }

  /** Create a docs page with an explicit viewer preset. */
  static withUi(jsonUrl: string, ui: OpenApiUi): OpenApiDocs {
    return new OpenApiDocs(jsonUrl, ui);
  }

  /** Scalar with default CDN assets. */
  static scalar(jsonUrl = "/openapi.json"): OpenApiDocs {
    return new OpenApiDocs(jsonUrl, OpenApiUi.scalar());
  }

  /** Scalar with a custom script URL. */
  static scalarWithScript(
    jsonUrl: string,
    scriptUrl: string,
  ): OpenApiDocs {
    return new OpenApiDocs(jsonUrl, OpenApiUi.scalarWithScript(scriptUrl));
  }

  /** ReDoc with the default CDN bundle. */
  static redoc(jsonUrl = "/openapi.json"): OpenApiDocs {
    return new OpenApiDocs(jsonUrl, OpenApiUi.redoc());
  }

  /** ReDoc with a custom script URL. */
  static redocWithScript(
    jsonUrl: string,
    scriptUrl: string,
  ): OpenApiDocs {
    return new OpenApiDocs(jsonUrl, OpenApiUi.redocWithScript(scriptUrl));
  }

  /** Swagger UI with default CDN assets. */
  static swaggerUi(jsonUrl = "/openapi.json"): OpenApiDocs {
    return new OpenApiDocs(jsonUrl, OpenApiUi.swaggerUi());
  }

  /** Swagger UI with custom stylesheet and bundle URLs. */
  static swaggerUiWithAssets(
    jsonUrl: string,
    cssUrl: string,
    scriptUrl: string,
  ): OpenApiDocs {
    return new OpenApiDocs(
      jsonUrl,
      OpenApiUi.swaggerUiWithAssets(cssUrl, scriptUrl),
    );
  }

  /** Add Subresource Integrity metadata for the external script. */
  scriptIntegrity(value: string): this {
    this.#scriptIntegrity = value;
    return this;
  }

  /** Add Subresource Integrity metadata for the external stylesheet. */
  styleIntegrity(value: string): this {
    this.#styleIntegrity = value;
    return this;
  }

  /** Add a CSP nonce to generated script and style tags. */
  nonce(value: string): this {
    this.#nonce = value;
    return this;
  }

  /** Generate the HTML docs page. */
  html(): string {
    return docsHtmlFor(
      this.#jsonUrl,
      this.#ui,
      this.#scriptIntegrity,
      this.#styleIntegrity,
      this.#nonce,
    );
  }

  /** The HTML docs response. */
  response(): RouteResponse {
    return text(this.html(), {
      headers: { "content-type": "text/html; charset=utf-8" },
    });
  }

  /** A route handler serving the HTML docs page. */
  handler(): Handler {
    return () => this.response();
  }
}
