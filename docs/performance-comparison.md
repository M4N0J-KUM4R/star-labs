# Performance comparison protocol: courses listing

Current CI timings are **Rust-only diagnostics**. Do not infer a Rails speedup,
nginx overhead, or total-host CPU from them. `perf_bench.py` samples the Rust PID
and PostgreSQL when configured; it does not aggregate nginx, Rails, or host-wide
CPU. Missing process metrics stay `unavailable`—never fill them with zero or label
Rust-only CPU as combined CPU.

## Preconditions

1. Use a trusted staging fixture with the same seeded courses, actor, token
   permissions, pagination, and request mix on Rust and Rails. Never use production.
2. Build Rust once; record `git rev-parse HEAD`, `sha256sum target/release/star-http`,
   and the nginx version/config hash. Run both direct and proxied traffic against
   that same still-running Rust process. Nginx must be a real deployed/configured
   reverse proxy, not an in-process middleware or another Rust build.
3. Before timing, require the strict recorded equivalence check for Rust and
   Rails. A mismatch or unavailable Rails endpoint invalidates the comparison.
4. Keep concurrency, warm-up, duration, repeats, headers, and data snapshot fixed;
   alternate direct/proxy run order between repetitions to reduce warm-state bias.

## Measurements

Use the exact same bench parameters and output directory for each tier (token values
are environment-provided, never committed):

```sh
python3 tools/parity/perf_bench.py bench --url "$RUST_DIRECT_URL" --token "$TOKEN" \
  --label rust_direct --out-dir perf/compare --concurrency 6 --warmup 40 --duration 30 --repeats 5
python3 tools/parity/perf_bench.py bench --url "$NGINX_EDGE_URL" --token "$TOKEN" \
  --label rust_via_nginx --out-dir perf/compare --concurrency 6 --warmup 40 --duration 30 --repeats 5
python3 tools/parity/perf_bench.py bench --url "$RAILS_STAGING_URL" --token "$RAILS_TOKEN" \
  --label rails_staging --out-dir perf/compare --concurrency 6 --warmup 40 --duration 30 --repeats 5
```

Before those timings, run `equivalence_check.py --strict-release` with Rust and
Rails base URLs/tokens; capture its JSON verdict. Keep all commands and artifacts
together so raw JSONL and summaries remain paired.
Do not supply `--server-pid` for a process the harness does not own/measure; record
CPU/RSS as unavailable for that tier. For nginx-through-Rust, Rust PID CPU is only
the Rust process component, not total edge cost. If nginx CPU is available from
its host's trusted process telemetry, report it separately with source, interval,
and units; do not combine it with Rust CPU unless both are measured over the same
interval and attribution method.

## Required report fields

| Tier | Endpoint / artifact | p50/p95/p99 | correct req/s | CPU/RSS | Equivalence | Notes |
|---|---|---|---|---|---|---|
| Rust direct | same SHA-256 + direct listener | measured | measured | Rust-only or unavailable | pass required | fixture ID |
| Rust via nginx | same SHA-256 + nginx config hash | measured | measured | nginx and Rust separately; combined only if jointly sampled | pass required | proxy config |
| Rails staging | staging build/deploy ID | measured | measured | Rails-only or unavailable | pass required | fixture ID |

Report raw artifacts, exact commands, runtime versions, fixture identity, and
whether the Rails data snapshot is demonstrably equivalent. If any row fails
parity, is unreachable, or has missing timing, label the comparison **incomplete**;
do not publish a speedup ratio. Percentile differences are diagnostic observations,
not causal claims absent repeated controlled runs.
