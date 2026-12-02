# Performance comparison protocol: courses listing

Current CI timings are **Rust-only diagnostics**. Do not infer a Rails speedup,
nginx overhead, or total-host CPU from them. `perf_bench.py` samples the Rust PID
and PostgreSQL when configured; it does not aggregate nginx, Rails, or host-wide
CPU. Missing process metrics stay `unavailable`—never fill them with zero or label
Rust-only CPU as combined CPU.

The `compare` mode of `perf_bench.py` implements the protocol below. **No live
comparison has been made yet** — see *What is still unverified* at the end of this
document.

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

## The compare driver: the protocol it implements

`perf_bench.py compare` measures the Rails tier and the Rust tier of the *same*
listing through the *same* front edge. Its model is fixed, so that the only
difference between the two numbers is the backend that answered:

* **One edge.** One nginx process, one listening port, one rendered
  configuration. The driver renders the shipped `infra/star-edge/nginx.conf` with
  this run's addresses, under the same drift rule `star_edge_check.py` applies:
  every environment-specific directive carries a value that appears exactly once
  in the shipped file, and the driver asserts that before substituting anything.
  A drifted configuration refuses the run (exit 4) — a driver that rendered
  something other than what staging runs would prove nothing.
* **The driver renders and starts the edge itself.** It does not drive a
  deployed edge. The two tiers differ by the allowlist file alone, and the
  allowlist is a file this run owns: flipping a tier in a deployed edge would
  change the posture of a live site to make a measurement.
* **Two tiers, one allowlist apart.** Tier `canvas` is the shipped
  `infra/star-edge/enabled.map` exactly as it ships — nothing enabled, so the
  listing goes to the default upstream, Rails. Tier `rust` is the same file with
  exactly one enabled pair, `"~^GET /api/v1/courses$" star_edge_rust;`, so the
  listing goes to star-http. Nothing else differs. The edge is reloaded between
  the tiers, and the driver waits until the edge answers with the tier's backend
  before it times anything (nginx reloads asynchronously).
* **Identical everything else.** Both tiers send the identical request mix at
  the identical budget — same concurrency, warm-up, duration, repeats, token,
  data snapshot — against the identical edge URL.
* **Backend attribution is required.** Every answer of a tier must carry
  `x-star-edge-backend` naming that tier's backend. A tier whose answers cannot
  be attributed is **unavailable**, never a pass; a tier whose answers carry the
  other backend is **failed**. The correctness filter is the existing
  `classify()`: a 200 whose body is a non-empty list of objects with `id` and
  `name`, served by the intended backend. Only correct answers enter the
  latency numbers.
* **A comparison needs both tiers.** The delta is published only when both
  tiers are usable. One usable tier is published as an incomplete comparison
  (verdict `incomplete`, exit 5), never as a comparison.

### The metrics it reports, per tier

| Metric | Source | Unavailable when |
|---|---|---|
| correct / sent | the correctness filter | never |
| correct req/s (mean, min, max) | correct answers over the wall clock | never |
| p50 / p95 / p99 / max latency (ms) | correct answers only, nearest-rank | never |
| server CPU-seconds | `/proc/<pid>/stat` of the serving backend | no pid, or no `/proc` |
| CPU-s per 1,000 correct requests | server CPU-seconds over correct answers | no CPU, or no correct answer |
| peak RSS (MB) | the serving backend's sampled peak RSS | no pid, or no `/proc` |
| PostgreSQL load | `pg_stat_database` deltas, published **per repeat** | the database is unreachable, or no database URL |

The per-repeat PostgreSQL samples are in the published summary (`pg`, one entry
per repeat, in repeat order) and their detail is in the evidence table
(`summary.csv`: `pg_numbackends_max`, `pg_xact_commit_per_s`,
`pg_xact_rollback_per_s`, `pg_tup_returned_per_s`). A cell that could not be
measured is **empty**, never zero.

### The combined footprint

With **both stacks up** — Rails and star-http and nginx simultaneously — the
footprint is the sum of the CPU-seconds and of the peak RSS over **all** the
sampled processes: the nginx master, its workers, the Rails process and the
star-http process. It is published as its own row, labelled
`combined_edge_rails_rust`, over the Rust tier's window, because that window is
the cutover posture the owner is deciding about.

A stack part that is not a process on this host — a Rails instance in another
data centre — cannot be in that total. The row then says so (`available:
false` with the reason, and the per-part `components` breakdown) rather than
quietly summing the parts that happen to be local. A partial sum would read as
the footprint of the whole stack, and it is not.

### What it never publishes

The Rails endpoint is redacted the way the `staging-safe` lane redacts its
target: the published summary carries a placeholder, and every published string
is scrubbed of the endpoint in every form it can appear in. The bearer token is
never published, and the payload is checked for both before it is written — a
payload that still carries one is not written at all. The candidate's own
address and the edge's loopback URL *are* published: they are the identity of
what was measured, and they are not secrets.

### Running it

```sh
cd migration
python3 tools/parity/perf_bench.py compare \
  --rails-upstream "$RAILS_BASE_URL" \
  --rust-upstream "http://127.0.0.1:8099" \
  --token "$STAR_REPLAY_TOKEN" \
  --out-dir perf/compare \
  --concurrency 6 --warmup 40 --duration 8 --repeats 2 \
  --rails-pid "$RAILS_PID" --rust-pid "$RUST_PID" \
  --database-url "$DATABASE_URL" \
  --nginx /usr/sbin/nginx
```

Artifacts: `perf/compare/compare.json` (both tiers, the delta, the combined
footprint, the verdict), `perf/compare/compare__canvas.json` and
`compare__rust.json` (the per-tier summaries), `perf/compare/compare__<tier>__r<n>.jsonl`
(the raw per-request rows) and `perf/compare/summary.csv` (the evidence table,
one row per tier plus the combined row).

Exit codes: `0` both tiers usable and the comparison published; `3` a tier
failed its checks (wrong backend, or answers that were not correct); `4` the
inputs were refused (no token, a drifted configuration, an upstream the shipped
edge cannot proxy); `5` a tier was unavailable, so nothing was compared.

**The shipped edge proxies plain HTTP upstreams** (`proxy_pass
http://$star_edge_upstream;`), so the Rails instance has to be reachable over
plain HTTP from the host that runs the driver. An `https` Rails instance has to
be reached through TLS termination in front of the edge; the driver then
reports the Rails tier unavailable with that reason rather than measuring the
edge's own error.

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

## Staging-safe measurements

The commands above name their endpoints on the command line. That is fine
for a local fixture and wrong for a protected staging instance, so
`perf_bench.py staging-safe` runs the same measurement without disclosing
the endpoint or the credential: the target and the credential come from
the environment, the target has to name the one hostname the owner
approved (`STAR_PERF_APPROVED_HOST`, loopback included), a redirect is
refused rather than followed, the summary records a placeholder instead
of the URL, no database is contacted, and the run fails when any measured
request was not correct or was served by the wrong backend.

```sh
cd migration
STAR_PERF_TARGET_URL="$STAGING_BASE_URL" STAR_PERF_TOKEN="$STAGING_TOKEN" \
STAR_PERF_APPROVED_HOST="$STAGING_HOST" \
  python3 tools/parity/perf_bench.py staging-safe \
  --expected-backend rust --label staging_rust --out-dir perf \
  --concurrency 6 --warmup 40 --duration 8 --repeats 2
```

**Both targets must pass the strict equivalence gate first**
(`equivalence_check.py --strict-release`). What this benchmark proves is
correctness of shape and backend attribution — a measured response counts
only when it is a 200 with the listing's shape and the intended backend's
header — not parity with the recorded Canvas corpus. Parity is the
gate's verdict; do not read this lane's numbers as a parity result.

**No staging-safe measurement has been made.** The lane's tests are
synthetic — a scripted opener, no request, no network — and this
repository holds no staging endpoint, credential or owner approval to run
it against. The live numbers behind this protocol remain the Rust-only
CI diagnostics recorded in `migration/docs/performance-evidence.md`; the
Rails side of every comparison is still unverified.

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

## What is still unverified

Everything below is a gap the compare driver does **not** close by itself. Each
one is a reason a published number is absent rather than zero.

* **No live comparison has been made.** The driver's tests are synthetic — a
  scripted opener and a scripted edge, no request on a port, no nginx, no
  database. The first live run is the CI job's, and it needs an owner-supplied
  Rails instance.
* **The Rails tier needs a plain-HTTP Rails instance.** The shipped edge
  proxies plain HTTP upstreams, so an `https` Rails instance cannot be an
  upstream of it. Until one is reachable over plain HTTP from the runner, the
  Rails tier is reported unavailable and the job publishes no comparison.
* **The combined footprint needs both stacks on one host.** A Rails instance
  on another host contributes no process to sample, so the total is reported
  unavailable with the per-part `components` breakdown rather than as a
  partial sum. Measuring it needs a Rails instance on the same machine as the
  edge and the candidate.
* **No live nginx-overhead number.** The per-tier CPU is the serving
  backend's own process CPU; the edge's CPU is in the combined row only, and
  only when every component was sampled. A separate nginx-only measurement
  (the same listing served directly against the edge with both stacks up) is
  not implemented.
* **The PostgreSQL load numbers have never been published.** They are now
  persisted per repeat and land in `summary.csv`, but the recorded live
  configurations have not produced them; the CI job's comparison will be the
  first to carry them.
* **The equivalence gate is still the parity verdict.** The compare driver
  proves shape and backend attribution, not parity with the recorded Canvas
  corpus. A comparison may only be read after
  `equivalence_check.py --strict-release` passes for both backends.
