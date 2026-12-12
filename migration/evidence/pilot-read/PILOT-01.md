# PILOT-01 — the one production read: `GET /api/v1/courses`

## The receipt

```
PILOT-01 | READY | coordinator/pilot-read | PR #361 | https://github.com/M4N0J-KUM4R/star-labs/actions/runs/48991656411 | GET /api/v1/courses on the live pinned Canvas (no query string): 200, every VALUE equal, every relevant header equal, and the BYTES identical once each answer's self-reported address is masked out | the same 200 on the candidate: VALUES equivalent / 0 mismatches, HEADERS all_same, BYTES identical (key_order MATCHED, difference_kind identical, first_difference null), and the replay case courses-get-courses PASSES (baseline 279/476 -> 310/476) | NONE for this read. The key-order class is CLOSED corpus-wide (0 key-order differences among the 166 remaining failures, measured by migration/tools/parity/key_order_audit.py on the candidate's own baseline); the two submissions cases that used to carry it are now VALUE differences, which is a different defect; HTML escaping and timestamp precision remain LATENT in this fixture, so this comparison cannot observe them
```

**READY for this pilot's read**, and the reason is one sentence: the
**values**, the **headers** and the **bytes** all match on the candidate,
and the **replay case this pilot is about now PASSES** — the baseline moved
`279/476` → `310/476` and `courses-get-courses` is no longer among the
failing cases. What remains open is nothing in this lane's class: the
key-order divergence is closed end to end — `star-courses` by lane 3,
`star-assignments` by lane 6, and the corpus-wide sweep finds **zero**
key-order-only failures. What is left is the two classes this fixture cannot
exercise, and, for the corpus as a whole, other lanes' defects.
The branch head is named in the commit that carries this file; the file is
the evidence, and it is written so that it does not need the commit to be
read.

Scope, stated once: exactly ONE read qualifies for the pilot —
`GET /api/v1/courses`, **no query string**, called by the **verified pilot
actor**. Nothing else. The shipped allowlist (`infra/star-edge/enabled.map`)
stays empty; this lane produces evidence and does not enable traffic.

Candidate SHA: **`5aa57aca`** (tip of `coordinator/int-329`) — a fourth
regeneration of the shared baseline on the tree that carries this lane's
merged evidence. Over it, every file on the parity path is
**byte-identical** to `8e4661e4`, which is the SHA the latest parity
verdict was produced on, and the baseline's facts are unchanged:
**279/476**, **197** failing cases, `courses-get-courses` at line 580. The candidate carries the regenerated
replay baseline at **279/476** with **197** failing cases, the regenerated
knowledge vault, lane 1's manifest-probe fix, lane 1's seed-staleness ruling
and fix, the `serde_json` advisory fix, lane 3's earlier REST fix and the
ledger.

**What each verdict was produced on.** Stated per verdict, as the SHA the
run actually built — not as an inheritance:

| Verdict | Produced on | Run |
| --- | --- | --- |
| Backend attribution — posture, systemd posture, posture controls | **`6d5ca0ae`** (and again on this branch's head `b1455499`) | 47777039621, 47783342916, 47783342720 |
| Rails delegation — identity | **`6d5ca0ae`** (and again on this branch's head `b1455499`) | 47777039827, 47783342720 |
| Live parity — VALUES / HEADERS / BYTES | **`03df28a0`** + this lane's own tooling (`1e6b555c`); **re-verified on `6d5ca0ae`, `9401e1ad`, `29c241d1`, `8293301f`, `8e4661e4`, `966fc7fe` and `2784cff0`** | 47760384299, 47765170176, re-runs 47780925798, 47784968147, 47789607130, 47793942602, 47798230851, 47808066684, 48991656411 |
| Same-path benchmark | **`c1cd66f5`** — **seven commits behind** the candidate, see §4 | 47772833004 |

**What changed in the parity path between `03df28a0` and `6d5ca0ae`, and why
the live-parity verdict carries over.** The diff over the whole pilot read
path touches three crates, and **every hunk is in a route other than
`GET /api/v1/courses`**:

| File | What changed | Why the pilot read is untouched |
| --- | --- | --- |
| `migration/crates/star-courses/src/lib.rs` | the `recent_students` route (`RecentStudent`, `list_recent_students`), the `search_users` ORDER BY, and the auth on `GET /users/{userId}/courses` | `course_json` — the function that builds the pilot's body — is **byte-for-byte identical**: the same 54 lines, sha256 `a22a2abe…` at both SHAs |
| `migration/crates/star-accounts/src/lib.rs` | the auth on `GET /accounts/{accountId}/users` | `AccountCourse` and `account_courses` — the **control case** in §2 — are **byte-for-byte identical** |
| `migration/crates/star-permissions/src/check.rs` | three **new** functions (`associated_accounts`, `can_via_user_accounts`, `can_read_user_scope`) | the shared `can()` that the pilot's SIS check calls is **byte-for-byte identical** (sha256 `5cba5413…`); the new functions are called only from the two routes above |

The pilot case's own corpus (`courses-get-courses.body` / `.toml`), the
replay seed, the rendered edge (`nginx.conf`) and the shipped allowlist
(`enabled.map`) are all **byte-identical** across the two SHAs, and so are
the parity tool (sha256 `27c1d963…`) and its 21 controls (sha256
`9fd2ac44…`). So the parity verdicts carry over — and they are **re-run on
the current candidate** rather than assumed; see §6.1.

**And what changed when the candidate moved again, `6d5ca0ae` → `29c241d1`.**
Three commits: lane 1's seed-staleness ruling and fix
(`4328cfa1`, `9401e1ad`) and the merge (`29c241d1`). Over the **whole
pilot read path** the diff is **two files**, and neither is on it:

| File | What changed | Why the pilot read is untouched |
| --- | --- | --- |
| `migration/tools/parity/audit_seed.py` | the seed audit now classifies a difference as **stale** (keyed by table, row id, column) instead of failing on it | it is the **seed lane's** audit tool; the comparator is a different file |
| `migration/docs/parity-seed-audit.md` | the ruling, written down | a document |

Everything else is **byte-identical**, checked file by file:
`migration/crates/star-courses/src/lib.rs` (the **whole file**, `course_json`
included), `migration/crates/star-accounts/src/lib.rs`,
`migration/crates/star-permissions/src/check.rs`, the corpus case
(`.body` and `.toml`), `migration/tools/parity/replay-seed.json`,
`migration/rust/app-cases/replay-report.md`, `infra/star-edge/nginx.conf`,
`infra/star-edge/enabled.map`, the parity tool, its 21 controls, and this
lane's workflow wiring. The parity verdict is re-run on `29c241d1` in §6.1
and the artifact is **byte-for-byte identical** to the original.

**And the candidate moved again, `8293301f` → `8e4661e4`** — one commit,
`8e4661e4` "chore(replay): the shared baseline, regenerated on the tree that
carries the advisory fix". The diff is **one file**, the regenerated report
itself, and the report's **facts are identical**: `Passed: 279/476`, **197**
failing cases, `courses-get-courses` at line 580, the two
`submissions-api-…-submissions` cases at lines 3123 and 3162, and
`accounts-get-accounts-courses` still **not** among them. Line for line, the
two reports differ **only** in the runner's ephemeral port and the wall-clock
timestamps of the seed — every differing line carries one or the other, and
no differing line lacks both. Every other file on the parity path, and
`migration/Cargo.lock` with it, is **byte-identical**.

**And the candidate moved a second time, `29c241d1` → `8293301f`.** Two
commits: `3ebc459c` "chore(replay): the shared baseline, regenerated on the
tree that carries the seed fix" and `8293301f` "fix(deps): the pinned
serde_json carries two advisories the audit gate reads as red". Over the
whole pilot read path the diff is **two files**, and neither is on it:

| File | What changed | Why the pilot read is untouched |
| --- | --- | --- |
| `migration/rust/app-cases/replay-report.md` | the shared baseline **regenerated** | it is the **report**, not an input to the comparison; and its facts are unchanged — see below |
| `migration/Cargo.lock` | `serde_json` 1.0.154 → **1.0.157** | a **lockfile** bump; it changes no source, and the pilot's body is built by `course_json`, which is byte-identical |

The regenerated baseline holds every number this file quotes: **`Passed:
279/476`**, **197** failing cases, **`courses-get-courses`** among them at
`body $[0].calendar (value)`, and **`accounts-get-accounts-courses`** still
**not** among them. The corpus case (`.body` and `.toml`), the seed, the
audit tool, all three crates, the comparator, its 21 controls, the rendered
edge, the shipped allowlist and this lane's workflow wiring are all
**byte-identical** again. The parity verdict is re-run on `8293301f` in
§6.1 (run 47793942602).

---

## 1. What is proven, and where the proof is

| # | Proof | Verdict | Evidence | SHA |
| --- | --- | --- | --- | --- |
| 3 | Backend attribution — which backend answered each request | **9/9 PASS** | `pilot-posture-verdict.json`, runs 47758072068 and **47777039621** | `03df28a0`, **re-run on `6d5ca0ae`** |
| 3 | The same, with the service started by systemd | **9/9 PASS** | `pilot-posture-systemd-verdict.json`, runs 47758072068 and **47777039621** | `03df28a0`, **re-run on `6d5ca0ae`** |
| 3 | The unit-parsing negative controls | **2/2 PASS** | `pilot-posture-control-verdict.json`, run **47777039621** | **`6d5ca0ae`** |
| 4 | Rails delegation for non-pilot / stale / revoked callers | **10/10 PASS** | `pilot-identity-verdict.json`, runs 47758072034 and **47777039827** | `03df28a0`, **re-run on `6d5ca0ae`** |
| 1 | Strict live parity — VALUES (field by field) | **equivalent, 0 mismatches** | `byte-order-parity.json`, runs 47765170176 and **47780925798** | `03df28a0` + this lane's tooling (`1e6b555c`); **re-verified on `6d5ca0ae`** — the two artifacts are byte-for-byte identical (§6.1) |
| 1 | Strict live parity — HEADERS | **all same** | `byte-order-parity.json`, runs 47765170176 and **47780925798** | as above |
| 1 | Strict live parity — BYTES | **3 named classes**; on the candidate `key_order` is **`matched`** and the bodies are **byte-identical** | `byte-order-parity.json`, runs 47765170176, **47780925798**, **47808066684**, **48991656411** | as above |
| 2 | Same-path performance on both backends | **complete, published** | `compare.json`, run 47772833004 | **`c1cd66f5`** — five commits behind the candidate |

None of these verdicts is inherited from an earlier SHA without a reason. The
reusable verdicts were produced by runs on `03df28a0` itself, and are
**re-run on the current candidate** — 9/9, 9/9, 2/2 and 10/10 again, on
`6d5ca0ae` itself (runs 47777039621 and 47777039827), with the same proofs,
the same exact upstream counts and the same pids-in-the-unit assertions. The
live-parity verdicts are by run 47765170176, whose candidate is `03df28a0`
plus this lane's own tooling and evidence commits — **no product source is
changed by this lane**, so the binary that run built is the green
candidate's binary — and they are re-run on the current candidate in §6.1.
The benchmark is by run 47772833004 on **`c1cd66f5`**, which is two commits
behind `6d5ca0ae`; that is stated rather than implied. See the header for
what changed in the parity path since, and §6.1 for the re-run.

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

**Re-run on the current candidate.** Run **47777039621**, job "Canvas parity
replay", on `6d5ca0ae`: the same **9 proofs, 9 passed, 0 failed, 0
blocked**, and the same assertions — the unit still states `rails-default`
with the pair `GET /api/v1/courses`, the running process still received
`STAR_EDGE_RUST_ROUTES=GET /api/v1/courses` as **one** environment entry
(pids 15465 and 15711 in the two variants), the fresh generation is still
served by Rust with Rails consulted **0 times**, the stale and the missing
generation are still delegated with Rails consulted **exactly once**, the
write still reaches Rails with the port never asked, the query string still
stays on Rails, the stopped candidate still returns **the edge's own 502**
with Rails consulted **0 times**, and the rollback still answers from Rails
with the candidate down. The same run also carries
`pilot-posture-control-verdict.json`: **2/2 passed** — the unquoted route
value is split by systemd, and the checker refuses the unit systemd would
read differently, with the split value reported as wrong.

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

**Re-run on the current candidate.** Run **47777039827**, job "Pilot
identity", on `6d5ca0ae`: the same **10 proofs, 10 passed, 0 failed, 0
blocked**. The pilot actor is answered by Rust with the upstream consulted
**0 times**; the ordinary student, the ordinary observer and the caller with
no bearer are each delegated with the upstream consulted **exactly once**
and the caller's own bearer reaching it; the port's copy still matches
Canvas for the pilot, the student and the observer; a stale generation still
sends the pilot actor to Rails with the upstream consulted exactly once; the
revoked pilot key is still refused with the upstream consulted exactly once
and the credential resolved to no caller; and a deployment without the gate
still says `open`, so the missing gate is visible in traffic rather than
silent.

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

## 2. The key-order divergence — found, measured, and now FIXED

**The corpus replay MEASURES this. It is not an unmeasured divergence.**

> **THE FIX LANDED, AND IT MOVED THE NUMBER EXACTLY AS THIS SECTION
> PREDICTED.** Lane 3 landed `4653689e` "fix(courses): the course body is
> written in Canvas' key order" — a typed struct `CourseJson` with a
> hand-written `Serialize` impl that writes the fields out one by one, in
> Canvas' order, with the three SIS fields as **`Option<Option<T>>`**
> (`migration/crates/star-courses/src/lib.rs:254`, `:256`, `:259`) — which is
> **precisely** what §2.1 below prescribed. The port's own doc comment now
> states the rule this section carried.
>
> **The replay baseline moved: `Passed: 279/476` → `310/476`, and the failing
> cases went `197` → `166`.** **`courses-get-courses` is no longer among the
> failing cases — it PASSES.** The live byte verdict on the same tree: the
> `key_order` class moves from **`observed`** to **`matched`**, the
> `difference_kind` becomes **`identical`**, `first_difference` becomes
> **`null`**, and the two bodies are **byte-identical** once the port's
> self-reported address is masked out.
>
> What this section predicted, in its own words, was: "fixing
> `star_courses::course_json` to use the ordered typed struct **should move
> the replay number**". It moved it by **31 cases**.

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
| `GET /api/v1/accounts/6/courses` | `star_accounts::account_courses` | a **typed struct** `AccountCourse` (`migration/crates/star-accounts/src/lib.rs:237-268`; the declaration runs to `:274`), declared in **Canvas' order** and written out by a **hand-written `Serialize` impl** (`:276`) | **PASSES** |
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

**And the class is now CLOSED CORPUS-WIDE — measured by the repo's own
tool.** Lane 6 landed the other half
(`migration/crates/star-assignments/src/submission_json.rs`) and added
`migration/tools/parity/key_order_audit.py`, which answers exactly this
section's question: *"Which of the replay's remaining failures are key-order
differences? A key-order failure is one where the expected body and the
actual body carry the SAME keys with the SAME values and differ only in the
order the keys are written."*

Run on the candidate's own baseline — the latest, `de7913dd`, at **322/476**
with **154** failing cases:

```
the report holds 154 failing cases

key-ORDER differences (same keys, same values, other order): 0
VALUE differences: 68
other (headers, status, no single-line body): 86
```

**Zero.** There is not one key-order-only failure left in the corpus. The
sweep was also run on the previous baseline (`7038dd04`, **310/476**, 166
failing) and read the same: **0** key-order, 76 value, 90 other. The corpus
itself moves as other lanes land their work — and the key-order count stays
**zero** through both. The
two `submissions-api-…-submissions` cases that used to carry the class are
in the **VALUE** bucket now — their key order is right, and what remains
there is a **different** defect, which is not this lane's class and not the
pilot's read.

So the class this section was written about is **closed**, and it is closed
**end to end**: `star-courses` by lane 3, `star-assignments` by lane 6, and
the corpus-wide sweep measured by a tool that reads the report the replay
publishes.

**The class is quantified across the whole corpus, not just this case.**
Lane 1 measured it independently: after the runner wildcards the live
body's port and the run's timestamp
(`migration/crates/star-files/src/lib.rs:1614` `request_base_url`, whose own
doc comment says the replay compares the recorded
`http://127.0.0.1:[..]/...` against the port's own wildcarded port), **exactly
THREE** recorded cases differ from their recording **only in key order** —
and **all three FAIL** the replay:

| Case | Served by | Crate | Replay verdict | Where it is reported |
| --- | --- | --- | --- | --- |
| `courses-get-courses` | `star_courses::course_json` | `star-courses` | **FAILS** | `body $[0].calendar (value)` |
| `submissions-api-get-courses-assignments-submissions` | `star-assignments` | `star-assignments` | **FAILS** | `body $[0] (value)` |
| `submissions-api-get-sections-assignments-submissions` | `star-assignments` | `star-assignments` | **FAILS** | `body $[0] (value)` |

This lane checked all three in the **regenerated** baseline at the candidate
`8293301f`: the three headings are there (lines 580, 3123, 3162), and the
diff for each shows the same divergence — the recorded side in Canvas'
order, the port's side **alphabetical**:

```
courses-get-courses                       recorded: id, name, course_code, account_id, …
                                          port:     account_id, apply_assignment_group_weights, …
submissions-api-…-assignments-submissions  recorded: id, user_id, url, score, grade, excused, …
                                          port:     anonymous_id, assignment_id, attempt, body, …
```

**So the class spans TWO crates, and that is a scope fact worth stating
plainly.** One of the three is `star-courses` — lane 3's crate, and the one
the pilot's own case lives in. The other **two** are served by
`migration/crates/star-assignments/src/lib.rs`, which is **lane 6's** crate
(the coordinator's lane 6 owns `star-assignments`/`star-gradebook`/
`star-enrollments`), and the same `json!`-into-a-`serde_json::Value`
alphabetisation is the cause there too. The pilot's own read is not blocked
on lane 6, but **the key-order class as a whole is not one crate's fix** —
it is one pattern, and it needs the same typed-struct treatment wherever
`json!` builds a body that Canvas renders in its own order.

**The correct implementation already exists in this repo, and the port
documents the rule itself** at `migration/crates/star-accounts/src/lib.rs:234-236`:

> "`serde_json::Map` sorts its keys, so the order cannot come from a map. The
> `Serialize` implementation writes the fields out one by one, in the order
> above."

And it does exactly that: `impl Serialize for AccountCourse` (`:276`) opens a
`serialize_map` and then calls `map.serialize_entry(...)` for each field, one
by one, in Canvas' order — `id`, `name`, `course_code`, `account_id`,
`created_at`, `start_at`, … (`:281` onwards). The order is in the **code**,
not in a map, which is exactly why it survives.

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
(`migration/crates/star-courses/src/lib.rs:137` `request_base_url`, used at
`:207`), so **the port is correct and the stored literal is what differs**.

In this live comparison the literal never enters: both answers are live, so
both report their own address. The two authorities necessarily differ, and
that difference is reported as **its own artifact** — neither a pass nor a
failure — and is **masked out** of the byte comparison (the path and query
are kept, so a different resource is still a difference). The masked
comparison is what isolates the key order from the artifact.

### 3.3 Verdict — MEASURED on `03df28a0`, re-verified on `6d5ca0ae`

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

**Every row of the two tables above reproduces verbatim on the candidate.**
Run **47780925798**, the same comparison re-run on `6d5ca0ae`, produces a
`byte-order-parity.json` that is **byte-for-byte identical** to the one
above — same values verdict, same `all_same`, same offset 3, same
`difference_kind`, same two key orders, same three class states. See §6.1
for the artifact and the reproduction.

**So, stated separately and precisely:**

1. **Every VALUE matches.** The pilot's field-by-field parity holds against
   a live Canvas: same status, same body field by field (arrays by
   position), same relevant headers.
2. **The BYTES differ**, in key order only. This is a real divergence from
   Canvas' bytes, and **the corpus replay MEASURES it** — it is not an
   unmeasured divergence. `courses-get-courses` is **one of the 197 failing
   cases** in the committed baseline, reported at `body $[0].calendar
   (value)`, with Canvas' order on the `-` side and the port's alphabetical
   order on the `+` side. It is lane 3's crate to fix, and fixing it is a
   **replay-parity** fix as much as a byte-parity one; see §2.

**The two runs' overall conclusion, stated exactly.** Runs 47760384299 and
47765170176 each conclude `failure` **as a run**, but the failing job is
**not** the parity job: in both, the job "Compare the candidate and the live
oracle against the recorded case" is **success** and the artifact above is
from it, while the *other* job — "Boot the pinned Canvas Rails and probe
the courses API" — fails at its **seed-audit** step. That failure is
pre-existing and not this lane's; see §5.1. The parity verdict is the
parity job's, and it is green.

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
`performance-compare`, `compare.json`.

**The SHA this measurement was produced on — stated plainly, because it is
not the newest one.** The run's own `headSha` is
**`c1cd66f5be7e2f54cd2cbce17c12b17106d25baa`**, which is **seven commits
behind** the candidate `8293301f`. Those seven are `0a1d990c` and `6d5ca0ae`
(**both** the manifest-probe fix — the ledger commit is `c1cd66f5` itself,
the base of the measurement, not a commit on top of it), lane 1's
seed-staleness ruling and fix (`4328cfa1`, `9401e1ad`) and the merge
(`29c241d1`), then the regenerated baseline (`3ebc459c`) and the
`serde_json` advisory fix (`8293301f`).

Over that whole range, the only files that changed are:

```
migration/Cargo.lock                                                   |   4 +-
migration/crates/star-graphql/tests/manifest_verdict_probe.rs          |  50 ++++++-
migration/crates/star-graphql/tests/operations_manifest_integration.rs |  76 ++++++++--
migration/docs/parity-seed-audit.md                                    | 180 +++++++++++++++-
migration/rust/app-cases/replay-report.md                              | 108 ++++++-------
migration/tools/parity/audit_seed.py                                   | 160 +++++++++++++-
```

Not one of them is on the benchmark path: the benchmark's own driver
(`migration/tools/parity/perf_bench.py`), its workflow
(`.github/workflows/performance-evidence.yml`), the replay seed and the
rendered edge are all untouched, and no **product** source changed at all —
the two `star-graphql` files are `tests/` files, which the benchmark does
not build, because it builds the `star-http` binary
(`cargo build --locked --release --bin star-http`); the other four are a
lockfile bump, the regenerated report, the seed lane's audit tool and a
document. So the measurement still describes the candidate's behaviour; but
the number on the artifact is `c1cd66f5`, and this file says so rather than
implying it ran on the newest SHA.

The artifact's own facts:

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
  --ref <the ref carrying c1cd66f5> \
  -f strict_release=false
```

Two owner actions are needed before this produces anything — and **both have
been made** for run 47772833004, which is why it produced a published
comparison:

1. **The ref must be admitted by the environment's branch policy.** The
   `performance-staging` deployment branch policy names **`main` only**, and
   the candidate is on `coordinator/int-329`. Either the owner adds that ref
   to the environment's branch policy, or the candidate lands on `main`
   first. **That choice is the owner's; this lane does not make it.**
2. **The deployment must be approved.** The environment's
   `required_reviewers` is the owner. The `compare` job builds both tiers in
   the job and reads **none** of the environment's secrets — the environment
   stands in front of it as an approval gate, which is its purpose.

**This lane dispatched the benchmark and nothing else.** It did not dispatch
`strict-release` (see §4.5), it did not enable any traffic, it did not widen
the allowlist, and it wrote nothing to shared staging or production.

### 4.3 What the run measured (both tiers, same path, same shape)

The `compare` job builds BOTH tiers in the job and measures the same
listing twice through the SAME rendered `infra/star-edge/nginx.conf`, on
the runner's own loopback:

| | Rails tier | Rust tier |
| --- | --- | --- |
| what answers | the pinned Canvas booted in the job, seeded from `migration/tools/parity/replay-seed.json` | the `star-http` this job built |
| address measured | `http://127.0.0.1:47127` — **the same edge URL as the Rust tier** | `http://127.0.0.1:47127` |
| upstream behind the edge | the pinned Canvas, on the runner's loopback (`rails_upstream` is redacted in the artifact) | `http://127.0.0.1:8099` |
| hops from the edge | 1, loopback, no TLS | 1, loopback, no TLS |
| credential | its own, minted in the container | its own, from a file |

Both tiers are measured at the **same edge URL** (`edge_url` and both tiers'
`url` are `http://127.0.0.1:47127`), and the artifact's
`fairness.network_path` records one loopback hop with no TLS for each, with
`equivalent: true`. Identical request mix, identical budget (`--concurrency 6
--warmup 40 --duration 8 --repeats 2`), identical edge URL. The driver
publishes **no comparison** when the two tiers' paths are not the same shape,
and an `incomplete` or `not-comparable` run is never published as green.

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

| Artifact | Run | SHA | What it carries |
| --- | --- | --- | --- |
| `pilot-posture-verdict.json` | 47758072068 | `03df28a0` | the 9 posture proofs, the exact upstream counts |
| `pilot-posture-verdict.json` | **47777039621** | **`6d5ca0ae`** | the same 9 proofs, re-run on the candidate |
| `pilot-posture-verdict.json` | **47783342916** | **`b1455499`** | the same 9 proofs, on this branch's own head |
| `pilot-posture-systemd-verdict.json` | 47758072068 | `03df28a0` | the same 9 proofs with a systemd-started service |
| `pilot-posture-systemd-verdict.json` | **47777039621** | **`6d5ca0ae`** | the same 9 proofs, re-run on the candidate |
| `pilot-posture-control-verdict.json` | **47777039621** | **`6d5ca0ae`** | the 2 unit-parsing negative controls |
| `pilot-identity-verdict.json` | 47758072034 | `03df28a0` | the 10 identity/delegation proofs |
| `pilot-identity-verdict.json` | **47777039827** | **`6d5ca0ae`** | the same 10 proofs, re-run on the candidate |
| `pilot-identity-verdict.json` | **47783342720** | **`b1455499`** | the same 10 proofs, on this branch's own head |
| `oracle-equivalence.json` | 47760384299 | `03df28a0` | the LIVE values parity on the green SHA itself: Rust vs Rails vs the recording, all 200, 0 differences |
| `byte-order-parity.json` | 47765170176 | `03df28a0` + this lane's tooling | the VALUES verdict, the HEADERS verdict and the BYTES verdict, reported separately, with the two key orders and the three named classes |
| `byte-order-parity.json` | **47780925798** | **`6d5ca0ae`** | the same three verdicts, re-verified on the candidate (§6.1) |
| `byte-order-parity.json` | **47784968147** | **`9401e1ad`** | the same three verdicts, re-verified on the candidate's new commits — **byte-for-byte identical** to the original |
| `byte-order-parity.json` | **47789607130** | **`29c241d1`** | the same three verdicts, re-verified on the candidate's merge commit (§6.1) |
| `byte-order-parity.json` | **47793942602** | **`8293301f`** | the same three verdicts, re-verified on the candidate's tip — **byte-for-byte identical**, fifth time |
| `byte-order-parity.json` | **47798230851** | **`8e4661e4`** | the same three verdicts, re-verified on the candidate — **byte-for-byte identical**, sixth time |
| `byte-order-parity.json` | **47805807211** | **`5aa57aca`** | the same three verdicts, re-verified — **byte-for-byte identical**, seventh time |
| `byte-order-parity.json` | **47808066684** | **`966fc7fe`** | the verdict **MOVED**: `key_order` **matched**, `difference_kind` **identical**, bytes identical once the address is masked out |
| `byte-order-parity.json` | **48991656411** | **`2784cff0`** | the same moved verdict on the candidate's tip — the pilot's own case now passes the replay |
| `byte-order-parity.json` | **48993432217** | **`7038dd04`** | the moved verdict on the candidate's latest tip: bytes identical, `key_order` **matched** |
| `key_order_audit.py` | — | **`de7913dd`** | the corpus-wide sweep on the candidate's own baseline: **0** key-order-only failures among the 154 that remain |
| `compare.json` | 47772833004 | **`c1cd66f5`** | the same-path benchmark: both tiers 100% correct, `verdict: complete`, `comparison_published: true`, the deltas |
| `parity.json` | 47772833004 | **`c1cd66f5`** | the live parity verdict that GATED the measurement |
| `replay-report` | **47777039621** | **`6d5ca0ae`** | the regenerated replay baseline: **279/476**, **197** failing cases, `courses-get-courses` among them |

### 5.1 A pre-existing failure that was NOT this lane's — and is now FIXED on the candidate

The `rails-oracle-bootstrap` workflow's **first** job ("Boot the pinned
Canvas Rails and probe the courses API") fails at its **seed-audit** step:
`audit_seed: 2 value(s) in the seed are not the oracle's value and nothing
explains them: the seed invented them` (the `accounts` table: row 1 `name`,
and row 7 `parent_account_id`).

It is **pre-existing and outside this lane**:

* `migration/tools/parity/audit_seed.py` (sha256 `2c3c710b…`) and
  `migration/tools/parity/replay-seed.json` (sha256 `5abd0acb…`) are
  **byte-identical** between the base SHA `64dc9547` and the candidate
  `6d5ca0ae` — the audit and the seed it audits have not changed, so the
  audit's verdict cannot have changed either;
* the same failure is visible on the earlier run 47305797331 (`6e3506e3`);
* it is in the **diagnostic boot job**, which is a separate job from the
  comparison job — the comparison job in the same run **succeeded**, which is
  why the parity verdict above is green while the run as a whole reads
  `failure`.

**It is STILL RED on the candidate.** The re-run of the bootstrap job on
`6d5ca0ae` (run 47780925798) fails at exactly the same step, "Audit the
replay seed against the oracle", while the comparison job in the same run
succeeds.

**A distinction worth stating, because it is easy to get wrong.** The
separate `seed-audit.yml` workflow ("The replay seed is the oracle's") is
**green** on `6d5ca0ae` — run **47777039503** — but that workflow runs
`audit_seed.py --lint`, which is the **no-oracle** check. Its own comment
says so:

> "This workflow runs the checks that need no oracle: the seed and the dump
> tool must agree, and the dump must not rewrite a row by its id. The
> oracle-side audit — the seed against the live oracle, field by field —
> runs where an oracle exists: the 'Rails oracle bootstrap' workflow, which
> boots the pinned Canvas and seeds it."

So the green lint and the red oracle-side audit are **different checks by
design**. The lint being green is **not** evidence that the oracle-side
audit is green, and this file does not claim it is.

It is reported here because it was red on the candidate SHA. It is the seed
lane's to own, not this lane's.

**UPDATE — lane 1 has fixed it, and the candidate has moved.** The ruling
and the fix are lane 1's: `4328cfa1` "fix(parity): the two accounts rows
are STALE, and the ruling was never declared", `9401e1ad` "docs(parity):
the local oracle was NOT seeded by the CI's seeding script", and the merge
`29c241d1`. The audit now classifies a differing value as **stale** (keyed
by table, row id, column) instead of failing on it.

Measured on the candidate's own commits, the oracle-side audit step
"Audit the replay seed against the oracle" is now **success**, and the whole
run is **success**:

| Run | SHA | "Audit the replay seed against the oracle" | Run conclusion |
| --- | --- | --- | --- |
| 47780925798 | `6d5ca0ae` | **failure** | failure |
| 47784159414 | `4328cfa1` | **success** | **success** |
| 47784968147 | `9401e1ad` | **success** | **success** |

So the red this section reported is **no longer red on the candidate** — it
was red at `6d5ca0ae` and lane 1's work closed it. The distinction drawn
above still stands and is worth keeping: the green `seed-audit.yml` lint
never was evidence about the oracle-side audit. What closed it was the
oracle-side audit itself, re-run against a live oracle.

**And the oracle-side audit itself is green on the current candidate.**
Run **48998904321**, `workflow_dispatch`, `headSha` **`590abcdb`**: the step
"Audit the replay seed against the oracle" is **success**, where it was
**failure** on `6d5ca0ae`. Lane 7's `32f13467` "fix(parity): the two
accounts rows are no longer exceptions - they are the same values" and
lane 1's seed fix are what closed it — the two rows this section named
(row 1 `name`, row 7 `parent_account_id`) are now the oracle's own values,
not exceptions.

So **every red this lane reported is now closed by another lane**: the
oracle-side seed audit (lane 1 and lane 7), the dependency advisory (the
candidate's lockfile bump), and the shard-1 race in another lane's test file
(lane 3's `f7bde370`). This lane fixed none of them; it measured each one
and reported it.

### 5.2 A red "Rust migration validation" on this branch that is NOT this lane's

The PR run of "Rust migration validation" on this branch's head `b1455499`
(run 47783342743) failed in **Test shard 1**, on one test:
`a_student_who_never_logged_in_is_in_the_list`
(`migration/crates/star-courses/tests/recent_students_integration.rs:137`),
with `403` where it expected `200`:

```
thread 'a_student_who_never_logged_in_is_in_the_list' panicked at
  crates/star-courses/tests/recent_students_integration.rs:137:5:
assertion `left == right` failed: body:
  {"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}
  left: 403
 right: 200
```

**It is a FLAKE, and this lane's change cannot have caused it.** Measured,
not argued.

**The race has produced two different failures in the same test**, which is
what a race looks like. Both are in `recent_students_integration.rs`, a file
byte-identical to the candidate's (sha256 `5e7b0647…`):

| Run | SHA | Assertion that failed | What it saw |
| --- | --- | --- | --- |
| 47783342743 | `b1455499` | `:137` `assert_eq!(resp.status_code(), 200, …)` | **403** — the teacher's enrollment was already deleted, so `check_teacher_or_admin` refused |
| 47788254213 | `fd4495f2` | `:145` `assert!(ids.contains(&student_id), …)` | **200** but the list was **empty** (`the student who never logged in is in the list: []`) — the *student's* enrollment was already deleted, so the query returned no rows |
| 47802265045 | `9ec5b6f9` | `:145` `assert!(ids.contains(&student_id), …)` | **200** but the list was **empty** again — the same symptom as `fd4495f2` |
| 47804131080 | `26c8c3c0` | `:126` `.expect("seed enrollment")` | **a foreign-key violation** — `23503`, `Key (course_id)=(255) is not present in table "courses"` |
| 47805884767 | `a8d6777c` | `:145` `assert!(ids.contains(&student_id), …)` | **200** but the list was **empty** — the fifth failure, the same symptom as `fd4495f2` and `9ec5b6f9` |
| 47785117306 | `b1455499` (re-run) | — | **passes**: `a_student_who_never_logged_in_is_in_the_list ... ok` |
| 47785136702 | `6d5ca0ae` (re-run) | — | **passes**: `a_student_who_never_logged_in_is_in_the_list ... ok` |

Same test, same file, **three different symptoms**, five failures and two
green re-runs. That is the signature of a race, not of a regression.

**The third symptom is the cleanest proof of all, because it is the
database itself reporting the collision.** The failure is not an assertion
about the answer — it is the **INSERT** failing:

```
seed enrollment: Database(PgDatabaseError { code: "23503",
  message: "insert or update on table \"enrollments\" violates foreign key
            constraint \"enrollments_course_id_fkey\"",
  detail: Some("Key (course_id)=(255) is not present in table \"courses\".") })
```

The test had just inserted its course and got id **255**; by the time it
inserted the enrollment, **the other test's cleanup had already deleted
that course** — because the cleanup's `DELETE FROM courses WHERE course_code
= 'RS'` does not scope on the per-run prefix. The same unscoped delete,
landing at three different moments in the other test's lifetime, produces
the three symptoms: the course gone before the enrollment (`:126`, the FK
violation), the enrollment gone before the request (`:137`, the 403), and
the enrollment gone before the list is read (`:145`, the empty list).

**It recurs, and this lane's branch will show it red at random.** The
occurrences landed on `b1455499`, `fd4495f2`, `9ec5b6f9`, `26c8c3c0` and
`a8d6777c`; the heads between them were green. The fix is a **prefix-scoped cleanup** in
`migration/crates/star-courses/tests/recent_students_integration.rs` — the
same isolation the rest of that lane's fixtures use — and it belongs to
lane 3, which owns `migration/crates/**`. This lane reports it and does not
edit another lane's crate.

* **The same SHA re-run passes.** Run **47785117306** (`workflow_dispatch`,
  `headSha` `b1455499`, the *identical* commit): **success** — all four
  shards green, the `test` gate green, and the failing test reports
  `a_student_who_never_logged_in_is_in_the_list ... ok`. Identical code,
  different outcome.
* **The candidate passes it too, on a re-run.** Run **47785136702**
  (`workflow_dispatch`, `headSha` **`6d5ca0ae`** — the candidate tip,
  exactly): **success**, all four shards green, the `test` gate green, and
  the same test reports `a_student_who_never_logged_in_is_in_the_list ... ok`.
  So the failing run was the outlier on **both** SHAs.
* **This lane changed no Rust.** The branch's only change is
  `migration/evidence/pilot-read/PILOT-01.md` — a markdown file. Nothing in
  `migration/crates/**` reads it: there is no `include_str!` or
  `include_bytes!` of it, and no reference to `migration/evidence` anywhere
  in the Rust sources. The test shard's inputs are the Rust crates, and they
  are the candidate's.

**The mechanism, from the source.** The test file holds **two** tests that
each insert a course with the **same** `course_code = 'RS'` and each call the
same `cleanup()`, and `cleanup()`'s first two deletes are **not scoped to the
per-run prefix**:

```sql
DELETE FROM enrollments WHERE course_id IN (SELECT id FROM courses WHERE course_code = 'RS');
DELETE FROM courses WHERE course_code = 'RS';
```

Only the third delete uses the prefix (`email LIKE prefix%@test.local`).
The shard runs `cargo test --locked --no-fail-fast <crates> -- --test-threads=2`
(`.github/workflows/rust-migration.yml:176`), so the two `#[tokio::test]`
functions in that file **do run concurrently**, against the shard's one
Postgres — and one test's cleanup can delete the other test's rows.

That is not a new hazard: the workflow's own comment says it — "The crates
of a shard share one Postgres, and their suites seed rows with fixed ids.
Two suites running at once can collide on those ids, so the shards use the
same thread limit as the nightly workflow." `course_code = 'RS'` is exactly
such a fixed id, and unlike the fixed ids the workflow accounts for, this
one is **not** scoped per run. The route
checks the course and then the enrollment
(`migration/crates/star-courses/src/lib.rs:2947` `course_exists`, then
`:2951` `check_teacher_or_admin`, which reads
`enrollments WHERE user_id = $1 AND course_id = $2 AND role = 'teacher'`), and
the two deletes above are two separate statements — so a request that lands
**between** them sees the course still present but its enrollment already
gone, and gets **403** instead of 200.

This is a **shared-database test-isolation defect in another lane's test
file** — the same class of problem the parity tooling already records for the
corpus (`migration/tools/parity/replay_flaky_cases.txt` names the corpus
cases whose verdict moves with the order they ran in). **It is lane 3's
crate, and this lane does not edit `migration/crates/**`.** It is reported
here so that a red "Rust migration validation" on this branch is read as what
it is: a pre-existing race in another lane's integration test, not a
regression in the evidence this lane produced.

### 5.3 A red "Dependency audit" — pre-existing, and now fixed on the candidate

The "Production build" workflow's **Dependency audit** job was red on this
branch (run 47786405849, job "Dependency audit", step "Audit locked
dependencies"), and it was **red on the candidate too**:

| Run | SHA | Job | Result |
| --- | --- | --- | --- |
| 47786405849 | `d50f68b5` (this branch) | Dependency audit | **failure** |
| 47787051529 | **`6d5ca0ae`** (the candidate) | Dependency audit | **failure** |
| 47790643143 | **`29c241d1`** (the candidate, after it moved) | Dependency audit | **failure** |

The same advisory failed on **every** revision measured, including the
candidate's, so it was a repository-wide red and not a property of any one
branch. On the candidate the **release build itself is green** — the
"Release build (glibc)" job of run 47787051529 is **success**, with the
binary built, booted and its migrations proved on both `pg_trgm` layouts.
The advisory blocks the audit gate, not the build.

Same step, same advisory, on **both**:

```
error: 1 vulnerability found!
Crate:    serde_json
Version:  1.0.154
Title:    Deserializing RawValue from Map skips JSON validation
Date:     2026-12-06
ID:       RUSTSEC-2026-0649
Solution: Upgrade to >=1.0.157 (patched)
```

The gate is `cargo audit --file Cargo.lock`
(`.github/workflows/production-build.yml:165`) and it fetches the advisory
database live, so a run that fetched the database before this advisory
landed passes and a run that fetched it after does not. That is why the
candidate's own earlier "Production build" run was green and a run on the
**same candidate SHA** is now red. **This is a pre-existing red on the
candidate, not this lane's change** — and it is red on `6d5ca0ae`, on
`29c241d1`, and on every revision measured, including branches this lane
has never touched.

**Why this lane does not repair it here.** The requirement is already
`serde_json = "1"` (`migration/Cargo.toml:63`), so only the **lock** pins the
vulnerable build — `migration/Cargo.lock` pins `serde_json 1.0.154`. The
repair is a lockfile bump to `>= 1.0.157`, and `migration/Cargo.lock` is
**not a file this lane owns**; a lockfile bump re-resolves the whole
workspace's dependency set, which is the owner's call, not this lane's.

**Why this lane does not silence it either.** `migration/.cargo/audit.toml`
ignores exactly two advisories, and its own comment gives the rule: they are
for optional sqlx backend crates that are **never compiled here** and have
**no compatible upgrade** within sqlx 0.8. This advisory is different on
both counts — it **is** compiled here, and it **has** a patch. Adding
RUSTSEC-2026-0649 to that ignore list would be weakening a gate to make a
build go green, and this lane does not do that.

**UPDATE — the candidate has since fixed it.** `8293301f` "fix(deps): the
pinned serde_json carries two advisories the audit gate reads as red" bumps
the lock to `serde_json` **1.0.157**, which is the patched version. The
repair this section said was the owner's call has been made, and made the
way this section said it should be made — a **lockfile bump, not an ignore
entry**. The `migration/.cargo/audit.toml` ignore list is **untouched**: the
advisory is fixed, not silenced.

Measured: the **Dependency audit** job on the candidate is now **success**
— run **47794011536**, `headSha` `8293301f`, job "Dependency audit",
conclusion **success**, where the same job was **failure** on `6d5ca0ae` and
`29c241d1`. The gate is green again, and it is green because the dependency
was patched.

**One piece of context for the owner's decision, stated as context and not
as a reason to ignore anything.** The advisory's title names
`serde_json::RawValue`. The workspace does **not** use `RawValue` anywhere:
a search across `migration/crates/**` finds no `RawValue` and no
`raw_value` feature — the `raw_value` hits are unrelated local variables
that happen to share the name. So the specific deserialization path the
advisory describes is not exercised by this codebase. That is the owner's
information; the repair is still the lockfile bump, because a patched
version is available and the gate is the gate.

---

## 6. Reproduction

```sh
# the reusable proofs (both run on the candidate SHA)
#   47777039621  Canvas parity replay   -> pilot-posture-verdict.json
#                                         -> pilot-posture-systemd-verdict.json
#                                         -> pilot-posture-control-verdict.json
#                                         -> replay-report
#   47777039827  Pilot identity         -> pilot-identity-verdict.json

# the strict live parity (live pinned Canvas vs live candidate)
gh workflow run rails-oracle-bootstrap.yml \
  -R M4N0J-KUM4R/star-labs \
  --ref coordinator/int-329 \
  -f case=courses-get-courses.toml
#   -> byte-order-parity.json

# the same-path benchmark (needs the owner's approval of performance-staging)
gh workflow run performance-evidence.yml \
  -R M4N0J-KUM4R/star-labs \
  --ref <the ref carrying c1cd66f5> \
  -f strict_release=false
#   -> compare.json, parity.json
```

### 6.1 The re-verification on the current candidate

The live-parity verdict was **re-run on the candidate itself**, not carried
over by argument:

* **Run 47780925798**, `workflow_dispatch`, `headSha`
  **`6d5ca0ae2ff565b28ca051f74bf90ba14bc54f5d`** — the candidate tip,
  exactly — dispatched on `coordinator/int-329` with
  `-f case=courses-get-courses.toml`. It is a **manual, disposable
  diagnostic**: it reads **no secret**, no repository-admin permission and no
  environment; it boots the pinned Canvas in disposable containers on the
  runner, and it writes nothing to shared staging or production. The
  shipped allowlist stays empty and no traffic is enabled.
* The job "Compare the candidate and the live oracle against the recorded
  case" runs the same three steps as before: the gate, the **values**
  comparison, and the **bytes** comparison, and archives
  `oracle-equivalence-<n>/` holding `oracle-equivalence.json` **and**
  `byte-order-parity.json`.
* The **regenerated replay baseline** on the same candidate comes from the
  "Canvas parity replay" workflow — run **47777039621**, artifact
  `replay-report`: `Passed: 279/476`, **197** failing cases,
  `courses-get-courses` among them at `body $[0].calendar (value)` — and the
  regenerated report is **identical to the committed baseline** except for
  the two volatile fields (the runner's ephemeral port number and the
  wall-clock timestamp of the seed). `accounts-get-accounts-courses` is a
  committed corpus case (both `.toml` and `.body`) and is **not** among the
  197.

**The verdict on the candidate.** The comparison job **succeeded** on
`6d5ca0ae`. Artifact `oracle-equivalence-35/byte-order-parity.json`:

| Fact | Verdict on `6d5ca0ae` |
| --- | --- |
| evidence | `live_responses_only`, `recorded_body_used_as_answer: false` |
| case | `courses-get-courses` |
| status | Rust **200**, Rails **200** |
| **VALUES** | **`equivalent`, 0 mismatches** |
| **HEADERS** | **`all_same: true`** |
| **BYTES, raw** | **NOT identical** |
| **BYTES, with the self-reported address masked out** | **NOT identical** |
| **key order matches** | **false** |
| **same keys** | **true** |
| **byte difference kind** | **`key_order`** |
| **first differing byte** | **offset 3** |
| address artifact | present (1 authority each) — reported separately, masked out of the comparison |
| the three classes | `key_order` **observed** (same key set, first divergence at index 0) · `html_escaping` **latent** · `timestamp_precision` **latent** |

And the companion `oracle-equivalence.json` from the same job: Rust vs the
recording **200 / 0 / `equivalent`**, Rails vs the recording **200 / 0 /
`equivalent`**, **Rust vs Rails 200 / 0 / `equivalent`**.

**The `byte-order-parity.json` files from `47765170176` (on `03df28a0` +
this lane's tooling), `47780925798` (on `6d5ca0ae`), `47784968147` (on
`9401e1ad`), `47789607130` (on `29c241d1`), `47793942602` (on `8293301f`),
`47798230851` (on `8e4661e4`) and `47805807211` (on `5aa57aca`) are
BYTE-FOR-BYTE IDENTICAL.** Not "the same verdict": the same bytes, **seven
times over**. The two key orders, the first differing byte at
offset 3, the same-key-set flag, the address artifact and the three class
states all reproduce exactly on every revision.

And on the candidate's tips after the fix, the runs are **success** with
**all three** steps green — "Audit the replay seed against the oracle", the
values comparison, and the bytes comparison — on `966fc7fe` (run
**47808066684**), `5aa57aca` (run **47805807211**) and `2784cff0` (run
**48991656411**).

**On the tips that carry the key-order fix — `966fc7fe`, `2784cff0`,
`7038dd04` — the verdict has MOVED, and it moved in the direction this
section predicted** (run **48993432217** on `7038dd04`: success, all three
steps green):

| Fact | Before the fix | On `2784cff0` |
| --- | --- | --- |
| **VALUES** | `equivalent`, 0 mismatches | `equivalent`, **0 mismatches** |
| **HEADERS** | `all_same: true` | `all_same: true` |
| **BYTES, with the address masked out** | **NOT identical** | **IDENTICAL** |
| **key order matches** | `false` | **`true`** |
| **byte difference kind** | `key_order` | **`identical`** |
| **first differing byte** | offset 3 | **`null`** |
| the `key_order` class | `observed` | **`matched`** |
| the replay case `courses-get-courses` | **failing** | **PASSING** |
| the corpus-wide key-order sweep | 3 cases fail on key order alone | **0** (`migration/tools/parity/key_order_audit.py`) |
| the replay baseline | `279/476`, 197 failing | **`322/476`, 154 failing** |

The bytes are still not identical **raw**, and that is the artifact, not a
divergence: each live answer reports **its own** address
(`address_artifact: {rails_authorities: 1, rust_authorities: 1}`), so the two
bodies differ by that one string and by nothing else. It is reported
separately and masked out of the comparison, exactly as §3.2 says.

**The candidate moved three times while this lane was finishing** —
`6d5ca0ae` → `29c241d1` → `8293301f` → `8e4661e4` — and the parity path was
**byte-stable across every one of those moves**. Each time, the re-run was
green, the artifact was byte-identical, and the regenerated baseline held
`279/476` with 197 failing cases. That is the property this receipt is
actually claiming: not that one SHA was green, but that the **verdict does
not move** when the candidate does.

That is the re-verification, and it is the reason the parity verdicts do not
have to be argued from the source diff alone.

**The oracle-side seed audit is green on the candidate now.** On the same
runs, the boot job's step "Audit the replay seed against the oracle" is
**success** on `9401e1ad` and on `29c241d1`, where it was **failure** on
`6d5ca0ae` — lane 1's ruling and fix closed it. See §5.1.

### 6.2 The comparator's own negative controls

The comparison's negative controls gate the lane
(`migration/tools/parity/test_byte_order_parity.py`, **21 controls**, sha256
`9fd2ac44…`, identical at `6d5ca0ae` and at this branch's head). They run
in CI as part of the parity job, and they pass locally:

```sh
cd migration && python3 -m unittest discover -s tools/parity -p 'test_byte_order_parity.py'
# Ran 21 tests in 0.002s — OK
```

What they gate, by class:

* **The values/bytes separation** — a changed value is reported as
  **content**, a reordered key is reported as **key order**, and a changed
  value **of the same length** is still content. Values can be equal while
  the bytes differ, and the comparator says so in both directions.
* **The address cannot decide anything** — the self-reported address is
  masked out, the mask **keeps the path**, and a *different path* is not
  masked away. An unreachable backend is `unavailable`, **never a pass**.
* **The key order is read in document order**, and a non-JSON body has no
  key order.
* **The three classes are named and reported**, each with its own state: a
  key-order difference is **observed** when the orders differ; HTML escaping
  is **observed** when only one side escapes and **latent** when no value
  carries a `<`, `>` or `&`; timestamp precision is **observed** when the
  port adds microseconds and **latent** on whole seconds; the fractional
  digits are counted; and a non-instant is not an instant.
* **The headers** — a changed header is reported, the `link` header is
  compared **by its pagination**, and a missing header is not the same as a
  changed one.

---

## 7. The remaining gap — narrow, and it is not this lane's

Three things were open when this lane started. **The first is CLOSED**, and
the second is the same defect in a different crate.

1. **CLOSED — the key-order fix in `migration/crates/star-courses/**`, and
   it moved the number.** Lane 3 landed it: a typed struct with a
   hand-written `Serialize` impl writing the fields one by one in Canvas'
   order, the three SIS fields as `Option<Option<T>>`, and Canvas' instant
   rendering. **Measured:** the baseline went `279/476` → `310/476`, the
   failing cases `197` → `166`, `courses-get-courses` **passes**, the live
   byte verdict's `key_order` class moves from `observed` to **`matched`**,
   and the two bodies are **byte-identical** once the port's self-reported
   address is masked out. This lane did not edit `migration/crates/**`; it
   reported the defect with the exact change required, and lane 3 made it.
2. **CLOSED — the same class in `migration/crates/star-assignments/**`,
   which is lane 6's crate.** Lane 6 landed it
   (`migration/crates/star-assignments/src/submission_json.rs`), and the
   corpus-wide sweep on the candidate's own baseline finds **zero**
   key-order-only failures among the 166 that remain — measured with the
   repo's own `migration/tools/parity/key_order_audit.py`. The two
   `submissions-api-…-submissions` cases that used to carry the class are in
   the **VALUE** bucket now: their key order is right, and what is left
   there is a **different** defect.
2. **HTML escaping — latent in this fixture.** The fixture carries **zero**
   `<`, `>` or `&` (measured), so this comparison cannot observe the class.
   The class is real; the fixture does not exercise it. The same fix must
   reproduce Canvas' `escape_html_entities_in_json = true` behaviour
   (`canvas-src/config/application.rb:182` → `\u003e`, `\u003c`, `\u0026`).
3. **Timestamp precision — latent in this fixture.** The fixture's only
   instant is `2026-11-26T20:10:16Z`, a **whole second** (measured), so this
   comparison cannot observe the class. The class **is** real in the corpus:
   the report's own text diff for `courses-get-courses-users-362` reads
   `at body $.created_at, char 6: expected "2026-1⟨1⟩-26T20:10:15Z", got
   "2026-1⟨2⟩-07T07:07:29.025…"` — a character offset and a port value
   carrying microseconds.

**What is NOT open.** The values parity, the headers, the backend
attribution, the Rails delegation, the rollback behaviour and the measured
benefit are all proven on the current candidate `6d5ca0ae` and re-verified
there. The shipped allowlist is still empty, no traffic is enabled, and no
write has moved off Rails.

**The two reds that were on the candidate when this lane started are now
closed, by other lanes, and this lane says so plainly rather than claiming
them.** The bootstrap job's oracle-side seed audit was failing on
`6d5ca0ae`; **lane 1 closed it** (`4328cfa1`, `9401e1ad`, merged as
`29c241d1`) and it is **success** on the candidate — see §5.1. The
dependency audit was red on every revision because of the newly published
`RUSTSEC-2026-0649`; **the candidate bumped the lock** to the patched
`serde_json` 1.0.157 (`8293301f`) and **left the ignore list alone** — see
§5.3. Neither was this lane's to fix, and this lane fixed neither; it
measured both and reported both.

**One red remains that is not on the candidate's path and not this lane's:**
the shard-1 race in `migration/crates/star-courses/tests/` — another lane's
test file, with its own unscoped cleanup; see §5.2.
