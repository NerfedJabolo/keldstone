# ADR 0044: Typed WebSocket routes and manifest v5

- Status: Accepted
- Scope: Typed WebSocket server routes, contracts, OpenAPI metadata, and
  generated TypeScript clients

## Decisions

1. Typed WebSocket routes use the existing `websocket` feature and a dedicated
   builder:
   `app.websocket(path).input::<C>().messages::<In, Out>().guard(...).handle(...)`.
   App/group middleware and typed guards run around the handshake before the
   upgrade. Handshake input contracts may not declare body or file fields.
2. The first message codec is JSON text via `serde_json`. `In` must be
   deserializable and `JsonSchema`; `Out` must be serializable and `JsonSchema`.
   Binary messages are rejected with close code 1003. Typed WebSocket sessions
   wrap `ManagedWebSocket`, handle ping/pong internally, expose typed
   `recv`/`send`/`close`, and surface transport, JSON, and unexpected-binary
   errors.
3. Each route registers logical GET and, when `websocket-http2` is enabled,
   implicit CONNECT for HTTP/2 extended CONNECT. It emits one route metadata
   entry and one WebSocket contract whose logical method is GET.
4. Manifest v5 adds `kind` (`http`/`websocket`) and optional `requestStream`
   and `websocket` contract metadata. v1–v4 manifests remain unchanged and omit
   WebSocket routes; v5 is required for WebSocket contracts.
5. OpenAPI exposes WebSocket operations as handshake GET operations with an
   `x-keldstone-websocket` extension containing client/server message schemas
   and subprotocols. Typed HTTP/2 CONNECT is not a separate OpenAPI operation.
6. Generated TypeScript clients validate v5, emit client/server message types
   and `Promise<WebSocketConnection<ServerMessage, ClientMessage>>` methods,
   and expose a runtime WebSocket connection with JSON send, async message iteration, close
   information, and injectable WebSocket factories. Browser custom headers are
   unsupported without a custom factory; cookies remain browser-managed.

## Out of scope

Typed binary/custom codecs, typed `websocket-deflate` sessions, WebTransport,
and HTTP/3 WebSockets remain unsupported/deferred.
