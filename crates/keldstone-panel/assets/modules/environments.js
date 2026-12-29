const STORAGE_KEY = "keldstone.panel.environments.v1";
const MAX_ENVIRONMENTS = 20;
const MAX_HEADERS = 50;

function defaultStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

export function loadEnvironments(storage = defaultStorage()) {
  if (!storage) return [];
  try {
    const raw = storage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter(
          (item) =>
            item &&
            typeof item === "object" &&
            typeof item.name === "string" &&
            Array.isArray(item.headers),
        )
      : [];
  } catch {
    return [];
  }
}

function normalizeHeaders(headers) {
  if (!Array.isArray(headers)) return [];
  return headers
    .filter(
      (pair) =>
        Array.isArray(pair) &&
        pair.length === 2 &&
        typeof pair[0] === "string" &&
        typeof pair[1] === "string",
    )
    .slice(0, MAX_HEADERS)
    .map(([name, value]) => [name, value]);
}

export function saveEnvironment(entry, storage = defaultStorage()) {
  if (!storage) return null;
  const name = String(entry.name ?? "").trim().slice(0, 80);
  if (!name) return null;
  const environments = loadEnvironments(storage);
  const item = {
    id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
    name,
    headers: normalizeHeaders(entry.headers),
  };
  environments.unshift(item);
  try {
    storage.setItem(
      STORAGE_KEY,
      JSON.stringify(environments.slice(0, MAX_ENVIRONMENTS)),
    );
    return item;
  } catch {
    return null;
  }
}

export function removeEnvironment(id, storage = defaultStorage()) {
  if (!storage) return;
  try {
    storage.setItem(
      STORAGE_KEY,
      JSON.stringify(loadEnvironments(storage).filter((item) => item.id !== id)),
    );
  } catch {
    // Storage can be unavailable in private browsing.
  }
}

export function clearEnvironments(storage = defaultStorage()) {
  if (!storage) return;
  try {
    storage.removeItem(STORAGE_KEY);
  } catch {
    // Ignore storage failures.
  }
}

export function applyEnvironmentHeaders(requestHeaders, environmentHeaders) {
  const requestNames = new Set(
    (requestHeaders ?? []).map(([name]) => String(name).toLowerCase()),
  );
  const merged = [];
  for (const [name, value] of environmentHeaders ?? []) {
    if (!requestNames.has(String(name).toLowerCase())) merged.push([name, value]);
  }
  merged.push(...(requestHeaders ?? []));
  return merged;
}
