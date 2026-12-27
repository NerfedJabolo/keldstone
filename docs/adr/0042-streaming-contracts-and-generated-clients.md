# ADR 0042: Streaming contract metadata and generated clients

- Status: Accepted (Wave E streaming scope complete)
- Date: 2026-12-27
- Scope: Wave E streaming contract/client slice

## Decisions

1. Streaming and SSE routes opt in explicitly through typed-route builders:
   `response_sse::<T>()` and `response_ndjson::<T>()` set the response kind,
   media type, status, item/event schema, and v4 manifest metadata. Ordinary
   JSON contracts are unchanged.
2. Manifest v4 adds `responseKind` (`json`, `sse`, `ndjson`) and `mediaType`
   to route records. Manifest v1–v3 keep their formats and omit non-JSON
   streaming routes, so existing generated clients remain compatible.
3. The generated client emits `AsyncIterable` methods for v4 streaming routes.
   SSE methods yield `SseEvent<T> { event?, id?, data }`; NDJSON methods yield
   typed items; raw byte routes yield `Uint8Array` chunks. Requests use the
   same path/query/header/cookie/validation behavior as JSON methods and
   propagate `AbortSignal`.
4. The runtime parses SSE event/id/data frames and NDJSON lines incrementally
   with bounded line buffering. No automatic retry/reconnect or fabricated
   resumption is added.
5. Typed WebSocket client generation and manifest v5 are covered by
   [ADR 0044](0044-typed-websocket-routes.md); WebSocket is an upgrade
   transport rather than a response body stream. OpenAPI stream metadata was
   added with the follow-up core changes; Node adapter manifest export remains
   on the separate Node parity track.

## Implementation

- Core builders `response_sse` / `response_ndjson`, `ResponseKind`,
  `ContractManifestV4`, `App::contract_manifest_v4[_json]`, v1–v3 filtering,
  `response_bytes`/byte-stream kind, and manifest v4 tests.
- Client manifest validation/generation and TS runtime `sse`/`ndjson`/`bytes`
  transports with generator/runtime tests (19 client tests passing).
- CLI `--manifest-v4` and starter export support.
