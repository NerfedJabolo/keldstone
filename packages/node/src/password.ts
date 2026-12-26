import { Buffer } from "node:buffer";
import { randomBytes, timingSafeEqual } from "node:crypto";
import * as cryptoModule from "node:crypto";
import { createRequire } from "node:module";

/** Maximum password length accepted by the adapter. */
export const MAX_PASSWORD_BYTES = 1024;

/** Argon2id password hashing or verification failure. */
export type PasswordErrorCode =
  | "invalid_parameters"
  | "password_too_long"
  | "hash"
  | "unavailable";

/** Password hashing or verification failure. */
export class PasswordError extends Error {
  readonly code: PasswordErrorCode;

  constructor(code: PasswordErrorCode, message: string) {
    super(message);
    this.name = "PasswordError";
    this.code = code;
  }
}

/** Argon2id params; defaults mirror the Rust crate's OWASP baseline. */
export interface PasswordHasherOptions {
  memoryKiB?: number;
  iterations?: number;
  parallelism?: number;
  saltLength?: number;
  hashLength?: number;
}

interface NodeArgon2Module {
  argon2?(
    algorithm: "argon2id",
    parameters: {
      message: Buffer;
      nonce: Buffer;
      parallelism: number;
      tagLength: number;
      memory: number;
      passes: number;
    },
    callback: (error: Error | null, derivedKey: Buffer) => void,
  ): void;
  argon2Sync?(
    algorithm: "argon2id",
    parameters: {
      message: Buffer;
      nonce: Buffer;
      parallelism: number;
      tagLength: number;
      memory: number;
      passes: number;
    },
  ): Buffer;
}

interface Argon2Package {
  argon2id: number;
  hash(password: string | Buffer, options?: Record<string, unknown>): Promise<string>;
  verify(encoded: string, password: string | Buffer): Promise<boolean>;
  hashSync?(password: string | Buffer, options?: Record<string, unknown>): string;
  verifySync?(encoded: string, password: string | Buffer): boolean;
}

interface ParsedPhc {
  memoryKiB: number;
  iterations: number;
  parallelism: number;
  salt: Buffer;
  tag: Buffer;
  rawParams: string;
}

const DEFAULT_MEMORY_KIB = 19_456;
const DEFAULT_ITERATIONS = 2;
const DEFAULT_PARALLELISM = 1;
const DEFAULT_SALT_LENGTH = 16;
const DEFAULT_HASH_LENGTH = 32;

const require = createRequire(import.meta.url);
let fallbackPackage: Argon2Package | undefined | null;
let fallbackLoaded = false;

/**
 * Argon2id password hasher with PHC string hashes and random salts.
 *
 * Uses Node's built-in `crypto.argon2` when available (Node 24.7+). On older
 * runtimes an installed optional `argon2` npm package is used as a fallback.
 */
export class PasswordHasher {
  readonly #memoryKiB: number;
  readonly #iterations: number;
  readonly #parallelism: number;
  readonly #saltLength: number;
  readonly #hashLength: number;

  constructor(options: PasswordHasherOptions = {}) {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new TypeError("password hasher options must be an object");
    }
    const memoryKiB = integerOption(
      options.memoryKiB,
      DEFAULT_MEMORY_KIB,
      "memoryKiB",
      8,
    );
    const iterations = integerOption(
      options.iterations,
      DEFAULT_ITERATIONS,
      "iterations",
      1,
    );
    const parallelism = integerOption(
      options.parallelism,
      DEFAULT_PARALLELISM,
      "parallelism",
      1,
    );
    if (memoryKiB <= 8 * parallelism) {
      throw new PasswordError(
        "invalid_parameters",
        "Argon2 memory must exceed eight times its parallelism",
      );
    }
    const saltLength = integerOption(
      options.saltLength,
      DEFAULT_SALT_LENGTH,
      "saltLength",
      8,
    );
    const hashLength = integerOption(
      options.hashLength,
      DEFAULT_HASH_LENGTH,
      "hashLength",
      4,
    );
    this.#memoryKiB = memoryKiB;
    this.#iterations = iterations;
    this.#parallelism = parallelism;
    this.#saltLength = saltLength;
    this.#hashLength = hashLength;
  }

  /** Hash a password into a PHC Argon2id string. */
  async hash(password: string | Buffer): Promise<string> {
    const bytes = passwordBytes(password);
    if (bytes.length > MAX_PASSWORD_BYTES) {
      throw new PasswordError(
        "password_too_long",
        "password exceeds the maximum supported length",
      );
    }
    const salt = randomBytes(this.#saltLength);
    const native = nodeArgon2();
    if (native?.argon2 !== undefined) {
      try {
        const tag = await new Promise<Buffer>((resolve, reject) => {
          native.argon2!.call(
            native,
            "argon2id",
            {
              message: bytes,
              nonce: salt,
              parallelism: this.#parallelism,
              tagLength: this.#hashLength,
              memory: this.#memoryKiB,
              passes: this.#iterations,
            },
            (error, derivedKey) => {
              if (error !== null) {
                reject(error);
              } else {
                resolve(derivedKey);
              }
            },
          );
        });
        return this.#encodePhc(salt, tag);
      } catch {
        throw new PasswordError("hash", "password hashing failed");
      }
    }
    const fallback = await loadFallback();
    if (fallback === undefined || typeof fallback.hash !== "function") {
      throw new PasswordError(
        "unavailable",
        "Argon2id requires Node.js crypto.argon2 support or the optional argon2 package",
      );
    }
    try {
      return await fallback.hash(bytes, {
        type: fallback.argon2id,
        memoryCost: this.#memoryKiB,
        timeCost: this.#iterations,
        parallelism: this.#parallelism,
        hashLength: this.#hashLength,
        salt,
      });
    } catch {
      throw new PasswordError("hash", "password hashing failed");
    }
  }

  /** Synchronously hash a password into a PHC Argon2id string. */
  hashSync(password: string | Buffer): string {
    const bytes = passwordBytes(password);
    if (bytes.length > MAX_PASSWORD_BYTES) {
      throw new PasswordError(
        "password_too_long",
        "password exceeds the maximum supported length",
      );
    }
    const salt = randomBytes(this.#saltLength);
    const native = nodeArgon2();
    if (native?.argon2Sync !== undefined) {
      let tag: Buffer;
      try {
        tag = native.argon2Sync("argon2id", {
          message: bytes,
          nonce: salt,
          parallelism: this.#parallelism,
          tagLength: this.#hashLength,
          memory: this.#memoryKiB,
          passes: this.#iterations,
        });
      } catch {
        throw new PasswordError("hash", "password hashing failed");
      }
      return this.#encodePhc(salt, tag);
    }
    const fallback = loadFallbackSync();
    if (fallback === undefined || fallback.hashSync === undefined) {
      throw new PasswordError(
        "unavailable",
        "Argon2id requires Node.js crypto.argon2 support or the optional argon2 package",
      );
    }
    try {
      return fallback.hashSync(bytes, {
        type: fallback.argon2id,
        memoryCost: this.#memoryKiB,
        timeCost: this.#iterations,
        parallelism: this.#parallelism,
        hashLength: this.#hashLength,
        salt,
      });
    } catch {
      throw new PasswordError("hash", "password hashing failed");
    }
  }

  /** Verify a password against a PHC Argon2id hash. */
  async verify(password: string | Buffer, hash: string): Promise<boolean> {
    const bytes = passwordBytes(password);
    if (bytes.length > MAX_PASSWORD_BYTES) {
      throw new PasswordError(
        "password_too_long",
        "password exceeds the maximum supported length",
      );
    }
    const parsed = parsePhc(hash);
    if (parsed === undefined) {
      return false;
    }
    const native = nodeArgon2();
    if (native?.argon2 !== undefined) {
      try {
        const tag = await new Promise<Buffer>((resolve, reject) => {
          native.argon2!.call(
            native,
            "argon2id",
            {
              message: bytes,
              nonce: parsed.salt,
              parallelism: parsed.parallelism,
              tagLength: parsed.tag.length,
              memory: parsed.memoryKiB,
              passes: parsed.iterations,
            },
            (error, derivedKey) => {
              if (error !== null) {
                reject(error);
              } else {
                resolve(derivedKey);
              }
            },
          );
        });
        return (
          tag.length === parsed.tag.length &&
          timingSafeEqual(tag, parsed.tag)
        );
      } catch {
        return false;
      }
    }
    const fallback = await loadFallback();
    if (fallback === undefined || typeof fallback.verify !== "function") {
      throw new PasswordError(
        "unavailable",
        "Argon2id requires Node.js crypto.argon2 support or the optional argon2 package",
      );
    }
    try {
      return await fallback.verify(hash, bytes);
    } catch {
      return false;
    }
  }

  /** Synchronously verify a password against a PHC Argon2id hash. */
  verifySync(password: string | Buffer, hash: string): boolean {
    const bytes = passwordBytes(password);
    if (bytes.length > MAX_PASSWORD_BYTES) {
      throw new PasswordError(
        "password_too_long",
        "password exceeds the maximum supported length",
      );
    }
    const parsed = parsePhc(hash);
    if (parsed === undefined) {
      return false;
    }
    const native = nodeArgon2();
    if (native?.argon2Sync !== undefined) {
      try {
        const tag = native.argon2Sync("argon2id", {
          message: bytes,
          nonce: parsed.salt,
          parallelism: parsed.parallelism,
          tagLength: parsed.tag.length,
          memory: parsed.memoryKiB,
          passes: parsed.iterations,
        });
        return (
          tag.length === parsed.tag.length &&
          timingSafeEqual(tag, parsed.tag)
        );
      } catch {
        return false;
      }
    }
    const fallback = loadFallbackSync();
    if (fallback === undefined || fallback.verifySync === undefined) {
      throw new PasswordError(
        "unavailable",
        "Argon2id requires Node.js crypto.argon2 support or the optional argon2 package",
      );
    }
    try {
      return fallback.verifySync(hash, bytes);
    } catch {
      return false;
    }
  }

  /** Whether a stored hash is malformed or uses different parameters. */
  needsRehash(hash: string): boolean {
    const parsed = parsePhc(hash);
    if (parsed === undefined) {
      return true;
    }
    return (
      parsed.memoryKiB !== this.#memoryKiB ||
      parsed.iterations !== this.#iterations ||
      parsed.parallelism !== this.#parallelism
    );
  }

  #encodePhc(salt: Buffer, tag: Buffer): string {
    return `$argon2id$v=19$m=${this.#memoryKiB},t=${this.#iterations},p=${this.#parallelism}$${encodeBase64(salt)}$${encodeBase64(tag)}`;
  }
}

function integerOption(
  value: number | undefined,
  fallback: number,
  label: string,
  minimum: number,
): number {
  if (value === undefined) {
    return fallback;
  }
  if (!Number.isInteger(value) || value < minimum) {
    throw new PasswordError(
      "invalid_parameters",
      `Argon2 ${label} must be an integer >= ${minimum}`,
    );
  }
  return value;
}

function passwordBytes(password: string | Buffer): Buffer {
  if (Buffer.isBuffer(password)) {
    return password;
  }
  if (typeof password === "string") {
    return Buffer.from(password, "utf8");
  }
  throw new TypeError("password must be a string or Buffer");
}

function encodeBase64(value: Buffer): string {
  return value.toString("base64").replace(/=+$/, "");
}

function decodeBase64(value: string): Buffer | undefined {
  if (!/^[A-Za-z0-9+/]+$/.test(value)) {
    return undefined;
  }
  return Buffer.from(value, "base64");
}

function parsePhc(hash: string): ParsedPhc | undefined {
  if (typeof hash !== "string") {
    return undefined;
  }
  const parts = hash.split("$");
  if (
    parts.length !== 6 ||
    parts[0] !== "" ||
    parts[1] !== "argon2id" ||
    parts[2] !== "v=19"
  ) {
    return undefined;
  }
  const params = new Map<string, number>();
  for (const entry of parts[3].split(",")) {
    const match = /^([mtp])=(\d+)$/.exec(entry);
    if (match === null) {
      return undefined;
    }
    params.set(match[1], Number(match[2]));
  }
  const memoryKiB = params.get("m");
  const iterations = params.get("t");
  const parallelism = params.get("p");
  if (
    memoryKiB === undefined ||
    iterations === undefined ||
    parallelism === undefined ||
    !Number.isInteger(memoryKiB) ||
    memoryKiB <= 8 * parallelism ||
    !Number.isInteger(iterations) ||
    iterations < 1 ||
    !Number.isInteger(parallelism) ||
    parallelism < 1
  ) {
    return undefined;
  }
  const salt = decodeBase64(parts[4]);
  const tag = decodeBase64(parts[5]);
  if (salt === undefined || salt.length < 8 || tag === undefined || tag.length < 4) {
    return undefined;
  }
  return {
    memoryKiB,
    iterations,
    parallelism,
    salt,
    tag,
    rawParams: parts[3],
  };
}

function nodeArgon2(): NodeArgon2Module | undefined {
  const module = cryptoModule as unknown as NodeArgon2Module;
  if (typeof module.argon2 === "function" || typeof module.argon2Sync === "function") {
    return module;
  }
  return undefined;
}

async function loadFallback(): Promise<Argon2Package | undefined> {
  if (fallbackLoaded) {
    return fallbackPackage ?? undefined;
  }
  fallbackLoaded = true;
  try {
    const dynamicImport = new Function(
      "specifier",
      "return import(specifier)",
    ) as (specifier: string) => Promise<Argon2Package | { default?: Argon2Package }>;
    const module = await dynamicImport("argon2");
    fallbackPackage =
      (module as { default?: Argon2Package }).default ??
      (module as Argon2Package);
  } catch {
    fallbackPackage = undefined;
  }
  return fallbackPackage;
}

function loadFallbackSync(): Argon2Package | undefined {
  if (fallbackLoaded) {
    return fallbackPackage ?? undefined;
  }
  try {
    fallbackPackage = require("argon2") as Argon2Package;
  } catch {
    fallbackPackage = undefined;
  }
  fallbackLoaded = true;
  return fallbackPackage;
}
