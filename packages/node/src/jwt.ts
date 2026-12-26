import { Buffer } from "node:buffer";
import {
  constants,
  createHmac,
  createPublicKey,
  createVerify,
  timingSafeEqual,
  verify as verifySignature,
  type KeyObject,
} from "node:crypto";

import { Principal } from "./auth.js";
import { problem } from "./response.js";
import { withHeaders } from "./response.js";
import type { Middleware } from "./types.js";

/** Supported JOSE signature algorithms. */
export type JwtAlgorithm =
  | "HS256"
  | "HS384"
  | "HS512"
  | "RS256"
  | "RS384"
  | "RS512"
  | "PS256"
  | "PS384"
  | "PS512"
  | "ES256"
  | "ES384"
  | "ES512"
  | "EdDSA";

/** JWT verification failure codes. */
export type JwtErrorCode =
  | "invalid_configuration"
  | "invalid_token"
  | "token_too_large"
  | "unsupported_algorithm"
  | "missing_key"
  | "jwks_unavailable";

/** A JWT/JWKS/OIDC verification failure. */
export class JwtError extends Error {
  readonly code: JwtErrorCode;

  constructor(code: JwtErrorCode, message: string) {
    super(message);
    this.name = "JwtError";
    this.code = code;
  }
}

/** A verified JWT and its mapped principal claims. */
export interface VerifiedJwt {
  header: Record<string, unknown>;
  claims: Record<string, unknown>;
  subject?: string;
  issuer?: string;
  roles: string[];
  scopes: string[];
}

/** A source of verified bearer tokens, including OIDC-provided verifiers. */
export interface JwtTokenVerifier {
  verify(
    token: string,
    options?: { nonce?: string },
  ): Promise<VerifiedJwt> | VerifiedJwt;
}

/** Options for a remote or static JSON Web Key Set. */
export interface JwtJwksOptions {
  keys?: readonly Record<string, unknown>[];
  url?: string;
}

/** JWT/JWKS verification configuration. */
export interface JwtVerifierOptions {
  jwks?: JwtJwksOptions;
  /** Shared secret for HS256/HS384/HS512 (not part of the JWKS source). */
  secret?: string | Buffer;
  algorithms?: readonly JwtAlgorithm[];
  issuers?: readonly string[];
  audiences?: readonly string[];
  leewaySeconds?: number;
  maxTokenBytes?: number;
  rolesClaim?: string;
  scopesClaim?: string;
  nonce?: string;
  jwksCacheTtlMs?: number;
  jwksRefreshCooldownMs?: number;
  fetchTimeoutMs?: number;
  maxJwksBytes?: number;
  allowInsecureJwksHttp?: boolean;
  fetch?: typeof fetch;
  now?: () => number;
}

/** Options for OIDC discovery and ID-token verification. */
export interface OidcJwtVerifierOptions
  extends Omit<
    JwtVerifierOptions,
    "jwks" | "secret" | "issuers" | "audiences" | "algorithms"
  > {
  issuer: string;
  clientId: string;
  algorithms?: readonly JwtAlgorithm[];
  /** Allow HTTP discovery/JWKS endpoints for isolated local tests. */
  allowInsecureHttp?: boolean;
  discoveryTimeoutMs?: number;
  discoveryMaxBytes?: number;
}

const ALGORITHMS: ReadonlySet<string> = new Set<JwtAlgorithm>([
  "HS256",
  "HS384",
  "HS512",
  "RS256",
  "RS384",
  "RS512",
  "PS256",
  "PS384",
  "PS512",
  "ES256",
  "ES384",
  "ES512",
  "EdDSA",
]);

const DEFAULT_ALGORITHMS: readonly JwtAlgorithm[] = [
  "RS256",
  "ES256",
  "EdDSA",
];

const HASH_BY_ALGORITHM: Readonly<Record<string, string>> = {
  HS256: "sha256",
  HS384: "sha384",
  HS512: "sha512",
  RS256: "sha256",
  RS384: "sha384",
  RS512: "sha512",
  PS256: "sha256",
  PS384: "sha384",
  PS512: "sha512",
  ES256: "sha256",
  ES384: "sha384",
  ES512: "sha512",
};

const CURVE_BY_ALGORITHM: Readonly<Record<string, string>> = {
  ES256: "P-256",
  ES384: "P-384",
  ES512: "P-521",
};

const DEFAULT_MAX_TOKEN_BYTES = 16 * 1024;
const DEFAULT_MAX_JWKS_BYTES = 512 * 1024;
const DEFAULT_JWKS_CACHE_TTL_MS = 300_000;
const DEFAULT_JWKS_REFRESH_COOLDOWN_MS = 30_000;
const DEFAULT_FETCH_TIMEOUT_MS = 5_000;

interface CachedJwks {
  keys: Record<string, unknown>[];
  fetchedAt: number;
  expiresAt: number;
}

/** A configured JWT verifier. */
export class JwtVerifier implements JwtTokenVerifier {
  readonly #staticKeys: readonly Record<string, unknown>[] | undefined;
  readonly #remoteUrl: string | undefined;
  readonly #secret: Buffer | undefined;
  readonly #algorithms: ReadonlySet<JwtAlgorithm>;
  readonly #issuers: readonly string[];
  readonly #audiences: readonly string[];
  readonly #leewaySeconds: number;
  readonly #maxTokenBytes: number;
  readonly #rolesClaim: string;
  readonly #scopesClaim: string;
  readonly #nonce: string | undefined;
  readonly #cacheTtlMs: number;
  readonly #refreshCooldownMs: number;
  readonly #fetchTimeoutMs: number;
  readonly #maxJwksBytes: number;
  readonly #fetch: typeof fetch;
  readonly #now: () => number;
  #cache: CachedJwks | undefined;

  constructor(options: JwtVerifierOptions) {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new JwtError(
        "invalid_configuration",
        "JWT verifier options must be an object",
      );
    }
    const jwks = options.jwks;
    if (jwks !== undefined && (typeof jwks !== "object" || jwks === null)) {
      failConfig("JWT JWKS options must be an object");
    }
    if (jwks?.keys !== undefined && jwks.url !== undefined) {
      failConfig("JWT JWKS must provide either static keys or a URL");
    }
    if (jwks !== undefined && jwks.keys === undefined && jwks.url === undefined) {
      failConfig("JWT JWKS must provide static keys or a URL");
    }
    if (jwks === undefined && options.secret === undefined) {
      failConfig("JWT verifier requires a JWKS source or a shared secret");
    }
    let secret: Buffer | undefined;
    if (options.secret !== undefined) {
      if (
        typeof options.secret !== "string" &&
        !Buffer.isBuffer(options.secret)
      ) {
        failConfig("JWT secret must be a string or Buffer");
      }
      secret = Buffer.isBuffer(options.secret)
        ? Buffer.from(options.secret)
        : Buffer.from(options.secret, "utf8");
      if (secret.length === 0) {
        failConfig("JWT secret must not be empty");
      }
    }
    let algorithms: readonly JwtAlgorithm[];
    if (options.algorithms !== undefined) {
      if (
        !Array.isArray(options.algorithms) ||
        options.algorithms.length === 0
      ) {
        failConfig("at least one JWT algorithm must be allowed");
      }
      for (const algorithm of options.algorithms) {
        if (!ALGORITHMS.has(algorithm)) {
          failConfig(`unsupported JWT algorithm allowlist entry ${String(algorithm)}`);
        }
        if (algorithm.startsWith("HS") && secret === undefined) {
          failConfig(
            "HMAC JWT algorithms are not supported by a JWKS-only verifier",
          );
        }
      }
      algorithms = [...new Set(options.algorithms)];
    } else if (jwks === undefined && secret !== undefined) {
      algorithms = ["HS256"];
    } else {
      algorithms = DEFAULT_ALGORITHMS;
    }
    const staticKeys = jwks?.keys;
    if (
      staticKeys !== undefined &&
      (!Array.isArray(staticKeys) ||
        staticKeys.some(
          (key) => typeof key !== "object" || key === null || Array.isArray(key),
        ))
    ) {
      failConfig("JWT JWKS keys must be an array of objects");
    }
    let remoteUrl: string | undefined;
    if (jwks?.url !== undefined) {
      remoteUrl = validateUrl(
        jwks.url,
        options.allowInsecureJwksHttp === true,
        "JWKS URL",
      );
    }
    this.#staticKeys = staticKeys === undefined ? undefined : [...staticKeys];
    this.#remoteUrl = remoteUrl;
    this.#secret = secret;
    this.#algorithms = new Set(algorithms);
    this.#issuers = validateStringList(options.issuers, "issuers");
    this.#audiences = validateStringList(options.audiences, "audiences");
    this.#leewaySeconds = nonnegativeNumber(
      options.leewaySeconds,
      30,
      "JWKS leeway",
    );
    this.#maxTokenBytes = positiveInteger(
      options.maxTokenBytes,
      DEFAULT_MAX_TOKEN_BYTES,
      "maxTokenBytes",
    );
    this.#rolesClaim = nonemptyString(options.rolesClaim, "roles", "rolesClaim");
    this.#scopesClaim = nonemptyString(options.scopesClaim, "scope", "scopesClaim");
    if (options.nonce !== undefined && typeof options.nonce !== "string") {
      failConfig("JWT nonce must be a string");
    }
    this.#nonce = options.nonce;
    this.#cacheTtlMs = nonnegativeNumber(
      options.jwksCacheTtlMs,
      DEFAULT_JWKS_CACHE_TTL_MS,
      "jwksCacheTtlMs",
    );
    this.#refreshCooldownMs = nonnegativeNumber(
      options.jwksRefreshCooldownMs,
      DEFAULT_JWKS_REFRESH_COOLDOWN_MS,
      "jwksRefreshCooldownMs",
    );
    this.#fetchTimeoutMs = positiveInteger(
      options.fetchTimeoutMs,
      DEFAULT_FETCH_TIMEOUT_MS,
      "fetchTimeoutMs",
    );
    this.#maxJwksBytes = positiveInteger(
      options.maxJwksBytes,
      DEFAULT_MAX_JWKS_BYTES,
      "maxJwksBytes",
    );
    this.#fetch = options.fetch ?? globalThis.fetch;
    if (typeof this.#fetch !== "function") {
      failConfig("a fetch implementation is required for remote JWKS");
    }
    this.#now = options.now ?? Date.now;
  }

  async verify(
    token: string,
    options: { nonce?: string } = {},
  ): Promise<VerifiedJwt> {
    if (typeof token !== "string" || token.length === 0) {
      throw invalidToken();
    }
    if (Buffer.byteLength(token, "utf8") > this.#maxTokenBytes) {
      throw new JwtError(
        "token_too_large",
        "JWT exceeds the configured size bound",
      );
    }
    const parts = token.split(".");
    if (parts.length !== 3 || parts.some((part) => part.length === 0)) {
      throw invalidToken();
    }
    const header = decodeJsonObject(parts[0]);
    const claims = decodeJsonObject(parts[1]);
    const algorithm = header.alg;
    if (typeof algorithm !== "string" || !ALGORITHMS.has(algorithm)) {
      throw new JwtError("unsupported_algorithm", "JWT algorithm is not allowed");
    }
    if (!this.#algorithms.has(algorithm as JwtAlgorithm)) {
      throw new JwtError("unsupported_algorithm", "JWT algorithm is not allowed");
    }
    if (header.jwk !== undefined || header.jku !== undefined) {
      throw invalidToken();
    }
    if (!/^[A-Za-z0-9_-]+$/.test(parts[2])) {
      throw invalidToken();
    }
    const signature = Buffer.from(parts[2], "base64url");
    const signingInput = Buffer.from(`${parts[0]}.${parts[1]}`, "ascii");
    const candidates = await this.#keysFor(algorithm as JwtAlgorithm, header);
    let verified = false;
    for (const candidate of candidates) {
      if (verifyWithKey(algorithm as JwtAlgorithm, signingInput, signature, candidate)) {
        verified = true;
        break;
      }
    }
    if (!verified) {
      throw invalidToken();
    }
    this.#validateClaims(claims, options.nonce);
    const subject =
      typeof claims.sub === "string" ? claims.sub : undefined;
    const issuer = typeof claims.iss === "string" ? claims.iss : undefined;
    return {
      header,
      claims,
      subject,
      issuer,
      roles: claimValues(claims[this.#rolesClaim], "roles"),
      scopes: claimValues(claims[this.#scopesClaim], "scopes"),
    };
  }

  async #keysFor(
    algorithm: JwtAlgorithm,
    header: Record<string, unknown>,
  ): Promise<(KeyObject | Buffer)[]> {
    if (algorithm.startsWith("HS")) {
      if (this.#secret === undefined) {
        throw new JwtError(
          "missing_key",
          "no compatible JWT signing key was found",
        );
      }
      return [this.#secret];
    }
    let keys = this.#staticKeys;
    if (keys === undefined) {
      const remote = await this.#remoteKeys(false);
      let candidates = compatibleJwks(remote, algorithm, header);
      if (candidates.length === 0) {
        const refreshed = await this.#remoteKeys(true);
        candidates = compatibleJwks(refreshed, algorithm, header);
        if (candidates.length === 0) {
          throw new JwtError(
            "missing_key",
            "no compatible JWT signing key was found",
          );
        }
      }
      keys = candidates;
    } else {
      keys = compatibleJwks(keys, algorithm, header);
      if (keys.length === 0) {
        throw new JwtError(
          "missing_key",
          "no compatible JWT signing key was found",
        );
      }
    }
    const result: KeyObject[] = [];
    for (const key of keys) {
      try {
        result.push(
          createPublicKey({ key: key as never, format: "jwk" }),
        );
      } catch {
        // Try the remaining compatible keys.
      }
    }
    if (result.length === 0) {
      throw invalidToken();
    }
    return result;
  }

  async #remoteKeys(force: boolean): Promise<readonly Record<string, unknown>[]> {
    if (this.#remoteUrl === undefined) {
      return [];
    }
    const now = this.#now();
    const cached = this.#cache;
    if (
      cached !== undefined &&
      cached.expiresAt > now &&
      (!force || now - cached.fetchedAt < this.#refreshCooldownMs)
    ) {
      return cached.keys;
    }
    let response: Response;
    try {
      response = await this.#fetch(this.#remoteUrl, {
        signal: AbortSignal.timeout(this.#fetchTimeoutMs),
      });
    } catch {
      throw jwksUnavailable();
    }
    if (!response.ok) {
      throw jwksUnavailable();
    }
    const length = response.headers.get("content-length");
    if (length !== null && Number(length) > this.#maxJwksBytes) {
      throw jwksUnavailable();
    }
    let text: string;
    try {
      text = await response.text();
    } catch {
      throw jwksUnavailable();
    }
    if (Buffer.byteLength(text, "utf8") > this.#maxJwksBytes) {
      throw jwksUnavailable();
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      throw jwksUnavailable();
    }
    if (
      typeof parsed !== "object" ||
      parsed === null ||
      !Array.isArray((parsed as { keys?: unknown }).keys) ||
      (parsed as { keys: unknown[] }).keys.some(
        (key) => typeof key !== "object" || key === null || Array.isArray(key),
      )
    ) {
      throw jwksUnavailable();
    }
    const keys = (parsed as { keys: Record<string, unknown>[] }).keys;
    const ttl = cacheTtlMs(response.headers.get("cache-control"), this.#cacheTtlMs);
    this.#cache = {
      keys,
      fetchedAt: now,
      expiresAt: now + ttl,
    };
    return keys;
  }

  #validateClaims(claims: Record<string, unknown>, expectedNonce?: string): void {
    const nowSeconds = this.#now() / 1000;
    const exp = claims.exp;
    if (typeof exp !== "number" || !Number.isFinite(exp)) {
      throw invalidToken();
    }
    if (exp <= nowSeconds - this.#leewaySeconds) {
      throw invalidToken();
    }
    if (claims.nbf !== undefined) {
      if (
        typeof claims.nbf !== "number" ||
        !Number.isFinite(claims.nbf) ||
        claims.nbf > nowSeconds + this.#leewaySeconds
      ) {
        throw invalidToken();
      }
    }
    if (this.#issuers.length > 0) {
      if (
        typeof claims.iss !== "string" ||
        !this.#issuers.includes(claims.iss)
      ) {
        throw invalidToken();
      }
    }
    if (this.#audiences.length > 0) {
      const audience = claims.aud;
      const values = Array.isArray(audience)
        ? audience.filter((value): value is string => typeof value === "string")
        : typeof audience === "string"
          ? [audience]
          : [];
      if (!values.some((value) => this.#audiences.includes(value))) {
        throw invalidToken();
      }
    }
    const nonce = expectedNonce ?? this.#nonce;
    if (nonce !== undefined && claims.nonce !== nonce) {
      throw invalidToken();
    }
  }
}

/** Verify a compact JWT against a static or remote JWKS and optional OIDC claims. */
export async function oidcJwtVerifier(
  options: OidcJwtVerifierOptions,
): Promise<JwtVerifier> {
  if (typeof options !== "object" || options === null) {
    failConfig("OIDC verifier options must be an object");
  }
  if (typeof options.issuer !== "string" || options.issuer.length === 0) {
    failConfig("OIDC issuer must be a nonempty URL");
  }
  if (typeof options.clientId !== "string" || options.clientId.length === 0) {
    failConfig("OIDC clientId must be a nonempty string");
  }
  const allowInsecure = options.allowInsecureHttp === true;
  let issuer: URL;
  try {
    issuer = new URL(options.issuer);
  } catch {
    failConfig("invalid OIDC issuer URL");
  }
  if (!allowInsecure && issuer.protocol !== "https:") {
    failConfig("OIDC issuer must use HTTPS");
  }
  const fetchFn = options.fetch ?? globalThis.fetch;
  if (typeof fetchFn !== "function") {
    failConfig("a fetch implementation is required for OIDC discovery");
  }
  const timeoutMs = positiveInteger(
    options.discoveryTimeoutMs ?? options.fetchTimeoutMs,
    DEFAULT_FETCH_TIMEOUT_MS,
    "discoveryTimeoutMs",
  );
  const maxBytes = positiveInteger(
    options.discoveryMaxBytes ?? options.maxJwksBytes,
    DEFAULT_MAX_JWKS_BYTES,
    "discoveryMaxBytes",
  );
  const discoveryUrl = `${options.issuer.replace(/\/+$/, "")}/.well-known/openid-configuration`;
  let response: Response;
  try {
    response = await fetchFn(discoveryUrl, {
      signal: AbortSignal.timeout(timeoutMs),
    });
  } catch {
    throw jwksUnavailable();
  }
  if (!response.ok) {
    throw jwksUnavailable();
  }
  const length = response.headers.get("content-length");
  if (length !== null && Number(length) > maxBytes) {
    throw jwksUnavailable();
  }
  let text: string;
  try {
    text = await response.text();
  } catch {
    throw jwksUnavailable();
  }
  if (Buffer.byteLength(text, "utf8") > maxBytes) {
    throw jwksUnavailable();
  }
  let metadata: Record<string, unknown>;
  try {
    const parsed = JSON.parse(text) as unknown;
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      throw new Error("metadata is not an object");
    }
    metadata = parsed as Record<string, unknown>;
  } catch {
    throw jwksUnavailable();
  }
  if (metadata.issuer !== options.issuer) {
    throw jwksUnavailable();
  }
  if (typeof metadata.jwks_uri !== "string" || metadata.jwks_uri.length === 0) {
    throw jwksUnavailable();
  }
  if (!allowInsecure) {
    let jwksUrl: URL;
    try {
      jwksUrl = new URL(metadata.jwks_uri);
    } catch {
      throw jwksUnavailable();
    }
    if (jwksUrl.protocol !== "https:") {
      failConfig("OIDC JWKS endpoint must use HTTPS");
    }
  }
  const advertised = metadata.id_token_signing_alg_values_supported;
  const supported = Array.isArray(advertised)
    ? advertised.filter(
        (value): value is JwtAlgorithm =>
          typeof value === "string" &&
          ALGORITHMS.has(value) &&
          !value.startsWith("HS"),
      )
    : [];
  if (supported.length === 0) {
    failConfig(
      "OIDC provider advertises no supported asymmetric ID-token algorithm",
    );
  }
  let algorithms = supported;
  if (options.algorithms !== undefined) {
    const allowed = new Set(options.algorithms);
    algorithms = supported.filter((algorithm) => allowed.has(algorithm));
    if (algorithms.length === 0) {
      failConfig("OIDC provider advertises no allowed ID-token algorithm");
    }
  }
  return new JwtVerifier({
    ...options,
    jwks: { url: metadata.jwks_uri },
    algorithms,
    issuers: [options.issuer],
    audiences: [options.clientId],
    allowInsecureJwksHttp: allowInsecure,
  });
}

/** Options for the JWT bearer authentication middleware. */
export interface JwtAuthenticationOptions {
  /** Allow requests without an Authorization header. Invalid tokens still fail. */
  optional?: boolean;
}

/**
 * Verify bearer tokens and install a trusted `ctx.principal`.
 *
 * Missing credentials and invalid tokens produce a 401 `Unauthorized` Problem
 * Details response with a `WWW-Authenticate` challenge. A JWKS outage produces
 * 503 `Service Unavailable`.
 */
export function jwtAuthentication(
  verifier: JwtTokenVerifier,
  options: JwtAuthenticationOptions = {},
): Middleware {
  if (
    typeof verifier !== "object" ||
    verifier === null ||
    typeof verifier.verify !== "function"
  ) {
    throw new TypeError("JWT authentication requires a token verifier");
  }
  if (options.optional !== undefined && typeof options.optional !== "boolean") {
    throw new TypeError("JWT authentication optional must be a boolean");
  }
  const optional = options.optional ?? false;
  return async (ctx, next) => {
    const authorization = ctx.headers.authorization;
    let raw: string | undefined;
    if (typeof authorization === "string") {
      raw = authorization;
    } else if (Array.isArray(authorization)) {
      if (authorization.length === 1) {
        raw = authorization[0];
      } else if (authorization.length > 1) {
        return unauthorized(false);
      }
    }
    if (raw === undefined) {
      return optional ? next() : unauthorized(true);
    }
    const parts = raw.trim().split(/\s+/);
    if (
      parts.length !== 2 ||
      parts[0].toLowerCase() !== "bearer" ||
      parts[1].length === 0
    ) {
      return unauthorized(false);
    }
    let verified: VerifiedJwt;
    try {
      verified = await verifier.verify(parts[1]);
    } catch (error) {
      if (error instanceof JwtError && error.code === "jwks_unavailable") {
        return problem(
          503,
          "Service Unavailable",
          "JWT key set is unavailable",
        );
      }
      return unauthorized(false);
    }
    ctx.principal = new Principal(verified.subject ?? "", {
      issuer: verified.issuer,
      roles: verified.roles,
      scopes: verified.scopes,
      claims: verified.claims,
    });
    return next();
  };
}

function unauthorized(missing: boolean): ReturnType<typeof problem> {
  return withHeaders(
    problem(401, "Unauthorized", "authentication is required"),
    {
      "www-authenticate": missing
        ? "Bearer"
        : 'Bearer error="invalid_token"',
    },
  );
}

function decodeJsonObject(part: string): Record<string, unknown> {
  if (!/^[A-Za-z0-9_-]+$/.test(part)) {
    throw invalidToken();
  }
  try {
    const value = JSON.parse(
      Buffer.from(part, "base64url").toString("utf8"),
    ) as unknown;
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
      throw invalidToken();
    }
    return value as Record<string, unknown>;
  } catch (error) {
    if (error instanceof JwtError) {
      throw error;
    }
    throw invalidToken();
  }
}

function compatibleJwks(
  keys: readonly Record<string, unknown>[],
  algorithm: JwtAlgorithm,
  header: Record<string, unknown>,
): Record<string, unknown>[] {
  const expectedKty = algorithm.startsWith("RS") || algorithm.startsWith("PS")
    ? "RSA"
    : algorithm.startsWith("ES")
      ? "EC"
      : algorithm === "EdDSA"
        ? "OKP"
        : "oct";
  const curve = CURVE_BY_ALGORITHM[algorithm];
  return keys.filter((key) => {
    if (key.use !== undefined && key.use !== "sig") {
      return false;
    }
    if (key.alg !== undefined && key.alg !== algorithm) {
      return false;
    }
    if (key.kty !== expectedKty) {
      return false;
    }
    if (curve !== undefined && key.crv !== curve) {
      return false;
    }
    if (
      typeof header.kid === "string" &&
      key.kid !== header.kid
    ) {
      return false;
    }
    return true;
  });
}

function verifyWithKey(
  algorithm: JwtAlgorithm,
  signingInput: Buffer,
  signature: Buffer,
  key: KeyObject | Buffer,
): boolean {
  try {
    if (algorithm.startsWith("HS")) {
      if (!Buffer.isBuffer(key)) {
        return false;
      }
      const expected = createHmac(
        HASH_BY_ALGORITHM[algorithm] as string,
        key,
      )
        .update(signingInput)
        .digest();
      return (
        expected.length === signature.length &&
        timingSafeEqual(expected, signature)
      );
    }
    if (Buffer.isBuffer(key)) {
      return false;
    }
    if (algorithm === "EdDSA") {
      return verifySignature(null, signingInput, key, signature);
    }
    const hash = HASH_BY_ALGORITHM[algorithm] as string;
    const verifier = createVerify(hash);
    verifier.update(signingInput);
    if (algorithm.startsWith("PS")) {
      const saltLength = hash === "sha256" ? 32 : hash === "sha384" ? 48 : 64;
      return verifier.verify(
        {
          key,
          padding: constants.RSA_PKCS1_PSS_PADDING,
          saltLength,
        },
        signature,
      );
    }
    if (algorithm.startsWith("ES")) {
      return verifier.verify(
        { key, dsaEncoding: "ieee-p1363" as const },
        signature,
      );
    }
    return verifier.verify(key, signature);
  } catch {
    return false;
  }
}

function claimValues(
  value: unknown,
  kind: "roles" | "scopes",
): string[] {
  if (Array.isArray(value)) {
    return value.filter((entry): entry is string => typeof entry === "string");
  }
  if (typeof value === "string") {
    if (kind === "scopes") {
      return value.split(/\s+/).filter((entry) => entry.length > 0);
    }
    return value
      .split(",")
      .map((entry) => entry.trim())
      .filter((entry) => entry.length > 0);
  }
  return [];
}

function cacheTtlMs(
  cacheControl: string | null,
  defaultMs: number,
): number {
  if (cacheControl === null) {
    return defaultMs;
  }
  let ttl = defaultMs;
  for (const directive of cacheControl.split(",")) {
    const value = directive.trim();
    if (value.toLowerCase() === "no-store") {
      return 0;
    }
    const match = /^max-age\s*=\s*(\d+)$/i.exec(value);
    if (match !== null) {
      ttl = Math.min(ttl, Number(match[1]) * 1000);
    }
  }
  return ttl;
}

function validateUrl(
  value: string,
  allowInsecure: boolean,
  label: string,
): string {
  if (typeof value !== "string" || value.length === 0) {
    failConfig(`${label} must be a nonempty URL`);
  }
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    failConfig(`invalid ${label}`);
  }
  if (!allowInsecure && url.protocol !== "https:") {
    failConfig(`${label} must use HTTPS`);
  }
  return url.toString();
}

function validateStringList(
  values: readonly string[] | undefined,
  label: string,
): readonly string[] {
  if (values === undefined) {
    return [];
  }
  if (
    !Array.isArray(values) ||
    values.some((value) => typeof value !== "string" || value.length === 0)
  ) {
    failConfig(`JWT ${label} must be strings`);
  }
  return [...values];
}

function nonnegativeNumber(
  value: number | undefined,
  fallback: number,
  label: string,
): number {
  if (value === undefined) {
    return fallback;
  }
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    failConfig(`JWT ${label} must be a non-negative number`);
  }
  return value;
}

function positiveInteger(
  value: number | undefined,
  fallback: number,
  label: string,
): number {
  if (value === undefined) {
    return fallback;
  }
  if (!Number.isInteger(value) || value < 1) {
    failConfig(`JWT ${label} must be a positive integer`);
  }
  return value;
}

function nonemptyString(
  value: string | undefined,
  fallback: string,
  label: string,
): string {
  if (value === undefined) {
    return fallback;
  }
  if (typeof value !== "string" || value.length === 0) {
    failConfig(`JWT ${label} must be a nonempty string`);
  }
  return value;
}

function invalidToken(): JwtError {
  return new JwtError("invalid_token", "JWT validation failed");
}

function jwksUnavailable(): JwtError {
  return new JwtError("jwks_unavailable", "JWT key set is unavailable");
}

function failConfig(message: string): never {
  throw new JwtError("invalid_configuration", message);
}
