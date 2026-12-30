// Pure helpers for the read-only flags view.

/**
 * Build a short non-secret summary for one flag row.
 */
export function flagSummary(flag) {
  const parts = [flag?.default ? "default on" : "default off"];
  if (
    flag?.rolloutPercentage !== null &&
    flag?.rolloutPercentage !== undefined &&
    Number.isFinite(Number(flag.rolloutPercentage))
  ) {
    parts.push(`rollout ${Number(flag.rolloutPercentage)}%`);
  }
  parts.push(`${Number(flag?.allowCount) || 0} allow`);
  parts.push(`${Number(flag?.denyCount) || 0} deny`);
  return parts.join(" · ");
}

/**
 * Whether this flags response allows process-local overrides.
 */
export function flagsMutationEnabled(data) {
  return Boolean(data?.mutations?.enabled);
}
