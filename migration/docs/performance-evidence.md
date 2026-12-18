# Performance evidence — the read-only listing workflow

> **THE LIVE COMPARISON, ON `8ae4a6cc`, IS BELOW.** The older, Rust-only
> diagnostic that this file used to carry is kept under "The Rust-only
> diagnostic" further down. The live comparison is the first one: both tiers
> live, the same request mix, the same edge, the same budget, and the parity
> verdict measured BEFORE anything was timed.

## The live comparison — `8ae4a6cc`, run [50370192820](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50370192820)

**SHA under test:** `8ae4a6ccc29b920ae8574de9c986add205d1a994` (`origin/main`,
the merge of PR #329). **Job:** `compare`, in the protected
`performance-staging` environment, dispatched by the owner (M4N0J-KUM4R) on
2026-12-18T19:20:09Z. **Verdict:** `complete`;
`comparison_published: true`; `not_comparable_reasons: []`; `failures: []`.
**Artifacts:** `performance-compare/compare.json`, `parity.json`,
`summary.csv`, and the per-request raw JSONL for both tiers.

### 1. Equivalent responses FIRST

The job does not time anything until the live parity verdict is in. That
verdict is `parity.json`, and it is the live-vs-live comparison the earlier
diagnostics never had:

| backend | status | mismatches | result |
|---|---|---|---|
| Rust | 200 | 0 | equivalent |
| Rails | 200 | 0 | equivalent |
| Rust vs Rails | 200 | 0 | equivalent |

`evidence: live_responses_only`, `recorded_body_used_as_answer: false` — the
two answers are live, and the recorded corpus is not the answer.

The job's own step is named for it: *"Require live parity before anything is
measured."*

### 2. The two tiers, measured the same way

Both tiers answer the SAME request (`GET /api/v1/courses`, one path, no other
traffic) through the SAME nginx edge on the SAME URL, with the SAME budget:
warm-up 40 requests, concurrency 6, 8 s per timed repeat, 2 repeats, and
the same seeded fixture (`migration/tools/parity/replay-seed.json`) on both
sides. The driver's fairness block records each of those as
`identical_for_both_tiers: true`, and the network-path rule as
`equivalent: true` — one hop, loopback, no TLS, for both tiers.

A response counted as correct only if it was a 200, parsed, had the
recorded listing shape, and was attributed to the tier's own backend. Both
tiers: `wrong_backend = 0`, `status_err = 0`, `parse_err = 0`, `shape_err = 0`.

| metric | Rails tier (pinned Canvas, built from the public source at the pin) | Rust tier (`star-http` from `8ae4a6cc`) | delta (rust − canvas) |
|---|---|---|---|
| sent / correct | 556 / 556 | 5,387 / 5,387 | — |
| correct req/s (mean) | 34.12 | 336.08 | +301.96 (+884.99 %) |
| correct req/s (min / max) | 33.01 / 35.24 | 322.48 / 349.68 | — |
| p50 | 169.002 ms | 17.944 ms | −151.058 ms (−89.38 %) |
| **p95** | **233.185 ms** | **23.394 ms** | **−209.791 ms (−89.97 %)** |
| **p99** | **279.558 ms** | **25.741 ms** | **−253.817 ms (−90.79 %)** |
| max | 374.742 ms | 48.943 ms | −325.799 ms (−86.94 %) |
| server CPU-seconds (total) | 13.78 s | 33.81 s | +20.03 s (+145.36 %) |
| **CPU-s per 1,000 correct** | **24.7842** | **6.2762** | **−18.508 (−74.68 %)** |
| **peak RSS** | **878.74 MB** | **59.19 MB** | **−819.55 MB (−93.26 %)** |
| PostgreSQL load | **unavailable** | available | — |
| combined footprint | **unavailable** | — | — |

**The combined footprint is NOT published, and neither is the Rails tier's
PostgreSQL load.** Both are `unavailable` with a reason, not zero:

* the combined row is `available: false` — *"pid 20600 could not be read:
  FileNotFoundError"* — so its CPU total and RSS total are `null` and its
  `cpu_s_per_1k_correct` is `null`. The per-part `components` breakdown IS
  published (nginx master, nginx workers, rails, rust), but a partial sum
  is not a footprint and the driver does not publish one;
* the Rails tier's PostgreSQL load is `pg_available: false` — *"no database
  URL was supplied, so no load was sampled"* — while the Rust tier's was
  sampled (32 samples per repeat, `numbackends_max` 7 and 6,
  `xact_commit_per_s` 4,033.24 and 4,185.40, `tup_returned_per_s` 10,583.21
  and 9,994.14).

**The CPU delta is the number to read, not the CPU total.** The Rust tier
served 9.7× the correct requests in the same wall-clock window, so its
absolute CPU is higher; per 1,000 correct requests it is 6.2762 against
24.7842. The absolute numbers are a `ubuntu-latest` runner, a 1-course
database and a Python-threaded client at concurrency 6 — they are not
transferable to production. The relative numbers, on the identical request
mix through the identical edge, are what this measurement is.

### 3. What is still NOT proven by this run

* **The owner's live staging instance was not measured.** The `compare` job
  builds its own pinned Canvas from the public source at the pinned commit
  and boots it in the container. The job that compares the exact candidate
  against the owner's real instance — `strict-release`, the one that reads
  `RAILS_BASE_URL`, `RAILS_TOKEN` and `RAILS_STAGING_HOST` — was **skipped**
  in this run, and it cannot run: `RAILS_STAGING_HOST` is
  `sides-salon-elegant-wallace.trycloudflare.com`, and that name no longer
  resolves (`NXDOMAIN`, verified 2026-12-19). The tunnel is gone. That lane
  is BLOCKED on the owner's side: the environment's reviewer gate stands
  (required reviewer M4N0J-KUM4R) and the endpoint has to come back before
  the lane can be entered at all.
* **No nginx-overhead number.** The per-tier CPU is the serving backend's
  own process CPU. The edge's CPU is in the combined row, and the combined
  row is unavailable for the reason above.
* **The Rails tier's own footprint is not on the runner** for the same
  reason: the combined total is a partial sum, and the driver refuses to
  publish one.
* **No repeated controlled runs.** Percentile differences here are
  diagnostic observations, not causal claims.

---

## The Rust-only diagnostic (the older evidence, for the record)

Run: [46476908383](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46476908383)
(Performance evidence, `pilot/performance-evidence` @ `b86ba24f`, 2026-11-30).
Rust migration validation (build + tests + clippy) for the same commit:
[46476908622](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46476908622).

## What was measured

The representative read-only listing: **`GET /api/v1/courses`** (corpus case
`courses-get-courses`), served by the port against the seeded replay
database — the same snapshot and the same actor (the replay token) the
recorded corpus was captured with. Two configurations, one machine
(`ubuntu-latest`, 2 vCPU), one budget each: warm-up 40 requests,
concurrency 6 threads, 8 seconds per timed repeat, 2 repeats, identical
request mix (the one listing path, no other traffic).

| configuration | what it is |
|---|---|
| `rust_direct` | this branch's `star-http` release binary, no edge (default `rust-first` posture) |
| `edge_rails_default` | agent 1's `star-http` (built from `pilot/rails-default-edge` @ `e016832`), run with `STAR_EDGE_MODE=rails-default`, `STAR_EDGE_RUST_ROUTES="GET /api/v1/courses"`, `STAR_CANVAS_ORIGIN=http://127.0.0.1:1` |

Both runs counted every response through the same correctness filter: a
response is correct only if it is a 200, its body has the recorded
listing shape, and — for the edge configuration — only if the
`x-star-edge-backend` header attributes it to `rust`. The edge run
counted 1,608/1,608 correct with `wrong_backend = 0`, so every measured
request was decided for Rust and answered by Rust.

## Equivalence before timing (source-derived)

The gate ran first, against the recorded Canvas corpus
(`migration/rust/app-cases/http/courses-get-courses.toml` + `.body`):

| case | verdict | the first difference |
|---|---|---|
| `courses-get-courses` | DIFFERS | key order at `$[0]` (missing `sis_course_id`, `sis_import_id`, `integration_id`, …) |
| `accounts-get-accounts-courses` | DIFFERS | status: expected 200, got 403 |

These are the committed replay report's known failures — the port's
listing body serialises a subset of Canvas' fields, in a different key
order, and the accounts-scoped route answers 403 — so the performance
numbers below describe the port as it exists today, not an
already-equivalent port. The expectations are **source-derived**: the
corpus was recorded once from a running Canvas, and this run did not
compare against a live Rails.

## Results (2 repeats each, per-request raw JSONL in the artifact)

| metric | `rust_direct` | `edge_rails_default` | delta |
|---|---|---|---|
| correct / sent | 2,024 / 2,024 | 1,608 / 1,608 | — |
| correct throughput (mean) | 125.87 rps | 99.78 rps | −20.7% |
| correct rps min–max | 124.44–127.29 | 98.88–100.67 | |
| p50 latency | 48.4 ms | 61.3 ms | +12.9 ms |
| p95 latency | 53.2 ms | 67.0 ms | +13.8 ms |
| p99 latency | 55.6 ms | 70.1 ms | +14.5 ms |
| max latency | 63.0 ms | 78.7 ms | |
| server CPU-seconds (2 repeats) | 44.98 s | 45.80 s | +1.8% |
| CPU-s per 1,000 correct | 22.22 | 28.48 | +28.2% |
| server peak RSS | 55.19 MB | 52.77 MB | −2.42 MB |
| PostgreSQL | available, sampled | available, sampled | |

The edge configuration is throughput-bound, not CPU-bound: the per-repeat
CPU-seconds are nearly flat (r1 44.98 → r2 45.80 total seconds across
repeats), so the middleware adds wall-clock latency per request (~13 ms
p50) but almost no CPU. Note the runner's `ubuntu-latest` shares its CPUs
with the benchmark's own 6 client threads, PostgreSQL, and the runner
overhead; the numbers are evidence for the *relative* cost of the edge on
the identical request mix, not absolute production capacity. The client
(Python threads) was itself the bottleneck in both configurations
(p50 48 ms for a local request is dominated by the client), so the
edge's relative overhead (−20.7% throughput, +13 ms p50) is real but its
absolute latency share is not separable from client saturation.

## Reproduction

The runs and their artifacts (per-request JSONL for every repeat, the two
configuration summaries, `summary.csv`, and the equivalence verdicts) are
published by the workflow; the exact commands, as recorded in each
summary's `commands` field:

```sh
# inside the job's migration/ working directory, with the port up on :8099
python3 tools/parity/perf_bench.py bench \
  --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN" \
  --label rust_direct --out-dir perf \
  --concurrency 6 --warmup 40 --duration 8 --repeats 2 \
  --server-pid "$server_pid" --database-url "$DATABASE_URL"

# the edge configuration: same budget, their binary, the listing enabled
python3 tools/parity/perf_bench.py bench \
  --url http://127.0.0.1:8199 --token "$STAR_REPLAY_TOKEN" \
  --label edge_rails_default --out-dir perf \
  --concurrency 6 --warmup 40 --duration 8 --repeats 2 \
  --expected-backend rust \
  --server-pid "$edge_pid" --database-url "$DATABASE_URL"
```

`STAR_EDGE_MODE=rails-default STAR_EDGE_RUST_ROUTES="GET /api/v1/courses"
STAR_CANVAS_ORIGIN=http://127.0.0.1:1` for the second server; the
workflow (`.github/workflows/performance-evidence.yml`) is the exact,
complete recipe (build, seed, gate, both benchmarks, artifact).

## Verified vs unverified

**Verified in this run.** The harness's regression gates (25 equivalence
tests, 17 benchmark tests, 23-check self-test) ran green before any
timing; the equivalence verdicts are recorded above; both configurations
measured with zero wrong-backend / status / parse / shape errors, and the
raw per-request data is in the artifact `performance-evidence`.

**Deliberately unverified.**
- **The owner's live staging instance.** The live comparison above measures
  a pinned Canvas the job builds and boots itself. The owner's real
  instance — the one `RAILS_BASE_URL` names — is unreachable: its host does
  not resolve. `rails_comparison: unverified` still stands for THAT lane.
- **Combined Rails+Rust footprint.** The live comparison's combined row is
  `unavailable` (one pid could not be read), so the combined-resource
  question is answered per component and not as a total.
- **Production capacity.** `ubuntu-latest` hardware, a Python-threaded
  client at concurrency 6, and a 1-course database: the absolute numbers
  are not transferable; the *relative* edge overhead on the identical
  request mix is.
- **PostgreSQL load detail, for the Rails tier.** `pg_stat_database` was
  sampled for the Rust tier (available, both runs); the Rails tier's was not
  sampled at all, because no database URL was supplied for it. The per-repeat
  deltas that were collected are in the job log and in `summary.csv` rather
  than in this table.
