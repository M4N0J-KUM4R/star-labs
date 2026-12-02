# Parity scoreboard

Deterministic measurement of Canvas LMS -> Rust migration coverage. Stdlib-only
Python 3; no network, timestamps, or Canvas source in this repository.

## Commands

Refresh the committed manifest from a local Canvas checkout (not committed, keep
the path outside this repo):

```sh
cd migration
python3 tools/parity/parity.py manifest \
  --canvas-src /path/to/canvas-lms \
  --out parity/canvas_manifest.json
```

Regenerate the scoreboard from the current Rust tree:

```sh
cd migration
python3 tools/parity/parity.py report \
  --manifest parity/canvas_manifest.json \
  --star-src . \
  --out parity
```

CI (`.github/workflows/parity.yml`) runs only `report`; it never checks out
Canvas.

## Publishing from CI

`report` is deterministic, so CI commits its own output (issue #74). The
`publish` job downloads the `parity-report` artifact from the `parity` job and
commits those exact bytes — nothing is recomputed, so the branch and the
artifact cannot disagree.

- Target: the `parity-data` branch, not `main`. The `Phase 4 main gate` ruleset
  puts `main` behind a `pull_request` rule with no bypass actors, so a workflow
  token cannot write there and every main write stays under the coordinator's
  exact-SHA merge gate (issue #20).
- Trigger: every `push` to `main` (i.e. after each merge). `workflow_dispatch`
  with `publish=yes` rehearses the same code path from a lane branch.
- Committed: `report.md`, `coverage.json`, `baseline.json`.
  `canvas_manifest.json` is an input and is never republished.
- Runs are no-ops when the numbers have not moved; a coverage regression fails
  the `parity` job (baseline guard above), which skips `publish` and leaves the
  last good numbers in place.
- `migration/parity/` on `main` stays as the ratchet input and as the seed for
  the first data-only commit; read `parity-data` for live numbers. As of
  2026-11-18 main's copy said 244/1403 while CI measured 481/1403.

Refresh the branch by hand (normally unnecessary):

```sh
gh workflow run "Parity scoreboard" --ref main -f publish=yes
```

Route totals only move when a human refreshes the manifest from a Canvas
checkout — CI has no Canvas source, so "live" means live against the committed
manifest.

## Baseline policy

`parity/baseline.json` stores the implemented REST route count. `report` exits
non-zero when the current count is below the baseline, so coverage cannot
regress. A higher count ratchets the baseline up. On regression the failing run
still writes `coverage.json` and `report.md` but leaves the baseline untouched.

## Output schema

- `canvas_manifest.json` — `routes[]` (`verb`, `path`, `normalized_path`,
  `controller`, `action`, `ui_referenced`) plus `counts` for API routes,
  controllers, GraphQL files/types/mutations, models, UI feature dirs, JS/TSX
  files, ERB views, js_env files/call sites, and UI `/api/v1` references;
  plus `graphql_type_names[]` and `graphql_mutation_names[]` (the Canvas
  GraphQL operation-name inventories, see below).
- `coverage.json` — `summary` (implemented/total and 0.1%-rounded percentages),
  `controllers` (only controllers with coverage), `implemented_routes`,
  `unmatched_star_routes` (extras), and `graphql` (per-name coverage:
  implemented/missing type and mutation names, the rename map, and star
  names with no Canvas counterpart).
- `report.md` — human-readable summary, per-controller table, GraphQL
  operation coverage (implemented + missing name lists), extras table,
  limitations.
- `baseline.json` — `implemented_rest_routes` and the ratchet policy.

## Measurement rules

- Canvas routes are verb declarations inside `ApiRouteSet.draw` blocks, plus
  Rails `resources` declarations and `%w[...].each` context loops. `resources`
  expands to the API defaults (GET/POST collection, GET member, PATCH/PUT and
  DELETE member), honoring `only:`/`except:`, `path:`, `controller:`, and
  nesting. Context loops expand every value with `#{context}`,
  `#{context.pluralize}`, `:#{context}_id`, and `#{path_prefix}`
  substitutions (including the tuple form).
- Rails also registers the form verbs (`GET <collection>/new`,
  `GET <member>/edit`) for every `resources`/`resource`, but Canvas only
  *serves* the ones whose controller action and view both exist, so the
  extractor keeps those through `SERVED_FORM_PAGES` and drops the rest as
  dead surface (the constant's comment carries the file:line proof for each
  kept and each dropped page). This is why the API denominator is unchanged
  by the rule: `/api/v1/groups/new` has an action but no template.
- A bare symbol route inside an explicit `collection do` block (`get
  :syllabus`, `post :reorder`) lands on the collection path, not the member
  path — Canvas has both shapes, and mixing them up misplaces ~30 web rows
  such as `courses/:course_id/assignments/syllabus`
  (canvas-src/config/routes.rb:344-346).
- Conditional context prefixes of the form
  `prefix = ((context == "global") ? context : "#{context}s/:#{context}_id")`
  are evaluated per loop binding, and `if`/`unless context == "literal"` guards
  filter the bindings. This expands the `outcome_groups_api` routes to
  `courses/...`, `accounts/...`, and `global/...`. Other runtime interpolations
  are left as `{}` and cannot match concrete Rust paths.
- Normalization strips `/api/v1` and collapses `:param`, `{param}`, and
  interpolations to `{}`; UI literals additionally collapse numeric segments.
- Rust routes are `.route("path", get|post|put|delete|patch(...))` calls in
  `crates/*/src/*.rs`, including multi-line calls and chained methods (one call
  can register several verb/method pairs). Axum's `nest("/api/v1", ...)` mount
  in `star-http` is assumed.
- Matching is by `(verb, normalized path)`. Star paths with no Canvas match are
  reported as extras; many are deliberate flat-path deviations (for example
  `/assignments/{id}` where Canvas uses `/courses/{course_id}/assignments/{id}`)
  or auth/dashboard/health routes Canvas does not expose.
- GraphQL parity is measured by operation name. Canvas names come from
  `app/graphql/types/*_type.rb` (the `graphql_name` when declared, else the
  class name minus a trailing `Type` — graphql-ruby's default) and from
  `app/graphql/mutations/**` (classes whose superclass chain reaches
  `Mutations::BaseMutation`, camelCased to their mutation field names). A
  Canvas type file can define several GraphQL types, so the inventories are
  per-name while the denominators stay the file counts (170 / 110). Rust names
  come from `crates/star-graphql/src/*.rs`: `#[Object]` impl targets and
  async-graphql derives (`SimpleObject`, `Interface`, `Union`, `InputObject`,
  `Enum`, `MergedObject`), and mutation fields from `#[Object]` impls on the
  `Mutation` root or `*Mutations` containers. Four deliberate star renames are
  mapped to their Canvas graphql_names before matching: `CourseSection` ->
  `Section`, `EnrollmentTerm` -> `Term`, `DiscussionTopic` -> `Discussion`,
  `QuizQuestion` -> `QuizItem` (each documented in the star-graphql module doc
  comments). Canvas's committed `schema.graphql` is NOT used as a source: it
  drifts from the source tree (it still lists the removed
  `*AccountDomainLookup` mutations).
- UI is 0 because the Rust workspace has no frontend; schema tables count
  `CREATE TABLE` in `star-db` migrations (sqlx bookkeeping excluded).

## Performance evidence

`equivalence_check.py` and `perf_bench.py` are the performance-evidence
pair: equivalence is proven against the recorded corpus before anything is
timed, and only correct responses are measured.

```sh
cd migration
# the gate first: compare the port's answer with the recorded Canvas case
python3 tools/parity/equivalence_check.py \
  --cases rust/app-cases/http --listings \
  --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN" \
  --out perf/equivalence.json

# then the benchmark: same snapshot, same actor, same warm-up, mix,
# concurrency and duration; raw per-request JSONL plus a summary
python3 tools/parity/perf_bench.py bench \
  --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN" \
  --label rust_direct --out-dir perf \
  --concurrency 6 --warmup 40 --duration 8 --repeats 2 \
  --server-pid "$server_pid" --database-url "$DATABASE_URL"
```

What the gate compares: status, `content-type`, the `link` header's
pagination fingerprint (rels and their `page`/`per_page` query, host
wildcarded the way the corpus records it), `x-canvas-user-id`, and the
body: array element order, object fields and values must match;
object member order is ignored. `[..]` is the corpus wildcard.

What diagnostic timing counts: a 200 with basic course-list shape served
by the intended backend
(`x-star-edge-backend` through the pilot edge). Wrong backend, status,
parse and shape errors are bucketed and reported, never mixed into the
latency numbers. p95/p99 use the nearest-rank definition; the tests pin
the arithmetic. CPU-seconds per 1,000 correct responses come from
`/proc/<pid>` of the server the harness measured; peak memory likewise;
PostgreSQL load from `pg_stat_database` deltas, recorded as
`available: false` with the reason when the database is not reachable.

The PostgreSQL load is published **per repeat**, not only as a boolean:
the summary's `pg` list holds one sample per repeat in repeat order, and
`summary.csv` carries the detail columns
(`pg_numbackends_max`, `pg_xact_commit_per_s`, `pg_xact_rollback_per_s`,
`pg_tup_returned_per_s`). A load number that could not be measured is an
empty cell in the table and `null` in the summary, with the reason in
`pg_reason` — never a zero, which would read as "measured, and it was
nothing".

### The compare lane: two tiers through one edge

`perf_bench.py compare` measures the **Rails tier** and the **Rust tier**
of the same listing through the **same** front edge, so the only
difference between the two numbers is the backend that answered.

* **One edge, one port, two tiers.** The driver renders the shipped
  `infra/star-edge/nginx.conf` with this run's addresses and starts it.
  It does not drive a deployed edge: the tiers differ by the allowlist
  file alone, and the allowlist is a file the run owns — flipping a tier
  in a deployed edge would change the posture of a live site to make a
  measurement.
* **The drift rule.** Every environment-specific directive the driver
  substitutes carries a value that appears **exactly once** in the
  shipped file, and the driver asserts that before substituting. A
  drifted configuration refuses the run: a driver that silently rendered
  something other than what staging runs would prove nothing. This is
  the same rule `star_edge_check.py` applies to the same file.
* **The two tiers.** `canvas` is the shipped `enabled.map` exactly as it
  ships — nothing enabled, so the listing goes to Rails. `rust` is the
  same file with exactly one enabled pair,
  `"~^GET /api/v1/courses$" star_edge_rust;`, so the listing goes to
  star-http. The edge is reloaded between the tiers and the driver waits
  until the edge answers with that tier's backend before it times
  anything, because nginx reloads asynchronously.
* **Identical everything else.** Same request mix, same concurrency,
  warm-up, duration and repeats, same token, same data snapshot, same
  edge URL.
* **Attribution is required.** Every answer of a tier has to carry
  `x-star-edge-backend` naming that tier's backend. A tier whose answers
  cannot be attributed is **unavailable**, never a pass; a tier whose
  answers carry the other backend is **failed**. The correctness filter
  is the existing `classify()`, so there is one notion of correctness.
* **A comparison needs both tiers.** The delta is published only when
  both tiers are usable; one usable tier is published as an incomplete
  comparison, never as a comparison.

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

Artifacts: `compare.json` (both tiers, the delta, the combined footprint,
the verdict), `compare__canvas.json` and `compare__rust.json` (the per-tier
summaries), `compare__<tier>__r<n>.jsonl` (the raw per-request rows) and
`summary.csv` (the evidence table: one row per tier plus the combined
row).

**The combined footprint** is the footprint of the whole edge with **both
stacks up** — Rails and star-http and nginx simultaneously — published as
its own row, labelled `combined_edge_rails_rust`, over the Rust tier's
window: the sum of the CPU-seconds and of the peak RSS over the nginx
master, its workers, the Rails process and the star-http process. A part
of the stack that is not a process on this host (a Rails instance on
another machine) cannot be in that total: the row then reports
`available: false` with the reason and the per-part `components`
breakdown, rather than summing the parts that happen to be local. A
partial sum would read as the footprint of the whole stack, and it is not.

**The Rails endpoint is redacted** the way the staging-safe lane redacts
its target, and the bearer token is never published: the payload is
scrubbed of both and then checked for both before it is written, and a
payload that still carries one is not written at all. The candidate's own
address and the edge's loopback URL are published — they are the identity
of what was measured.

**The shipped edge proxies plain HTTP upstreams**, so the Rails instance
has to be reachable over plain HTTP from the host that runs the driver;
an `https` instance has to be reached through TLS termination in front of
the edge. The driver reports the Rails tier unavailable with that reason
instead of measuring the edge's own error.

The lane's tests (`test_perf_bench.py`, `CompareDriver`, `CompareVerdicts`,
`CompareFootprint`, `CompareEdgeRendering`) drive a scripted edge and a
scripted opener, so they make no request, start no nginx and touch no
database.

### The staging-safe lane

`perf_bench.py staging-safe` measures a protected staging endpoint
without disclosing it. The endpoint and the credential come from the
environment (`STAR_PERF_TARGET_URL`, `STAR_PERF_TOKEN`), never from the
command line, so neither sits in the process table nor in the command the
summary records. The owner approves exactly one hostname in
`STAR_PERF_APPROVED_HOST`, and the target has to name that hostname
exactly — a loopback target is no exception and needs the owner's
explicit approval too. Every check runs offline, before a request is
sent. A redirect is refused, never followed; a known production host is
refused outright; a non-loopback target has to be HTTPS.

Nothing about the endpoint is published: the summary records
`"[redacted]"` instead of the URL, the per-request JSONL records only the
known backend labels (`rust`, `canvas`) and maps every other response
value to `unrecognized`, and every published string is scrubbed of the
protected values. The lane contacts **no database**: the PostgreSQL load
numbers are reported unavailable rather than sampled, because a database
URL would be an arbitrary address this lane has no approval for.

The lane is refused (exit 3) when any measured request was not correct
or was served by the wrong backend — `--expected-backend` is required and
must be one of the allowed labels, because without it a wrong-backend
answer cannot be told apart from a correct one. Exit 4 means the inputs
were refused. CPU and RSS stay unavailable unless the harness owns the
measured process; they are never invented.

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
correctness of shape and backend attribution, not parity with the
recorded Canvas corpus: a measured response is counted only when it is a
200 with the listing's shape and the intended backend's header. Parity is
the gate's verdict, not this lane's.

The lane's own tests (`test_perf_bench.py`, `StagingSafeMode`) drive a
scripted opener, so they make no request and touch no network.

Both tools are stdlib-only and carry their own regression tests
(`test_equivalence_check.py`, `test_perf_bench.py`) and a stub-upstream
self-test (`perf_bench.py self-test`) that prove the gate can turn red
and the benchmark refuses to count incorrect responses. CI:
`.github/workflows/performance-evidence.yml`. The expectations are
source-derived — recorded once from a running Canvas — and a live Rails
comparison remains unverified until a staging URL exists; the summary
says so rather than leaving the gap silent.

### The CI comparison job

`.github/workflows/performance-evidence.yml` has a `compare` job that
builds the candidate, installs nginx, seeds the replay database and runs
`perf_bench.py compare` against the **same** edge for both tiers. It
archives the raw per-request JSONL, the per-tier summaries, `summary.csv`
and the comparison summary with the deltas.

The job is honest about what it measured. Exit 3 (a tier failed its
checks) and exit 4 (the driver refused its inputs) fail the job. Exit 5
— a tier was unavailable, usually because no Rails instance is reachable
from the runner — leaves the job green and the job summary says
**no comparison is published**: one usable tier is not a comparison, and a
Rust-only number is never presented as one. The Rails instance comes from
the protected environment's `RAILS_BASE_URL` secret; it has to be
reachable over plain HTTP, because the shipped edge proxies plain HTTP
upstreams.

The protocol this job implements is written down in
`docs/performance-comparison.md`, together with the metric list and the
gaps that are still open.
