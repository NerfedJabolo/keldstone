import type { StandardSchemaV1 } from "@standard-schema/spec";

import type { ValidationIssue } from "./response.js";

type InputPart = "params" | "query" | "body" | "headers" | "cookies";

/** Standard Schema validators configured on one route. */
export interface SchemaSet {
  params?: StandardSchemaV1;
  query?: StandardSchemaV1;
  body?: StandardSchemaV1;
  headers?: StandardSchemaV1;
  cookies?: StandardSchemaV1;
}

/** Raw values handed to validators. */
export interface RawInputs {
  params: unknown;
  query: unknown;
  body: unknown;
  headers: unknown;
  cookies: unknown;
}

/** Values and issues produced by Standard Schema validation. */
export interface ValidatedInputs {
  values: RawInputs;
  issues: ValidationIssue[];
}

/** Whether a value exposes the Standard Schema v1 validation contract. */
export function isStandardSchema(value: unknown): value is StandardSchemaV1 {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const standard = (value as { "~standard"?: { validate?: unknown } })["~standard"];
  return typeof standard?.validate === "function";
}

/**
 * Validate the available route inputs. All configured schemas run so one
 * response can report issues from params, query, and body together.
 */
export async function validateRouteInputs(
  schemas: SchemaSet,
  raw: RawInputs,
): Promise<ValidatedInputs> {
  const values: RawInputs = { ...raw };
  const issues: ValidationIssue[] = [];

  for (const part of [
    "params",
    "query",
    "body",
    "headers",
    "cookies",
  ] as const) {
    const schema = schemas[part];
    if (schema === undefined) {
      continue;
    }
    const result = await schema["~standard"].validate(values[part]);
    if (result.issues && result.issues.length > 0) {
      for (const issue of result.issues) {
        issues.push({
          pointer: pointerFor(part, issue.path),
          code: "invalid",
          message: issue.message,
        });
      }
    } else if ("value" in result) {
      values[part] = result.value;
    }
  }

  return { values, issues };
}

function pointerFor(
  part: InputPart,
  path: StandardSchemaV1.Issue["path"],
): string {
  let pointer = `#/${part}`;
  if (path === undefined) {
    return pointer;
  }
  for (const segment of path) {
    const key =
      typeof segment === "object" &&
      segment !== null &&
      "key" in segment
        ? segment.key
        : segment;
    pointer += `/${String(key).replaceAll("~", "~0").replaceAll("/", "~1")}`;
  }
  return pointer;
}
