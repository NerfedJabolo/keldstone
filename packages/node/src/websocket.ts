import type { IncomingMessage } from "node:http";
import type { Duplex } from "node:stream";

import { WebSocket, WebSocketServer } from "ws";

import type { AuthExtractor, Principal } from "./auth.js";
import type { CancellationToken } from "./cancellation.js";
import type { CookieJar } from "./cookies.js";
import type { FlashMessages } from "./flash.js";
import type { Accepted } from "./negotiation.js";
import type { Session } from "./sessions.js";
import type {
  IncomingHeaders,
  Middleware,
  RawCookies,
  RawParams,
  RawQuery,
  RequestLocals,
} from "./types.js";
import type { RequestScheme } from "./proxy.js";

/** WebSocket handler options. */
export interface WebSocketOptions {
  /** Preferred subprotocols in server preference order. */
  protocols?: readonly string[];
  /** Negotiate RFC 7692 permessage-deflate. Defaults to false. */
  perMessageDeflate?: boolean;
  /** Maximum decompressed message size. Defaults to 16 MiB. */
  maxPayloadBytes?: number;
  /** Close the socket when no frame arrives within this interval. */
  idleTimeoutMs?: number;
  /** Send periodic pings to keep the connection active. */
  heartbeatIntervalMs?: number;
  /** Route-level HTTP middleware run before the upgrade handshake. */
  middleware?: readonly Middleware[];
}

export interface ResolvedWebSocketOptions {
  protocols: readonly string[];
  perMessageDeflate: boolean;
  maxPayloadBytes: number;
  idleTimeoutMs?: number;
  heartbeatIntervalMs?: number;
}

/** Context available to a WebSocket handler. */
export interface WebSocketContext {
  readonly method: string;
  readonly path: string;
  readonly params: RawParams;
  readonly query: RawQuery;
  readonly rawQuery?: string;
  readonly headers: IncomingHeaders;
  readonly cookies: RawCookies;
  readonly accepted: Accepted;
  readonly locals: RequestLocals;
  readonly requestId?: string;
  readonly clientIp?: string;
  readonly peerIp?: string;
  readonly scheme: RequestScheme;
  readonly signal: AbortSignal;
  readonly session?: Session;
  readonly cookieJar?: CookieJar;
  readonly csrfToken?: string;
  readonly flash?: FlashMessages;
  readonly auth: AuthExtractor;
  readonly principal?: Principal;
  readonly cancellation?: CancellationToken;
}

export type WebSocketHandler = (
  socket: WebSocket,
  context: WebSocketContext,
) => void | Promise<void>;

export interface WebSocketEndpoint {
  accept(
    request: IncomingMessage,
    socket: Duplex,
    head: Buffer,
    context: WebSocketContext,
    onError: (error: unknown) => void,
    extraHeaders?: Record<string, string | string[]>,
  ): void;
  closeAll(): void;
}

const DEFAULT_MAX_PAYLOAD = 16 * 1024 * 1024;

function positiveInteger(
  value: number | undefined,
  fallback: number,
  name: string,
): number {
  if (value === undefined) {
    return fallback;
  }
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new RangeError(`${name} must be a positive safe integer`);
  }
  return value;
}

/** Normalize and validate WebSocket route options. */
export function resolveWebSocketOptions(
  input: WebSocketOptions | undefined,
): ResolvedWebSocketOptions {
  if (input === undefined) {
    return {
      protocols: [],
      perMessageDeflate: false,
      maxPayloadBytes: DEFAULT_MAX_PAYLOAD,
    };
  }
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("websocket options must be an object");
  }
  let protocols: string[] = [];
  if (input.protocols !== undefined) {
    if (!Array.isArray(input.protocols)) {
      throw new TypeError("websocket protocols must be an array");
    }
    protocols = [];
    for (const protocol of input.protocols) {
      if (typeof protocol !== "string" || protocol.length === 0) {
        throw new TypeError("websocket protocols must be non-empty strings");
      }
      if (!protocols.includes(protocol)) {
        protocols.push(protocol);
      }
    }
  }
  if (
    input.perMessageDeflate !== undefined &&
    typeof input.perMessageDeflate !== "boolean"
  ) {
    throw new TypeError("websocket perMessageDeflate must be a boolean");
  }
  const idleTimeoutMs =
    input.idleTimeoutMs === undefined
      ? undefined
      : positiveInteger(input.idleTimeoutMs, 0, "websocket idleTimeoutMs");
  const heartbeatIntervalMs =
    input.heartbeatIntervalMs === undefined
      ? undefined
      : positiveInteger(
          input.heartbeatIntervalMs,
          0,
          "websocket heartbeatIntervalMs",
        );
  return {
    protocols,
    perMessageDeflate: input.perMessageDeflate ?? false,
    maxPayloadBytes: positiveInteger(
      input.maxPayloadBytes,
      DEFAULT_MAX_PAYLOAD,
      "websocket maxPayloadBytes",
    ),
    idleTimeoutMs,
    heartbeatIntervalMs,
  };
}

/** Create one endpoint for a WebSocket route. */
export function createWebSocketEndpoint(
  handler: WebSocketHandler,
  options: ResolvedWebSocketOptions,
): WebSocketEndpoint {
  const server = new WebSocketServer({
    noServer: true,
    clientTracking: true,
    perMessageDeflate: options.perMessageDeflate,
    maxPayload: options.maxPayloadBytes,
    handleProtocols(protocols: Set<string>) {
      for (const protocol of options.protocols) {
        if (protocols.has(protocol)) {
          return protocol;
        }
      }
      return false;
    },
  });

  const pendingHeaders = new WeakMap<IncomingMessage, string[]>();
  const forbidden = new Set([
    "connection",
    "upgrade",
    "sec-websocket-accept",
    "sec-websocket-protocol",
    "sec-websocket-extensions",
    "sec-websocket-key",
    "sec-websocket-version",
    "content-length",
    "transfer-encoding",
    "trailer",
    "te",
  ]);
  server.on("headers", (headers: string[], request: IncomingMessage) => {
    const extra = pendingHeaders.get(request);
    if (extra === undefined) {
      return;
    }
    pendingHeaders.delete(request);
    headers.push(...extra);
  });

  return {
    accept(request, socket, head, context, onError, extraHeaders) {
      if (extraHeaders !== undefined) {
        const lines: string[] = [];
        for (const [name, raw] of Object.entries(extraHeaders)) {
          if (forbidden.has(name.toLowerCase())) {
            continue;
          }
          const values = Array.isArray(raw) ? raw : [raw];
          for (const value of values) {
            lines.push(`${name}: ${value}`);
          }
        }
        if (lines.length > 0) {
          pendingHeaders.set(request, lines);
        }
      }
      server.handleUpgrade(request, socket, head, (ws) => {
        let idleTimer: ReturnType<typeof setTimeout> | undefined;
        let heartbeatTimer: ReturnType<typeof setInterval> | undefined;
        let lastActivity = Date.now();
        let lastHeartbeat = Date.now();

        const clearTimers = () => {
          if (idleTimer !== undefined) {
            clearTimeout(idleTimer);
            idleTimer = undefined;
          }
          if (heartbeatTimer !== undefined) {
            clearInterval(heartbeatTimer);
            heartbeatTimer = undefined;
          }
        };
        const armIdle = () => {
          if (idleTimer !== undefined) {
            clearTimeout(idleTimer);
          }
          if (options.idleTimeoutMs === undefined) {
            return;
          }
          idleTimer = setTimeout(() => {
            if (ws.readyState === WebSocket.OPEN) {
              ws.close(1001, "WebSocket idle timeout");
            }
          }, options.idleTimeoutMs);
          idleTimer.unref?.();
        };
        const touch = () => {
          lastActivity = Date.now();
          lastHeartbeat = lastActivity;
          armIdle();
        };

        ws.on("message", touch);
        ws.on("ping", touch);
        ws.on("pong", touch);
        ws.on("error", (error) => {
          onError(error);
        });
        ws.on("close", clearTimers);
        armIdle();
        if (options.heartbeatIntervalMs !== undefined) {
          const interval = options.heartbeatIntervalMs;
          heartbeatTimer = setInterval(() => {
            if (
              ws.readyState === WebSocket.OPEN &&
              Date.now() - lastHeartbeat >= interval
            ) {
              lastHeartbeat = Date.now();
              ws.ping();
            }
          }, interval);
          heartbeatTimer.unref?.();
        }

        try {
          const result = handler(ws, context);
          if (result !== undefined && typeof result.then === "function") {
            result.catch((error: unknown) => {
              onError(error);
              if (ws.readyState === WebSocket.OPEN) {
                ws.close(1011, "WebSocket handler failed");
              }
            });
          }
        } catch (error) {
          onError(error);
          if (ws.readyState === WebSocket.OPEN) {
            ws.close(1011, "WebSocket handler failed");
          }
        }
      });
    },
    closeAll() {
      for (const ws of server.clients) {
        ws.terminate();
      }
    },
  };
}

export { WebSocket };
