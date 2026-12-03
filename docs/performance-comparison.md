# Performance comparison protocol: courses listing

Current CI timings are **Rust-only diagnostics**. Do not infer a Rails speedup,
nginx overhead, or total-host CPU from them. `perf_bench.py` samples the Rust PID
and PostgreSQL when configured; it does not aggregate nginx, Rails, or host-wide
CPU. Missing process metrics stay `unavailable`—never fill them with zero or label
Rust-only CPU as combined CPU.

The **protected comparison** lane of `perf_bench.py` implements the protocol
below: `perf_bench.py compare-protected` measures the owner's own Rails instance
and this branch's candidate through the shipped edge, with two separate
credentials and a live parity gate in front of the measurement. It runs in the
`performance-staging` environment, it is a manual (`workflow_dispatch`) job, and
it fails when it measures nothing. **No live comparison has been made yet** —
see *What is still unverified* at the end of this document.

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

`perf_bench.py compare-protected` measures the Rails tier and the Rust tier of the
*same* listing through the *same* front edge. Its model is fixed, so that the only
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
  before it times anything (nginx reloads asynchronously). The stamp is read from
  an error answer too: the edge stamps every answer it routes, and a backend
  answers the driver's unauthenticated probe with 401, not with 200.
* **Identical everything else.** Both tiers send the identical request mix at
  the identical budget — same concurrency, warm-up, duration, repeats, data
  snapshot — against the identical edge URL.
* **Separate credentials.** The Rails tier carries `RAILS_TOKEN` and the Rust
  tier carries `RUST_CANDIDATE_TOKEN`. One credential for both would hand the
  owner's bearer token to the candidate and the candidate's token to the owner's
  instance, so the lane refuses to run when the two are the same value, and the
  bridge in front of the approved endpoint refuses any request that does not
  carry the Rails credential. Neither value is ever published.
* **Backend attribution is required.** Every answer of a tier must carry
  `x-star-edge-backend` naming that tier's backend. A tier whose answers cannot
  be attributed is **unavailable**, never a pass; a tier whose answers carry the
  other backend is **failed**. The correctness filter is the existing
  `classify()`: a 200 whose body is a non-empty list of objects with `id` and
  `name`, served by the intended backend. Only correct answers enter the
  latency numbers.
* **A comparison needs both tiers.** The delta is published only when both
  tiers are usable. One usable tier is published as an incomplete comparison
  (verdict `incomplete`, exit 5), never as a comparison, and the run exits
  non-zero so the job that ran it cannot stay green over it.

### Live parity comes first

Before anything is measured, the candidate and the owner's Rails instance have
to have answered the recorded `GET /api/v1/courses` case, live, the same way.
The verdict is the strict release verdict of `equivalence_check.py
--strict-release`, and the lane refuses to measure without it: a report that is
not a live verdict, or that carries a mismatch, refuses the run (exit 4) before
anything is started. A measurement taken against two backends that do not agree
is not a comparison.

### The HTTPS upstream: the runner-local bridge

The shipped edge proxies plain HTTP upstreams (`proxy_pass
http://$star_edge_upstream;`) and the owner's approved instance is HTTPS, so the
edge cannot reach it as it ships. The lane puts a **runner-local bridge** in
front of the edge's Rails upstream:

* It binds `127.0.0.1` only, forwards to one endpoint only, and is started and
  stopped by the driver. It is private to the run.
* It opens a **verified** TLS session to the approved endpoint: the certificate
  chain and the hostname are both checked, because the owner's bearer token
  travels over that session.
* It sets the `Host` header to the approved endpoint's host, so the approved
  instance answers as itself rather than as the runner's loopback address.
* It refuses any request that does not carry the Rails credential, so the
  candidate's own credential cannot reach the owner's instance even if the edge
  routes a tier wrongly.
* It is its own process, so its CPU and memory are its own: they are sampled
  and published as the `tls_bridge` component of the measured footprint.

The edge configuration stays the shipped one: only the addresses are
substituted, under the same drift rule as every other run. The alternative — an
HTTPS-capable edge — would mean injecting `proxy_ssl_*` directives the shipped
file does not have, and measuring an edge configuration that does not exist in
staging; the bridge's cost is one extra loopback hop in the Rails tier, which
is stated with the numbers rather than hidden.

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
the cutover posture the owner is deciding about. In the protected lane the
runner-local bridge in front of the approved endpoint is a named component too
(`tls_bridge`), because it is a process of the measured path.

A stack part that is not a process on this host — a Rails instance in another
data centre — cannot be in that total. The row then says so (`available:
false` with the reason, and the per-part `components` breakdown) rather than
quietly summing the parts that happen to be local. A partial sum would read as
the footprint of the whole stack, and it is not.

### What it never publishes

The Rails endpoint is redacted the way the `staging-safe` lane redacts its
target: the published summary carries a placeholder, and every published string
is scrubbed of the endpoint in every form it can appear in. Neither bearer
token is ever published, and the payload is checked for both before it is
written — a payload that still carries one is not written at all. The candidate's
own address and the edge's loopback URL *are* published: they are the identity of
what was measured, and they are not secrets. The published payload names **which
setting** each tier carried (`RAILS_TOKEN`, `RUST_CANDIDATE_TOKEN`) and prints
neither value.

### The protected settings

The protected lane takes everything from the `performance-staging` environment,
read from the process environment, never from a command line:

| Setting | Kind | What it is |
|---|---|---|
| `RAILS_BASE_URL` | secret | the approved Rails staging endpoint (HTTPS, the approved host) |
| `RAILS_TOKEN` | secret | the Rails staging credential — the Rails tier's credential |
| `RAILS_STAGING_HOST` | variable | the one host the owner approves for the comparison |
| `RUST_CANDIDATE_TOKEN` | secret | the Rust candidate's own credential — the Rust tier's credential |

A missing setting is named, with the command that sets it:

```sh
gh secret set RAILS_BASE_URL --env performance-staging --repo M4N0J-KUM4R/star-labs
gh secret set RAILS_TOKEN --env performance-staging --repo M4N0J-KUM4R/star-labs
gh variable set RAILS_STAGING_HOST --env performance-staging --repo M4N0J-KUM4R/star-labs
gh secret set RUST_CANDIDATE_TOKEN --env performance-staging --repo M4N0J-KUM4R/star-labs
```

The candidate's credential may be a job-local fixture token instead of a
protected secret; it is never the Rails credential, and the lane refuses to run
when the two are the same value.

### Running it

```sh
cd migration
python3 tools/parity/perf_bench.py compare-protected \
  --rust-upstream "http://127.0.0.1:8099" \
  --out-dir perf/compare \
  --parity-report perf/compare/parity.json \
  --concurrency 6 --warmup 40 --duration 8 --repeats 2 \
  --rust-pid "$RUST_PID" \
  --database-url "$DATABASE_URL" \
  --nginx /usr/sbin/nginx
```

`compare-protected --preflight` checks the settings and stops — it starts
nothing and sends nothing — so a job can fail fast, with the missing setting
named, before it builds anything.

Artifacts: `perf/compare/compare.json` (both tiers, the delta, the combined
footprint, the verdict, the credential split and the parity verdict),
`perf/compare/compare__canvas.json` and
`compare__rust.json` (the per-tier summaries), `perf/compare/compare__<tier>__r<n>.jsonl`
(the raw per-request rows), `perf/compare/summary.csv` (the evidence table,
one row per tier plus the combined row) and `perf/compare/parity.json` (the
live parity verdict the measurement was taken under).

Exit codes: `0` both tiers usable and the comparison published; `3` a tier
failed its checks (wrong backend, or answers that were not correct); `4` the
inputs were refused (a missing protected setting, an endpoint that is not the
approved HTTPS one, one credential for both tiers, no passing parity report, a
drifted configuration); `5` a tier was unavailable, so nothing was compared.
**A run that publishes no comparison never exits 0.**

The local lane (`perf_bench.py compare`) keeps the plain-HTTP rule: its
`--rails-upstream` has to be a plain `http` URL, because the shipped edge
proxies plain HTTP upstreams, and an `https` instance there is reported as an
unavailable tier rather than measured. The protected lane reaches an HTTPS
approved instance through the runner-local bridge described above.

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
  scripted opener, a scripted edge and a fake bridge, no request on a port, no
  nginx, no binary and no database. The first live run is the CI job's, and it
  needs the owner to configure the `performance-staging` environment and to
  approve the run.
* **The `performance-staging` environment has no settings yet.** Until the
  owner sets `RAILS_BASE_URL`, `RAILS_TOKEN` and `RAILS_STAGING_HOST` there,
  the protected job fails at its preflight, naming each missing setting and the
  command that sets it. That is the intended behaviour: the lane is the owner's
  real instance or it does not run.
* **The Rails tier's own footprint is not on the runner.** An approved instance
  on another host contributes no process to sample, so the combined total is
  reported unavailable with the per-part `components` breakdown rather than as a
  partial sum. The runner-local bridge's own CPU and memory *are* on the runner
  and are sampled as the `tls_bridge` component.
* **No live nginx-overhead number.** The per-tier CPU is the serving
  backend's own process CPU; the edge's CPU is in the combined row only, and
  only when every component was sampled. A separate nginx-only measurement
  (the same listing served directly against the edge with both stacks up) is
  not implemented.
* **The PostgreSQL load numbers have never been published.** They are now
  persisted per repeat and land in `summary.csv`, but the recorded live
  configurations have not produced them; the CI job's comparison will be the
  first to carry them.
* **The parity verdict is the gate's, not the driver's.** The compare driver
  proves shape and backend attribution; it does not compare the two backends'
  answers itself. It requires the strict release verdict of
  `equivalence_check.py --strict-release` — live answers from the candidate and
  from the Rails instance against the recorded case — and measures nothing
  without it.
* **The bridge is one extra hop in the Rails tier.** The approved instance is
  HTTPS and the shipped edge proxies plain HTTP, so the Rails tier is measured
  through the runner-local bridge. Its overhead is inside the Rails tier's
  numbers. The comparison is therefore conservative with respect to the Rust
  tier, and the numbers say so rather than hiding it.
