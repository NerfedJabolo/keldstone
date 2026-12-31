# 0055. B2B authentication hardening and reliable outbound webhooks

- Status: Accepted
- Date: 2026-12-28

## Decisions

- Add `keldstone-auth-totp` as an opt-in companion: RFC 6238 TOTP (SHA1/SHA256/
  SHA512, skew window, replay counter), AES-256-GCM encrypted secrets supplied
  through `TotpCipher`, single-use hashed recovery codes, and an application-
  owned `TotpStore` with in-memory and optional SQLx implementations. No
  plaintext secret or recovery code is persisted by the provided stores.
- Add per-account login lockout to `keldstone-auth-session` through a separate
  `LoginLockoutStore` trait and configurable `LoginThrottleConfig`; the
  `keldstone-auth-sqlx` `lockout` feature provides fixed-table SQL storage.
  Locked and unknown accounts receive the same 429 and `Retry-After`.
- Add opt-in step-up markers stored in the server-side session with a TTL and
  a route guard. `POST /auth/step-up` supports password re-authentication when
  available; apps with passwordless flows can mark step-up after their own
  re-authentication. Markers are cleared by new sign-ins.
- Add `keldstone-webhooks` for reliable outbound customer webhooks: endpoint and
  secret management with rotation/revocation, jobs-backed delivery attempts,
  timestamped signing (including previous-secret dual signing), bounded
  response handling, SSRF policy enforcement, dead-lettering, and auto-disable.
  Stores include bounded in-memory and optional SQLx implementations.
- Customer webhook endpoint URLs must use HTTPS unless the destination is
  loopback; plaintext public HTTP requires the explicit
  `WebhookDispatcher::allow_insecure_http` opt-in. The delivery client never
  follows redirects, and the scheme rule is enforced on endpoint create/update,
  redelivery, and immediately before a stored endpoint is sent.
- Route simple `keldstone-notify` webhooks and Slack through the shared
  `keldstone-http-client` transport; callers can inject a preconfigured client
  (including SSRF/circuit policy), and timestamped signing is opt-in.

## Boundaries

Lockout writes are last-write-wins and per-account; pair with IP/edge rate
limiting. Delivery is at-least-once. Webhook admin/redelivery APIs,
secret-at-rest encryption for webhook stores, and DNS pinning were added after
this ADR; webhook SQLx runtime coverage beyond SQLite remains a follow-up.
