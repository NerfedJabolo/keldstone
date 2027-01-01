## Summary

<!-- What changed, why, and how users are affected. -->

## Related issue

<!-- Fixes #... or N/A. -->

## Type of change

- [ ] Bug fix
- [ ] Feature or new opt-in capability
- [ ] Documentation or examples
- [ ] CI, packaging, or release hygiene
- [ ] Breaking change (explain below; target major release)

## Verification

List the commands you ran and their results. If a check was not run, say why.

- [ ] `cargo fmt --all --check`
- [ ] Focused tests (list crates and features):
- [ ] `cargo clippy -p <crate> --all-targets --features <features> -- -D warnings`
- [ ] Documentation build with `RUSTDOCFLAGS="-D warnings"` (if docs or public API changed)
- [ ] JavaScript checks (`pnpm --filter keldstone-client test`, `pnpm test:panel`, `pnpm --filter keldstone-node test`) (if applicable)
- [ ] `bash scripts/test-starters.sh` (if CLI, starter, or documentation examples changed)
- [ ] Full `bash scripts/release-check.sh` (maintainers/release changes only)

## Security and compatibility notes

- [ ] **Sibling sweep:** I searched all crates for the same pattern, fixed every affected sibling in this PR, and added the guard that prevents a new copy.
- [ ] New or changed guarantees have a named test row in `docs/verification-matrix.md`.
- [ ] I did not include secrets, tokens, private keys, real credentials, production logs, message bodies, or personal data.
- [ ] I considered the security impact and documented any new trust boundary, default, or opt-in requirement.
- [ ] This pull request does not disclose a vulnerability; I used private reporting per `SECURITY.md` if needed.
- [ ] Public API, feature flags, MSRV, supported platforms, and deprecation behavior follow `docs/stability.md`.
- [ ] New or changed feature flags are documented in `docs/compatibility.md` and covered by the CI feature matrices.
- [ ] User-facing changes and any compatibility notes are recorded in `CHANGELOG.md`.
- [ ] Documentation, examples, and release/package lists are updated where the change applies.

## Licensing

By submitting this pull request, I agree that my contribution is provided under the repository's MIT OR Apache-2.0 license terms. I have the right to submit the work, and any third-party material is compatible with those licenses and properly attributed.
