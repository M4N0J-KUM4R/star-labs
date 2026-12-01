# Performance evidence — the read-only listing workflow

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
- **The Rails side of every comparison.** No Canvas staging instance is
  reachable from CI, so no Rails/Rust latency, CPU or memory comparison
  is claimed anywhere in these numbers; `rails_comparison: unverified`.
- **Combined Rails+Rust footprint.** Rails was not run (and, with no
  staging, cannot be), so the combined-resource question does not arise
  in this evidence.
- **Production capacity.** `ubuntu-latest` hardware, a Python-threaded
  client at concurrency 6, and a 1-course database: the absolute numbers
  are not transferable; the *relative* edge overhead on the identical
  request mix is.
- **PostgreSQL load detail.** `pg_stat_database` was sampled (available,
  both runs); the per-repeat deltas were collected but the summary
  published only their availability, so the tup/xact rates are in the job
  log rather than this table.
