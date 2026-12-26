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
          code: issueCodeFor(part, issue.path, values[part]),
          message: issue.message,
        });
      }
    } else if ("value" in result) {
      values[part] = result.value;
    }
  }

  return { values, issues };
}

function pathKeysFor(
  path: StandardSchemaV1.Issue["path"],
): PropertyKey[] {
  if (path === undefined) {
    return [];
  }
  return path.map((segment) =>
    typeof segment === "object" &&
    segment !== null &&
    "key" in segment
      ? segment.key
      : (segment as PropertyKey),
  );
}

function pointerFor(
  part: InputPart,
  path: StandardSchemaV1.Issue["path"],
): string {
  let pointer = `#/${part === "params" ? "path" : part}`;
  for (const key of pathKeysFor(path)) {
    pointer += `/${String(key).replaceAll("~", "~0").replaceAll("/", "~1")}`;
  }
  return pointer;
}

function valueAtPath(
  value: unknown,
  keys: readonly PropertyKey[],
): { found: boolean; value: unknown } {
  let current = value;
  for (const key of keys) {
    if (Array.isArray(current)) {
      const index = Number(key);
      if (!Number.isInteger(index) || index < 0 || index >= current.length) {
        return { found: false, value: undefined };
      }
      current = current[index];
      continue;
    }
    if (
      typeof current !== "object" ||
      current === null ||
      !(key in current)
    ) {
      return { found: false, value: undefined };
    }
    current = (current as Record<PropertyKey, unknown>)[key];
  }
  return { found: true, value: current };
}

function issueCodeFor(
  part: InputPart,
  path: StandardSchemaV1.Issue["path"],
  rawValue: unknown,
): string {
  const keys = pathKeysFor(path);
  const { found, value } = valueAtPath(rawValue, keys);
  if (!found || value === undefined) {
    if (part === "body" && keys.length > 0) {
      return "invalid_value";
    }
    return "missing";
  }
  if (part !== "body" && Array.isArray(value)) {
    return "duplicate";
  }
  return "invalid";
}
