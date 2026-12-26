import type { StandardJSONSchemaV1 } from "@standard-schema/spec";

/** Options for extracting a Standard JSON Schema document. */
export interface StandardJsonSchemaOptions {
  /** Input or output schema. Defaults to input. */
  direction?: "input" | "output";
  /** JSON Schema target passed to the validator. Defaults to draft-2020-12. */
  target?: StandardJSONSchemaV1.Target;
}

/** Whether a value exposes the Standard JSON Schema v1 converter. */
export function isStandardJsonSchema(
  value: unknown,
): value is StandardJSONSchemaV1 {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const standard = (value as { "~standard"?: unknown })["~standard"];
  if (typeof standard !== "object" || standard === null) {
    return false;
  }
  const converter = (standard as { jsonSchema?: unknown }).jsonSchema;
  return (
    typeof converter === "object" &&
    converter !== null &&
    typeof (converter as { input?: unknown }).input === "function" &&
    typeof (converter as { output?: unknown }).output === "function"
  );
}

/**
 * Extract a raw JSON Schema document from a Standard JSON Schema v1 value.
 * The result can be used directly as a raw contract schema.
 */
export function standardJsonSchema(
  value: unknown,
  options: StandardJsonSchemaOptions = {},
): Record<string, unknown> {
  if (!isStandardJsonSchema(value)) {
    throw new TypeError(
      "value does not implement the Standard JSON Schema v1 converter",
    );
  }
  if (
    typeof options !== "object" ||
    options === null ||
    Array.isArray(options)
  ) {
    throw new TypeError("standard JSON Schema options must be an object");
  }
  const direction = options.direction ?? "input";
  if (direction !== "input" && direction !== "output") {
    throw new TypeError(
      "standard JSON Schema direction must be input or output",
    );
  }
  const target = options.target ?? "draft-2020-12";
  if (typeof target !== "string" || target.length === 0) {
    throw new TypeError("standard JSON Schema target must be a non-empty string");
  }
  const schema = value["~standard"].jsonSchema[direction]({ target });
  if (typeof schema !== "object" || schema === null || Array.isArray(schema)) {
    throw new TypeError("standard JSON Schema converter must return an object");
  }
  return schema as Record<string, unknown>;
}
