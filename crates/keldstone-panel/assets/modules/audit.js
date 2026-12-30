// Pure helpers for the read-only audit view.

const AUDIT_QUERY_KEYS = [
  "action",
  "actorKind",
  "actorId",
  "outcome",
  "requestId",
  "from",
  "to",
  "order",
  "limit",
  "afterTimestamp",
  "afterId",
];

/**
 * Build the audit endpoint query string from bounded filter values.
 *
 * Empty values are omitted so the server keeps its own defaults.
 */
export function buildAuditQuery(filters = {}) {
  const params = new URLSearchParams();
  for (const key of AUDIT_QUERY_KEYS) {
    const value = filters[key];
    if (value === undefined || value === null || value === "") continue;
    params.set(key, String(value));
  }
  return params.toString();
}

/**
 * Map an audit outcome to a badge tone.
 */
export function auditOutcomeTone(outcome) {
  switch (String(outcome)) {
    case "success":
      return "ok";
    case "denied":
      return "warn";
    case "failure":
      return "error";
    default:
      return "";
  }
}

/**
 * Format an audit actor without interpreting any actor value as markup.
 */
export function formatAuditActor(actor) {
  const kind = typeof actor?.kind === "string" ? actor.kind : "unknown";
  if (typeof actor?.id === "string" && actor.id.length > 0) return `${kind} ${actor.id}`;
  return kind;
}
