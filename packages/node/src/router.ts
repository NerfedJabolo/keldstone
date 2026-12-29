/** One parsed route pattern segment. */
type Segment =
  | { kind: "static"; value: string }
  | { kind: "param"; name: string }
  | { kind: "catch-all"; name: string };

/** A parsed Keldstone route pattern. */
export interface ParsedPattern {
  segments: Segment[];
  params: string[];
}

/** A route-pattern validation failure. */
export class RoutePatternError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "RoutePatternError";
  }
}

function paramName(name: string): string | undefined {
  if (name.length === 0) {
    return undefined;
  }
  const first = name.charCodeAt(0);
  if (
    !(
      (first >= 0x41 && first <= 0x5a) ||
      (first >= 0x61 && first <= 0x7a) ||
      first === 0x5f
    )
  ) {
    return undefined;
  }
  for (let index = 1; index < name.length; index += 1) {
    const code = name.charCodeAt(index);
    if (
      !(
        (code >= 0x41 && code <= 0x5a) ||
        (code >= 0x61 && code <= 0x7a) ||
        (code >= 0x30 && code <= 0x39) ||
        code === 0x5f
      )
    ) {
      return undefined;
    }
  }
  return name;
}

/** Parse a Keldstone route pattern using the Rust framework's rules. */
export function parsePattern(pattern: string): ParsedPattern {
  if (!pattern.startsWith("/")) {
    throw new RoutePatternError("route pattern must start with '/'");
  }
  for (let index = 0; index < pattern.length; index += 1) {
    const code = pattern.charCodeAt(index);
    if (code > 0x7f) {
      throw new RoutePatternError("route pattern must be ASCII");
    }
    if (code <= 0x20 || code === 0x7f || code === 0x3f || code === 0x23) {
      throw new RoutePatternError(
        `invalid character ${JSON.stringify(pattern[index])} in route pattern`,
      );
    }
  }
  if (pattern === "/") {
    return { segments: [], params: [] };
  }

  const rawSegments = pattern.slice(1).split("/");
  const segments: Segment[] = [];
  const params: string[] = [];
  rawSegments.forEach((segment, index) => {
    if (segment.startsWith("{") && segment.endsWith("}")) {
      const inner = segment.slice(1, -1);
      if (inner.startsWith("*")) {
        const name = paramName(inner.slice(1));
        if (name === undefined) {
          throw new RoutePatternError(
            `invalid path parameter name ${JSON.stringify(inner.slice(1))}`,
          );
        }
        if (index + 1 !== rawSegments.length) {
          throw new RoutePatternError(
            "a catch-all parameter must be the last segment",
          );
        }
        if (params.includes(name)) {
          throw new RoutePatternError(
            `duplicate path parameter ${JSON.stringify(name)}`,
          );
        }
        params.push(name);
        segments.push({ kind: "catch-all", name });
        return;
      }
      const name = paramName(inner);
      if (name === undefined) {
        throw new RoutePatternError(
          `invalid path parameter name ${JSON.stringify(inner)}`,
        );
      }
      if (params.includes(name)) {
        throw new RoutePatternError(
          `duplicate path parameter ${JSON.stringify(name)}`,
        );
      }
      params.push(name);
      segments.push({ kind: "param", name });
      return;
    }
    if (segment.includes("{") || segment.includes("}")) {
      throw new RoutePatternError(
        `invalid route segment ${JSON.stringify(segment)}`,
      );
    }
    segments.push({ kind: "static", value: segment });
  });

  return { segments, params };
}

/** A route conflict failure. */
export class RouteConflictError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "RouteConflictError";
  }
}

interface TrieNode<T> {
  staticChildren: Map<string, TrieNode<T>>;
  paramChild?: TrieNode<T>;
  catchAllChild?: TrieNode<T>;
  methods: Map<string, T>;
}

function emptyNode<T>(): TrieNode<T> {
  return { staticChildren: new Map(), methods: new Map() };
}

/** The result of matching a method and route path. */
export type RouteMatch<T> =
  | { kind: "found"; endpoint: T; captures: string[] }
  | { kind: "options"; allowed: string[] }
  | { kind: "method-not-allowed"; allowed: string[] }
  | { kind: "not-found" };

/** Add implicit HEAD and OPTIONS and sort like the Rust router. */
export function expandAllowedMethods(methods: Iterable<string>): string[] {
  const allowed = new Set(methods);
  if (allowed.has("GET")) {
    allowed.add("HEAD");
  }
  allowed.add("OPTIONS");
  return [...allowed].sort();
}

/** A path-with-method router with the Rust router's matching semantics. */
export class Router<T> {
  readonly #root = emptyNode<T>();

  /** Insert one parsed pattern. */
  insert(method: string, pattern: ParsedPattern, value: T): void {
    let node = this.#root;
    for (const segment of pattern.segments) {
      if (segment.kind === "static") {
        let child = node.staticChildren.get(segment.value);
        if (child === undefined) {
          child = emptyNode<T>();
          node.staticChildren.set(segment.value, child);
        }
        node = child;
      } else if (segment.kind === "param") {
        if (node.paramChild === undefined) {
          node.paramChild = emptyNode<T>();
        }
        node = node.paramChild;
      } else {
        if (node.catchAllChild === undefined) {
          node.catchAllChild = emptyNode<T>();
        }
        node = node.catchAllChild;
      }
    }
    if (node.methods.has(method)) {
      throw new RouteConflictError(
        `a route for ${method} is already registered at this path`,
      );
    }
    node.methods.set(method, value);
  }

  /** Match a method and raw path. */
  match(method: string, path: string): RouteMatch<T> {
    let rest: string | undefined;
    if (path === "/") {
      rest = undefined;
    } else if (path.length === 0 || !path.startsWith("/")) {
      return { kind: "not-found" };
    } else {
      rest = path.slice(1);
    }

    const captures: string[] = [];
    const node = this.#findPath(this.#root, rest, captures);
    if (node === undefined) {
      return { kind: "not-found" };
    }

    let endpoint = node.methods.get(method);
    if (endpoint === undefined && method === "HEAD") {
      endpoint = node.methods.get("GET");
    }
    if (endpoint !== undefined) {
      return { kind: "found", endpoint, captures };
    }
    const allowed = expandAllowedMethods(node.methods.keys());
    return method === "OPTIONS"
      ? { kind: "options", allowed }
      : { kind: "method-not-allowed", allowed };
  }

  #findPath(
    node: TrieNode<T>,
    rest: string | undefined,
    captures: string[],
  ): TrieNode<T> | undefined {
    if (rest === undefined) {
      return node.methods.size > 0 ? node : undefined;
    }
    const slash = rest.indexOf("/");
    const segment = slash === -1 ? rest : rest.slice(0, slash);
    const remaining = slash === -1 ? undefined : rest.slice(slash + 1);

    const staticChild = node.staticChildren.get(segment);
    if (staticChild !== undefined) {
      const found = this.#findPath(staticChild, remaining, captures);
      if (found !== undefined) {
        return found;
      }
    }

    if (segment.length > 0 && node.paramChild !== undefined) {
      captures.push(segment);
      const found = this.#findPath(node.paramChild, remaining, captures);
      if (found !== undefined) {
        return found;
      }
      captures.pop();
    }

    if (node.catchAllChild !== undefined) {
      captures.push(rest);
      if (node.catchAllChild.methods.size > 0) {
        return node.catchAllChild;
      }
      captures.pop();
    }

    return undefined;
  }
}
