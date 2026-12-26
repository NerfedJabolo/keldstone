import { Buffer } from "node:buffer";
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, sign as signPayload, type KeyObject } from "node:crypto";

import { problem, text, withHeaders } from "./response.js";
import type { RawHandler } from "./types.js";

/** The HTTP-01 challenge route pattern registered with a raw handler. */
export const ACME_HTTP01_ROUTE = "/.well-known/acme-challenge/{token}";

/** ACME HTTP-01 provisioning failure codes. */
export type AcmeErrorCode =
  | "terms_not_agreed"
  | "no_domains"
  | "invalid_domain"
  | "credentials"
  | "client"
  | "no_http01_challenge"
  | "challenge_not_pending"
  | "order_not_ready"
  | "certificate_reload";

/** ACME HTTP-01 provisioning failure. */
export class AcmeError extends Error {
  readonly code: AcmeErrorCode;

  constructor(code: AcmeErrorCode, message: string) {
    super(message);
    this.name = "AcmeError";
    this.code = code;
  }
}

/** Persisted Node ACME account credentials. */
export interface AcmeAccountCredentials {
  accountUrl: string;
  privateKeyPem: string;
}

/** Options for an HTTP-01 ACME order. */
export interface AcmeProvisionerOptions {
  directoryUrl: string;
  domains: readonly string[];
  contacts?: readonly string[];
  /** Explicit terms-of-service opt-in; provisioning requires true. */
  termsOfServiceAgreed?: boolean;
  /** Previously saved credentials or their JSON serialization. */
  accountCredentials?: string | AcmeAccountCredentials;
  /** Apply the issued PEM chain and key to a TLS reloader/context. */
  installCertificate?: (
    certificatePem: string,
    privateKeyPem: string,
  ) => void | Promise<void>;
  /** Allow HTTP directories/endpoints for isolated local tests. */
  allowInsecureHttp?: boolean;
  fetch?: typeof fetch;
  pollIntervalMs?: number;
  pollTimeoutMs?: number;
}

/** Issued ACME certificate material. */
export interface AcmeCertificate {
  certificatePem: string;
  privateKeyPem: string;
  accountCredentials: string;
}

interface AcmeDirectory {
  newNonce: string;
  newAccount: string;
  newOrder: string;
}

interface AcmeOrder {
  status: string;
  authorizations?: string[];
  finalize?: string;
  certificate?: string;
}

interface AcmeAuthorization {
  status: string;
  identifier?: { value?: string };
  challenges?: Array<{
    type?: string;
    url?: string;
    token?: string;
    status?: string;
  }>;
}

interface AccountState {
  key: KeyObject;
  publicJwk: Record<string, unknown>;
  thumbprint: string;
  accountUrl?: string;
  privateKeyPem: string;
}

const POLL_INTERVAL_MS = 500;
const POLL_TIMEOUT_MS = 30_000;

/**
 * HTTP-01 ACME certificate provisioner.
 *
 * The application owns account credentials, renewal scheduling, and serving
 * the HTTP-01 challenge route on port 80 (`ACME_HTTP01_ROUTE`). `provision()`
 * installs the issued certificate through `installCertificate` when supplied
 * and returns the PEM chain, private key, and updated account credentials.
 */
export class AcmeProvisioner {
  readonly #options: AcmeProvisionerOptions;
  readonly #challenges = new Map<string, string>();
  readonly #fetch: typeof fetch;

  constructor(options: AcmeProvisionerOptions) {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new AcmeError(
        "client",
        "ACME options must be an object",
      );
    }
    if (
      typeof options.directoryUrl !== "string" ||
      options.directoryUrl.length === 0
    ) {
      throw new AcmeError("client", "ACME directory URL is required");
    }
    if (!Array.isArray(options.domains)) {
      throw new AcmeError("invalid_domain", "ACME domains must be an array");
    }
    if (options.contacts !== undefined) {
      if (
        !Array.isArray(options.contacts) ||
        options.contacts.some(
          (contact) => typeof contact !== "string" || contact.length === 0,
        )
      ) {
        throw new AcmeError("client", "ACME contacts must be nonempty strings");
      }
    }
    const fetchFn = options.fetch ?? globalThis.fetch;
    if (typeof fetchFn !== "function") {
      throw new AcmeError("client", "a fetch implementation is required");
    }
    this.#options = options;
    this.#fetch = fetchFn;
  }

  /** Current key authorization for a token, if a challenge is active. */
  challenge(token: string): string | undefined {
    return this.#challenges.get(token);
  }

  /** Raw handler serving active HTTP-01 key authorizations. */
  challengeHandler(): RawHandler {
    return (context) => {
      const token = context.params.token;
      if (token === undefined) {
        return problem(404, "Not Found");
      }
      const keyAuthorization = this.#challenges.get(token);
      if (keyAuthorization === undefined) {
        return problem(404, "Not Found");
      }
      return withHeaders(text(keyAuthorization), {
        "cache-control": "no-store",
      });
    };
  }

  /** Provision a certificate through an HTTP-01 ACME order. */
  async provision(): Promise<AcmeCertificate> {
    try {
      if (this.#options.termsOfServiceAgreed !== true) {
        throw new AcmeError(
          "terms_not_agreed",
          "ACME terms of service were not accepted",
        );
      }
      const domains = this.#validatedDomains();
      const directoryUrl = this.#validatedUrl(
        this.#options.directoryUrl,
        "ACME directory URL",
      );
      const directory = await this.#discover(directoryUrl);
      const account = this.#loadAccount();
      if (account.accountUrl === undefined) {
        account.accountUrl = await this.#createAccount(directory, account);
      }
      const order = await this.#createOrder(directory, account, domains);
      const authorizationUrls = order.authorizations ?? [];
      if (authorizationUrls.length === 0) {
        throw new AcmeError("client", "ACME order has no authorizations");
      }
      for (const authorizationUrl of authorizationUrls) {
        await this.#authorize(
          this.#validatedUrl(authorizationUrl, "ACME authorization URL"),
          account,
        );
      }
      const finalizeUrl = order.finalize;
      if (typeof finalizeUrl !== "string" || finalizeUrl.length === 0) {
        throw new AcmeError("client", "ACME order has no finalize URL");
      }
      const certificateKey = generateKeyPairSync("ec", { namedCurve: "P-256" });
      const csr = createCsr(domains, certificateKey.privateKey);
      const finalized = await this.#postJson(
        this.#validatedUrl(finalizeUrl, "ACME finalize URL"),
        account,
        { csr },
      );
      if (!finalized.ok) {
        throw new AcmeError(
          "client",
          `ACME finalize failed with status ${finalized.status}`,
        );
      }
      let orderState = (await finalized.json()) as AcmeOrder;
      const orderUrl = order.url;
      if (orderState.status !== "valid") {
        orderState = await this.#pollOrder(orderUrl, account);
      }
      if (orderState.status !== "valid" || orderState.certificate === undefined) {
        throw new AcmeError("order_not_ready", "ACME order did not become ready");
      }
      const certificatePem = await this.#downloadCertificate(
        this.#validatedUrl(orderState.certificate, "ACME certificate URL"),
        account,
      );
      const privateKeyPem = certificateKey.privateKey
        .export({ format: "pem", type: "pkcs8" })
        .toString();
      if (this.#options.installCertificate !== undefined) {
        try {
          await this.#options.installCertificate(certificatePem, privateKeyPem);
        } catch (error) {
          throw new AcmeError(
            "certificate_reload",
            `failed to install ACME certificate: ${String(error)}`,
          );
        }
      }
      return {
        certificatePem,
        privateKeyPem,
        accountCredentials: JSON.stringify({
          accountUrl: account.accountUrl,
          privateKeyPem: account.privateKeyPem,
        }),
      };
    } finally {
      this.#challenges.clear();
    }
  }

  #validatedDomains(): string[] {
    if (this.#options.domains.length === 0) {
      throw new AcmeError("no_domains", "ACME order has no DNS domains");
    }
    const seen = new Set<string>();
    const domains: string[] = [];
    for (const domain of this.#options.domains) {
      if (
        typeof domain !== "string" ||
        domain.length === 0 ||
        /\s/.test(domain) ||
        domain.includes("*")
      ) {
        throw new AcmeError(
          "invalid_domain",
          `invalid ACME DNS domain \`${String(domain)}\``,
        );
      }
      if (!seen.has(domain)) {
        seen.add(domain);
        domains.push(domain);
      }
    }
    return domains;
  }

  #validatedUrl(value: string, label: string): string {
    if (typeof value !== "string" || value.length === 0) {
      throw new AcmeError("client", `${label} must be a nonempty URL`);
    }
    let url: URL;
    try {
      url = new URL(value);
    } catch {
      throw new AcmeError("client", `invalid ${label}`);
    }
    if (
      this.#options.allowInsecureHttp !== true &&
      url.protocol !== "https:"
    ) {
      throw new AcmeError("client", `${label} must use HTTPS`);
    }
    return url.toString();
  }

  async #discover(directoryUrl: string): Promise<AcmeDirectory> {
    let response: Response;
    try {
      response = await this.#fetch(directoryUrl);
    } catch {
      throw new AcmeError("client", "ACME directory request failed");
    }
    if (!response.ok) {
      throw new AcmeError(
        "client",
        `ACME directory request failed with status ${response.status}`,
      );
    }
    let value: Record<string, unknown>;
    try {
      value = (await response.json()) as Record<string, unknown>;
    } catch {
      throw new AcmeError("client", "ACME directory is not valid JSON");
    }
    const read = (name: string): string => {
      const entry = value[name];
      if (typeof entry !== "string" || entry.length === 0) {
        throw new AcmeError("client", `ACME directory is missing ${name}`);
      }
      return this.#validatedUrl(entry, `ACME ${name} URL`);
    };
    return {
      newNonce: read("newNonce"),
      newAccount: read("newAccount"),
      newOrder: read("newOrder"),
    };
  }

  #loadAccount(): AccountState {
    const credentials = this.#options.accountCredentials;
    let stored:
      | { accountUrl: string; privateKeyPem: string; key: KeyObject; publicJwk: Record<string, unknown>; thumbprint: string }
      | undefined;
    if (credentials !== undefined) {
      let parsed: AcmeAccountCredentials;
      try {
        parsed =
          typeof credentials === "string"
            ? (JSON.parse(credentials) as AcmeAccountCredentials)
            : credentials;
      } catch (error) {
        throw new AcmeError(
          "credentials",
          `invalid ACME account credentials: ${String(error)}`,
        );
      }
      if (
        typeof parsed !== "object" ||
        parsed === null ||
        typeof parsed.accountUrl !== "string" ||
        parsed.accountUrl.length === 0 ||
        typeof parsed.privateKeyPem !== "string" ||
        parsed.privateKeyPem.length === 0
      ) {
        throw new AcmeError(
          "credentials",
          "invalid ACME account credentials",
        );
      }
      try {
        const key = createPrivateKey(parsed.privateKeyPem);
        const publicJwk = publicJwkFor(key);
        stored = {
          accountUrl: parsed.accountUrl,
          privateKeyPem: parsed.privateKeyPem,
          key,
          publicJwk,
          thumbprint: jwkThumbprint(publicJwk),
        };
      } catch (error) {
        throw new AcmeError(
          "credentials",
          `invalid ACME account credentials: ${String(error)}`,
        );
      }
      return {
        key: stored.key,
        publicJwk: stored.publicJwk,
        thumbprint: stored.thumbprint,
        accountUrl: stored.accountUrl,
        privateKeyPem: stored.privateKeyPem,
      };
    }
    const pair = generateKeyPairSync("ec", { namedCurve: "P-256" });
    const privateKeyPem = pair.privateKey
      .export({ format: "pem", type: "pkcs8" })
      .toString();
    const publicJwk = publicJwkFor(pair.privateKey);
    return {
      key: pair.privateKey,
      publicJwk,
      thumbprint: jwkThumbprint(publicJwk),
      privateKeyPem,
    };
  }

  async #createAccount(
    directory: AcmeDirectory,
    account: AccountState,
  ): Promise<string> {
    const response = await this.#postJson(
      directory.newAccount,
      account,
      {
        termsOfServiceAgreed: true,
        ...(this.#options.contacts !== undefined
          ? { contact: this.#options.contacts }
          : {}),
      },
      { useJwk: true },
    );
    if (!response.ok) {
      throw new AcmeError(
        "client",
        `ACME account creation failed with status ${response.status}`,
      );
    }
    const location = response.headers.get("location");
    if (location === null || location.length === 0) {
      throw new AcmeError("client", "ACME account response omitted Location");
    }
    return this.#validatedUrl(location, "ACME account URL");
  }

  async #createOrder(
    directory: AcmeDirectory,
    account: AccountState,
    domains: readonly string[],
  ): Promise<AcmeOrder & { url: string }> {
    const response = await this.#postJson(directory.newOrder, account, {
      identifiers: domains.map((domain) => ({ type: "dns", value: domain })),
    });
    if (!response.ok) {
      throw new AcmeError(
        "client",
        `ACME order creation failed with status ${response.status}`,
      );
    }
    const location = response.headers.get("location");
    if (location === null || location.length === 0) {
      throw new AcmeError("client", "ACME order response omitted Location");
    }
    const order = (await response.json()) as AcmeOrder;
    return {
      ...order,
      url: this.#validatedUrl(location, "ACME order URL"),
    };
  }

  async #authorize(authorizationUrl: string, account: AccountState): Promise<void> {
    let authorization = await this.#pollAuthorization(
      authorizationUrl,
      account,
      () => false,
    );
    if (authorization.status === "valid") {
      return;
    }
    const challenge = authorization.challenges?.find(
      (entry) => entry.type === "http-01",
    );
    if (
      challenge === undefined ||
      typeof challenge.url !== "string" ||
      typeof challenge.token !== "string"
    ) {
      throw new AcmeError(
        "no_http01_challenge",
        `authorization for \`${authorization.identifier?.value ?? "unknown"}\` has no HTTP-01 challenge`,
      );
    }
    if (challenge.status !== undefined && challenge.status !== "pending") {
      throw new AcmeError(
        "challenge_not_pending",
        "ACME HTTP-01 challenge is not pending",
      );
    }
    const keyAuthorization = `${challenge.token}.${account.thumbprint}`;
    this.#challenges.set(challenge.token, keyAuthorization);
    const response = await this.#postJson(
      this.#validatedUrl(challenge.url, "ACME challenge URL"),
      account,
      {},
    );
    if (!response.ok) {
      throw new AcmeError(
        "client",
        `ACME challenge acceptance failed with status ${response.status}`,
      );
    }
    authorization = await this.#pollAuthorization(
      authorizationUrl,
      account,
      (current) => current.status === "pending",
    );
    if (authorization.status !== "valid") {
      throw new AcmeError("client", "ACME HTTP-01 challenge failed");
    }
  }

  async #pollAuthorization(
    authorizationUrl: string,
    account: AccountState,
    continueWhile: (authorization: AcmeAuthorization) => boolean,
  ): Promise<AcmeAuthorization> {
    const deadline = Date.now() + this.#pollTimeout();
    for (;;) {
      const response = await this.#postJson(authorizationUrl, account, undefined);
      if (!response.ok) {
        throw new AcmeError(
          "client",
          `ACME authorization request failed with status ${response.status}`,
        );
      }
      const authorization = (await response.json()) as AcmeAuthorization;
      if (!continueWhile(authorization)) {
        return authorization;
      }
      if (Date.now() >= deadline) {
        throw new AcmeError("client", "ACME authorization did not become valid");
      }
      await sleep(this.#pollInterval());
    }
  }

  async #pollOrder(
    orderUrl: string,
    account: AccountState,
  ): Promise<AcmeOrder> {
    const deadline = Date.now() + this.#pollTimeout();
    for (;;) {
      const response = await this.#postJson(orderUrl, account, undefined);
      if (!response.ok) {
        throw new AcmeError(
          "client",
          `ACME order request failed with status ${response.status}`,
        );
      }
      const order = (await response.json()) as AcmeOrder;
      if (order.status === "valid") {
        return order;
      }
      if (order.status === "invalid") {
        throw new AcmeError("order_not_ready", "ACME order did not become ready");
      }
      if (Date.now() >= deadline) {
        throw new AcmeError("order_not_ready", "ACME order did not become ready");
      }
      await sleep(this.#pollInterval());
    }
  }

  async #downloadCertificate(
    certificateUrl: string,
    account: AccountState,
  ): Promise<string> {
    const response = await this.#postJson(certificateUrl, account, undefined);
    if (!response.ok) {
      throw new AcmeError(
        "client",
        `ACME certificate download failed with status ${response.status}`,
      );
    }
    return response.text();
  }

  async #postJson(
    url: string,
    account: AccountState,
    payload: Record<string, unknown> | undefined,
    options: { useJwk?: boolean } = {},
  ): Promise<Response> {
    const nonce = await this.#nonce();
    const protectedHeader: Record<string, unknown> = {
      alg: "ES256",
      nonce,
      url,
    };
    if (options.useJwk === true) {
      protectedHeader.jwk = account.publicJwk;
    } else {
      if (account.accountUrl === undefined) {
        throw new AcmeError("client", "ACME account URL is not available");
      }
      protectedHeader.kid = account.accountUrl;
    }
    const protectedEncoded = Buffer.from(
      JSON.stringify(protectedHeader),
      "utf8",
    ).toString("base64url");
    const payloadEncoded =
      payload === undefined
        ? ""
        : Buffer.from(JSON.stringify(payload), "utf8").toString("base64url");
    const signingInput = Buffer.from(
      `${protectedEncoded}.${payloadEncoded}`,
      "ascii",
    );
    let signature: Buffer;
    try {
      signature = signPayload("sha256", signingInput, {
        key: account.key,
        dsaEncoding: "ieee-p1363",
      });
    } catch {
      throw new AcmeError("client", "ACME JWS signing failed");
    }
    let response: Response;
    try {
      response = await this.#fetch(url, {
        method: "POST",
        headers: {
          "content-type": "application/jose+json",
          accept: "application/json, application/pem-certificate-chain",
        },
        body: JSON.stringify({
          protected: protectedEncoded,
          payload: payloadEncoded,
          signature: signature.toString("base64url"),
        }),
      });
    } catch {
      throw new AcmeError("client", "ACME request failed");
    }
    const nextNonce = response.headers.get("replay-nonce");
    if (nextNonce !== null && nextNonce.length > 0) {
      this.#cachedNonce = nextNonce;
    } else {
      this.#cachedNonce = undefined;
    }
    if (!response.ok) {
      // Read the problem body so callers can report a status without leaking
      // an unread response stream.
      await response.text().catch(() => "");
    }
    return response;
  }

  #cachedNonce: string | undefined;

  async #nonce(): Promise<string> {
    if (this.#cachedNonce !== undefined) {
      const nonce = this.#cachedNonce;
      this.#cachedNonce = undefined;
      return nonce;
    }
    const directoryPromise = this.#discover(this.#validatedUrl(this.#options.directoryUrl, "ACME directory URL"));
    const directory = await directoryPromise;
    let response: Response;
    try {
      response = await this.#fetch(directory.newNonce, { method: "HEAD" });
    } catch {
      throw new AcmeError("client", "ACME nonce request failed");
    }
    if (response.status === 405) {
      try {
        response = await this.#fetch(directory.newNonce);
      } catch {
        throw new AcmeError("client", "ACME nonce request failed");
      }
    }
    const nonce = response.headers.get("replay-nonce");
    if (!response.ok || nonce === null || nonce.length === 0) {
      throw new AcmeError("client", "ACME server did not return a nonce");
    }
    return nonce;
  }

  #pollInterval(): number {
    const value = this.#options.pollIntervalMs ?? POLL_INTERVAL_MS;
    return Number.isFinite(value) && value >= 0 ? value : POLL_INTERVAL_MS;
  }

  #pollTimeout(): number {
    const value = this.#options.pollTimeoutMs ?? POLL_TIMEOUT_MS;
    return Number.isFinite(value) && value > 0 ? value : POLL_TIMEOUT_MS;
  }
}

function sleep(milliseconds: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}

function publicJwkFor(privateKey: KeyObject): Record<string, unknown> {
  const publicKey = createPublicKey(privateKey);
  return publicKey.export({ format: "jwk" }) as Record<string, unknown>;
}

function jwkThumbprint(jwk: Record<string, unknown>): string {
  const canonical = JSON.stringify({
    crv: jwk.crv,
    kty: jwk.kty,
    x: jwk.x,
    y: jwk.y,
  });
  return createHash("sha256").update(canonical, "utf8").digest("base64url");
}

function createCsr(
  domains: readonly string[],
  privateKey: KeyObject,
): string {
  const publicKey = createPublicKey(privateKey);
  const spki = publicKey.export({ format: "der", type: "spki" }) as Buffer;
  const subject = derSequence(
    derSet(
      derSequence(
        derOid([0x55, 0x04, 0x03]),
        derUtf8String(domains[0] ?? ""),
      ),
    ),
  );
  const generalNames = derSequence(
    ...domains.map((domain) => derTag(0x82, Buffer.from(domain, "ascii"))),
  );
  const extension = derSequence(
    derOid([0x55, 0x1d, 0x11]),
    derOctetString(generalNames),
  );
  const attribute = derSequence(
    derOid([0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x0e]),
    derSet(extension),
  );
  const info = derSequence(
    derInteger(0),
    subject,
    spki,
    derTag(0xa0, attribute),
  );
  const signatureAlgorithm = derSequence(
    derOid([0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
  );
  const signature = signPayload("sha256", info, privateKey);
  const request = derSequence(
    info,
    signatureAlgorithm,
    derTag(0x03, Buffer.concat([Buffer.from([0]), signature])),
  );
  return request.toString("base64url");
}

function derLength(length: number): Buffer {
  if (length < 0x80) {
    return Buffer.from([length]);
  }
  const bytes: number[] = [];
  let remaining = length;
  while (remaining > 0) {
    bytes.unshift(remaining & 0xff);
    remaining >>= 8;
  }
  return Buffer.from([0x80 | bytes.length, ...bytes]);
}

function derTag(tag: number, ...parts: Buffer[]): Buffer {
  const content = Buffer.concat(parts);
  return Buffer.concat([Buffer.from([tag]), derLength(content.length), content]);
}

function derSequence(...parts: Buffer[]): Buffer {
  return derTag(0x30, ...parts);
}

function derSet(...parts: Buffer[]): Buffer {
  return derTag(0x31, ...parts);
}

function derOid(bytes: readonly number[]): Buffer {
  return derTag(0x06, Buffer.from(bytes));
}

function derInteger(value: number): Buffer {
  const bytes: number[] = [];
  let remaining = value;
  do {
    bytes.unshift(remaining & 0xff);
    remaining >>= 8;
  } while (remaining > 0);
  if ((bytes[0] & 0x80) !== 0) {
    bytes.unshift(0);
  }
  return derTag(0x02, Buffer.from(bytes));
}

function derUtf8String(value: string): Buffer {
  return derTag(0x0c, Buffer.from(value, "utf8"));
}

function derOctetString(value: Buffer): Buffer {
  return derTag(0x04, value);
}
