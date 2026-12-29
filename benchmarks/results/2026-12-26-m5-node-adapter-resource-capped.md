# M5 Node adapter: resource-capped comparison

- Run: 2026-12-25 22:33 UTC (2026-12-26 Europe/Tallinn)
- Code under test: M5 commit `24d13fb`, plus the optional resource-ceiling
  harness support added for this run
- Question: repeat the reference JSON comparison with explicit CPU and memory
  ceilings so the Node-native adapter and Fastify are measured under the same
  fixed resource budget
- Outcome: the two servers are effectively tied. Seven-trial medians were
  71,832 req/s and 1.701 ms p99 for the adapter versus 70,149 req/s and
  1.743 ms p99 for Fastify. The paired-trial throughput ratio had a median of
  100.3% (adapter/Fastify), range 84.6%-112.0%. This is parity within host
  noise, not a clear adapter win.

## Protocol

| Setting | Value |
|---|---|
| Servers | `adapter fastify` |
| Workload | `json` (reference JSON gate workload) |
| Trials | 7, interleaved and direction-alternating |
| Duration | 5 s per trial |
| Warmup | 5 s static GET before each trial |
| Connections | 64 |
| Server CPU affinity | `SERVER_CPUS=2` (one 4.3 GHz P-core) |
| Loadgen CPU affinity | `LOADGEN_CPUS=8-11` (four 3.6 GHz E-cores) |
| Server CPU ceiling | `CPUQuota=100%` |
| Server memory ceiling | `MemoryMax=512M` |
| Loadgen CPU ceiling | `CPUQuota=400%` |
| Loadgen memory ceiling | `MemoryMax=1G` |
| Scope mechanism | systemd user scopes (cgroup v2) |

Each server process and each `oha` invocation ran in its own transient systemd
user scope with the limits above. The ceilings apply equally to Fastify and the
adapter. They cap CPU and memory; they do not reserve CPUs from other host
work.

Command:

```sh
SERVER_CPU_QUOTA=100% SERVER_MEMORY_MAX=512M \
LOADGEN_CPU_QUOTA=400% LOADGEN_MEMORY_MAX=1G \
SERVER_CPUS=2 LOADGEN_CPUS=8-11 WORKLOADS=json TRIALS=7 DURATION=5s WARMUP=5s \
OHA=/home/sten/.local/bin/oha SERVERS="adapter fastify" \
benchmarks/scripts/run-baselines.sh
```

## Ceiling verification

Inside the same systemd user scope types, the cgroup files reported:

| Scope | `cpu.max` | `memory.max` |
|---|---|---|
| Server | `100000 100000` | `536870912` (512 MiB) |
| Loadgen | `400000 100000` | `1073741824` (1 GiB) |

The benchmark's `metadata.txt` records the same limits and the
`systemd user scope (cgroup v2)` mechanism.

## Results

| Server | Workload | Trials | Requests/sec | p50 ms | p99 ms | Success | Bytes/resp |
|---|---|---:|---:|---:|---:|---:|---:|
| fastify | json | 7 | 70,149 | 0.837 | 1.743 | 100.00% | 35 |
| adapter (Node-native) | json | 7 | 71,832 | 0.835 | 1.701 | 100.00% | 35 |

The summary table uses independent medians for each server. The paired
per-trial ratios show how much the host changed during the run:

| Trial | Adapter req/s | Fastify req/s | Adapter/Fastify |
|---:|---:|---:|---:|
| 1 | 61,866 | 73,093 | 84.6% |
| 2 | 71,832 | 68,336 | 105.1% |
| 3 | 72,839 | 65,024 | 112.0% |
| 4 | 74,506 | 67,499 | 110.4% |
| 5 | 70,325 | 70,149 | 100.3% |
| 6 | 68,851 | 72,745 | 94.6% |
| 7 | 74,981 | 80,809 | 92.8% |

- Paired throughput ratio: median **100.3%**, mean **100.0%**, range
  **84.6%-112.0%**.
- Host load average (1 minute) rose from **2.29** at the start to **4.69** at
  the end of the run.
- p50 was essentially equal (0.835 vs 0.837 ms); p99 was 1.701 vs 1.743 ms.
- Raw artifacts:
  `benchmarks/results/raw/2026-12-26-m5-json-resource-capped`.

## Interpretation

The explicit ceilings make the resource budget reproducible, but the remaining
host load still moved the paired result by roughly ±15% from trial to trial.
Under that noise, the adapter and Fastify are indistinguishable on this
workload. The earlier five-trial gate's 18% adapter margin should be treated as
host-run variance, not as a real advantage.

The M5 gate's criterion is fulfilled at parity within measurement noise, and
the gate report's narrower "matched or beat on the final recorded run" claim
should be read with this recheck: the `keldstone-node` adapter is a
Node-native fallback at approximately Fastify parity on this machine, not a
demonstrably faster HTTP server. A dedicated host with CPU isolation is still
required for a publishable performance claim.

## Recommended next measurement

Run the same protocol on a quiet or dedicated host, ideally with isolated CPUs
(not merely CPU quotas) and repeated paired trials. If the question is only
whether the adapter is unacceptably slower than Fastify, the current evidence
answers no: the two are within noise. If the question is whether the adapter is
faster, the current evidence does not establish that.
