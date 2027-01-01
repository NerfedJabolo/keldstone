# keldstone-http-client

Optional outbound HTTP client for service-to-service calls.

```rust
use keldstone_http_client::HttpClient;

let client = HttpClient::builder()
    .base_url("https://api.example.com")?
    .timeout(std::time::Duration::from_secs(5))
    .build()?;
let response = client.get("/users").send().await?;
```

The client is buffered-first, bounds response bodies, retries only idempotent
requests, and avoids putting credentials or bodies in error messages.

## Features

- `rustls` (default): HTTPS through reqwest's rustls backend.
- `ssrf`: `UrlPolicy` validation, an injectable `DnsResolver`, connection-time
  address validation and pinning, and manual redirect handling with policy
  revalidation. The default system resolver uses the already-declared
  `tokio/net` feature.
- `fuzz`: internal fuzz-target entry points for URL parsing and policy
  decisions (implies `ssrf`); not for production use.
- `resilience`: per-origin, bounded circuit breaker.
- `tracing`: request spans.
- `otel`: trace-context propagation.

The SSRF work adds no new dependencies: it uses reqwest's built-in
`ClientBuilder::dns_resolver` hook.

### Provider egress policy

The `ssrf` feature also exposes `egress::NetworkPolicy`, `egress::EgressError`,
`egress::build_client`, and `egress::is_public_ip`. Provider flows in
`keldstone-auth-jwt`, `keldstone-auth-oauth`, and `keldstone-auth-sso` use this
stricter policy: HTTPS by default, public-address pinning, no redirects, no
proxies, no embedded credentials or fragments, and an explicit allowlist for
local development. The address-classification table is shared with
`UrlPolicy`, so auth provider fetches and ordinary outbound HTTP cannot drift
on special-purpose ranges.

## Headers, retries, and resilience

Client defaults are applied before per-request headers. A per-request header
with the same name (ASCII case-insensitive) replaces the default instead of
being appended, so a default `Authorization` plus `bearer_auth`, a default
`Content-Type` plus `json`, a default `Cookie`, and a default `x-request-id`
plus `request_id` each send one value. `request_id` replaces any
`x-request-id` supplied another way. The injected `traceparent`/`tracestate`
headers are only added when neither the client defaults nor the request already
set `traceparent`.

Retry attempts include reading the bounded response body. A reqwest timeout
during the body read returns `Timeout`; another transport failure during the
read returns `Transport`. Both are retried for idempotent requests (or a request
with `.idempotent(true)`) and count as circuit-breaker failures. A body that
exceeds `max_response_bytes` returns `BodyTooLarge` without a retry and also
counts as a breaker failure. Responding with a retryable HTTP status counts as
a breaker failure even when the body is not read.

With the `resilience` feature, `CircuitBreakerPolicy::new(threshold, reset)`
tracks failures per URL origin. `CircuitBreakerPolicy::max_origins(n)` bounds
the retained origins (default 4096). At the cap, expired entries are evicted
first, then the least recently seen closed state, then the least recently seen
open state.

## Outbound URL policy and DNS pinning

Enable `ssrf` and configure `UrlPolicy::public_only()` (or an explicit
allowlist) before requesting user-controlled URLs:

```rust
use std::sync::Arc;
use keldstone_http_client::{DnsResolver, HttpClient, UrlPolicy};

fn client(
    resolver: Arc<dyn DnsResolver>,
) -> Result<HttpClient, keldstone_http_client::HttpClientError> {
    HttpClient::builder()
        .url_policy(UrlPolicy::public_only().allow_host("api.internal.example"))
        .dns_resolver(resolver)
        .max_redirects(5)
        .build()
}
```

Without `url_policy`, the client keeps reqwest's normal behavior: automatic
redirects, system DNS, and system/environment proxies.

`dns_resolver` can also be set without `url_policy`; it then replaces the system
resolver for outbound connections but no address checks are applied.

### Guarantees when `url_policy` is configured

- Every initial URL and every redirect target must be `http` or `https` and is
  validated against the policy before it is followed. An `https` to `http`
  redirect is rejected even when the host is allow-listed or `allow_private` is
  set.
- Hostnames are resolved through the injected `DnsResolver`, or through
  `SystemDnsResolver` when none is injected. Every answer is checked; a host
  with any blocked address is rejected. A resolution with no addresses is also
  rejected. The blocked set is every non-public or special-purpose range,
  including:
  - IPv4: `0.0.0.0/8`, loopback, RFC 1918 private, link-local, CGNAT,
    IETF protocol assignments (`192.0.0.0/24`), documentation, AS112/AMT,
    deprecated 6to4 relay anycast (`192.88.99.0/24`), benchmarking
    (`198.18.0.0/15`), multicast, and reserved/broadcast (`240.0.0.0/4`).
  - IPv6: unspecified, loopback, unique-local, link-local, site-local,
    multicast, documentation, IPv4-compatible and IPv4-translated, local-use
    NAT64 (`64:ff9b:1::/48`), 6to4 (`2002::/16`), Teredo and the rest of IETF
    protocol assignments (`2001::/23`), AS112 (`2620:4f:8000::/48`), and every
    address outside global unicast (`2000::/3`).
  - IPv4-mapped (`::ffff:0:0/96`) and well-known NAT64 (`64:ff9b::/96`)
    addresses are allowed only when their embedded IPv4 address is public.
  - URL parsing normalizes numeric IPv4 forms and trailing dots before the
    policy sees the host, and IPv6 zone identifiers are rejected as invalid
    URLs.
- The exact addresses that pass validation are the addresses returned to
  reqwest's connection resolver. reqwest does not fall back to its own resolver
  for hostnames. The validated answer is therefore the answer used to open the
  socket, closing the validation-to-connect DNS rebinding window.
- IP-literal URLs do not go through DNS, but the literal itself is validated.
- The URL host is not rewritten, so the `Host` header and TLS SNI stay tied to
  the requested host.
- Environment and system proxies are disabled while a policy is active, so a
  proxy cannot resolve or fetch the target behind the policy's back.
- Redirects are followed manually up to `max_redirects` (default 10; the count
  restarts on each retry attempt). A policy-rejected target, a scheme downgrade,
  or a blocked connect-time resolution fails with `BlockedUrl`. Exceeding the
  redirect limit fails as a blocked outbound request.
- Redirect targets go through the same scheme and policy checks before each
  hop. Non-exempt target hostnames are resolved and validated again by the
  connection-time hook before the socket is opened.
- On a cross-origin redirect (scheme, host, or port change), `Authorization`,
  `Cookie`, `cookie2`, `Proxy-Authorization`, and `WWW-Authenticate` are removed
  and stay removed for the rest of the chain. Same-origin redirects preserve
  them.
- `301` and `302` convert `POST` to `GET`, `303` switches to `GET` unless the
  method is `HEAD`, and `307` and `308` preserve the method and body. Converted
  requests drop the body and its `Content-Type`, `Content-Length`,
  `Content-Encoding`, and `Transfer-Encoding` headers.

### Limits and non-goals

- `allow_host` skips every address check for the named host, and
  `allow_private` skips private-address blocking for all hosts. Both apply to
  connection-time resolution as well; keep them narrow.
- `allow_host` matching is exact after ASCII lowercasing and IPv6 bracket
  removal. Equivalent alternate spellings such as a trailing dot or an IDNA
  form are not normalized and therefore do not match (they fail closed).
- This is an application-level URL policy, not an egress firewall or a
  replacement for network controls. It does not validate TLS peers beyond
  reqwest defaults.
- Only the standard credential headers listed above are stripped
  automatically. Custom credential headers (for example `x-api-key`) remain
  your responsibility on cross-origin redirects.
- An unparseable or non-UTF-8 `Location` header is not followed; the 3xx
  response is returned.
- The injected resolver is trusted for the addresses it returns. The policy
  validates those addresses, but a resolver that returns a public address which
  routes somewhere private is a network-layer concern outside these checks.
- Network-specific NAT64 prefixes (RFC 6052) and non-standard IPv4 embedding
  prefixes cannot be identified from the address alone, so they are treated as
  ordinary IPv6 destinations. 6to4, Teredo, and local-use NAT64 are blocked
  wholesale, even when they embed a public IPv4 address.
- Special-purpose anycast/AMT prefixes that IANA marks as globally reachable
  (`192.0.0.9/32`, `192.0.0.10/32`, `192.31.196.0/24`, `192.52.193.0/24`,
  `192.175.48.0/24`, `2620:4f:8000::/48`) and the globally reachable exceptions
  inside `2001::/23` are blocked conservatively by this policy.
- Timeouts apply per request/hop, so a long redirect chain can take longer than
  a single timeout.
