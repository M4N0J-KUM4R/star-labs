# PILOT-02 — production qualification, on `8ae4a6cc`

**Lane:** 6 — production qualification and recovery
**Branch:** `sprint/p6-prod-qual` · **PR:** [#372](https://github.com/M4N0J-KUM4R/star-labs/pull/372)
**SHA under test:** `8ae4a6ccc29b920ae8574de9c986add205d1a994` (`origin/main`, the
merge of PR #329)
**Date:** 2026-12-19

Everything below was measured on that SHA or on a branch that contains it.
Nothing was measured on production traffic; nothing was merged, deployed or
approved.

---

## 1. The courses GET, live

### 1.1 The exact request

```
GET /api/v1/courses
Authorization: Bearer <the actor's access token>
```

Nothing else: the recorded case carries no other request header, and the
comparison sends only the bearer (`migration/tools/parity/equivalence_check.py:413-427`).

**The actor.** Access token id **7** → user id **1** ("Parity User"), who is an
**admin of account 6** (`migration/tools/parity/replay-seed.json`'s
`account_users` row: account 6 / user 1 / role `admin`;
`migration/tools/parity/seed_replay_db.py:302-331` and `migration/tools/parity/actor_tool.py:286-330` seed the token).

The two sides use **different bearer strings** for the same credential, and
that is deliberate: the oracle mints its own token inside the pinned Canvas
container, and the port is seeded with the CI replay token. Both name access
token 7 / developer key 1, so both sides answer as the same actor.

### 1.2 What each side answered

| | Rails (the pinned Canvas, live) | the port |
|---|---|---|
| status | 200 | 200 |
| courses in the body | 1 | 1 |
| the course | id 1, account 6, root account 6, `sis_import_id` null | the same |
| against the **recorded** case | 0 differences | 0 differences |

**Sources:** run
[50373263989](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50373263989)
(`oracle-equivalence` job, artifact `oracle-equivalence-52`), and the
oracle's own `evidence.json`: `actor_courses_status: 200`,
`actor_course_count: 1`, `actor_saw_seeded_course: true`,
`actor_body_matches_recorded: true`, `actor_body_difference_count: 0`.

### 1.3 VALUE parity and BYTE parity, stated SEPARATELY

They are two facts, and this receipt does not merge them.

**VALUE parity — PASS.**

| verdict | status | mismatches | result |
|---|---|---|---|
| Rust vs the recorded case | 200 | 0 | equivalent |
| Rails vs the recorded case | 200 | 0 | equivalent |
| Rust vs Rails (live vs live) | 200 | 0 | equivalent |

`evidence: live_responses_only`, `recorded_body_used_as_answer: false` — the
live-vs-live verdict is the one that matters, and it compares the two LIVE
answers with each other.

**BYTE parity — PASS with the self-reported address masked out; the raw bytes
differ ONLY by that address.**

| fact | value |
|---|---|
| `raw_identical` | **false** |
| `identical_with_address_masked` | **true** |
| `difference_kind` | `identical` |
| `key_order_matches` | **true** |
| `same_keys` | **true** |
| `address_artifact.present` | true (the two servers report different authorities) |

The address is reported as its own artifact and is masked out of the byte
comparison, because two servers on two addresses cannot agree on it. It is
neither a pass nor a failure: it is what a server reports about itself.

### 1.4 The three byte-level classes, EACH measured separately

Three divergences, not one claim. Each has its own state, its own evidence
and its own citation.

| class | state | evidence |
|---|---|---|
| **key order** | **matched** | the two answers' key orders are equal (`key_order_matches: true`), and the port's body is a typed `CourseJson` with a hand-written `Serialize` impl that writes the keys in Canvas' order (`migration/crates/star-courses/src/lib.rs:272-348`) |
| **HTML escaping** | **matched** | the fixture carries **one** value with an escapable character (the course's name was given `&`, `<` and `>`), and **both** sides wrote exactly one `\u003c`, one `\u003e` and one `\u0026` |
| **timestamp precision** | **matched** | the source instant carried a fractional second (`source_instants_that_carried_a_fraction: ["$[0].created_at"]`) and **no** path has a differing precision (`paths_with_differing_precision: []`) |

**These two were `latent` before this lane's change, and `latent` is not
`matched`.** The first live comparison measured them on the corpus' own
fixture, which carries no escapable character and no fractional second — so
the escaping class and the timestamp class were never exercised and the tool
said so (`state: "latent"`). The new step gives the course a name that
carries `&`, `<` and `>` and an instant that carries a fractional second, on
**both sides with the same statements**, and compares the two live answers
again. The recorded case is not the answer there; the two live answers are
compared with each other, and the mutation runs **after** the recorded
comparison so the corpus' own recording still describes the corpus.

**Canvas' citations, and the port's, as they are on this SHA:**

* key order — Canvas `canvas-src/lib/api/v1/course_json.rb:22-35`
  (`BASE_ATTRIBUTES`), `:65-72` (`methods_to_send`), `:74-93` (`to_hash`);
  the port `migration/crates/star-courses/src/lib.rs:272-348`.
* escaping — Canvas `canvas-src/config/application.rb:182`
  (`escape_html_entities_in_json = true`); the port
  `migration/crates/star-courses/src/lib.rs:376-383` (`canvas_json` escapes
  `>`, `<`, `&` and the two line separators the way ActiveSupport does).
* precision — Canvas `canvas-src/config/initializers/json.rb:24`
  (`time_precision = 0`); the port
  `migration/crates/star-courses/src/lib.rs:357-359` (`canvas_timestamp`
  renders with `chrono::SecondsFormat::Secs`).

**The citation in the earlier receipt was WRONG and said so about a defect
that is not there.** It claimed the port "builds a `serde_json::Value` through
`json!`" at `star-courses/src/lib.rs:168`. That was the wave-1 candidate.
On `8ae4a6cc` the port builds the body from a typed struct. The receipt now
cites the code that is actually there.

### 1.5 What the courses GET does NOT prove yet

* **Account isolation — PARTLY proved.** The oracle's own probe answers
  `denied_courses_status: 200`, `denied_course_count: 0`,
  `denied_saw_seeded_course: false`, `denied_course_show_status: 403`: a
  caller with no enrollment sees an empty listing and is refused the course
  itself. What is NOT proved here is the ACCOUNT-SCOPED listing's own
  authorization and pagination pass.
* **The account-scoped listing is value- AND byte-equivalent on the live
  oracle** (run
  [50373278192](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50373278192),
  `accounts-get-accounts-courses`): 0 mismatches on all three verdicts, the
  key orders equal, the `link` header's pagination fingerprint equal on both
  sides. **The recorded `Link` header names page 2 as `rel="next"`**
  (`rel="current"`, `rel="next"`, `rel="first"`), and the port's live
  `Link` fingerprint equals the recorded one — so the pagination SHAPE is
  reproduced exactly by both sides. **The second page's CONTENT is not
  exercised**: the seeded fixture holds ten courses in account 6, and no
  request in these runs fetched page 2.
* **Filters — not proved by this receipt.** `?search=`, `?enrollment_type=`
  and `?state=` are not exercised by the two live runs recorded here.
* **SIS visibility — the carried-forward explanation does not hold on this
  SHA, and it never did.** The wave-2 ledger says the replay workaround
  "places account 6 under account 5". It does not any more:
  `migration/tools/parity/replay-seed.json` carries account 6 ("Parity
  Account") with `parent_account_id: null` — it is its own root — and the
  `root-account-sis` profile in `seed_replay_db.py` no longer rewrites a row
  (its own comment: "it no longer rewrites a row").

  And the workaround was never about `sis_import_id`. Commit `77506773`
  added it for a PORT bug: the dump rewrote account 6's `parent_account_id`
  to 5 "so the port's account-scoped user removal — then a root-accounts-only
  route that hard-deleted the user — could not take the parity student with
  it". Commit `f1c77097` (2026-12-05, **before** this wave's base) removed
  it: "The port follows Canvas' rule now: the user is looked up globally and
  the right is checked on the domain root account
  (`app/controllers/users_controller.rb`, the `destroy` action), so the
  parity teacher is refused with 403 and the student survives without the
  rewrite. The `CASE` is out of the dump, the profile's overlay is out of
  the seed, and the accounts rows are re-dumped."

  The recorded body has `sis_import_id: null` for every course and both live
  sides agree on it. **The account-scoped listing therefore stays on Rails**
  until its own authorization and pagination pass — that is a decision, not
  a finding.

---

## 2. The performance comparison

**Full write-up:** `migration/docs/performance-evidence.md`. **Run:**
[50370192820](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50370192820)
— `compare` job, the protected `performance-staging` environment, dispatched
by the owner, on `8ae4a6cc`. Verdict `complete`, `comparison_published: true`,
`not_comparable_reasons: []`, `failures: []`.

**Equivalence FIRST:** `parity.json` — the same live-vs-live verdict as
§1.3, 0 mismatches, `recorded_body_used_as_answer: false`. The job's step is
named *"Require live parity before anything is measured."*

**Both tiers, one edge, one request mix, one budget** (`GET /api/v1/courses`,
warm-up 40, concurrency 6, 8 s per repeat, 2 repeats, the same seeded
fixture; the driver's fairness block records each as
`identical_for_both_tiers: true` and the network paths as `equivalent: true`).

| metric | Rails tier | Rust tier | delta (rust − canvas) |
|---|---|---|---|
| sent / correct | 556 / 556 | 5,387 / 5,387 | — |
| correct req/s (mean) | 34.12 | 336.08 | +884.99 % |
| p50 | 169.002 ms | 17.944 ms | −89.38 % |
| **p95** | **233.185 ms** | **23.394 ms** | **−89.97 %** |
| **p99** | **279.558 ms** | **25.741 ms** | **−90.79 %** |
| max | 374.742 ms | 48.943 ms | −86.94 % |
| server CPU-seconds (total) | 13.78 s | 33.81 s | +145.36 % |
| **CPU-s per 1,000 correct** | **24.7842** | **6.2762** | **−74.68 %** |
| **peak RSS** | **878.74 MB** | **59.19 MB** | **−93.26 %** |
| PostgreSQL load | **unavailable** | 32 samples per repeat | — |
| combined footprint | **unavailable** | — | — |

**Two numbers are NOT published, and they are not filled in.** The combined
row is `available: false` — *"pid 20600 could not be read:
FileNotFoundError"* — so its CPU total, RSS total and `cpu_s_per_1k_correct`
are `null`; the per-part `components` breakdown (nginx master, nginx
workers, rails, rust) is published, but a partial sum is not a footprint. The
Rails tier's PostgreSQL load is `pg_available: false` — *"no database URL was
supplied, so no load was sampled"* — while the Rust tier's was sampled
(`numbackends_max` 7 and 6, `xact_commit_per_s` 4,033.24 and 4,185.40,
`tup_returned_per_s` 10,583.21 and 9,994.14).

**Read the CPU DELTA, not the CPU total.** The Rust tier served 9.7× the
correct requests in the same wall-clock window, so its absolute CPU is higher;
per 1,000 correct requests it is 6.2762 against 24.7842. The absolute
numbers are a `ubuntu-latest` runner, a 1-course database and a
Python-threaded client at concurrency 6 — they are not transferable. The
relative numbers, on the identical request mix through the identical edge,
are what this measurement is. Percentile differences here are diagnostic
observations, not causal claims: there is one controlled run.

**BLOCKED — the owner's live staging instance.** The `strict-release` job is
the one that compares the exact candidate against the owner's real instance
(`RAILS_BASE_URL`, `RAILS_TOKEN`, `RAILS_STAGING_HOST`). It was **skipped**
in that run, and it cannot run:

* `RAILS_STAGING_HOST` = `sides-salon-elegant-wallace.trycloudflare.com`;
* that name **does not resolve**: `host` returns `NXDOMAIN`, and
  `socket.getaddrinfo` raises `gaierror [Errno 8] nodename nor servname
  provided, or not known` (verified 2026-12-19 from the lane's machine);
* the environment's reviewer gate stands (required reviewer: the owner,
  `M4N0J-KUM4R`), and this lane did not approve it and did not dispatch
  into it.

The endpoint has to come back and the owner has to approve the run. This
lane did not substitute another environment for it.

---

## 3. The stale-authorization fallback

**Canvas resolves the caller from an `access_tokens` ROW, not from a token's
contents** (`docs/knowledge/traps/canvas-access-token-auth-model.md`). The
states are checked in Canvas' order — expired, then revoked, then "is this
row usable at all" — and each has its own envelope.

**Measured live on both sides** (run
[50380214817](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50380214817),
artifact `oracle-equivalence-54/stale-authz.json`). Each side was seeded with
plain SQL, each with its OWN key — Canvas with
`Canvas::Security.encryption_key` (`app/models/access_token.rb:176-180`), the
port with its app secret — so the same bearer string named a row on both
sides and neither key left the side that owns it.

| state | Canvas' answer | the port's answer | verdict |
|---|---|---|---|
| **expired** (`permanent_expires_at` in the past) | 401 `{"errors":[{"message":"Expired access token.","expired_at":"2026-01-01T00:00:00Z"}]}` | **the same** | matches |
| **revoked** (`workflow_state = 'deleted'`) | 401 `{"errors":[{"message":"Revoked access token."}]}` | **the same** | matches |
| **missing** (no row names the bearer) | 401 `{"errors":[{"message":"Invalid access token."}]}` | 401 `{"errors":[{"message":"user authorization required"}]}` | **DIFFERS** |
| **stale but valid** (an old row, still active) | 200 | 200 | matches |

Both sides send `WWW-Authenticate: Bearer realm="canvas-lms"` in every
refusal, and the `expired_at` value is the SAME instant on both sides
(`2026-01-01T00:00:00Z`).

**Canvas' citations.**
* expired — raised at `canvas-src/lib/authentication_methods.rb:155`
  (`raise ExpiredAccessTokenError if @access_token&.expired?`); envelope at
  `canvas-src/app/controllers/application_controller.rb:2300-2302`
  (`{"errors":[{"message":"Expired access token.","expired_at": permanent_expires_at}]}`).
* revoked — raised at `canvas-src/lib/authentication_methods.rb:156`
  (`raise RevokedAccessTokenError if @access_token&.deleted?`); envelope at
  `canvas-src/app/controllers/application_controller.rb:2297-2299`
  (`{"errors":[{"message":"Revoked access token."}]}`).
* no row — raised at `canvas-src/lib/authentication_methods.rb:157`
  (`raise AccessTokenError unless @access_token&.usable?`); envelope at
  `canvas-src/app/controllers/application_controller.rb:2303-2305`
  (`{"errors":[{"message":"Invalid access token."}]}`).
* Canvas' own spec says the same three answers:
  `canvas-src/spec/apis/auth_spec.rb:750-780`.
* **"never 401 for a token that is merely stale but still valid"** — the
  `stale_but_valid` control answers 200 on both sides, and the probe's own
  negative control proves the check CAN fail if it did not.
* **never a 5xx** — the probe fails any state that answers 5xx.

**The one divergence is a real defect in `star-auth`, a crate no wave-2 lane
owns.** The port's `migration/crates/star-auth/src/access_token.rs` returns
`Ok(None)` when no row names the bearer, so the request looks like one that
carried no credential at all. The message for a row that EXISTS but is
unusable is already right in the port (`TokenCredential::Unusable` →
`"Invalid access token."`, `access_token.rs:211-220`); only the "no row at
all" case is missing it. The proof and the one-branch fix are in
`orchestration/handoffs/p6-prod-qual-to-coordinator.md`. **The gate that
measures it FAILS while the divergence stands** — a parity defect is a
failure, not a diagnostic.

The probe's own negative controls are offline, in
`migration/tools/parity/test_stale_authz.py` (27 tests): each of Canvas'
three envelopes is provable to fail, a 5xx is provable to fail, a missing
`expired_at` is provable to fail, an `expired_at` Canvas does not put there
is provable to fail, a missing `WWW-Authenticate` is provable to fail, and
the "merely stale" token is provable to be refused.

---

## 4. The rollback at the edge, with Rust OFFLINE

**The rehearsal is the shipped one.** `infra/star-edge/` ships the nginx
configuration, the allowlist map and `star-edge-rollback.sh`; the CI check
(`migration/tools/parity/star_edge_check.py`) starts the shipped edge with the
shipped rollback script, pointed at a per-run prefix, and exercises:

* the edge's own routing, with the backend stamp (`x-star-edge-backend`)
  naming the backend that answered;
* the pair enabled and the pair disabled — the same URL, the same budget;
* the edge's own 502 while the port is down — the state a binary that cannot
  start leaves the staging site in;
* **the shipped rollback, run while the port is still stopped** — the same
  URL then goes to Rails, which is the state the cutover actually has to
  reach.

**The trap checks this lane performed.**

| trap | what was checked | where |
|---|---|---|
| `nginx-add-header-success-codes.md` | the backend stamp is written with `always`, so it is on an ERROR answer too — a 401 included, because an error answer is not retried on Rails | `star_edge_check.py:40, 414`; the shipped config `infra/star-edge/nginx.conf` |
| `nginx-compiled-temp-paths.md` | **all five** temp paths are named and substituted in the check, and the check REFUSES to run if any of them has drifted out of the shipped configuration | `star_edge_check.py:360-373` |
| `front-door-original-path.md` | the upstream received the ORIGINAL path | `front_door_check.py:35` (`/api/v1/front_door_probe/does-not-exist`) and, new in this PR, the method probe below |
| `front-door-delegation.md` | **404, never 405**: a path the port KNOWS asked for with a method it does NOT own is delegated, and the answer is the upstream's 404 — and the upstream received `/api/v1/courses/1`, not `/courses/1` | `front_door_check.py` (new in this PR) |

**What is new in this PR** is the last row. The gate proved the two cheap
halves of `front-door-delegation.md` and NOT the one the trap is named for:
axum answers a known path with an unknown method with **405**, and Canvas
answers the same request with **404** — Rails' routing error, not a method
error. The gate now asks for `PATCH /api/v1/courses/1` (the port registers
GET, PUT and DELETE on that path, and not PATCH) and proves two things with
one request: the status is the upstream's 404 and not axum's 405, and the
upstream received the ORIGINAL path. Without an origin the same request must
answer 404 too.

**The measured result** — the lane's own replay run
[50387131143](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50387131143)
on `b07199a4`, conclusion `success`:

| the check | the verdict |
|---|---|
| *Check the cutover front door* (the new 404-never-405 / OriginalUri probe) | **success** |
| *Check the pilot edge (Rails by default)* | success |
| *Check the staging front edge (the switch outside star-http)* | success |
| *Prove the pilot posture behind the shipped edge* | **9 passed, 0 failed, 0 blocked** |
| *Prove the pilot posture behind the shipped edge, started by systemd* | success |
| *Prove the negative control: systemd splits an unquoted value* | success |

The two proofs that matter for the rollback, from the artifact
`pilot-posture-verdict/pilot-posture-verdict.json`:

* **`the-stopped-candidate-fails-with-the-edge-502`** — "the edge's own 502,
  the edge stamped rust, the stand-in Rails was consulted 0 times: the
  failure was visible, never a silent answer from Rails";
* **`the-rollback-answers-while-the-candidate-is-stopped`** — "the shipped
  switch emptied the allowlist and the edge reloaded: the same URL was
  answered by the stand-in Rails".

**Not performed here:** the rehearsal is measured in CI (the replay job), on
the candidate's own binary, built by GitHub Actions. This lane did not run a
build, a test or a clippy locally, and did not deploy anything.

---

## 5. Data recovery

**Run:** [50365539967](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50365539967)
— `data-recovery` job, on `8ae4a6cc`, conclusion `success`. Artifacts: the
run uploads none; the evidence is in the run log and in the step summary.

### 5.1 DATA-03 — is the workflow now FAILING on `end_state_matches: NO`?

**Yes, and the fix is complete on this SHA.**

* **The fix is on `8ae4a6cc`** — commit `9e526b0c`, *"fix(recovery): a
  revocation is a write, so the replay has to apply it"*.
  `migration/tools/importer/recovery.py` computes the removals
  (`recovery.py:82-84`) and **applies** them (`recovery.py:177-190`).
* **The tool FAILS on a mismatch.** `migration/tools/importer/delta_ledger.py`
  returns 1 when `report["restore"]["end_state_matches"]` is false
  (`delta_ledger.py:373-388`) and exits with it
  (`raise SystemExit(main())`).
* **The workflow does not swallow it.** The step *"The delta, and what a
  restore really does"* runs under `set -euo pipefail` with no `|| true`
  and no `continue-on-error` — the only `|| true` in the file reads the
  container's log for diagnostics.
* **The negative control proves the failure path.** In the run's own offline
  test step the tool prints `the end state after the replay equals the
  uninterrupted end state: NO` and then
  `##[error]the replay did not reach the end state the uninterrupted run
  reached: enrollments` — and the run continues, because that is the test
  asserting the failure.
* **The live run PASSES.** The live delta ledger in the same run reports:
  `added=3, changed=3, removed=1; the restore lost 7 write(s) and the replay
  recovered 7 of them; the end state after the replay equals the
  uninterrupted end state: yes`.

So: the workflow now FAILS on `end_state_matches: NO`, and the live run on
this SHA answers `yes`. **The ledger's carried-forward warning about DATA-03
was wave-1 state.**

### 5.2 The two tenants, the quarantine, the idempotency, the sequences

| what | the measured fact |
|---|---|
| two tenants, from a Rails-shaped source | `seeded tenant tenant-a: account=3 course=1 submission=1 attachment=1` and `seeded tenant tenant-b: account=4 course=2 submission=2 attachment=2` — the source is the LIVE pinned Canvas, seeded with two synthetic tenants, and the import is the real extraction path (`extract_canvas.py`) |
| **unmapped input is QUARANTINED with a reason, never dropped** | `quarantined: 32 row(s)` — reported on every import pass, with the per-row reason in the family ledger (`migration/tools/importer/families.py:497-524`) |
| a second application duplicates nothing | the objects ledger: `objects written: 2 unchanged: 0` (first import) → `objects written: 1 unchanged: 2` (after the change) → `objects written: 0 unchanged: 3` **twice** (the replay-twice step) |
| the sequences are checked BEFORE a new write | `writers.realign_sequences(conn)` then `writers.check_sequences(conn)`, and the run asserts the id the sequence hands out (`migration/tools/importer/import_two_tenants.py:1067-1093`) |
| the recovery expectations | `recovery expectations met: no lost write, no duplicated write, the revoked grant stays revoked, the grades and the file digests match, the resume equals ...` |
| the schema reconciliation | `workflow reconciliation: equivalent_with_evidence=269, field_owed=798, approved_exception=0, unclassified=0` |

### 5.3 The reconciliation gate

* **Grades and dates are compared as CANONICAL ROWS, not count hashes.**
  `migration/tools/importer/families.py:141-157`: the canonical submission
  row is `("assignment_id", "user_id", "grade", "score", "excused",
  "submitted_at", "posted_at", "workflow_state")`, the grade fields are
  `("grade", "score", "excused")` and the instants are `("submitted_at",
  "posted_at", "start_at", "end_at")`. An explicit NULL grade, an explicit
  ZERO grade, an EXCUSED submission and a MISSING grade are four different
  states and stay four different states (`families.py:27, 265-268, 466-477,
  888-910`).
* **A changed grade with the same row count MUST fail.** The rehearsal's own
  negative control changes a grade without changing row counts and has to
  fail reconciliation (`scripts/rr-release-rehearsal.sh`, header). It is
  asserted in the offline test step of the live run.
* **Files are compared by size and a SHA-256 digest over ACTUAL BYTES, not
  an object-store ETag** (`migration/tools/importer/object_bytes.py:7-9,
  176-179, 217`).
* **Restore and reconcile on a fresh target; interrupt and resume; rehearse
  after new writes** — the CI job restores onto a fresh database, reconciles,
  interrupts the incremental import and resumes it, and the delta ledger
  shows what an old snapshot throws away and what the replay brings back.

### 5.4 What is PENDING, and why

**PENDING — an end-to-end conversion of historical Rails data.** The
rehearsal starts from a **synthetic older RUST schema** (that is what
`scripts/rr-release-rehearsal.sh` restores: the schema one release behind,
plus deterministic synthetic fixtures) or from a **live pinned Canvas seeded
with two synthetic tenants** (that is what the CI job imports). **Neither is
a conversion of a real historical Rails dataset.**

There is **no approved sanitized Rails snapshot** in this workspace, so that
run was **not executed** and is marked **PENDING** here rather than reported
as a pass. `migration/tools/importer/README.md:288` says the same thing
("**No historical conversion.**"). The operator has to supply the approved
snapshot; until then the write cutover has no end-to-end evidence behind it.

**For a write cutover, the recovery path that preserves writes is the FREEZE
+ DELTA path, and the CI job demonstrates it**: the restore loses 7 writes
and the replay recovers all 7, reaching the uninterrupted end state. The
alternative — restoring an old snapshot — is explicitly *not* a
write-preserving path, and the rehearsal asserts exactly that, so the
operational expectation is on the record rather than assumed.

---

## 6. The failing set

**The delta is EMPTY, and it was measured on this lane's own run.**

* **The run:** [50387131143](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50387131143)
  — *Canvas parity replay*, on `b07199a4`, conclusion `success`. The artifact
  `replay-report/replay-report.md` was downloaded and committed byte-for-byte
  as `migration/rust/app-cases/replay-report.md` — never hand-written.
* **The numbers:** `Passed: 322/476`, 154 failing, on both sides.
* **The gate's own tool** (`migration/tools/parity/compare_replay.py`, the
  one the workflow runs with the committed report read out of git):
  *"the fresh run matches the committed report"*, exit 0.
* **newly passing:** NONE.
* **newly failing:** NONE.

The bodies inside the report differ from the previous baseline only in this
run's random ports and the seed's own timestamps — the values the report's
own header says depend on the database it ran against. The SET of failing
cases is the contract, and it is unchanged.

The lane changes no crate and no corpus, so this is the expected report.

---

## 7. What is BLOCKED, and what the owner has to decide

| # | the blocker | the evidence | the decision |
|---|---|---|---|
| 1 | the **owner's live staging instance** is unreachable | `RAILS_STAGING_HOST` = `sides-salon-elegant-wallace.trycloudflare.com`; `NXDOMAIN`; `socket.getaddrinfo` → `gaierror [Errno 8]`; the `strict-release` job was SKIPPED | **the owner**: bring the endpoint back, and approve the protected run. The environment's reviewer gate stands (required reviewer: the owner). |
| 2 | the **port's missing-token envelope** diverges from Canvas' | §3; artifact `oracle-equivalence-54/stale-authz.json` | **the coordinator**: `star-auth` is in no wave-2 lane's "owns" column. One branch in `access_token.rs`. The gate is red until it is fixed. |
| 3 | the **historical Rails conversion** has no approved snapshot | §5.4 | **the owner**: supply an approved sanitized snapshot. Until then that run is PENDING, not executed. |
| 4 | the **filters** on the courses listing are not exercised live | §1.5 | **the coordinator**: decide whether the pilot needs them before the cutover. |
| 5 | the **combined footprint** and the **Rails tier's PostgreSQL load** are unavailable | §2; `compare.json` | **the coordinator**: the compare job has to sample every component and the Rails tier's database URL for these two to be publishable. |
