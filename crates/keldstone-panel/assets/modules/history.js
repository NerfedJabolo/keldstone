/** In-memory request history with no body/header persistence. */
export function createHistory(limit = 20) {
  const items = [];
  return {
    items() {
      return items;
    },
    add(entry) {
      items.unshift({
        method: String(entry.method ?? "GET").toUpperCase(),
        path: String(entry.path ?? "/"),
        status: Number(entry.status ?? 0),
        elapsedMs: Number.isFinite(entry.elapsedMs) ? Math.max(0, Math.round(entry.elapsedMs)) : 0,
        at: Date.now(),
      });
      while (items.length > limit) items.pop();
    },
  };
}

export function historyLabel(entry) {
  const elapsed = entry.elapsedMs >= 0 ? ` · ${entry.elapsedMs} ms` : "";
  return `${entry.method} ${entry.path} · ${entry.status}${elapsed}`;
}
