// Pure helpers for the read-only workbench tabs and opt-in mutations.
// They return availability/headers only and never build markup or touch the DOM.

const WORKBENCH_VIEWS = [
  { feature: "webhooks", view: "webhooks", label: "Webhooks" },
  { feature: "audit", view: "audit", label: "Audit" },
  { feature: "flags", view: "flags", label: "Flags" },
  { feature: "migrations", view: "migrations", label: "Migrations" },
];

/**
 * Return the workbench tabs that are available for the panel's meta response.
 *
 * Tabs are hidden when their provider feature is not configured. The
 * `mutable` flag is true only when the build exposes that provider's mutation
 * endpoint, the panel opted into mutations, and the global mutation gate is on.
 */
export function workbenchViews(meta) {
  const features = meta?.features ?? {};
  const mutations = Boolean(features.mutations?.enabled);
  return WORKBENCH_VIEWS.filter((view) => Boolean(features[view.feature]?.configured)).map(
    (view) => ({
      ...view,
      mutable: mutations && Boolean(features[view.feature]?.mutable),
    }),
  );
}

/**
 * Whether the panel allows any mutations at all.
 */
export function mutationEnabled(meta) {
  return Boolean(meta?.features?.mutations?.enabled);
}

/**
 * Build the header object used for mutation requests.
 *
 * The browser supplies Origin automatically for same-origin POST requests.
 * The panel token comes from the meta response; when mutations are off or the
 * token is missing no CSRF header is returned.
 */
export function mutationHeaders(meta) {
  const mutations = meta?.features?.mutations;
  if (!mutations?.enabled) return {};
  if (typeof mutations.csrfToken !== "string" || mutations.csrfToken.length === 0) return {};
  const header = mutations.csrfHeader || "x-keldstone-panel-csrf";
  return { [header]: mutations.csrfToken };
}
