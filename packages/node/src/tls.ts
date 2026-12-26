import { createSecureContext, type SecureContext } from "node:tls";

/** One certificate chain and private key. */
export interface TlsCertificate {
  cert: string | Buffer;
  key: string | Buffer;
}

/** One exact or wildcard SNI certificate mapping. */
export interface SniCertificate extends TlsCertificate {
  /** Exact DNS name or single-label wildcard such as `*.example.com`. */
  name: string;
}

/** Options for the Node-native SNI callback helper. */
export interface SniCallbackOptions {
  /** Certificate used when no exact or wildcard entry matches. */
  defaultCertificate?: TlsCertificate;
  /** Exact or wildcard certificate mappings. */
  certificates?: readonly SniCertificate[];
}

function normalizeSniPattern(name: string): string {
  const normalized = name.trim().replace(/\.+$/, "").toLowerCase();
  if (normalized.length === 0) {
    throw new TypeError("SNI certificate name must not be empty");
  }
  if (normalized.startsWith("*.")) {
    const suffix = normalized.slice(2);
    if (suffix.length === 0 || suffix.includes("*")) {
      throw new TypeError(`invalid SNI wildcard ${JSON.stringify(name)}`);
    }
  } else if (normalized.includes("*")) {
    throw new TypeError(`invalid SNI wildcard ${JSON.stringify(name)}`);
  }
  return normalized;
}

function contextFor(certificate: TlsCertificate): SecureContext {
  if (
    typeof certificate !== "object" ||
    certificate === null ||
    (typeof certificate.cert !== "string" &&
      !Buffer.isBuffer(certificate.cert)) ||
    (typeof certificate.key !== "string" && !Buffer.isBuffer(certificate.key))
  ) {
    throw new TypeError("TLS certificate requires cert and key PEM values");
  }
  return createSecureContext({
    cert: certificate.cert,
    key: certificate.key,
  });
}

/**
 * Build a Node `https`/secure-HTTP/2 `SNICallback` from exact and wildcard
 * certificate mappings. Exact names win, then the longest single-label
 * wildcard, then the optional default certificate.
 */
export function createSniCallback(
  options: SniCallbackOptions,
): (servername: string, callback: (error: Error | null, context?: SecureContext) => void) => void {
  if (
    typeof options !== "object" ||
    options === null ||
    Array.isArray(options)
  ) {
    throw new TypeError("SNI callback options must be an object");
  }
  if (
    options.certificates !== undefined &&
    !Array.isArray(options.certificates)
  ) {
    throw new TypeError("SNI certificates must be an array");
  }
  const defaultContext =
    options.defaultCertificate === undefined
      ? undefined
      : contextFor(options.defaultCertificate);
  const exact = new Map<string, SecureContext>();
  const wildcard = new Map<string, SecureContext>();
  for (const entry of options.certificates ?? []) {
    if (
      typeof entry !== "object" ||
      entry === null ||
      typeof entry.name !== "string"
    ) {
      throw new TypeError("SNI certificate entry requires a name");
    }
    const name = normalizeSniPattern(entry.name);
    const context = contextFor(entry);
    if (name.startsWith("*.")) {
      wildcard.set(name.slice(2), context);
    } else {
      exact.set(name, context);
    }
  }
  const wildcardEntries = [...wildcard.entries()].sort(
    (left, right) => right[0].length - left[0].length,
  );
  return (servername, callback) => {
    const name = servername.trim().replace(/\.+$/, "").toLowerCase();
    const exactMatch = exact.get(name);
    if (exactMatch !== undefined) {
      callback(null, exactMatch);
      return;
    }
    for (const [suffix, context] of wildcardEntries) {
      if (!name.endsWith(suffix)) {
        continue;
      }
      const prefixWithDot = name.slice(0, name.length - suffix.length);
      if (!prefixWithDot.endsWith(".")) {
        continue;
      }
      const prefix = prefixWithDot.slice(0, -1);
      if (prefix.length > 0 && !prefix.includes(".")) {
        callback(null, context);
        return;
      }
    }
    if (defaultContext !== undefined) {
      callback(null, defaultContext);
      return;
    }
    callback(new Error(`no TLS certificate configured for ${servername}`));
  };
}
