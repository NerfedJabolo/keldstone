# keldstone-acme

Optional HTTP-01 ACME certificate provisioning for Keldstone's native TLS
transport. It creates an ACME account/order through the maintained
`instant-acme` client, serves HTTP-01 key authorizations from a Keldstone raw
route, and installs the issued certificate into a shared
`CertificateReloader`.

Only HTTP-01 is implemented. This is an experimental, opt-in companion; the
core and default dependency graph do not include ACME.

## Cargo features

None. The crate depends on `keldstone` with its `tls` feature, so
`CertificateReloader` and the TLS configuration types are available.

## Quick start

```rust
use keldstone::{App, CertificateReloader, TlsConfig, TransportConfig};
use keldstone_acme::{Acme, AcmeConfig, HTTP01_ROUTE, LetsEncrypt};

let reloader = CertificateReloader::new();
let acme = Acme::new(
    AcmeConfig::new(LetsEncrypt::Staging.url(), ["example.com"])
        .email("ops@example.com")
        .terms_of_service_agreed(true),
    reloader.clone(),
);

let mut app = App::new(());
app.get(HTTP01_ROUTE)
    .handle_raw(acme.challenge_handler())?;

// Serve this app on the ACME HTTP-01 port (normally port 80), then run:
let certificate = acme.provision().await?;

// The issued certificate is also installed as the reloader's default.
let transport = TransportConfig::new().tls(TlsConfig::from_reloader(reloader)?);
```

Use `LetsEncrypt::Staging.url()` while testing and a production directory URL
only after reviewing the provider's terms and rate limits. Terms of service
must be accepted explicitly with `.terms_of_service_agreed(true)`, or
provisioning returns `AcmeError::TermsNotAgreed` before any network access.

## API

- `AcmeConfig::new(directory_url, domains)` sets the ACME directory and DNS
  names. It also provides `.contact(...)`, `.email(...)`,
  `.root_certificate_file(...)` for a private/Pebble CA, and
  `.account_credentials_json(...)` to reuse saved account credentials.
- `Acme::new(config, reloader)` stores the provisioner and shared reloader.
  `challenge_handler()` returns a raw handler for `HTTP01_ROUTE`
  (`/.well-known/acme-challenge/{token}`).
- `Acme::provision()` creates an account when needed, creates an order,
  publishes each HTTP-01 key authorization, marks challenges ready, polls the
  order, finalizes and downloads the certificate, and atomically installs it as
  the reloader's default certificate. Challenge entries are removed when the
  call returns, including on failure.
- It returns `AcmeCertificate` with `certificate_pem`, `private_key_pem`, and
  `account_credentials_json`. The debug implementation redacts the private key
  and account credentials.
- `AcmeError` classifies terms, domain, credentials, client/order/challenge,
  and reload failures; messages are safe and do not include key material.

## Guarantees and limits

- Only HTTP-01 is supported. TLS-ALPN-01 and DNS-01 are outside this crate's
  scope. Wildcard, empty, whitespace-containing, and malformed domains are
  rejected because HTTP-01 cannot validate them.
- An HTTP listener on the validation port (normally 80) and the challenge route
  must be reachable by the CA while `provision()` runs. The crate does not bind
  or run that listener for you.
- Drive one order at a time: clones share one challenge map, which each
  `provision()` clears on return. The challenge map and loader update are
  process-local; multi-node deployments must route validation to the
  provisioning process and distribute the issued certificate through their own
  deployment mechanism.
- Renewal scheduling, account credential persistence, and rate-limit handling
  are application/deployment responsibilities. Persist the returned account
  credentials in a secret manager or protected file for later orders.
- A reloader update affects new TLS handshakes only; established connections
  keep their current certificate. HTTP/2 and HTTP/3 use the same reloader.
- `provision()` is not a background renewer and does not retry indefinitely.
  Treat failures (including provider rate limits) as operator-visible events.

## Documentation

- [ACME certificates](../../docs/integrations.md#acme-certificates) and
  [batteries capability map](../../docs/batteries.md).
- [Rust framework guide: TLS transport](../../docs/framework.md#tls-transport).
- [Limitations and non-goals](../../docs/limitations.md).
- The env-gated Pebble integration test is `tests/pebble.rs`; it skips unless
  `KELDSTONE_TEST_PEBBLE_DIRECTORY` is set.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone`](../keldstone) — `App`, raw routes, TLS configuration, and
  `CertificateReloader`.
- [`keldstone-http`](../keldstone-http) — the TLS transport and reloader
  implementation.
