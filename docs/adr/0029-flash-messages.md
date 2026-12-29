# ADR 0029: Flash messages

- Status: Accepted
- Date: 2026-12-26
- Scope: One-shot session-backed flash messages
- Related: [ADR 0028](0028-sqlx-session-store.md)

## Context

Keldstone sessions carry arbitrary JSON and CSRF state, but applications had no
reusable way to show a message on the next request after a redirect. The
framework already owns session lifecycle, lazy dirty tracking, and bounded
request middleware, so flash belongs there rather than in every application.

## Decisions

- Add the opt-in `flash` feature, implying `sessions`, and include it in
  `batteries`.
- `Flash` is request middleware; `FlashMessages` is the request-scoped
  extension. `Sessions` must be registered outside `Flash`; a missing session
  returns a 500 Problem Details response instead of silently dropping messages.
- Messages are strings. Incoming messages are read and removed from the
  reserved session key `__keldstone_flash` before the handler runs; messages
  pushed during the pipeline are written back after the pipeline completes.
  Thus removals and new messages are saved through the existing lazy session
  dirty tracking.
- Add `Flash::max_messages` and `Flash::max_message_bytes` (defaults 8 and
  4096 per direction). Outgoing pushes that exceed the bounds return
  `FlashError`; oversized or excess incoming values are dropped on exposure.
- Do not add message categories/levels or a separate cookie; applications can
  encode richer payloads in strings or use session values directly.
- If the handler destroys the session, outgoing flash messages are not written.

## Consequences

- Redirect-after-post pages can display one-shot status messages without
  custom session plumbing.
- Flash requires correct middleware ordering and remains bounded even when a
  session contains malformed or oversized data.
- Message naming/categories remain a future extension if applications need
  structured flash payloads.
