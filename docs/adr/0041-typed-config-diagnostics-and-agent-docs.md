# ADR 0041: Typed configuration, diagnostics, and developer docs

- Status: Accepted (implementation in progress)
- Date: 2026-12-27
- Scope: Wave E configuration/doctor/docs slice

## Decisions

1. `keldstone-config` provides layered TOML loading and `PREFIX__SECTION__KEY`
   environment overrides, with `SecretString` redacting Debug/Display output.
   It is a companion crate and adds no dependency to `keldstone`.
2. `keldstone doctor` delegates to a project `src/bin/doctor.rs` when present.
   Otherwise it performs safe built-in checks (project manifest, listen address
   parsing, optional config file, cargo availability) and supports `--json`
   with a nonzero exit on failure.
3. Agent/developer docs live in root `AGENTS.md` and generated starters. They
   describe commands, guardrails, and feature boundaries; no MCP server or tool
   gateway is added.
4. Streaming contract metadata/manifest v4 and typed streaming clients remain
   open for the next Wave E slice.

## Current implementation

- `keldstone-config` layered loader, secret wrapper, and tests.
- CLI `doctor` command with project-delegation/fallback checks and JSON output.
- Root and full-starter `AGENTS.md`, plus a starter `doctor` binary using
  `keldstone-config` and database/address checks.
- Open: streaming contract metadata/manifest v4 and generated streaming clients.
