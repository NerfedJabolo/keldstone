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
- `resilience`: per-origin circuit breaker.
- `tracing`: request spans.
- `otel`: trace-context propagation.

The SSRF work adds no new dependencies: it uses reqwest's built-in
`ClientBuilder::dns_resolver` hook.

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
  with any blocked address is rejected. The blocked set matches the policy:
  loopback, private, link-local, CGNAT, unspecified, broadcast, multicast,
  unique-local, and IPv4-mapped private addresses. A resolution with no
  addresses is also rejected.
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
- Timeouts apply per request/hop, so a long redirect chain can take longer than
  a single timeout.
