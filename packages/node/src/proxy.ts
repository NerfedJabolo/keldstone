import ipaddr from "ipaddr.js";

export type RequestScheme = "http" | "https";

type ParsedAddress = ReturnType<typeof ipaddr.parse>;

/** Trusted proxy configuration. */
export interface TrustedProxiesOptions {
  /** Exact proxy peer addresses. */
  addresses?: readonly string[];
  /** Proxy peer networks in CIDR notation. */
  cidrs?: readonly string[];
  /** Trust IPv4 and IPv6 loopback peers. */
  loopback?: boolean;
}

/** Server option; `true` trusts loopback proxies. */
export type TrustedProxiesSetting = boolean | TrustedProxiesOptions;

export interface ResolvedTrustedProxies {
  trusts(address: ParsedAddress): boolean;
  trustAddress(address: string): boolean;
}

interface ParsedIdentifier {
  kind: "ip" | "other";
  address?: ParsedAddress;
}

interface ForwardedResult {
  client?: string;
  scheme?: RequestScheme;
}

/** Request network information exposed on contexts. */
export interface RequestNetworkInfo {
  scheme: RequestScheme;
  clientIp?: string;
  peerIp?: string;
}

function parseAddress(value: string): ParsedAddress | undefined {
  try {
    return ipaddr.process(value);
  } catch {
    return undefined;
  }
}

function parsePort(value: string): boolean {
  if (!/^[0-9]{1,5}$/.test(value)) {
    return false;
  }
  const port = Number(value);
  return port >= 0 && port <= 65535;
}

function parseIdentifierIp(value: string): ParsedAddress | undefined {
  const direct = parseAddress(value);
  if (direct !== undefined) {
    return direct;
  }
  if (value.startsWith("[")) {
    const closing = value.indexOf("]");
    if (closing === -1) {
      return undefined;
    }
    const inside = value.slice(1, closing);
    const rest = value.slice(closing + 1);
    if (rest.length > 0) {
      if (!rest.startsWith(":") || !parsePort(rest.slice(1))) {
        return undefined;
      }
    }
    return parseAddress(inside);
  }
  const colon = value.lastIndexOf(":");
  if (colon > 0) {
    const left = value.slice(0, colon);
    const right = value.slice(colon + 1);
    if (parsePort(right) && ipaddr.isValid(left)) {
      try {
        const parsed = ipaddr.parse(left);
        if (parsed.kind() === "ipv4") {
          return parsed;
        }
      } catch {
        // fall through
      }
    }
  }
  return undefined;
}

function parseIdentifier(value: string): ParsedIdentifier | undefined {
  let text = value.trim();
  text = text.replace(/^["']+/, "").replace(/["']+$/, "");
  if (text === "unknown") {
    return { kind: "other" };
  }
  const address = parseIdentifierIp(text);
  if (address !== undefined) {
    return { kind: "ip", address };
  }
  if (text.startsWith("_")) {
    return { kind: "other" };
  }
  return undefined;
}

function parseProtocol(value: string): RequestScheme | undefined {
  const lower = value.toLowerCase();
  if (lower === "http") {
    return "http";
  }
  if (lower === "https") {
    return "https";
  }
  return undefined;
}

function parseForwarded(
  value: string,
  trusted: ResolvedTrustedProxies,
): ForwardedResult | undefined {
  const stanzas = value
    .split(",")
    .map((stanza) => stanza.trim())
    .filter((stanza) => stanza.length > 0);
  if (stanzas.length === 0) {
    return undefined;
  }
  const chain: ParsedAddress[] = [];
  let scheme: RequestScheme | undefined;
  for (const stanza of stanzas) {
    let forwardedFor: ParsedIdentifier | undefined;
    let protocol: RequestScheme | undefined;
    for (const rawPart of stanza.split(";")) {
      const part = rawPart.trim();
      if (part.length === 0) {
        continue;
      }
      const separator = part.indexOf("=");
      if (separator === -1) {
        return undefined;
      }
      const key = part.slice(0, separator).toLowerCase();
      const partValue = part.slice(separator + 1);
      if (key === "by") {
        if (parseIdentifier(partValue) === undefined) {
          return undefined;
        }
      } else if (key === "for") {
        const identifier = parseIdentifier(partValue);
        if (identifier === undefined) {
          return undefined;
        }
        forwardedFor = identifier;
      } else if (key === "proto") {
        const parsed = parseProtocol(partValue);
        if (parsed === undefined) {
          return undefined;
        }
        protocol = parsed;
      }
    }
    if (forwardedFor === undefined || forwardedFor.kind !== "ip") {
      return undefined;
    }
    chain.push(forwardedFor.address as ParsedAddress);
    if (scheme === undefined) {
      scheme = protocol;
    }
  }
  if (chain.length === 0) {
    return undefined;
  }
  return {
    client: clientFromChain(chain, trusted),
    scheme,
  };
}

function clientFromChain(
  chain: readonly ParsedAddress[],
  trusted: ResolvedTrustedProxies,
): string {
  for (let index = chain.length - 1; index >= 0; index -= 1) {
    if (!trusted.trusts(chain[index])) {
      return chain[index].toString();
    }
  }
  return chain[0].toString();
}

function rawHeaderValues(
  rawHeaders: readonly string[],
  name: string,
): string[] {
  const lower = name.toLowerCase();
  const values: string[] = [];
  for (let index = 0; index + 1 < rawHeaders.length; index += 2) {
    if (rawHeaders[index]?.toLowerCase() === lower) {
      values.push(rawHeaders[index + 1] ?? "");
    }
  }
  return values;
}

function clientFromXForwardedFor(
  values: readonly string[],
  trusted: ResolvedTrustedProxies,
): string | undefined {
  const chain: ParsedAddress[] = [];
  for (const value of values) {
    for (const rawPart of value.split(",")) {
      const part = rawPart.trim();
      if (part.length === 0) {
        continue;
      }
      const address = parseAddress(part);
      if (address === undefined) {
        return undefined;
      }
      chain.push(address);
    }
  }
  if (chain.length === 0) {
    return undefined;
  }
  return clientFromChain(chain, trusted);
}

function schemeFromXForwardedProto(
  values: readonly string[],
): RequestScheme | undefined {
  const first = values[0];
  if (first === undefined) {
    return undefined;
  }
  const token = first.split(",")[0]?.trim();
  return token === undefined ? undefined : parseProtocol(token);
}

/** Normalize and validate trusted-proxy configuration. */
export function resolveTrustedProxies(
  input: TrustedProxiesSetting,
): ResolvedTrustedProxies {
  if (typeof input === "boolean") {
    if (!input) {
      throw new TypeError("trustedProxies must be enabled with true or an object");
    }
  } else if (
    typeof input !== "object" ||
    input === null ||
    Array.isArray(input)
  ) {
    throw new TypeError("trustedProxies must be a boolean or object");
  }
  if (input === true) {
    input = { loopback: true };
  }
  const options = input as TrustedProxiesOptions;
  if (
    options.addresses !== undefined &&
    !Array.isArray(options.addresses)
  ) {
    throw new TypeError("trustedProxies.addresses must be an array");
  }
  if (options.cidrs !== undefined && !Array.isArray(options.cidrs)) {
    throw new TypeError("trustedProxies.cidrs must be an array");
  }
  if (
    options.loopback !== undefined &&
    typeof options.loopback !== "boolean"
  ) {
    throw new TypeError("trustedProxies.loopback must be a boolean");
  }
  const addresses = new Set<string>();
  const addAddress = (value: unknown) => {
    if (typeof value !== "string") {
      throw new TypeError("trusted proxy addresses must be strings");
    }
    const parsed = parseAddress(value);
    if (parsed === undefined) {
      throw new TypeError(`invalid trusted proxy address ${JSON.stringify(value)}`);
    }
    addresses.add(parsed.toString());
  };
  if (options.loopback === true) {
    addAddress("127.0.0.1");
    addAddress("::1");
  }
  for (const address of options.addresses ?? []) {
    addAddress(address);
  }
  const networks: [ParsedAddress, number][] = [];
  for (const cidr of options.cidrs ?? []) {
    if (typeof cidr !== "string") {
      throw new TypeError("trusted proxy CIDRs must be strings");
    }
    try {
      networks.push(ipaddr.parseCIDR(cidr));
    } catch {
      throw new TypeError(`invalid trusted proxy CIDR ${JSON.stringify(cidr)}`);
    }
  }
  return {
    trusts(address) {
      if (addresses.has(address.toString())) {
        return true;
      }
      return networks.some(
        ([network, bits]) =>
          address.kind() === network.kind() && address.match(network, bits),
      );
    },
    trustAddress(address) {
      const parsed = parseAddress(address);
      return parsed !== undefined && this.trusts(parsed);
    },
  };
}

/** Resolve the effective scheme and client/peer addresses for a request. */
export function resolveRequestNetwork(
  rawHeaders: readonly string[],
  peerRemoteAddress: string | undefined,
  directScheme: RequestScheme,
  trusted: ResolvedTrustedProxies | undefined,
): RequestNetworkInfo {
  const peer = peerRemoteAddress === undefined
    ? undefined
    : parseAddress(peerRemoteAddress);
  const peerIp = peer?.toString() ?? peerRemoteAddress;
  let clientIp = peerIp;
  let scheme = directScheme;
  if (trusted === undefined || peer === undefined || !trusted.trusts(peer)) {
    return { scheme, clientIp, peerIp };
  }
  const forwarded = rawHeaderValues(rawHeaders, "forwarded");
  if (forwarded.length > 0) {
    const parsed = parseForwarded(forwarded.join(", "), trusted);
    if (parsed !== undefined) {
      if (parsed.client !== undefined) {
        clientIp = parsed.client;
      }
      if (parsed.scheme !== undefined) {
        scheme = parsed.scheme;
      }
    }
    return { scheme, clientIp, peerIp };
  }
  const xff = rawHeaderValues(rawHeaders, "x-forwarded-for");
  if (xff.length > 0) {
    const client = clientFromXForwardedFor(xff, trusted);
    if (client !== undefined) {
      clientIp = client;
    }
  }
  const xfp = rawHeaderValues(rawHeaders, "x-forwarded-proto");
  if (xfp.length > 0) {
    const forwardedScheme = schemeFromXForwardedProto(xfp);
    if (forwardedScheme !== undefined) {
      scheme = forwardedScheme;
    }
  }
  return { scheme, clientIp, peerIp };
}
