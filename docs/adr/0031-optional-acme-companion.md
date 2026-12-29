# ADR 0031: Optional ACME companion crate

- Status: Accepted
- Date: 2026-12-26
- Scope: HTTP-01 certificate provisioning
- Related: [ADR 0030](0030-tls-sni-and-certificate-reload.md)

## Context

`CertificateReloader` makes certificate rotation possible, but applications
still need to speak ACME to obtain certificates automatically. ACME brings a
large HTTP client and account/key protocol surface that does not belong in the
core framework or its default dependency graph. DNS-01 and TLS-ALPN-01 also
require provider-specific or listener-specific integrations.

## Decisions

- Add a separate opt-in `keldstone-acme` crate depending on the maintained
  `instant-acme` client with its `rcgen` finalize helper. The core crate does
  not gain ACME dependencies.
- Support HTTP-01 first. The crate creates or restores an ACME account, creates
  an order for configured DNS domains, exposes a raw challenge handler at
  `HTTP01_ROUTE`, publishes key authorizations in a shared map, marks challenges
  ready, polls/finalizes the order, and installs the issued certificate/key into
  a caller-supplied `CertificateReloader`.
- Require explicit terms-of-service agreement before network access, support
  contact URIs or email convenience, and accept serialized account credentials
  for reuse. Return certificate/key/account JSON to the caller for persistence.
- Reject empty, whitespace-containing, and wildcard domains before opening an
  order, since HTTP-01 cannot validate wildcards. Clear challenge entries on
  every provision exit.
- Mark the crate experimental. TLS-ALPN-01, DNS-01, renewal scheduling,
  account storage, and port-80 listener management remain application or
  deployment responsibilities.

## Consequences

- Applications can bootstrap and renew certificates with no core dependency
  cost and share the same reloader used by HTTP/1.1, HTTP/2, and HTTP/3.
- Account credentials and private keys remain application-owned secrets; debug
  output redacts them.
- Tests cover validation and the challenge handler; live CA integration tests
  are intentionally not part of CI because they require external accounts,
  domains, and rate-limited network access.
