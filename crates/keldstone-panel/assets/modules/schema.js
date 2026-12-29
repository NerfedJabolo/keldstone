// Pure schema labels and examples for the panel UI.

/**
 * @param {Record<string, any>} schema
 * @param {number} [depth]
 */
export function schemaLabel(schema, depth = 0) {
  if (!schema || typeof schema !== "object") return "unknown";
  if (depth > 6) return "…";
  switch (schema.kind) {
    case "string":
      return "string";
    case "integer":
      return schema.format ? `integer(${schema.format})` : "integer";
    case "number":
      return "number";
    case "boolean":
      return "boolean";
    case "null":
      return "null";
    case "file":
      return "file";
    case "enum":
      return `enum(${(schema.values ?? []).join(" | ")})`;
    case "array":
      return `${schemaLabel(schema.items, depth + 1)}[]`;
    case "object":
      return "object";
    case "map":
      return `map<${schemaLabel(schema.values, depth + 1)}>`;
    case "union":
      return (schema.variants ?? [])
        .map((variant) => schemaLabel(variant, depth + 1))
        .join(" | ") || "union";
    case "nullable":
      return `${schemaLabel(schema.schema, depth + 1)} | null`;
    default:
      return String(schema.kind ?? "unknown");
  }
}

/**
 * Build a valid-looking example value from a manifest schema.
 *
 * @param {Record<string, any>} schema
 * @param {number} [depth]
 */
export function schemaExample(schema, depth = 0) {
  if (!schema || typeof schema !== "object") return null;
  if (depth > 8) return null;
  switch (schema.kind) {
    case "string":
      return "";
    case "integer":
    case "number":
      return 0;
    case "boolean":
      return false;
    case "null":
      return null;
    case "file":
      return null;
    case "enum":
      return schema.values?.[0] ?? "";
    case "array":
      return [];
    case "object": {
      const value = {};
      for (const field of schema.fields ?? []) {
        value[field.name] = schemaExample(field.schema, depth + 1);
      }
      return value;
    }
    case "map":
      return {};
    case "union":
      return schema.variants?.length
        ? schemaExample(schema.variants[0], depth + 1)
        : null;
    case "nullable":
      return schemaExample(schema.schema, depth + 1);
    default:
      return null;
  }
}

/** @param {Record<string, any>} schema */
export function objectFields(schema) {
  return schema?.kind === "object" ? (schema.fields ?? []) : [];
}

/** @param {Record<string, any>} constraint */
export function constraintLabel(constraint) {
  switch (constraint?.kind) {
    case "minimum":
      return `min ${constraint.value}`;
    case "maximum":
      return `max ${constraint.value}`;
    case "min_length":
      return `min length ${constraint.value}`;
    case "max_length":
      return `max length ${constraint.value}`;
    case "pattern":
      return `pattern ${constraint.value}`;
    case "format":
      return `format ${constraint.value}`;
    case "in":
      return `one of ${(constraint.values ?? []).join(", ")}`;
    default:
      return String(constraint?.kind ?? "constraint");
  }
}

/** @param {Array<Record<string, any>>} constraints */
export function constraintsLabel(constraints) {
  return (constraints ?? []).map(constraintLabel).join("; ");
}
