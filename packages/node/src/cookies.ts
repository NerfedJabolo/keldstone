import { Buffer } from "node:buffer";
import {
  createCipheriv,
  createDecipheriv,
  createHmac,
  randomBytes,
  timingSafeEqual,
} from "node:crypto";

import { stringifySetCookie } from "cookie";

import {
  responseParts,
  withResponseHeaders,
  type RouteResponse,
} from "./response.js";

/** Cookie key material; strings are interpreted as UTF-8 bytes. */
export type CookieKey = string | Uint8Array;

/** Cookie `SameSite` attribute. */
export type CookieSameSite = "strict" | "lax" | "none";

/** Attributes applied to an outgoing cookie. */
export interface CookieAttributes {
  maxAge?: number;
  expires?: Date;
  domain?: string;
  path?: string;
  httpOnly?: boolean;
  secure?: boolean;
  sameSite?: CookieSameSite;
  partitioned?: boolean;
  priority?: "low" | "medium" | "high";
}

/** Cookie manager configuration. */
export interface CookieManagerOptions {
  /** Cookie key material enabling signed cookies. */
  signingKey?: CookieKey;
  /** Cookie key material enabling private cookies. */
  privateKey?: CookieKey;
  /** Previous private keys accepted for decryption and reissued with the current key. */
  previousPrivateKeys?: readonly CookieKey[];
}

/** Resolved cookie manager configuration. */
export interface ResolvedCookieManagerOptions {
  signingKey?: Buffer;
  privateKey?: Buffer;
  previousPrivateKeys: Buffer[];
}

/** Cookie-jar operation failures. */
export type CookieJarErrorCode =
  | "signing_key_missing"
  | "private_key_missing";

export class CookieJarError extends Error {
  readonly code: CookieJarErrorCode;

  constructor(code: CookieJarErrorCode, message: string) {
    super(message);
    this.name = "CookieJarError";
    this.code = code;
  }
}

function keyBytes(value: CookieKey, label: string): Buffer {
  if (typeof value === "string") {
    return Buffer.from(value, "utf8");
  }
  if (value instanceof Uint8Array) {
    return Buffer.from(value);
  }
  throw new TypeError(`${label} must be a string or Uint8Array`);
}

function selectKey(
  value: CookieKey,
  role: "signing" | "private",
  label: string,
): Buffer {
  const bytes = keyBytes(value, label);
  if (bytes.length === 32) {
    return bytes;
  }
  if (bytes.length >= 64) {
    return role === "signing"
      ? bytes.subarray(0, 32)
      : bytes.subarray(32, 64);
  }
  throw new RangeError(
    `${label} must be 32 bytes or at least 64 bytes of cookie key material`,
  );
}

/** Normalize cookie manager options and derive signing/encryption keys. */
export function resolveCookieManagerOptions(
  input: CookieManagerOptions,
): ResolvedCookieManagerOptions {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("cookies must be an object");
  }
  if (
    input.previousPrivateKeys !== undefined &&
    !Array.isArray(input.previousPrivateKeys)
  ) {
    throw new TypeError("cookies.previousPrivateKeys must be an array");
  }
  if (
    input.previousPrivateKeys !== undefined &&
    input.privateKey === undefined
  ) {
    throw new TypeError(
      "cookies.previousPrivateKeys requires cookies.privateKey",
    );
  }
  const signingKey =
    input.signingKey === undefined
      ? undefined
      : selectKey(input.signingKey, "signing", "cookies.signingKey");
  const privateKey =
    input.privateKey === undefined
      ? undefined
      : selectKey(input.privateKey, "private", "cookies.privateKey");
  const previousPrivateKeys = (input.previousPrivateKeys ?? []).map(
    (key, index) =>
      selectKey(
        key,
        "private",
        `cookies.previousPrivateKeys[${index}]`,
      ),
  );
  return { signingKey, privateKey, previousPrivateKeys };
}

/** Internal: resolve signing key material for session cookies. */
export function resolveCookieSigningKey(
  value: CookieKey,
  label = "signing key",
): Buffer {
  return selectKey(value, "signing", label);
}

/** Internal: sign a cookie value with the Rust cookie-crate wire format. */
export function signCookieValue(value: string, key: Buffer): string {
  const digest = createHmac("sha256", key)
    .update(value, "utf8")
    .digest("base64");
  return `${digest}${value}`;
}

/** Internal: verify a cookie value signed with the Rust cookie-crate format. */
export function verifyCookieValue(
  signed: string,
  key: Buffer,
): string | undefined {
  if (signed.length < 44) {
    return undefined;
  }
  const digestText = signed.slice(0, 44);
  const value = signed.slice(44);
  const digest = Buffer.from(digestText, "base64");
  if (digest.length !== 32) {
    return undefined;
  }
  const expected = createHmac("sha256", key)
    .update(value, "utf8")
    .digest();
  if (!timingSafeEqual(digest, expected)) {
    return undefined;
  }
  return value;
}

function encryptValue(
  name: string,
  value: string,
  key: Buffer,
): string {
  const nonce = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", key, nonce);
  cipher.setAAD(Buffer.from(name, "utf8"));
  const ciphertext = Buffer.concat([
    cipher.update(value, "utf8"),
    cipher.final(),
  ]);
  const tag = cipher.getAuthTag();
  return Buffer.concat([nonce, ciphertext, tag]).toString("base64");
}

function decryptValue(
  name: string,
  sealed: string,
  key: Buffer,
): string | undefined {
  const data = Buffer.from(sealed, "base64");
  if (data.length <= 12) {
    return undefined;
  }
  try {
    const nonce = data.subarray(0, 12);
    const payload = data.subarray(12);
    const ciphertext = payload.subarray(0, payload.length - 16);
    const tag = payload.subarray(payload.length - 16);
    const decipher = createDecipheriv("aes-256-gcm", key, nonce);
    decipher.setAAD(Buffer.from(name, "utf8"));
    decipher.setAuthTag(tag);
    const plaintext = Buffer.concat([
      decipher.update(ciphertext),
      decipher.final(),
    ]);
    return plaintext.toString("utf8");
  } catch {
    return undefined;
  }
}

interface CookieWrite {
  name: string;
  value: string;
  attributes: CookieAttributes;
  remove: boolean;
}

function writeKey(
  name: string,
  attributes: CookieAttributes,
): string {
  return `${name}\u0000${attributes.path ?? ""}\u0000${attributes.domain ?? ""}`;
}

function serializeCookie(write: CookieWrite): string {
  const attributes: CookieAttributes = write.remove
    ? {
        ...write.attributes,
        maxAge: 0,
        expires: new Date(0),
      }
    : write.attributes;
  return stringifySetCookie({
    name: write.name,
    value: write.remove ? "" : write.value,
    ...attributes,
  });
}

/**
 * Request-scoped cookie jar. Incoming cookies are read through `get`; signed
 * and private variants verify or decrypt values. Mutations become `Set-Cookie`
 * headers when the response finalizes.
 */
export class CookieJar {
  readonly #incoming: ReadonlyMap<string, string>;
  readonly #signingKey?: Buffer;
  readonly #privateKey?: Buffer;
  readonly #previousPrivateKeys: readonly Buffer[];
  readonly #pending = new Map<string, string>();

  constructor(
    incoming: Readonly<Record<string, string>>,
    options: ResolvedCookieManagerOptions,
  ) {
    this.#incoming = new Map(Object.entries(incoming));
    this.#signingKey = options.signingKey;
    this.#privateKey = options.privateKey;
    this.#previousPrivateKeys = options.previousPrivateKeys;
  }

  /** Read a plain or raw signed/private cookie value. */
  get(name: string): string | undefined {
    return this.#incoming.get(name);
  }

  /** Read and verify a signed cookie. */
  getSigned(name: string): string | undefined {
    const raw = this.get(name);
    if (raw === undefined || this.#signingKey === undefined) {
      return undefined;
    }
    return verifyCookieValue(raw, this.#signingKey);
  }

  /** Read and decrypt a private cookie, reissuing it after key rotation. */
  getPrivate(name: string): string | undefined {
    const raw = this.get(name);
    if (raw === undefined || this.#privateKey === undefined) {
      return undefined;
    }
    const current = decryptValue(name, raw, this.#privateKey);
    if (current !== undefined) {
      return current;
    }
    for (const key of this.#previousPrivateKeys) {
      const plaintext = decryptValue(name, raw, key);
      if (plaintext !== undefined) {
        this.addPrivate(name, plaintext);
        return plaintext;
      }
    }
    return undefined;
  }

  /** Add or replace a plain cookie. */
  add(name: string, value: string, attributes: CookieAttributes = {}): void {
    this.#queue({
      name,
      value,
      attributes,
      remove: false,
    });
  }

  /** Add or replace a signed cookie. */
  addSigned(
    name: string,
    value: string,
    attributes: CookieAttributes = {},
  ): void {
    if (this.#signingKey === undefined) {
      throw new CookieJarError(
        "signing_key_missing",
        "signed cookies require a signing key",
      );
    }
    this.add(name, signCookieValue(value, this.#signingKey), attributes);
  }

  /** Add or replace a private encrypted cookie. */
  addPrivate(
    name: string,
    value: string,
    attributes: CookieAttributes = {},
  ): void {
    if (this.#privateKey === undefined) {
      throw new CookieJarError(
        "private_key_missing",
        "private cookies require an encryption key",
      );
    }
    this.add(
      name,
      encryptValue(name, value, this.#privateKey),
      attributes,
    );
  }

  /** Queue a cookie deletion. */
  remove(name: string, attributes: CookieAttributes = {}): void {
    this.#queue({
      name,
      value: "",
      attributes,
      remove: true,
    });
  }

  #queue(write: CookieWrite): void {
    const value = serializeCookie(write);
    this.#pending.set(writeKey(write.name, write.attributes), value);
  }

  /** Take and clear the generated `Set-Cookie` header values. */
  /** Whether an outgoing Set-Cookie header is pending. */
  hasPendingSetCookieHeaders(): boolean {
    return this.#pending.size > 0;
  }

  takeSetCookieHeaders(): string[] {
    if (this.#pending.size === 0) {
      return [];
    }
    const values = [...this.#pending.values()];
    this.#pending.clear();
    return values;
  }
}

/** Append jar-generated cookies to a final response without dropping existing ones. */
export function appendSetCookieHeaders(
  response: RouteResponse,
  cookies: readonly string[],
): RouteResponse {
  if (cookies.length === 0) {
    return response;
  }
  const parts = responseParts(response);
  const existing = parts.headers
    .filter((header) => header.name.toLowerCase() === "set-cookie")
    .map((header) => header.value);
  return withResponseHeaders(response, {
    "set-cookie": [...existing, ...cookies],
  });
}
