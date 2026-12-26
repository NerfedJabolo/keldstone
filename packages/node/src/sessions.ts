import { randomUUID } from "node:crypto";

import { stringifySetCookie } from "cookie";

import {
  resolveCookieSigningKey,
  signCookieValue,
  verifyCookieValue,
  type CookieKey,
  type CookieSameSite,
} from "./cookies.js";

/** One persisted session record. */
export interface SessionRecord {
  data: Record<string, unknown>;
  /** Absolute expiration time in epoch milliseconds. */
  expiresAt: number;
}

/** Pluggable server-side session store. */
export interface SessionStore {
  load(id: string): Promise<SessionRecord | undefined> | SessionRecord | undefined;
  save(id: string, record: SessionRecord): Promise<void> | void;
  delete(id: string): Promise<void> | void;
}

export interface MemorySessionStoreOptions {
  /** Maximum retained sessions. Defaults to 4096. */
  maxEntries?: number;
}

/** Bounded in-memory session store. */
export class MemorySessionStore implements SessionStore {
  readonly #maxEntries: number;
  readonly #sessions = new Map<
    string,
    { record: SessionRecord; lastSeen: number }
  >();

  constructor(options: MemorySessionStoreOptions = {}) {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new TypeError("MemorySessionStore options must be an object");
    }
    if (options.maxEntries !== undefined) {
      if (!Number.isSafeInteger(options.maxEntries)) {
        throw new TypeError("memory session maxEntries must be an integer");
      }
    }
    this.#maxEntries = Math.max(1, options.maxEntries ?? 4096);
  }

  async load(id: string): Promise<SessionRecord | undefined> {
    const now = Date.now();
    const stored = this.#sessions.get(id);
    if (stored === undefined) {
      return undefined;
    }
    if (stored.record.expiresAt <= now) {
      this.#sessions.delete(id);
      return undefined;
    }
    stored.lastSeen = now;
    return cloneRecord(stored.record);
  }

  async save(id: string, record: SessionRecord): Promise<void> {
    const now = Date.now();
    for (const [key, stored] of this.#sessions) {
      if (stored.record.expiresAt <= now) {
        this.#sessions.delete(key);
      }
    }
    if (
      !this.#sessions.has(id) &&
      this.#sessions.size >= this.#maxEntries
    ) {
      let oldestKey: string | undefined;
      let oldestSeen = Number.POSITIVE_INFINITY;
      for (const [key, stored] of this.#sessions) {
        if (stored.lastSeen < oldestSeen) {
          oldestSeen = stored.lastSeen;
          oldestKey = key;
        }
      }
      if (oldestKey !== undefined) {
        this.#sessions.delete(oldestKey);
      }
    }
    this.#sessions.set(id, {
      record: cloneRecord(record),
      lastSeen: now,
    });
  }

  async delete(id: string): Promise<void> {
    this.#sessions.delete(id);
  }
}

function cloneRecord(record: SessionRecord): SessionRecord {
  return {
    data: JSON.parse(JSON.stringify(record.data)) as Record<string, unknown>,
    expiresAt: record.expiresAt,
  };
}

function encodeValue(value: unknown, key: string): string {
  let encoded: string | undefined;
  try {
    encoded = JSON.stringify(value);
  } catch {
    throw new TypeError(
      `session value for ${JSON.stringify(key)} is not JSON-serializable`,
    );
  }
  if (encoded === undefined) {
    throw new TypeError(
      `session value for ${JSON.stringify(key)} is not JSON-serializable`,
    );
  }
  return encoded;
}

interface SessionSnapshot {
  id: string;
  data: Record<string, unknown>;
  dirty: boolean;
  destroyed: boolean;
}

/** Request-scoped session handle. */
export class Session {
  readonly #id: string;
  readonly #data: Map<string, string>;
  #dirty = false;
  #destroyed = false;

  constructor(id: string, data: Map<string, string> = new Map()) {
    this.#id = id;
    this.#data = new Map(data);
  }

  /** The session id. */
  get id(): string {
    return this.#id;
  }

  /** Whether `destroy` was called. */
  isDestroyed(): boolean {
    return this.#destroyed;
  }

  /** Read a JSON value, with a fresh copy. */
  get<T = unknown>(key: string): T | undefined {
    const encoded = this.#data.get(key);
    return encoded === undefined
      ? undefined
      : (JSON.parse(encoded) as T);
  }

  /** Write a JSON-serializable value and mark the session dirty. */
  set(key: string, value: unknown): void {
    this.#data.set(key, encodeValue(value, key));
    this.#dirty = true;
  }

  /** Remove one value and return its previous value. */
  remove(key: string): unknown {
    const encoded = this.#data.get(key);
    this.#data.delete(key);
    this.#dirty = true;
    return encoded === undefined ? undefined : JSON.parse(encoded);
  }

  /** Clear all values while keeping the session id. */
  clear(): void {
    this.#data.clear();
    this.#dirty = true;
  }

  /** Destroy the session and clear its cookie when the response finalizes. */
  destroy(): void {
    this.#data.clear();
    this.#dirty = true;
    this.#destroyed = true;
  }

  /** Whether finishing this session will issue a session cookie. */
  wouldSetCookie(): boolean {
    if (this.#dirty || this.#destroyed) {
      return true;
    }
    return sessionMeta.get(this)?.reissue ?? false;
  }

  /** @internal */
  snapshot(): SessionSnapshot {
    const data = Object.create(null) as Record<string, unknown>;
    for (const [key, encoded] of this.#data) {
      data[key] = JSON.parse(encoded);
    }
    return {
      id: this.#id,
      data,
      dirty: this.#dirty,
      destroyed: this.#destroyed,
    };
  }
}

/** Sessions middleware configuration. */
export interface SessionsOptions {
  /** Signing key for the session cookie. */
  key: CookieKey;
  /** Previous session-cookie signing keys accepted for verification. */
  previousKeys?: readonly CookieKey[];
  /** Session cookie name. Defaults to `session`. */
  cookieName?: string;
  /** Absolute session lifetime in milliseconds. Defaults to 24 hours. */
  ttlMs?: number;
  /** Extend expiry and reissue the cookie on authenticated requests. */
  sliding?: boolean;
  /** Session cookie `Secure` attribute. Defaults to true. */
  secure?: boolean;
  /** Session cookie `HttpOnly` attribute. Defaults to true. */
  httpOnly?: boolean;
  /** Session cookie `SameSite` attribute. Defaults to `lax`. */
  sameSite?: CookieSameSite;
  /** Session cookie path. Defaults to `/`. */
  path?: string;
  /** Session cookie domain. */
  domain?: string;
  /** Session store. Defaults to a bounded in-memory store. */
  store?: SessionStore;
}

interface SessionMeta {
  existing: boolean;
  matchedPreviousKey: boolean;
  reissue: boolean;
}

const sessionMeta = new WeakMap<Session, SessionMeta>();

const COOKIE_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const SESSION_TTL_MS = 24 * 60 * 60 * 1000;

/** Server-side session manager used by the adapter. */
export class SessionManager {
  readonly #signingKeys: readonly Buffer[];
  readonly #store: SessionStore;
  readonly #cookieName: string;
  readonly #ttlMs: number;
  readonly #sliding: boolean;
  readonly #secure: boolean;
  readonly #httpOnly: boolean;
  readonly #sameSite: CookieSameSite;
  readonly #path: string;
  readonly #domain: string | undefined;

  constructor(options: SessionsOptions) {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new TypeError("sessions options must be an object");
    }
    if (options.key === undefined) {
      throw new TypeError("sessions.key is required");
    }
    const currentKey = resolveCookieSigningKey(options.key, "sessions.key");
    if (
      options.previousKeys !== undefined &&
      !Array.isArray(options.previousKeys)
    ) {
      throw new TypeError("sessions.previousKeys must be an array");
    }
    const previousKeys = (options.previousKeys ?? []).map((key, index) =>
      resolveCookieSigningKey(
        key,
        `sessions.previousKeys[${index}]`,
      ),
    );
    this.#signingKeys = [currentKey, ...previousKeys];
    if (options.cookieName !== undefined) {
      if (
        typeof options.cookieName !== "string" ||
        !COOKIE_NAME.test(options.cookieName)
      ) {
        throw new TypeError("sessions.cookieName must be a valid cookie name");
      }
    }
    this.#cookieName = options.cookieName ?? "session";
    if (
      options.ttlMs !== undefined &&
      (!Number.isSafeInteger(options.ttlMs) || options.ttlMs < 1)
    ) {
      throw new RangeError("sessions.ttlMs must be a positive safe integer");
    }
    this.#ttlMs = options.ttlMs ?? SESSION_TTL_MS;
    for (const name of ["sliding", "secure", "httpOnly"] as const) {
      if (
        options[name] !== undefined &&
        typeof options[name] !== "boolean"
      ) {
        throw new TypeError(`sessions.${name} must be a boolean`);
      }
    }
    this.#sliding = options.sliding ?? false;
    this.#secure = options.secure ?? true;
    this.#httpOnly = options.httpOnly ?? true;
    const sameSite = options.sameSite ?? "lax";
    if (
      sameSite !== "strict" &&
      sameSite !== "lax" &&
      sameSite !== "none"
    ) {
      throw new TypeError(
        "sessions.sameSite must be strict, lax, or none",
      );
    }
    this.#sameSite = sameSite;
    if (
      options.path !== undefined &&
      (typeof options.path !== "string" || options.path.length === 0)
    ) {
      throw new TypeError("sessions.path must be a non-empty string");
    }
    this.#path = options.path ?? "/";
    if (
      options.domain !== undefined &&
      typeof options.domain !== "string"
    ) {
      throw new TypeError("sessions.domain must be a string");
    }
    this.#domain = options.domain;
    if (options.store !== undefined) {
      if (
        typeof options.store !== "object" ||
        options.store === null ||
        typeof options.store.load !== "function" ||
        typeof options.store.save !== "function" ||
        typeof options.store.delete !== "function"
      ) {
        throw new TypeError(
          "sessions.store must implement load, save, and delete",
        );
      }
    }
    this.#store = options.store ?? new MemorySessionStore();
    // Validate cookie attributes eagerly.
    try {
      stringifySetCookie({
        name: this.#cookieName,
        value: "x",
        maxAge: Math.floor(this.#ttlMs / 1000),
        path: this.#path,
        domain: this.#domain,
        secure: this.#secure,
        httpOnly: this.#httpOnly,
        sameSite: this.#sameSite,
      });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      throw new TypeError(`invalid session cookie attributes: ${message}`);
    }
  }

  /** Load or create a session for a request. */
  async open(cookies: Readonly<Record<string, string>>): Promise<Session> {
    const raw = cookies[this.#cookieName];
    let incomingId: string | undefined;
    let matchedPreviousKey = false;
    if (raw !== undefined) {
      for (let index = 0; index < this.#signingKeys.length; index += 1) {
        const verified = verifyCookieValue(raw, this.#signingKeys[index]);
        if (verified !== undefined) {
          incomingId = verified;
          matchedPreviousKey = index > 0;
          break;
        }
      }
    }
    let existing = false;
    let data = new Map<string, string>();
    if (incomingId !== undefined) {
      const record = await this.#store.load(incomingId);
      if (record !== undefined) {
        if (record.expiresAt > Date.now()) {
          existing = true;
          data = new Map<string, string>();
          for (const [key, value] of Object.entries(record.data)) {
            data.set(key, encodeValue(value, key));
          }
        } else {
          try {
            await this.#store.delete(incomingId);
          } catch {
            // Expired records are already unusable.
          }
        }
      }
    }
    const id = existing ? (incomingId as string) : randomUUID();
    const session = new Session(id, data);
    sessionMeta.set(session, {
      existing,
      matchedPreviousKey,
      reissue: existing && (this.#sliding || matchedPreviousKey),
    });
    return session;
  }

  /**
   * Persist a session and return its cookie value even when no data changed.
   * Used by long-lived handshakes such as WebSocket upgrades so the client has
   * a session identity for the connection.
   * @internal
   */
  async issue(session: Session): Promise<string> {
    const snapshot = session.snapshot();
    if (snapshot.destroyed) {
      await this.#store.delete(snapshot.id);
      return this.#cookie(snapshot.id, true);
    }
    await this.#store.save(snapshot.id, {
      data: snapshot.data,
      expiresAt: Date.now() + this.#ttlMs,
    });
    return this.#cookie(snapshot.id, false);
  }

  /**
   * Persist a session after the handler/middleware pipeline. Returns the
   * `Set-Cookie` header value to append, when one is needed.
   */
  async finish(session: Session): Promise<string | undefined> {
    const meta = sessionMeta.get(session) ?? {
      existing: false,
      matchedPreviousKey: false,
      reissue: false,
    };
    const snapshot = session.snapshot();
    if (snapshot.destroyed) {
      await this.#store.delete(snapshot.id);
      return this.#cookie(snapshot.id, true);
    }
    if (snapshot.dirty) {
      await this.#store.save(snapshot.id, {
        data: snapshot.data,
        expiresAt: Date.now() + this.#ttlMs,
      });
      return this.#cookie(snapshot.id, false);
    }
    if (meta.existing && (this.#sliding || meta.matchedPreviousKey)) {
      if (this.#sliding) {
        await this.#store.save(snapshot.id, {
          data: snapshot.data,
          expiresAt: Date.now() + this.#ttlMs,
        });
      }
      return this.#cookie(snapshot.id, false);
    }
    return undefined;
  }

  #cookie(id: string, clear: boolean): string {
    return stringifySetCookie({
      name: this.#cookieName,
      value: clear ? "" : signCookieValue(id, this.#signingKeys[0]),
      maxAge: clear ? 0 : Math.floor(this.#ttlMs / 1000),
      path: this.#path,
      domain: this.#domain,
      secure: this.#secure,
      httpOnly: this.#httpOnly,
      sameSite: this.#sameSite,
    });
  }
}
