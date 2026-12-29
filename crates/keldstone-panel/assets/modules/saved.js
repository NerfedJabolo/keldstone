const STORAGE_KEY = "keldstone.panel.saved.v1";
const MAX_SAVED = 50;

function defaultStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

export function loadSaved(storage = defaultStorage()) {
  if (!storage) return [];
  try {
    const raw = storage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((item) => item && typeof item === "object") : [];
  } catch {
    return [];
  }
}

export function saveRequest(entry, storage = defaultStorage()) {
  if (!storage) return false;
  const items = loadSaved(storage);
  items.unshift({
    id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
    savedAt: Date.now(),
    routeKey: String(entry.routeKey ?? ""),
    label: String(entry.label ?? ""),
    method: String(entry.method ?? "GET").toUpperCase(),
    path: String(entry.path ?? "/"),
    url: String(entry.url ?? ""),
    headers: Array.isArray(entry.headers)
      ? entry.headers.filter(
          (pair) => Array.isArray(pair) && pair.length === 2 && typeof pair[0] === "string",
        )
      : [],
    body: typeof entry.body === "string" ? entry.body : undefined,
    streamingBody: entry.streamingBody === true,
  });
  try {
    storage.setItem(STORAGE_KEY, JSON.stringify(items.slice(0, MAX_SAVED)));
    return true;
  } catch {
    return false;
  }
}

export function removeSaved(id, storage = defaultStorage()) {
  if (!storage) return;
  try {
    storage.setItem(
      STORAGE_KEY,
      JSON.stringify(loadSaved(storage).filter((item) => item.id !== id)),
    );
  } catch {
    // Storage can be unavailable in private browsing; panel state stays usable.
  }
}

export function clearSaved(storage = defaultStorage()) {
  if (!storage) return;
  try {
    storage.removeItem(STORAGE_KEY);
  } catch {
    // Ignore storage failures.
  }
}
