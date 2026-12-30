// Pure helpers for the read-only migration status view.

/**
 * Map a migration state to a badge tone.
 */
export function migrationStateTone(state) {
  switch (String(state)) {
    case "applied":
      return "ok";
    case "pending":
      return "warn";
    case "dirty":
    case "missing":
    case "mismatch":
      return "error";
    default:
      return "";
  }
}

/**
 * Build a short summary from a migration report response.
 */
export function migrationSummary(data) {
  const parts = [data?.upToDate ? "up to date" : "not up to date"];
  parts.push(data?.verified ? "verified" : "unverified");
  const pending = Array.isArray(data?.pending) ? data.pending : [];
  if (pending.length > 0) parts.push(`${pending.length} pending`);
  if (data?.dirty !== null && data?.dirty !== undefined) parts.push(`dirty ${data.dirty}`);
  return parts.join(" · ");
}
