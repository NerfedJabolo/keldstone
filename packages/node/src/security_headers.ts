import {
  validateResponseHeaders,
  withResponseHeaders,
  type ResponseHeaders,
  type RouteResponse,
} from "./response.js";

const DEFAULT_CSP =
  "default-src 'none'; frame-ancestors 'none'; base-uri 'self'";
const DEFAULT_HSTS = "max-age=31536000; includeSubDomains";
const DEFAULT_FRAME_OPTIONS = "DENY";
const DEFAULT_REFERRER_POLICY = "no-referrer";
const DEFAULT_PERMISSIONS_POLICY =
  "camera=(), microphone=(), geolocation=()";
const DEFAULT_COOP = "same-origin";

/** Security response-header policy. */
export interface SecurityHeadersOptions {
  /** Replace the default CSP, or `false` to disable it. */
  contentSecurityPolicy?: string | false;
  /** Replace the default HSTS value, or `false` to disable it on HTTPS. */
  strictTransportSecurity?: string | false;
  /** Replace `X-Frame-Options`. */
  frameOptions?: string;
  /** Replace `Referrer-Policy`. */
  referrerPolicy?: string;
  /** Replace `Permissions-Policy`. */
  permissionsPolicy?: string;
  /** Replace `Cross-Origin-Opener-Policy`. */
  crossOriginOpenerPolicy?: string;
  /** Additional headers, applied after the defaults. */
  headers?: ResponseHeaders;
}

/** Server option enabling the default policy with `true`. */
export type SecurityHeadersSetting = boolean | SecurityHeadersOptions;

export interface ResolvedSecurityHeadersOptions {
  contentSecurityPolicy?: string;
  strictTransportSecurity?: string;
  frameOptions: string;
  referrerPolicy: string;
  permissionsPolicy: string;
  crossOriginOpenerPolicy: string;
  extraHeaders?: ResponseHeaders;
}

function checkValue(name: string, value: string): string {
  validateResponseHeaders({ [name]: value });
  return value;
}

/** Normalize and validate a security-headers setting. */
export function resolveSecurityHeadersOptions(
  input: SecurityHeadersSetting,
): ResolvedSecurityHeadersOptions {
  if (input === true) {
    return {
      contentSecurityPolicy: DEFAULT_CSP,
      strictTransportSecurity: DEFAULT_HSTS,
      frameOptions: DEFAULT_FRAME_OPTIONS,
      referrerPolicy: DEFAULT_REFERRER_POLICY,
      permissionsPolicy: DEFAULT_PERMISSIONS_POLICY,
      crossOriginOpenerPolicy: DEFAULT_COOP,
    };
  }
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("securityHeaders must be a boolean or object");
  }
  const contentSecurityPolicy =
    input.contentSecurityPolicy === undefined
      ? DEFAULT_CSP
      : input.contentSecurityPolicy === false
        ? undefined
        : checkValue(
            "content-security-policy",
            input.contentSecurityPolicy,
          );
  const strictTransportSecurity =
    input.strictTransportSecurity === undefined
      ? DEFAULT_HSTS
      : input.strictTransportSecurity === false
        ? undefined
        : checkValue(
            "strict-transport-security",
            input.strictTransportSecurity,
          );
  let extraHeaders: ResponseHeaders | undefined;
  if (input.headers !== undefined) {
    validateResponseHeaders(input.headers);
    extraHeaders = { ...input.headers };
  }
  return {
    contentSecurityPolicy,
    strictTransportSecurity,
    frameOptions: checkValue(
      "x-frame-options",
      input.frameOptions ?? DEFAULT_FRAME_OPTIONS,
    ),
    referrerPolicy: checkValue(
      "referrer-policy",
      input.referrerPolicy ?? DEFAULT_REFERRER_POLICY,
    ),
    permissionsPolicy: checkValue(
      "permissions-policy",
      input.permissionsPolicy ?? DEFAULT_PERMISSIONS_POLICY,
    ),
    crossOriginOpenerPolicy: checkValue(
      "cross-origin-opener-policy",
      input.crossOriginOpenerPolicy ?? DEFAULT_COOP,
    ),
    extraHeaders,
  };
}

/** Add the configured security headers to a final response. */
export function applySecurityHeaders(
  response: RouteResponse,
  options: ResolvedSecurityHeadersOptions,
  isHttps: boolean,
): RouteResponse {
  const headers: ResponseHeaders = {
    "x-content-type-options": "nosniff",
    "x-frame-options": options.frameOptions,
    "referrer-policy": options.referrerPolicy,
    "permissions-policy": options.permissionsPolicy,
    "cross-origin-opener-policy": options.crossOriginOpenerPolicy,
  };
  if (options.contentSecurityPolicy !== undefined) {
    headers["content-security-policy"] = options.contentSecurityPolicy;
  }
  if (isHttps && options.strictTransportSecurity !== undefined) {
    headers["strict-transport-security"] =
      options.strictTransportSecurity;
  }
  let result = withResponseHeaders(response, headers);
  if (options.extraHeaders !== undefined) {
    result = withResponseHeaders(result, options.extraHeaders);
  }
  return result;
}
