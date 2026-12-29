# ADR 0023: Private cookies

- Status: Accepted
- Date: 2026-12-26
- Scope: Confidential cookie helpers
- Related: [ADR 0022](0022-typed-multipart-file-fields.md)

## Context

Keldstone had plain and signed cookies, but no encrypted cookie helper. Applications
that keep sensitive values in cookies needed either server-side sessions or an
external encryption layer. The maintained `cookie` crate already implements
authenticated encrypted cookies (`private`) on top of AES-256-GCM, so the
framework should expose that vetted implementation rather than add crypto code.

## Decisions

- Add the opt-in `private-cookies` feature, which implies `cookies` and enables
  `cookie/private`; include it in `batteries`.
- Configure encryption separately from signing through
  `CookieManager::with_private_key` and
  `CookieManager::with_previous_private_key`.
- Add `CookieJar::get_private` and `CookieJar::add_private`, with a
  `PrivateKeyMissing` error when no encryption key is configured.
- Verification tries the current key first and then previous keys. A cookie
  verified with a previous key is re-encrypted with the current key and emitted
  as a pending `Set-Cookie` change, matching session key rotation.
- Encryption and signing keys remain independent builder inputs.

## Consequences

- Sensitive client-side cookies use authenticated encryption without new
  hand-written cryptography.
- Plain and signed cookie behavior is unchanged, and the feature is opt-in.
- Private cookie values are still application-controlled; cookie size limits and
  sensitive-value policies remain application concerns.
