# Canvas Rails to Rust migration completion handoff

**Release decision: keep live traffic and all production writes on Rails.**
The Rust pilot has tested routing and deployable binaries. It does not yet
have a green combined replay, a passing live comparison for the pilot
route, or a verified performance win. Full replacement also requires
historical-data reconciliation, working background effects, GraphQL
operation parity and browser parity.

The behavioral reference is Canvas Rails at `1c9f0bb`, as pinned by the
workspace migration plan. Use the pinned source and recordings, not current
upstream behavior. This handoff supersedes older status counts, not the
scope of that plan.

## 1. Verified checkpoint

Audited draft: [#281](https://github.com/M4N0J-KUM4R/star-labs/pull/281)
at `9c3827b8b7f00210bb9dd30fd9ef09b330cdd29f`. Its base is the integration
branch `p5/crate-wave-1`; it is not a release from `main`.

| Signal | Verified result | What it does not prove |
|---|---|---|
| [Production artifact matrix](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46502997489) | glibc and musl built; both release binaries booted on isolated PostgreSQL with `pg_trgm` starting in either `public` or `extensions`. Exact SQLx versions and checksums passed. | Hosted provider privileges, a real Rails data upgrade, or post-write recovery. |
| [Rust validation](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46502984611) and [browser smoke](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46502984499) | All four test shards and 31 Playwright smoke tests passed. | Comparative Rails parity or coverage of every Canvas UI workflow. |
| [Canvas replay](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46502984266) | Offline nginx rollback passed. Fresh replay matched **155/460**, versus **176/460** committed. The gate flagged **23 newly failing** and **3 newly passing** cases after its order-dependent exclusions. | The candidate cannot be accepted by merely replacing the committed report. |
| [Schema parity](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46502984487) | The CI gate passed; **506 reference columns across 67 tables** and **3 embedding tables** were still missing. | A schema gate pass does not import or reconcile data. |
| [Performance evidence](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/46502984402) | Diagnostic equivalence was **0/2**. `GET /api/v1/courses` omitted `sis_import_id`; the account-scoped listing returned **403** where Canvas returned **200**. | No live Rails/nginx comparison was made; the strict lane did not run. |

The checked-in inventory shows 1,405/1,405 REST route pairs registered,
but only 28/222 API controller families have a recorded Rails comparison.
The GraphQL inventory recognizes 244/246 object type names and 100/100
mutation names. Treat those as inventory, not percent migrated.

## 2. First unblock the read-only pilot

1. **Restore the replay baseline without accepting regressions.** In the
   audited run, teacher enrollment role ID 44 and teacher overrides keyed to
   ID 2 disagreed. A fixture-only follow-up keeps those references in the
   same ID system; it does not change a Rails expectation or authorize more
   operations. Verify that the assignment, group and external-tool deletes
   remain denied and that the dependent reads recover in a fresh run.
   Any remaining regression needs an explanation and a focused test before
   committing a new report. Keep failing bodies and status transitions
   separate from known order-dependent cases; do not enlarge the exclusions.
2. **Prove the selected GET.** The replay workaround places account 6 under
   account 5, while the recorded account answer describes account 6 as a
   root. This is a leading explanation for the missing root-scoped
   `sis_import_id`, not a confirmed runtime fix. Do not globally relax
   `manage_sis` or remove that workaround from the mutation corpus before
   checking why it was introduced. Prove expected SIS visibility, account
   isolation, filters and multi-page `Link` behavior against a clean,
   equivalent Rails/Rust fixture. Keep the account-scoped listing on Rails
   until its own authorization and pagination pass.
3. **Benchmark the same candidate through the real nginx edge.** Configure
   the protected `performance-staging` environment and use non-production
   Rails and Rust with the same data, actors and request mix. See
   [comparison protocol](performance-comparison.md). Require equivalent
   responses, report p95/p99, CPU per 1,000 correct requests, memory and
   PostgreSQL load, and include the combined footprint if both stacks stay
   up. Do not convert a diagnostic timing into a speed claim.
4. **Run release checks before enabling one GET.** Obtain the exact candidate
   artifacts, verify the intended database provider and rehearse rollback at
   the external nginx edge with Rust offline. The checked-in allowlist
   stays empty until all of these pass. No Rust writes or background jobs in
   the first pilot. See [cutover runbook](production-cutover.md).

## 3. Historical data and reconciliation — MIG-16

[Issue #76](https://github.com/M4N0J-KUM4R/star-labs/issues/76) is open.
The release matrix proves migrations from an empty database. The
[synthetic rehearsal script](../scripts/rr-release-rehearsal.sh) starts
from a synthetic older **Rust** schema and is a separate, not-yet-verified
rehearsal on the current candidate; neither is an end-to-end conversion
of historical Rails data. No approved sanitized Rails snapshot or
matching attachment objects were available for this checkpoint.

### Inputs the operator needs to provide

- An approved sanitized PostgreSQL snapshot from the pinned Rails version,
  including representative tenants or shards, and a matching object
  inventory with a sample of actual staged file bytes. Supply access through
  the staging secret mechanism, not in chat, Git, or fixtures.
- An isolated target database and object-store namespace. Record the source
  snapshot ID and extraction time, source version, row/object manifest,
  target candidate SHA, and import run ID. Agree on the write-freeze or
  delta-replay procedure and recovery objectives before planning cutover.

### First implementation slice

Start from [the schema mapping](../migration/docs/schema-mapping.md), but
verify each target against the code that reads it. Import two synthetic
tenants from a **Rails-shaped source** into a fresh Rust schema:
accounts and hierarchy → users/pseudonyms → terms, courses and sections →
roles and enrollments → assignments, submissions and grades → attachments
and file bytes. Record explicit mappings for IDs, shard/context keys,
timestamps, states and nulls. Preserve external IDs where possible; when a
mapping is needed it must be deterministic and include the source tenant.
Quarantine unmapped input with a reason instead of silently dropping it.

Each batch must be retryable, record progress, and produce the same rows
after a restart. A second application of the same input must not duplicate
users, relationships, grades or objects. Check sequences before testing
new writes. Once the two-tenant fixture passes, run the same path on the
approved snapshot, then add the remaining families and include/exclude
counts to the manifest.

### Reconciliation gate

| Check | Acceptance evidence |
|---|---|
| Counts and mapping | Compare source and target per tenant, course, entity and state. Show input, imported, intentionally transformed, and rejected counts; no unexplained delta. |
| Relationships | Verify account ancestry, section memberships, enrollment roles, course/assignment/submission joins and tenant isolation. Reject orphaned rows and cross-tenant references. |
| Grades and dates | Compare canonical rows, not count hashes: submitted, entered and posted grades; explicit null/zero/excused; policy and posting dates. A changed grade with the same row count must fail. |
| Files | Match source/target attachment IDs and context, then compare size and a digest such as SHA-256 over actual bytes. Verify authenticated download and denial; object-store ETags are not a portable byte digest. |
| Recovery | Restore and reconcile on a fresh target; interrupt and resume import; rehearse after new writes. An old snapshot discards later writes. For a write cutover, demonstrate freeze/delta or another recovery path that preserves them. |

Keep sanitized report summaries and fixture IDs in CI; leave raw student
records and attachments in the approved staging environment.

## 4. Job-backed workflows — MIG-04 / MIG-11–13

[Issue #45](https://github.com/M4N0J-KUM4R/star-labs/issues/45) tracks
runtime work. `star-worker` exists as a separate binary with claims, retries
and lease recovery in [the worker library](../migration/crates/star-worker/src/lib.rs).
[The registry](../migration/crates/star-worker/src/handlers.rs) dispatches
only account-report row deletion and outcome import handling; the latter
checks work already processed synchronously. Storage has local and
S3-compatible backends in [star-storage](../migration/crates/star-storage/src/lib.rs).
Neither a registered endpoint nor a queue row proves an effect. The
[job design](../migration/docs/jobs-worker-spec.md) is a starting contract;
its old description of an absent worker is not current.

| Order | Deliverable | Acceptance evidence in disposable CI/staging |
|---|---|---|
| 1 | Package and run `star-worker` alongside the exact `star-http` SHA. Wire one real course export and store the archive through `star-storage`. | Request queues a job, worker produces an archive, authorized download opens and contains expected content, unrelated tenant cannot see it. Include the worker artifact: the release upload now stages `star-http` and `star-worker` from one SHA (packaging only — the course export above is still open). |
| 2 | Course copy/import and SIS ZIP/CSV import. | Import the same fixture twice and recover from interruption without duplicate effects; verify object bytes, enrollment/grade rows and Canvas-style success/failure counts. |
| 3 | Account report generation, notification delivery and scheduling; then remaining job-backed families from the plan. | Download a reproducible report, receive a single intended notification at a test sink, and prove scheduled work, cancellation and failure states match Canvas. |

For each handler, exercise two competing workers, process death after
claim, lease expiry, retry exhaustion, and a repeated request. Require
idempotent observable effects, not a claim of exactly-once execution in
the face of retries. Record queue age, failure counts, artifact or delivery
IDs, and tenant context. Unsupported Rails/YAML jobs stay with Rails until
there is an explicit translation or drain plan.

## 5. GraphQL operations and browser journeys — MIG-05 / MIG-06 / MIG-15

**GraphQL.** The Rust [router and schema](../migration/crates/star-graphql/src/lib.rs)
mount at `/api/graphql`. Current [schema smoke](../migration/crates/star-graphql/tests/schema_smoke.rs)
proves the schema constructs, not that Canvas client operations work.
Static counts cannot establish reachable fields, types, error/null shape,
permissions or side effects. The inventory flags `ProficiencyRatingInput`
and `QuizItem`; check those against the *mounted* schema and actual
operations before adding aliases or treating them as proven gaps.

1. Export introspection/SDL from both running apps at pinned revisions.
   Diff roots and signatures, reachable types, nullability, arguments,
   enums, deprecations and connections. Keep a versioned operation manifest
   from the pinned Canvas frontend; record operation → journey → backend
   → verdict. Do not publish live tokens or student payloads.
2. Replay real operations in order: course/dashboard and module navigation
   → assignment submission and grading → discussions, quizzes, groups and
   administration. Use the same actor and data. Check student vs. teacher
   vs. admin results, tenant isolation, denied fields, cursor traversal
   without drops/duplicates, and mutation writes or enqueue effects.
3. Gate each completed journey on exact operations using the real transport
   and database. Report unverified operations and fields explicitly; a
   schema name match or fallback response does not count.

**UI.** The [Svelte/embedded shell](../migration/ui/README.md), Canvas-derived
assets, and [browser tests](../browser-smoke/tests/) give a foundation:
login/dashboard, assignments, grading, quizzes, discussion/inbox, and
settings/people have smoke coverage. Run a small proof that reuses the
pinned Canvas UI for one course journey against Rust before committing to a
full feature-by-feature rewrite; keep the option that preserves behavior
with less porting. Follow the [shell migration order](../migration/ui/MIGRATION.md)
before retiring an existing view.

Extend Playwright to run the same role-based journeys against Rails and
Rust with equivalent fixtures. Start with **teacher creates assignment →
student uploads and submits → teacher posts grade → student reloads and
sees it**. Verify persisted writes, wrong-role denial, upload/download,
session expiry, keyboard navigation, labels/focus, localization and
high-contrast rendering. Then cover admin SIS/report workflows, quizzes,
modules/content, communications, Canvas integrations and the rest of the
web inventory. Record backend attribution and compare key network
responses; a successful page load is not enough.

## 6. Next dispatch and completion gates

| First PR | Owns | Stops when |
|---|---|---|
| Data rehearsal | Historical import, mapping manifest, reconciliation output | Two-tenant Rails-shaped synthetic import passes resume and negative checks; approved snapshot run is separately marked pending until executed. |
| Job effects | Worker packaging and one export handler | CI proves enqueue → worker → valid downloadable archive, including one restart/retry case. |
| GraphQL contract | Mounted-schema diff and operation manifest | One read journey and one write operation match Rails across roles, with persisted-state assertions. |
| Browser parity | First matched teacher/student journey | Rails and Rust runs cover the same inputs, persisted state, negative path and no Rust fallback. |

These can start in parallel; consumer workflows depend on stable data and
job contracts. After the synthetic gaps close, use the approved staging
snapshot for a single candidate rehearsal. The full cutover is a separate
decision under [MIG-18](https://github.com/M4N0J-KUM4R/star-labs/issues/77):
no unexplained data or security divergence, observable job effects, real
GraphQL and browser journeys passing, a reproducible performance/resource
win, and rollback with no unexpected loss. Leave Rails enabled for any
unverified capability.
