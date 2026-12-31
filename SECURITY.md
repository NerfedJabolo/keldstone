# Security policy

Keldstone is maintained by its repository owner, [@NerfedJabolo](https://github.com/NerfedJabolo), with community contributions. We take security reports seriously and appreciate responsible disclosure.

## Reporting a vulnerability

**Do not open a public issue, pull request, discussion, or chat message for a suspected vulnerability.**

Use GitHub's private vulnerability reporting, which is the primary and supported intake channel:

1. Open the repository's **Security** tab and choose **Report a vulnerability**, or go directly to <https://github.com/NerfedJabolo/keldstone/security/advisories/new>.
2. Include enough detail for us to reproduce and assess the issue. Helpful details include:
   - the affected crate or npm package and version or commit;
   - enabled Cargo features or the deployment shape (for example, direct TLS, a proxy, a session backend, or a worker process);
   - the operating system, architecture, and Rust/Node.js versions;
   - a minimal reproduction, proof of concept, or precise steps;
   - the impact you believe is possible and any preconditions;
   - whether you plan to disclose the issue publicly.
3. Submit the report. GitHub creates a private advisory thread between you and the maintainers. Follow-ups and fix coordination happen there.

Please use only accounts, systems, and data you own or have explicit permission to test. Do not access other users' data, establish persistence, disrupt services, or publish details before coordinated disclosure. If you accidentally access data that is not yours, stop and tell us immediately.

The advisory thread is the private contact method. We do not publish an email address; GitHub's private reporting keeps the reporter and maintainer identities private without requiring one. If the report form is not available, open a public issue containing only a request to enable private vulnerability reporting. Do not include vulnerability details in that issue, and wait for a private channel before sharing more.

## What to expect

- We aim to acknowledge a report within **5 business days** and provide an initial assessment within **10 business days**. This is a best-effort target from a small maintainer team, not a contractual service level.
- We will confirm whether the report is in scope, ask for any missing details, and use the advisory thread to coordinate a fix and a disclosed date.
- We aim to publish a patched release before public disclosure. Our default disclosure target is **90 days** after the initial report, or sooner when a fix is ready. If a fix needs more time, we will explain why and agree on a different date with you.
- When a fix is released, we will publish a [GitHub security advisory](https://github.com/NerfedJabolo/keldstone/security/advisories) with affected versions and mitigation guidance, and credit reporters unless they prefer not to be named.
- If you do not receive a response within the acknowledgement window, you may follow up in the same advisory thread.

## Supported versions

Keldstone supports the latest released minor line and, on a best-effort basis, the preceding minor line. The latest line receives security fixes for issues of any severity. The preceding line receives security fixes for high-impact issues when a safe backport is practical. Older lines do not receive guaranteed fixes.

This table reflects the current release state:

| Release line | Support status | Security fixes |
| --- | --- | --- |
| Latest 1.x minor (currently `1.5.x`) | Supported | All security fixes |
| Previous 1.x minor (currently `1.4.x`) | Security fixes only | High-impact fixes when practical |
| Older 1.x releases | Unsupported | None guaranteed; upgrade to a supported line |
| `rustify-*` 1.0.0 legacy crates | Unsupported | None; those crates are yanked in favor of Keldstone |

When a new minor is released, the support window moves forward: the new line becomes the latest line, the previous line becomes security-fix-only, and older lines leave support. Security fixes are normally shipped in patch releases. The full compatibility commitment, including MSRV, feature flags, and deprecation windows, is in the [stability policy](docs/stability.md).

The npm `keldstone-client`, experimental `keldstone-node`, and optional `keldstone-node-native` preview are versioned separately from the Rust crates. Only the latest published version of each npm package is supported, on a best-effort basis; the Node adapter's experimental channel is not covered by the Rust 1.x compatibility guarantee. See the [Node adapter guide](docs/node-adapter.md) and [client guide](docs/client.md).

## Scope

In scope:

- the published Keldstone Rust crates (`keldstone` and the `keldstone-*` companion crates), including code behind optional Cargo features;
- the `keldstone` CLI and the release, package, and supply-chain scripts in this repository;
- the npm `keldstone-client` package and the experimental Node adapter packages;
- security-relevant defects in documented defaults, examples, or guides that could cause users to deploy an insecure configuration;
- release integrity issues in the build, checksum, SBOM, or artifact-attestation workflow.

Out of scope, unless the report shows that Keldstone makes the issue materially worse:

- vulnerabilities solely in third-party dependencies. Report those upstream; reports about dependencies that affect Keldstone are still welcome. Accepted advisories and their rationale are listed in the [security checklist](docs/security.md#known-advisory-exceptions);
- misconfigured deployments, application code, reverse proxies, storage services, or credentials;
- behavior that is explicitly documented as unsupported or a non-goal in the [limitations](docs/limitations.md) or a feature guide, unless it crosses a documented security boundary;
- findings that require a compromised host, privileged local access, leaked credentials, or physical access;
- reports against unsupported versions, forks, or modified copies of the project;
- social engineering, spam, or testing against systems you do not own or have permission to test;
- automated scanner output without a concrete reproduction or impact statement.

The experimental Node adapter and optional native preview are accepted as in-scope reports, but their support bar and release cadence are lower than the Rust crates. The internal `keldstone-node` N-API bridge and `keldstone-node-native` Rust crate are not published production surfaces; reports involving them are welcome but handled on a best-effort basis.

## Safeguards and disclosure

- Please give us a reasonable opportunity to fix a confirmed issue before publishing any details.
- Do not include live credentials, customer data, message bodies, or other sensitive material in a report. Use synthetic test data and redact logs.
- We will not ask you to test against third-party systems.
- Security work and supported-version decisions follow the [stability policy](docs/stability.md). The [security and operations checklist](docs/security.md) documents defaults, opt-in controls, and accepted advisory exceptions.
