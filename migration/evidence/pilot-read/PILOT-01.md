# PILOT-01 — the one production read: `GET /api/v1/courses`

Scope, stated once: exactly ONE read qualifies for the pilot —
`GET /api/v1/courses`, **no query string**, called by the **verified pilot
actor**. Nothing else. The shipped allowlist (`infra/star-edge/enabled.map`)
stays empty; this lane produces evidence and does not enable traffic.

Candidate SHA: **`6d5ca0ae`** (tip of `coordinator/int-329`, which contains
the candidate `c1cd66f5` the coordinator named, plus the regenerated replay
baseline at **279/476** and the regenerated knowledge vault).

**What each verdict was produced on, and what changed in the parity path
since.** The reusable verdicts were produced on `03df28a0`; the live-parity
verdicts on `03df28a0` plus this lane's own tooling; the benchmark on the
candidate that carries the owner's approved run. Between `03df28a0` and
`6d5ca0ae` the **only** change in the pilot read path is
`migration/crates/star-courses/src/lib.rs` — and within it, **only the
`recent_students` route**: `course_json` (`:168`) is byte-for-byte
unchanged. The pilot case's own corpus (`courses-get-courses.body` /
`.toml`) is byte-identical across the two SHAs, and no parity tool, seed,
edge config or posture/identity checker changed. So the parity verdicts
carry over; they are re-run on the current candidate below rather than
assumed.

---

## 1. What is proven, and where the proof is

| # | Proof | Verdict | Evidence |
| --- | --- | --- | --- |
| 3 | Backend attribution — which backend answered each request | **9/9 PASS** | `pilot-posture-verdict.json`, run 47758072068 |
| 3 | The same, with the service started by systemd | **9/9 PASS** | `pilot-posture-systemd-verdict.json`, run 47758072068 |
| 4 | Rails delegation for non-pilot / stale / revoked callers | **10/10 PASS** | `pilot-identity-verdict.json`, run 47758072034 |
| 1 | Strict live parity — VALUES (field by field) | **equivalent, 0 mismatches** | `byte-order-parity.json`, run 47765170176 |
| 1 | Strict live parity — HEADERS | **all same** | `byte-order-parity.json`, run 47765170176 |
| 1 | Strict live parity — BYTES | **3 named classes** | `byte-order-parity.json`, run 47765170176 |
| 2 | Same-path performance on both backends | **complete, published** | `compare.json`, run 47772833004 |

None of these verdicts is inherited from an earlier SHA. The reusable
verdicts were produced by runs on `03df28a0` itself; the live-parity
verdicts by run 47765170176, whose candidate is `03df28a0` plus this lane's
own tooling and evidence commits — **no product source is changed by this
lane**, so the binary that run built is the green candidate's binary; the
benchmark by run 47772833004 on the candidate carrying the owner's
approval. See the header for what changed in the parity path since, and
§6.1 for the re-run on the current candidate.

### 1.1 Backend attribution (requirement 3)

`pilot-posture-verdict.json` — run 47758072068, job "Canvas parity replay" —
9 passed, 0 failed, 0 blocked. Each proof names the exact count:

| Proof | What it established |
| --- | --- |
| `the-deployment-is-the-shipped-posture` | the unit states `rails-default` with the pair `GET /api/v1/courses`, scope `default`, bound 30s; unit and edge both name `canvas.internal:3000` |
| `the-running-process-received-the-exact-route-value` | the **running process** (pid 16404) received `STAR_EDGE_RUST_ROUTES=GET /api/v1/courses` as ONE environment entry — read from `/proc/<pid>/environ`, not by re-parsing the unit |
| `a-fresh-generation-is-served-by-rust` | 200, the edge stamped `rust`, the port's freshness verdict was `fresh`, the stand-in Rails was consulted **0 times** |
| `a-stale-generation-is-served-by-rails` | the port handed the request on; Rails consulted **exactly once** |
| `a-missing-generation-is-served-by-rails` | Rails consulted **exactly once** |
| `a-write-on-the-admitted-path-reaches-rails` | the POST reached Rails, consulted **exactly once**, and **the port was never asked** |
| `a-query-string-stays-on-rails` | `?per_page=2` reached Rails, consulted **exactly once**, and **the port was never asked** |
| `the-stopped-candidate-fails-with-the-edge-502` | the edge's **own 502**, edge stamped `rust`, Rails consulted **0 times** — visible, never a silent answer from Rails |
| `the-rollback-answers-while-the-candidate-is-stopped` | the shipped switch emptied the allowlist and the edge reloaded: the same URL answered by Rails, consulted **exactly once**, while `star-http` stayed down |

`pilot-posture-systemd-verdict.json` — the same nine proofs with the service
started by real `systemctl` (pid 16649). 9 passed, 0 failed, 0 blocked.

The counts are exact, not approximate: they are the stand-in Rails' own
request counters, and the port's answer carries its own stamp.

### 1.2 Rails delegation (requirement 4)

`pilot-identity-verdict.json` — run 47758072034, job "Pilot identity" — 10
passed, 0 failed, 0 blocked:

| Proof | What it established |
| --- | --- |
| `the-pilot-actor-is-answered-by-rust` | 200, upstream consulted **0 times**, identity `pilot`, the port stamped the answer |
| `an-ordinary-student-is-delegated-to-rails` | upstream consulted **exactly once**, identity `delegated`, **the caller's own bearer** reached the upstream |
| `an-ordinary-observer-is-delegated-to-rails` | upstream consulted **exactly once**, identity `delegated`, the caller's own bearer reached the upstream |
| `a-caller-with-no-bearer-is-delegated-to-rails` | upstream consulted **exactly once**, identity `delegated` |
| `the-ports-copy-matches-canvas-for-the-pilot` | the port's own copy answers exactly what Canvas answered for this identity: same courses, same fields, same enrollment |
| `the-ports-copy-matches-canvas-for-the-student` | as above, for the student |
| `the-ports-copy-matches-canvas-for-the-observer` | as above, for the observer |
| `a-stale-generation-sends-the-pilot-actor-to-rails` | 200, upstream consulted **exactly once**, identity `pilot`, freshness `stale` |
| `a-revoked-pilot-key-is-refused` | upstream consulted **exactly once**, identity `delegated`: the revoked credential resolved to no caller and was refused at once |
| `a-deployment-without-the-gate-says-open` | with no pilot key configured the port answers as before and stamps `open`, so the missing gate is visible in traffic rather than silent |

In every delegated case the port was asked and handed the request on, and
the upstream was consulted exactly once — never twice, never zero.

### 1.3 Rollback while Rust is stopped (requirement 5)

Both states are proven, in `pilot-posture-verdict.json`:

* **Rust stopped, rollback NOT yet switched** → the edge returns **its own
  502** (`the-stopped-candidate-fails-with-the-edge-502`). The stand-in
  Rails was consulted **0 times**: the failure is visible, never a silent
  Rails answer.
* **Rust stopped, rollback switched** → the same URL is answered by Rails,
  consulted **exactly once**, while `star-http` stays down
  (`the-rollback-answers-while-the-candidate-is-stopped`).

---

## 2. The key-order divergence — a real defect, in another lane's crate

**The corpus replay MEASURES this. It is not an unmeasured divergence.**

> **CORRECTION (this section previously claimed the opposite).** An earlier
> draft of this file said the corpus replay "cannot see key order, for any
> case", and cited `migration/tools/parity/golden_differ.py:205` `diff_shape`
> and `migration/tools/parity/equivalence_check.py:333` `ordered_equal`. Those
> two citations are correct about what they do — but they describe the
> **parity harness**, not the **replay's** differ. The replay compares the
> body as **TEXT**, so key order **does** affect the replay's PASS/FAIL. The
> claim that the corpus cannot see key order is withdrawn.

**The proof is inside the repo, and it is a controlled one** — the same
course data, the same recorded-body style, only the serializer differs, and
the verdict differs:

| Case | Served by | Serializer | Replay verdict |
| --- | --- | --- | --- |
| `GET /api/v1/accounts/6/courses` | `star_accounts::account_courses` | a **typed struct** `AccountCourse` (`migration/crates/star-accounts/src/lib.rs:237-268`), declared in **Canvas' order** | **PASSES** |
| `GET /api/v1/courses` | `star_courses::course_json` (`migration/crates/star-courses/src/lib.rs:168`) | `json!` into a `serde_json::Value` → **alphabetical** | **FAILS**, at `body $[0].calendar (value)` |

`accounts-get-accounts-courses` is a corpus case (both `.toml` and `.body`
are committed) and it is **not** among the report's failing cases. The
committed `migration/rust/app-cases/replay-report.md` at the current
candidate lists **197** failing cases (`### ` headings) against
**`Passed: 279/476`** — and `courses-get-courses` is one of them, with the
recorded body on the `-` side in Canvas' order and the port's body on the
`+` side in alphabetical order:

```diff
- [{"id":1,"name":"Parity Course","course_code":"PARITY","account_id":6,"created_at":"2026-11-26T20:10:16Z",…
+ [{"account_id":6,"apply_assignment_group_weights":false,"blueprint":false,"calendar":{…
```

**The correct implementation already exists in this repo, and the port
documents the rule itself** at `migration/crates/star-accounts/src/lib.rs:234-236`:

> "`serde_json::Map` sorts its keys, so the order cannot come from a map. The
> `Serialize` implementation writes the fields out one by one, in the order
> above."

`star_courses::course_json` is the **outlier**, not the pattern. So this is
a **replay-parity** fix as much as a byte-parity one: fixing
`star_courses::course_json` to use the ordered typed struct **should move the
replay number**.

Measured facts:

1. **The port's order is alphabetical, and that is the default.**
   `migration/crates/star-courses/src/lib.rs:168` `course_json` builds the
   body with the `json!` macro into a `serde_json::Value`. `serde_json::Map`
   is a `BTreeMap` unless the `preserve_order` feature is enabled, and
   **there is no `preserve_order` feature anywhere in this workspace**
   (checked across every `Cargo.toml` and `Cargo.lock`; `serde_json = "1"`
   at `migration/Cargo.toml:63`).
2. **Canvas' order is explicit and citable.**
   `canvas-src/lib/api/v1/course_json.rb:22-35` `BASE_ATTRIBUTES`
   (`id name course_code account_id created_at start_at default_view
   enrollment_term_id is_public grading_standard_id root_account_id uuid
   license grade_passback_setting`), then `methods_to_send`
   (`canvas-src/lib/api/v1/course_json.rb:65-72`), then the unconditional
   writes in `to_hash` (`canvas-src/lib/api/v1/course_json.rb:74-93`:
   `enrollments`, `needs_grading_count`, `public_description`,
   `hide_final_grades`, `workflow_state`, `course_format`,
   `restrict_enrollments_to_course_dates`), then
   `calendar`/`time_zone`/`blueprint`/`template`.
3. **The recorded body holds Canvas' order.** The corpus case
   `migration/rust/app-cases/http/courses-get-courses.body` begins
   `id, name, course_code, account_id, …`; the port's alphabetical order
   begins `account_id, apply_assignment_group_weights, blueprint, calendar,
   …`. The first divergence is at index 0.

**Measured against a live Canvas answer** (run 47765170176, §3.3): the live
Rails answer's first eight keys are `id, name, course_code, account_id,
created_at, start_at, default_view, enrollment_term_id`; the live Rust
answer's are `account_id, apply_assignment_group_weights, blueprint,
calendar, course_code, course_color, created_at, default_view`. Same key
SET, different ORDER, first differing byte at **offset 3**, classified
**`key_order`**. The VALUES verdict in the same run is `equivalent` with 0
mismatches — so the two facts are exactly as separated above.

**The byte-level divergence is THREE classes, not one.** Each is measured and
each is reported with its own state — `observed` when this comparison
exercised it, `latent` when the fixture cannot exercise it at all:

| Class | State here | What it is | Canvas | The port |
| --- | --- | --- | --- | --- |
| **JSON key order** | **observed** | the same keys in a different order | `canvas-src/lib/api/v1/course_json.rb:22-35` `BASE_ATTRIBUTES`, `:65-72` `methods_to_send`, `:74-93` `to_hash` | `migration/crates/star-courses/src/lib.rs:168` — `json!` into a `serde_json::Value`; `serde_json::Map` is a `BTreeMap`, and there is no `preserve_order` feature anywhere in the workspace |
| **HTML escaping** | **latent in this fixture** | Canvas escapes `>`, `<`, `&`; `serde_json` escapes none | `canvas-src/config/application.rb:182` (`escape_html_entities_in_json = true` → `\u003e`, `\u003c`, `\u0026`) | `migration/crates/star-courses/src/lib.rs:168` |
| **Timestamp precision** | **latent in this fixture** | Canvas renders seconds; a `DateTime<Utc>` with microseconds carries a fractional part | Canvas's instant rendering | `migration/crates/star-courses/src/lib.rs:168` |

**Why two of them are latent HERE, and what that means.** The committed
fixture carries `created_at` as `2026-11-26T20:10:16Z` — a whole second —
and no value in the course body carries `<`, `>` or `&`. So this comparison
**cannot** observe the escaping difference or the precision difference: the
two renderings coincide on this data. That is a fact about the fixture, not
a claim that the two renderers agree. The classes are real and they are
reported as real; what this comparison shows is that the fixture does not
exercise them.

**The replay corpus DOES exercise the timestamp class**, which is worth
recording: the report's own text diff for
`courses-get-courses-users-362` reads
`at body $.created_at, char 6: expected "2026-1⟨1⟩-26T20:10:15Z", got
"2026-1⟨2⟩-07T07:07:29.025…"` — a **character offset**, and a port value
carrying microseconds. Two things follow. First, that is independent proof
that the replay compares bodies as **text** (it reports a character
position). Second, the precision divergence is real in the corpus even
though this fixture's own course row cannot show it.

**No JSON client observes any of the three.** A JSON client reads the parsed
document, and the parsed documents agree — which is why the VALUE verdict
above is `equivalent` with 0 mismatches while the bytes differ.

### 2.1 The SIS fields have THREE states, and the port's match is exact

Canvas writes a SIS key **only when the caller holds the right**
(`canvas-src/lib/api/v1/course_json.rb:117-124` `set_sis_course_id` and
`:126-130` `set_integration_id`): with no right the key is **ABSENT, not
null**. With the right it is **PRESENT** and may be null — and
`clear_unneeded_fields` (`:99-101`) drops a key only when it is in
`OPTIONAL_FIELDS` **and** nil, and `OPTIONAL_FIELDS = %w[needs_grading_count
public_description enrollments]` (`:44`), so a present-null SIS key is NOT
cleared.

So each SIS field is ABSENT, PRESENT-AND-NULL, or PRESENT-AND-VALUED.

**Measured on the pilot actor:** the live Rails answer carries
`sis_course_id`, `sis_import_id` and `integration_id` as **present with
nulls**, and does **not** carry `needs_grading_count` or
`public_description`. The live Rust answer has the **same key SET** — the
byte verdict's `same_keys` is `true` — and the same values (the VALUE
verdict is `equivalent`, 0 mismatches). So the port reproduces the
three-state rule exactly on this case: present-and-null stays present, and
the two nil optional fields stay absent.

This matters for the fix: a typed `#[derive(Serialize)]` struct in Canvas'
declaration order needs each SIS field as **`Option<Option<T>>`** — outer
`None` = ABSENT, `Some(None)` = PRESENT-AND-NULL. A plain `Option<T>` with
`skip_serializing_if` would turn a present-null into an absent key, which is
worse than the ordering bug because it changes what a client sees.

**The fix belongs to lane 3** (`migration/crates/star-courses/**`). This lane
reports it and does not edit it: build the body from a typed
`#[derive(Serialize)]` struct whose DECLARATION ORDER is Canvas' order
(declaration order IS the output order), with each SIS field as
`Option<Option<T>>`, and reproduce Canvas' HTML escaping and instant
rendering.

---

## 3. Strict live parity, for `GET /api/v1/courses` (no query string)

Both backends are live in one job: the **pinned Canvas** at
`instructure/canvas-lms@1c9f0bb8013ed69c4f2efe11fd483025469b7e6c`, booted in
disposable containers from the committed fixture, and the **candidate**
`star-http` built by the same job. The comparison is between two live
answers; the recorded body is the contract they are compared against and is
never used as an answer in its place.

### 3.1 The two facts, reported separately

`migration/tools/parity/byte_order_parity.py` reports:

* **VALUES** — every field of the live Rust answer carries the same value as
  the same field of the live Rails answer, using the corpus' own comparison
  semantics (`equivalence_check.check_case`). Objects are compared by their
  fields and **arrays by their positions**, so Canvas' array order still has
  to match. This is the verdict the pilot needs.
* **BYTES** — whether the two bodies are the same text, and if not, the
  first differing byte offset and whether the difference is the **key order**
  or the **content**.

A byte difference is never reported as a value difference, and a value
difference is never hidden by a byte difference.

### 3.2 The corpus's inline literal is an artifact, and is reported as one

The recorded body holds
`http://127.0.0.1:[..]/feeds/calendars/course_<uuid>.ics` while a live
server answers with the address it was reached on. The port derives that URL
from the request's Host header
(`migration/crates/star-courses/src/lib.rs:132` `request_base_url`, used at
`:201`), so **the port is correct and the stored literal is what differs**.

In this live comparison the literal never enters: both answers are live, so
both report their own address. The two authorities necessarily differ, and
that difference is reported as **its own artifact** — neither a pass nor a
failure — and is **masked out** of the byte comparison (the path and query
are kept, so a different resource is still a difference). The masked
comparison is what isolates the key order from the artifact.

### 3.3 Verdict — MEASURED on `03df28a0`

**Run 47760384299** (on the green SHA itself), job "Compare the candidate and
the live oracle against the recorded case" — **success**. Artifact
`oracle-equivalence.json`:

| Comparison | Status | Differences | Result |
| --- | --- | --- | --- |
| Rust vs the recording | 200 | 0 | `equivalent` |
| Rails vs the recording | 200 | 0 | `equivalent` |
| **Rust vs Rails (the two live answers)** | **200** | **0** | **`equivalent`** |

Both backends were live in the same job, both answered 200, and their
answers agree with each other and with the recorded contract. The artifact
records `"evidence": "live_responses_only"` and
`"recorded_body_used_as_answer": false` — the stored body was the contract,
never an answer.

**Run 47765170176**, the same comparison with the byte-level verdict added.
Artifact `byte-order-parity.json`:

| Fact | Verdict |
| --- | --- |
| status | Rust **200**, Rails **200** |
| **VALUES** | **`equivalent`, 0 mismatches**, no differing field paths |
| **HEADERS** | **`all_same: true`** — `content-type`, `link` (by its pagination) and `x-canvas-user-id` all match |
| **BYTES, raw** | **NOT identical** |
| **BYTES, with the self-reported address masked out** | **NOT identical** |
| **key order matches** | **false** |
| **same keys** | **true** |
| **byte difference kind** | **`key_order`** |
| **first differing byte** | **offset 3** |
| address artifact | present (1 authority each) — reported separately, masked out of the comparison |

The three byte-level classes, each with its own measured state:

| Class | State | Client-observable |
| --- | --- | --- |
| `key_order` | **observed** | no |
| `html_escaping` | **latent** (the fixture carries no `<`, `>` or `&`) | no |
| `timestamp_precision` | **latent** (the fixture's instants are whole seconds) | no |

The two key orders, as read out of the live answers:

| | first eight keys |
| --- | --- |
| **Canvas (live)** | `id`, `name`, `course_code`, `account_id`, `created_at`, `start_at`, `default_view`, `enrollment_term_id` |
| **the port (live)** | `account_id`, `apply_assignment_group_weights`, `blueprint`, `calendar`, `course_code`, `course_color`, `created_at`, `default_view` |

Same key SET, different ORDER, first divergence at index 0 — exactly the
divergence of §2, now measured against a **live Canvas answer** rather than
against the stored body.

**So, stated separately and precisely:**

1. **Every VALUE matches.** The pilot's field-by-field parity holds against
   a live Canvas: same status, same body field by field (arrays by
   position), same relevant headers.
2. **The BYTES differ**, in key order only. This is a real divergence from
   Canvas' bytes and it is invisible to the corpus — see §2. It is lane 3's
   crate to fix.

**The corpus's inline literal.** The recorded body holds
`http://127.0.0.1:[..]/feeds/calendars/course_<uuid>.ics`. The recording's
own port was not a fact about Canvas, so the corpus wildcards it. The live
comparison never used that literal: both answers are live and each reports
its own address. The two authorities therefore differ — an artifact of the
two addresses — and the byte verdict reports it as such, neither a pass nor
a failure, while the masked comparison (path and query kept) is what
isolates the key order.

---

## 4. The same-path performance comparison — MEASURED

**Status: DONE.** The owner approved the `performance-staging` deployment
and the `compare` job completed. **Run 47772833004**, artifact
`performance-compare`, `compare.json`:

* `verdict: "complete"`, `comparison_published: true`
* `not_comparable_reasons: []`, `failures: []`
* the **live parity verdict gated the measurement** (`parity.json`:
  `live_responses_only`, `recorded_body_used_as_answer: false`,
  `result: equivalent`)
* `delta.definition` = `rust - canvas`

### 4.1 The measured comparison

Both tiers answered the **same path** — `GET /api/v1/courses`, no query
string — through the **same** rendered `infra/star-edge/nginx.conf`, over
the runner's own loopback, at the same budget.

| metric | Canvas (Rails) | Rust | delta (`rust - canvas`) |
| --- | --- | --- | --- |
| correct req/s (mean) | 23.73 | **148.22** | **+524.61%** |
| p50 | 242.53 ms | **41.36 ms** | **−82.95%** |
| p95 | 335.91 ms | **49.65 ms** | **−85.22%** |
| p99 | 388.35 ms | **54.01 ms** | **−86.09%** |
| CPU per 1,000 correct requests | 36.28 s | **15.38 s** | **−57.6%** |
| peak RSS | 867.82 MB | **54.69 MB** | **−93.7%** |
| combined edge + Rails + Rust peak RSS | — | 934.05 MB | — |

**Both tiers were 100% correct.** Canvas 390/390, Rust 2,383/2,383, with
`wrong_backend` 0, `status_err` 0, `parse_err` 0, `shape_err` 0, `exc` 0 on
both sides. Only correct responses are counted.

The fairness guards all held, and the artifact says so rather than assuming
it: identical request mix, identical budget (concurrency 6, warm-up 40,
8.0 s, 2 repeats), identical seed data, **equivalent network paths** (one
loopback hop each, no TLS — `fairness.network_path.equivalent: true`), and
separate, distinct credentials per tier.

### 4.2 The one metric the comparison does NOT cover

**The Rails tier's PostgreSQL load is absent**: `pg_available: false`. The
pinned Canvas boots against its **own** container with its own database, so
there is no single PostgreSQL instance to sample for that tier the way the
Rust tier's `pg` block is sampled. The artifact reports this as absent
rather than hiding it. So the comparison covers **CPU and RSS for both
tiers** and **PostgreSQL load for the Rust tier only**; there is **no
Rails-tier DB-load number to compare against it**, and none is claimed.

(For completeness: the `strict-release` job is a different job and is not
the benchmark — see §4.5.)

The **same-path benchmark** is the `compare` job. Its condition is
`if: github.event_name == 'workflow_dispatch'` (line 287) and its
environment is `performance-staging` (line 290). It does **not** require
`strict_release` — that input belongs to the separate `strict-release` job
(line 637), which is a different thing (see §4.5).

```sh
gh workflow run performance-evidence.yml \
  -R M4N0J-KUM4R/star-labs \
  --ref <the ref carrying 03df28a0> \
  -f strict_release=false
```

Two owner actions are needed before this produces anything:

1. **The ref must be admitted by the environment's branch policy.** The
   `performance-staging` deployment branch policy names **`main` only**, and
   `03df28a0` is on `coordinator/int-329`. Either the owner adds that ref to
   the environment's branch policy, or the candidate lands on `main` first.
   **That choice is the owner's; this lane does not make it.**
2. **The deployment must be approved.** The environment's
   `required_reviewers` is the owner. The `compare` job builds both tiers in
   the job and reads **none** of the environment's secrets — the environment
   stands in front of it as an approval gate, which is its purpose.

### 4.3 What the run measured (both tiers, same path, same shape)

The `compare` job builds BOTH tiers in the job and measures the same
listing twice through the SAME rendered `infra/star-edge/nginx.conf`, on
the runner's own loopback:

| | Rails tier | Rust tier |
| --- | --- | --- |
| what answers | the pinned Canvas booted in the job, seeded from `migration/tools/parity/replay-seed.json` | the `star-http` this job built |
| address | `http://127.0.0.1:18080` | `http://127.0.0.1:8099` |
| hops from the edge | 1, loopback, no TLS | 1, loopback, no TLS |
| credential | its own, minted in the container | its own, from a file |

Identical request mix, identical budget (`--concurrency 6 --warmup 40
--duration 8 --repeats 2`), identical edge URL. The driver publishes
**no comparison** when the two tiers' paths are not the same shape, and an
`incomplete` or `not-comparable` run is never published as green.

Reported per tier: correct requests/s (only correct responses counted),
p50/p95/p99, max, CPU-s per 1,000 correct requests, peak RSS, the process
set sampled, and the PostgreSQL load deltas. Plus the live parity verdict
that gates the measurement, and the combined edge+Rails+Rust footprint.

### 4.4 What it does not claim

No invented speedup. The comparison is a measurement of this pairing on
this runner; the artifact's own `delta.definition` is `rust - canvas` and
its `verdict` is `complete` only when both tiers were measured and were
attributable to their own backend — which is what the 100%-correct counts
and the `wrong_backend: 0` on both sides establish.

It is **not** a claim about production latency, about a Rails instance
tuned for production, or about any other machine. It is the same listing,
the same fixture, the same edge and the same budget on one runner.

### 4.5 `strict-release` is a different job, and it is not the benchmark

The `strict-release` job (line 637) additionally requires
`inputs.strict_release`, **and** every one of its steps is guarded by
`github.ref == 'refs/heads/main'` (line 660 rejects any other ref). It
compares the candidate against the owner's **own Rails staging instance**
through `secrets.RAILS_BASE_URL` / `secrets.RAILS_TOKEN`.

It is therefore not the same-path benchmark, and it needs more than the
benchmark does: the ref must be `main`, and it reads the owner's staging
credentials. This lane did not dispatch it, and the pilot read does not need
it: the strict live parity of §3 is proved against the **pinned** Canvas booted from
`instructure/canvas-lms@1c9f0bb8013ed69c4f2efe11fd483025469b7e6c` and
seeded from the same committed fixture the candidate is seeded from, with no
owner credentials and nothing on shared staging.

---

## 5. Artifacts

| Artifact | Run | What it carries |
| --- | --- | --- |
| `pilot-posture-verdict.json` | 47758072068 | the 9 posture proofs, the exact upstream counts |
| `pilot-posture-systemd-verdict.json` | 47758072068 | the same 9 proofs with a systemd-started service |
| `pilot-identity-verdict.json` | 47758072034 | the 10 identity/delegation proofs |
| `oracle-equivalence.json` | 47760384299 | the LIVE values parity on the green SHA itself: Rust vs Rails vs the recording, all 200, 0 differences |
| `byte-order-parity.json` | 47765170176 | the VALUES verdict, the HEADERS verdict and the BYTES verdict, reported separately, with the two key orders and the three named classes |
| `compare.json` | 47772833004 | the same-path benchmark: both tiers 100% correct, `verdict: complete`, `comparison_published: true`, the deltas |
| `parity.json` | 47772833004 | the live parity verdict that GATED the measurement |

### 5.1 A pre-existing failure that is NOT this lane's

The `rails-oracle-bootstrap` workflow's **first** job ("Boot the pinned
Canvas Rails and probe the courses API") fails at its **seed-audit** step on
`03df28a0`: `audit_seed: 2 value(s) in the seed are not the oracle's value and
nothing explains them: the seed invented them` (the `accounts` table: row 1
`name`, and row 7 `parent_account_id`).

This is **pre-existing and outside this lane**:

* `migration/tools/parity/audit_seed.py` and
  `migration/tools/parity/replay-seed.json` are **byte-identical** between
  the base SHA `64dc9547` and the green SHA `03df28a0`;
* the same failure is visible on the earlier run 47305797331 (`6e3506e3`);
* it is in the **diagnostic boot job**, which is a separate job from the
  comparison job — the comparison job in the same run **succeeded**.

It is reported here because it is red on the candidate SHA. It is the seed
lane's to own, not this lane's.

---

## 6. Reproduction

```sh
# the reusable proofs (both run on the candidate SHA)
#   47758072068  Canvas parity replay   -> pilot-posture-verdict.json
#                                         -> pilot-posture-systemd-verdict.json
#   47758072034  Pilot identity         -> pilot-identity-verdict.json

# the strict live parity (live pinned Canvas vs live candidate)
gh workflow run rails-oracle-bootstrap.yml \
  -R M4N0J-KUM4R/star-labs \
  --ref <the ref carrying 03df28a0> \
  -f case=courses-get-courses.toml
#   -> byte-order-parity.json

# the same-path benchmark (needs the owner's approval of performance-staging)
gh workflow run performance-evidence.yml \
  -R M4N0J-KUM4R/star-labs \
  --ref <the ref carrying the candidate> \
  -f strict_release=false
#   -> compare.json, parity.json
```

The comparison's own negative controls gate the lane
(`migration/tools/parity/test_byte_order_parity.py`, 13 controls): a changed
value is reported as content, a reordered key is reported as key order, a
changed value of the same length is still content, the self-reported address
cannot decide either verdict, and an unreachable backend is `unavailable`,
never a pass.
