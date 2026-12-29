# ADR 0004: Performance gates, budgeted optimization, and fallbacks

- Status: Accepted
- Date: 2026-12-25

## Context

Keldstone is performance-focused, but performance is a property of the shipped
system, not of an architecture diagram. A custom HTTP parser, zero-copy
layouts, box-free middleware, and a Rust-to-Node bridge are all bets that may
be expensive to bring to their targets. Continuing to optimize a losing bet
because of sunk effort is a failure mode this project explicitly wants to
avoid.

## Decision

1. Every performance gate has a baseline, workload, environment, and budget
   agreed before optimization begins. A missed gate receives one bounded
   optimization pass with a pre-agreed set of experiments. If the gate is still
   missed after that pass, a fallback decision is mandatory. The pass is not
   extended merely because work has already been invested.
2. Primary-path gates for the initial implementation:
   - On a steady-state keep-alive static GET, parsing, routing, context, and
     built-in non-optional layers make no per-request heap allocations; the
     erased handler future is the only permitted allocation.
   - Throughput and p99 latency must at least match a minimal hyper HTTP/1.1
     server under the same runtime settings on the reference workloads.
     Outperforming hyper is the optimization objective.
   - The Node adapter must match or beat Fastify on its reference JSON workload
     before it ships.
3. Engine fallback: if the in-house engine misses correctness or performance
   gates after its budgeted pass, replace it with hyper behind the engine seam
   and continue building Keldstone on that foundation. The fallback must pass the
   same externally observable conformance suite. Baselines and gates are reset
   against the best comparable framework on the new foundation before work
   resumes. A correctness or security defect that makes the in-house engine
   unfit can trigger this immediately.
4. Node adapter fallback: if the Rust-engine/N-API bridge misses the Fastify
   parity gate after the bridge spike and one bounded redesign, try a different
   dispatch model. If none meets the gate, implement the adapter on a proven
   Node-native HTTP foundation behind the same TypeScript API, or defer the
   adapter. The adapter is not shipped slower to preserve its original
   architecture.
5. Smaller optimization techniques are dropped only if the gate can still be
   met in a simpler design. Later in-house transport work follows the same
   rule: use a vetted implementation when writing one does not pay off.
6. A fallback is not permission to miss a target. If no available alternative
   meets the gate, defer that capability or revisit scope; do not ship a
   regression and call it success.
7. Every switch is recorded in an ADR with measured evidence, what changed,
   what was preserved, new baselines, and new gates. Public Rust API semantics,
   contract manifest semantics, generated TypeScript clients, and TypeScript
   adapter APIs are preserved across implementation fallbacks.
8. Load benchmarks run on a dedicated Linux host with recorded versions and
   configuration. Allocation budgets and conformance checks run as normal CI
   gates. Performance claims are published only with a reproducible report.

## Consequences

- The project must keep engine, framework, and bridge boundaries real enough to
  replace; code that abandons the plan must be adjusted before fallback rather
  than after.
- Time spent optimizing is controlled by gate reviews, not by open-ended
  tuning.
- Fallback paths are not second-class: if selected, they receive full tests,
  packaging, and baselines.

Recorded results live in `benchmarks/results/`.

## Recorded gate outcomes

- The M1 engine gate was host-limited; no reliable miss was established and
  the in-house engine was retained.
- The M4 Rust v1 gate's dedicated-host throughput/p99 check remained
  uncertified. Pinned CPU-cost probes did not establish a reliable miss, so
  the fallback was not invoked and no performance-parity claim was published.
  See [the M4 gate report](../../benchmarks/results/2026-12-25-m4-rust-v1-gate.md).
- The next dedicated-host Rust and Node performance protocol is pre-registered
  in [benchmarks/performance-protocol.md](../../benchmarks/performance-protocol.md).
  Its gate execution remains pending; no optimization pass has started.
