# ADR 0030: TLS SNI and certificate reload

- Status: Accepted
- Date: 2026-12-26
- Scope: Native TLS certificate selection and rotation
- Related: [ADR 0011](0011-tls-http2-foundations.md) (TLS/HTTP/2 foundations), [ADR 0029](0029-flash-messages.md)

## Context

Native TLS was limited to one certificate loaded at startup, with SNI routing
and reload left to a caller-supplied `rustls::ServerConfig`. Production
deployments commonly need multiple hostnames, wildcard certificates, and
certificate rotation without restarting the listener. rustls already provides
the `ResolvesServerCert` extension point and the `CertifiedKey` loader, so the
framework can add a dynamic resolver rather than managing TLS files itself.

## Decisions

- Add `CertificateReloader` in `keldstone-http`, re-exported by `keldstone`. It
  implements `rustls::server::ResolvesServerCert` and stores a default
  `CertifiedKey` plus a map of exact/wildcard SNI names.
- Selection order is exact match, then the longest single-label wildcard
  (`*.example.com` matches one additional label), then the default. If no
  default and no match exist, resolution returns `None` and rustls aborts the
  handshake.
- PEM bytes or files are parsed into a complete `CertifiedKey` before taking a
  write lock; replacing a mapping is a single write-lock swap. A parse or
  missing-file error returns without changing the active certificate.
- Provide builder methods (`from_pem`, `from_pem_files`, `with_default_pem*`,
  `with_sni_pem*`) and reload/removal methods (`reload_default_pem*`,
  `reload_sni_pem*`, `remove_sni`). Each reload swaps one complete key pair.
- Add `TlsConfig::from_reloader`; the shared resolver Arc is preserved by the
  existing `TlsConfig` clone/ALPN and QUIC configuration paths, so new
  HTTP/1.1, HTTP/2, and HTTP/3 connections use the current certificate set.
  Established connections retain the certificate selected during their
  handshake.
- Keep `TlsConfig::from_pem*` and `from_rustls` unchanged for simple and
  advanced (for example mTLS) configurations.

## Consequences

- Multi-host and rotating TLS deployments avoid listener restarts and external
  rustls resolver plumbing.
- Reload operations are lock-safe and failures preserve known-good
  certificates.
- File watching/triggering and OCSP stapling remain application or deployment
  concerns; no background watcher is added.
