// Pure route-catalog queries used by the panel UI.

/**
 * @param {Array<Record<string, any>>} routes
 * @param {{ query?: string, method?: string, kind?: string, tag?: string }} [filters]
 */
export function filterRoutes(routes, filters = {}) {
  const query = String(filters.query ?? "").trim().toLowerCase();
  const method = String(filters.method ?? "");
  const kind = String(filters.kind ?? "");
  const tag = String(filters.tag ?? "");

  return routes.filter((route) => {
    if (method && route.method !== method) return false;
    if (kind && route.kind !== kind) return false;
    if (tag && !(route.tags ?? []).includes(tag)) return false;
    if (!query) return true;
    const haystack = [
      route.method,
      route.path,
      route.name,
      route.operationId,
      route.summary,
      route.description,
      ...(route.tags ?? []),
    ]
      .filter((value) => value !== undefined && value !== null && value !== "")
      .join("\n")
      .toLowerCase();
    return haystack.includes(query);
  });
}

/** @param {Array<Record<string, any>>} routes */
export function availableMethods(routes) {
  return [...new Set(routes.map((route) => route.method))].sort();
}

/** @param {Array<Record<string, any>>} routes */
export function availableKinds(routes) {
  const order = ["typed", "raw", "websocket"];
  const present = new Set(routes.map((route) => route.kind));
  return order.filter((kind) => present.has(kind));
}

/** @param {Array<Record<string, any>>} routes */
export function availableTags(routes) {
  return [...new Set(routes.flatMap((route) => route.tags ?? []))].sort();
}

/** @param {Record<string, any>} route */
export function routeKey(route) {
  return `${route.kind}:${route.method}:${route.path}`;
}

/** @param {Record<string, any>} route */
export function routeLabel(route) {
  return route.name || route.operationId || route.path;
}
