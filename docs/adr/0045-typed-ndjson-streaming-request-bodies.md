# ADR 0045: Typed NDJSON streaming request bodies

- Status: Accepted
- Scope: Typed streaming request extraction, contracts, OpenAPI, and generated
  TypeScript clients

## Decisions

1. Add the opt-in `streaming-input` core feature. Runtime streaming still
   requires the existing `ServerConfig::with_streaming_request_bodies` opt-in;
   otherwise a typed streaming route returns a 500 Problem Details without
   calling the handler.
2. Typed routes declare `.ndjson_body::<T>()` after `.input::<C>()`. `C` holds
   path/query/header/cookie fields and may not declare a buffered body or file
   fields. The handler receives `(Ctx<C, S>, NdjsonStream<T>)` through
   `StreamingHandler`; guards and typed layers run through the existing typed
   pipeline with a one-shot stream handle.
3. `NdjsonStream<T>` requires `Content-Type: application/x-ndjson`, parses
   newline-delimited JSON with bounded line buffers (default 1 MiB), handles
   chunk boundaries, CRLF, blank lines, and a final unterminated line, and
   reports 1-based line numbers. Dropping the stream cancels consumption;
   reading is pull-based for natural backpressure.
4. `StreamingBodyError` implements `IntoResponse`: malformed JSON and transport
   errors map to 400/415-class Problem Details, line/body limits to 413, and
   disabled server streaming to 500.
5. Manifest v5 includes `requestStream: { name, format: "ndjson", schema }`.
   v1–v4 omit streaming-input routes. OpenAPI represents the request as
   `application/x-ndjson` with an item schema and `x-keldstone-stream`.
6. Generated TypeScript v5 clients type the streaming field as
   `AsyncIterable<Item>`, send a `ReadableStream` body with `duplex: "half"`
   where required, and preserve abort signals. The shared runtime request
   builder supports streaming request bodies for JSON, SSE, NDJSON, and
   raw-byte responses.

## Out of scope

Other streaming input codecs (JSON sequence, SSE requests, MessagePack) are
future extensions; only NDJSON is required now.
