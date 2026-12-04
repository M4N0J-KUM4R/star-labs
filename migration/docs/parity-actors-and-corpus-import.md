# Per-actor cases and non-destructive corpus growth

Two gaps in the parity corpus, and the tooling that closes them.

* **F1 — one actor.** Every recorded case acted as the parity teacher: the
  replay injected one token for every case, and the port resolved the caller
  from a single `access_tokens` row. A case that must be refused was answered
  by somebody else, and it could pass for the wrong reason. The corpus can
  now name the actor each case acts as.
* **F3 — the gate cannot grow the corpus.** `gate_negative_controls.py`
  refuses to run unless the committed report's denominator already equals the
  corpus size. The first CI run of any corpus-growing PR died before the
  replay step and never uploaded the `replay-report` artifact.

Both are closed by tooling in `migration/tools/parity/`, and neither changes
a recorded Canvas answer.

---

## ORA-01 — the actor alias

### The format

A recorded case names its actor in the case's own `[case]` table:

```toml
[case]
actor = "student"

[request]
method = "GET"
path = "/api/v1/courses/1/gradebook_history/days"

[request.headers]
Authorization = "Bearer __REPLAY_TOKEN__"

[response]
status = 403
...
x-canvas-meta = "at=10000000000010;dk=10000000000003;o=gradebook_history_api;n=days;..."
```

The alias is `<identity>` or `<identity>:<credential>`. The definition lives
in `migration/tools/parity/actors.json`; `migration/tools/parity/actor_tool.py`
reads it. Nothing about the caller is inferred from the request.

`rust-anything` ignores the table: its case loader reads the `request` and
`response` tables only (`src/http.rs`, `load_spec`), so the corpus stays a
valid recording.

### The actors

| alias | user | `access_tokens` row | developer key | what it is |
| --- | --- | --- | --- | --- |
| `teacher` | 1 | 7 | 1 | the parity teacher; the teacher of course 1 (enrollment 9) |
| `student` | 3 | 10 | 3 | the student of course 1 (enrollment 10) |
| `unrelated` | 6 | 34 | 8 | enrolled in course 3 only (enrollment 5); nothing in course 1 |
| `observer` | 8 | 45 | 1 | the observer of course 1 (enrollment 11, `StudentViewEnrollment`) |
| `anonymous` | - | - | - | no `Authorization` header at all |
| `teacher:revoked` | 1 | 46 | 1 | a revoked credential (`workflow_state = 'deleted'`) |
| `teacher:expired` | 1 | 47 | 1 | an expired credential (`permanent_expires_at` in the past) |

The rows are the ones the oracle and the seed agree on, so the recorded
`x-canvas-meta` (`at=`, `dk=`) is the one the port reproduces.

Five more aliases are in the vocabulary and are **not usable yet**. The
definition says why, and the tooling refuses them loudly rather than
pretending:

| alias | why it is not seedable |
| --- | --- |
| `concluded` | the oracle's enrollment 12 (user 9) is `active`, not concluded; the replay seed carries it as `completed` |
| `ta` | the oracle has no `TaEnrollment` in course 1, and adding one would change the recorded `GET /api/v1/courses/1/enrollments` answer |
| `designer` | the same: no `DesignerEnrollment` in course 1 |
| `account_admin` | the oracle has exactly one account admin (account_users id 3); a second would change the recorded `GET /api/v1/accounts/6/users` answer |
| `site_admin` | the oracle's site-admin account (5) has no active admin (account_users id 2 is `deleted`) |

### The five aliases that are not usable yet

Each of them names a grant Canvas has to hold, and each grant can be held in
the disposable oracle - but every one of them moves a recorded answer, and
the corpus is the contract. So they are proposed here, not seeded.

| alias | the grant Canvas needs | can the oracle hold it? | what a recorded answer would move | the port's side |
| --- | --- | --- | --- | --- |
| `concluded` | a student enrollment whose `workflow_state` is `completed` (`Enrollment#complete`) | yes - the oracle's enrollment 12 (user 9, course 1) is `active` and one update concludes it | `GET /api/v1/courses/1/enrollments` - the recorded answer lists three enrollments, and a concluded one is a fourth | the port's `enrollments.workflow_state` carries it; a concluded student is still refused the gradebook history |
| `ta` | a `TaEnrollment` in course 1 | yes - `POST /api/v1/courses/1/enrollments` creates one | the same enrollments index; and the port's permission model already accepts the `ta` role (`star-audit`: teacher, ta or designer), so a TA answers the gradebook history where a student is refused | `enrollments.role = 'ta'` - the dump maps `TaEnrollment` to it |
| `designer` | a `DesignerEnrollment` in course 1 | yes - the same | the same enrollments index; the port accepts the `designer` role too | `enrollments.role = 'designer'` |
| `account_admin` | an `account_users` row (account 6, role AccountAdmin) for a user other than user 1 | yes - `POST /api/v1/accounts/6/admins` | `GET /api/v1/accounts/6/users` - the recorded answer lists the account's users, and an admin is one more | the port's `account_users` carries it |
| `site_admin` | a membership in the site-admin account (5) with the AccountAdmin role | yes, but the oracle's row (`account_users` id 2, account 5, user 1) is `deleted`: it has to be activated or created again | `GET /api/v1/accounts/6/users` for the site admin's own account list - a site admin sees the site-admin account too, so the accounts index gains a row | the port's `users.role = 'admin'` - the port resolves a site admin from that column, and the seed's users are all `teacher` today |

So: each alias is one row, and each row is one recorded answer that would
have to be re-recorded. The AUTH-01 slice can pick the ones it needs; the
rule is that the row and the re-recording land together.

Two notes for AUTH-01, both from Canvas' own rule
(`app/controllers/users_controller.rb`, the `destroy` action):

* **The account admin is not a site admin.** Canvas looks the user up
  globally and checks `:manage_site_settings` on the **domain root
  account**. An admin of account 6 - the parity account - is not an admin of
  account 5, the site-admin account, so the account admin answers 403 on
  the account-scoped user removal, exactly as the parity teacher does in the
  recording. The `account_admin` alias is therefore safe to grant in the
  disposable oracle.
* **A site admin is dangerous in the replay oracle.** The same rule means a
  site admin may delete any user, so a `site_admin` actor in the disposable
  oracle can delete the parity student - the recorded fixture - mid-replay.
  The alias is fine for an impersonation case about a **disposable** user
  (a user the oracle seeds for that case alone); it must not be given to
  the parity teacher, and the oracle's seed must not hand it out by
  default.

### What the corpus says

The 471 cases recorded before this change carry no `[case]` table. Their
alias is the documented default: a case that sends an `Authorization` header
is the parity teacher, a case that sends none is anonymous. The recorded
`x-canvas-meta` confirms it - the teacher cases carry `at=10000000000007`
and the anonymous ones carry no `at=` at all. The legacy cases are not
rewritten, so their bytes are preserved.

### The seed

`seed_replay_db.py` reads the aliases the corpus names and seeds one
`access_tokens` row per alias, plus one `developer_keys` row per key those
tokens use:

```
developer_keys  (1, 'Parity Developer Key 1', 'active', 'parity-developer-key-1', [])
access_tokens   (45, 8, 1, '<token>:observer', '<hmac>', 'ci-re', 'Parity replay observer', 'active', NULL)
access_tokens   (10, 3, 3, '<token>:student',  '<hmac>', 'ci-re', 'Parity replay student',  'active', NULL)
access_tokens   (7,  1, 1, '<token>',          '<hmac>', 'ci-re', 'Parity replay teacher', 'active', NULL)
access_tokens   (47, 1, 1, '<token>:teacher:expired', ..., 'active', <a year ago>)
access_tokens   (46, 1, 1, '<token>:teacher:revoked', ..., 'deleted', NULL)
access_tokens   (34, 6, 8, '<token>:unrelated', '<hmac>', 'ci-re', 'Parity replay unrelated', 'active', NULL)
```

The hash is the one the port computes
(`star-auth::access_token::hashed_token`: an HMAC-SHA1 of the token keyed with
the app secret), so the port finds the row the seed wrote. The teacher keeps
the base token itself, so the corpus and the replay behave exactly as they
did before the per-actor corpus existed.

`token_tool.py inject` gives every case the token of the actor it names:
the teacher gets the base token, the others get `<base>:<alias>`, and an
anonymous case keeps no `Authorization` header.

### The negative control

`migration/tools/parity/actor_negative_control.py` is the proof that the
machinery really expresses the actor a case names. It fails loudly when:

1. a case names an alias the definition does not carry;
2. a case's alias and its recording disagree - the recorded `x-canvas-meta`
   `at=`/`dk=` must be the alias' access token and developer key. A case
   recorded with the student's token but labelled `teacher` is caught here,
   which is exactly the failure the per-actor corpus exists to prevent;
3. a case claims to be anonymous while carrying an `Authorization` header, or
   the other way round;
4. two aliases share an access token row, or are the same actor under two
   names;
5. **the seeded rows do not answer for the right user.** Each alias' bearer
   is hashed the way the port hashes it and looked up in `access_tokens`; the
   row must carry that alias' user id, and the wrong alias' bearer must find
   a different user. This is the negative control proper: it fails when the
   identity machinery is wrong.

The control runs inside `seed_replay_db.py`, right after the rows are
seeded, so it runs in the replay job without a workflow change: a seed that
cannot answer for its own actors fails the job.

Two more layers catch a wrong identity at replay time:

* the corpus records the access token's global id in `x-canvas-meta`, and
  `meta_tool.py check` compares the stable header fields per case - so a
  case replayed with the wrong actor's token answers with the wrong `at=`
  and fails the check;
* the recorded answer itself differs: the teacher's `GET
  /api/v1/courses/1/gradebook_history/days` answers 200, the student's and
  the unrelated user's answer 403, the anonymous caller's answers 401.

### The recorded cases

Five cases were recorded against the disposable oracle, one per actor, on
one path, so the actor matrix is visible in one place:

| case | actor | Canvas answered | `at=` |
| --- | --- | --- | --- |
| `gradebook-history-api-get-courses-gradebook-history-days` (existing) | teacher | 200 | `10000000000007` |
| `...-days-student` (new) | student | 403 | `10000000000010` |
| `...-days-unrelated` (new) | unrelated | 403 | `10000000000034` |
| `...-days-observer` (new) | observer | 403 | `10000000000045` |
| `...-days-unauthenticated` (existing) | anonymous | 401 | - |
| `...-days-teacher-revoked` (new) | revoked credential | 401 `Revoked access token.` | - |
| `...-days-teacher-expired` (new) | expired credential | 401 `Expired access token.` | - |

The two credential cases were expected to fail against the port, and the
replay says they do: the port answers an unusable token with the anonymous
401 body, while Canvas answers `Revoked access token.` and `Expired access
token.` (`app/controllers/application_controller.rb:2297-2303`). That is a
real gap in the port - it does not tell a revoked or expired credential
from no credential at all - and the two cases are recorded as failing.

The measured result of the five cases (the run that produced the committed
report):

| case | actor | Canvas answered | the port answered | verdict |
| --- | --- | --- | --- | --- |
| `...-days-student` | student | 403 | 403 | matched |
| `...-days-unrelated` | unrelated | 403 | 403 | matched |
| `...-days-observer` | observer | 403 | 403 | matched |
| `...-days-teacher-revoked` | revoked credential | 401 `Revoked access token.` | 401 `user authorization required` | differs |
| `...-days-teacher-expired` | expired credential | 401 `Expired access token.` | 401 `user authorization required` | differs |

Three of the five matched, two differ, and the two that differ are the real
gap. Nothing was counted as passing before the replay ran it.

---

## ORA-02 — growing the corpus without destroying it

`rust-anything app record` is destructive: it removes the cases the previous
recording wrote that the new one did not, and it rewrites the `recorded`
array with only the new names. Recording into the live corpus destroys it.
The flow around that is:

```
mint the credentials  ->  record into a scratch directory  ->  import by stable id
```

### 1. Mint the credentials inside the oracle

`mint_actor_tokens.py` writes the `access_tokens` row each alias needs into
the oracle, with the token hashed the way Canvas hashes it, and writes the
plaintext to a scratch directory **outside** the repository. It refuses to
write a plaintext inside the repository.

```
python3 tools/parity/mint_actor_tokens.py --identity student --identity unrelated
```

### 2. Record into a scratch directory

The recording inputs carry the live token and the actor:

```json
{"actor": "student", "headers": {"Authorization": "Bearer <live token>"}, "method": "GET", "name": "gradebook_history_api__get__courses__gradebook_history_days__student", "path": "/api/v1/courses/1/gradebook_history/days"}
```

`rust-anything` ignores the `actor` field (its `Req` has no
`deny_unknown_fields`), and the recording lands in a scratch directory that
holds its own `rust/app-cases/rust-anything.json`:

```
rust-anything app record /tmp/parity-scratch --inputs /tmp/parity-scratch/inputs.jsonl --no-traps
```

The live corpus directory is never a recording's target.

### 3. Import by stable id

`import_recorded.py` is the import. A case's identity is its stable id - the
name in the recording inputs - so an import updates or adds rather than
duplicating.

```
python3 tools/parity/import_recorded.py plan   --scratch <dir> --corpus rust/app-cases/http --inputs <file>
python3 tools/parity/import_recorded.py import --scratch <dir> --corpus rust/app-cases/http --inputs <file>
```

What it refuses, and why:

| situation | what the import does |
| --- | --- |
| the scratch directory is the corpus directory | refuses (exit 2): a recording there would destroy the corpus |
| the stable id is new | adds the case |
| the stable id is there, byte for byte | leaves it alone (the hashes of the existing recordings are preserved) |
| the stable id is there with a **different request** | refuses (exit 1): the id means something else now; overwriting it would lose a case |
| the stable id is there with the same request but a **different recorded answer** | refuses (exit 1) unless `--allow-response-change`: a recorded Canvas answer is the contract and may not be swapped silently |
| the recording does not cover a case the corpus holds | keeps it: the import never deletes |
| a case still carries a live token | refuses before writing anything |
| the import changed a file it did not import | reports it (the tool hashes the corpus before and after) |

The `recorded` array in `rust-anything.json` is the **union** of the corpus's
case names, never the last recording's names.

### 4. Redact before version control

The import replaces every live token with the placeholder before it writes
anything, and refuses to write a file that still carries one. The committed
corpus holds `Bearer __REPLAY_TOKEN__` and nothing else:

```
grep -rlE "Bearer [A-Za-z0-9]{20,}" migration/rust/app-cases/     # prints nothing
```

### 5. A new case is never provisionally green

A newly imported case has no verdict until the replay measures it. The
import does not touch the committed report, and it reports the denominators
separately:

```
imported 5 new case(s), 0 re-recorded answer(s), 0 unchanged
corpus cases: 476
a newly imported case has no verdict yet: the replay measures it, and until
the fresh report is committed it counts as neither passing nor failing
```

The two revoked/expired cases are the proof: they do not match the port, so
the fresh report lists them as failing. Nothing counts them as passing
before the replay has run.

The knowledge facts are derived from the corpus and the committed report,
so they had the same problem: a case the report has not measured is not a
passing case. The import records its history in
`migration/rust/app-cases/http-imports.json` (the cases it added and how
many the corpus held before it), and the facts use it:

```
| Recorded cases the port reproduces | 188 |
| Recorded cases the port does not reproduce | 262 |
```

and in `facts/parity-state.md`:

```
- recorded cases: **476**
- replay passed: **189**  ·  failed: **287**
```

Before the replay ran, the same facts said "184 reproduces, 261 does not,
and 5 the committed report has not measured" and "185 passed, 286 failed,
5 not measured yet". The 184 and the 185 are the numbers the committed
report measured; the 5 are the cases it has not run. They are never
blended, and they are never counted as passing.

### 6. The retention check

`import_recorded.py verify` compares the corpus with a git commit and reports
the denominators separately:

```
python3 tools/parity/import_recorded.py verify --corpus rust/app-cases/http \
    --base 4f807b9b52e8 --base-path migration/rust/app-cases/http --repo .
```

```
base corpus (4f807b9b52e8): 471 case(s)
retained byte for byte: 471
modified: 0
missing: 0
added since the base: 5

denominator, original corpus: 471
denominator, new cases: 5
corpus size now: 476
```

Every one of the 471 cases the base commit holds is still there, byte for
byte, and the 5 new cases are counted separately. The same check runs on
every future import.

---

## The F3 patch (lane A's files)

`gate_negative_controls.py` and `compare_replay.py` are lane A's, and this
change does not touch them. The patch they need is described here and in
`migration/docs/f3-gate-patch.diff`; it is not applied here.

**What breaks.** With the corpus at 476 and the committed report at 471:

* `gate_negative_controls.py` line 122: `if not m or int(m.group(2)) != total:`
  returns 2 - "the baseline covers 471, corpus has 476" - so the job stops
  before the replay step and the `replay-report` artifact is never uploaded.
* `compare_replay.py` line 55: `if not cases or total != len(cases):` raises
  for the same reason, so the final gate cannot run either.

**What the patch has to do.**

1. `gate_negative_controls.py`: a baseline that covers *fewer* cases than the
   corpus is a corpus that grew - that must be tolerated. A baseline that
   covers *more* cases than the corpus still means a recorded case was
   deleted, and must still be refused. The gate's own controls then run
   against a corpus copy that matches the baseline, so they keep meaning
   what they mean today (the "reproduced baseline is accepted" control
   compares the baseline with itself, and that only works when the two
   cover the same cases).
2. `compare_replay.py`: the *committed* report may be behind the corpus; the
   *fresh* report must still cover the corpus exactly, or a replay that
   skipped a case would pass. The committed report is read with that
   tolerance, the fresh one without.

**What the final gate then does.** The fresh report covers 476 cases, the
committed report covers 471, and the five new cases that fail appear in
`newly_failing`. The gate goes red with "the fresh run regressed" - which is
the difference the corpus growth made - and the author commits the fresh
report, which becomes the new baseline. The next run is green. That is the
intended flow, and it needs no provisional-green bootstrap branch.

**What would make it more precise** (optional, and it needs a decision I am
not making alone): the report does not name the cases it covers, so the
gate cannot tell "a case that regressed" from "a case that is new". The
committed report's universe could be taken from the corpus as it was at the
commit that last touched `replay-report.md` - which needs the full git
history in the checkout (`fetch-depth: 0`) - or from a manifest the import
writes next to the report. Either way the new cases would be reported
separately from the regressions instead of being counted as regressions.

---

## The files

| file | what it is |
| --- | --- |
| `migration/tools/parity/actors.json` | the actor vocabulary: identity, credential, user, token row, developer key |
| `migration/tools/parity/actor_tool.py` | reads the definition; derives the tokens; reads and writes a case's alias |
| `migration/tools/parity/actor_negative_control.py` | the wrong-identity control |
| `migration/tools/parity/import_recorded.py` | record-to-scratch, import by stable id, the refusals, the retention check |
| `migration/tools/parity/mint_actor_tokens.py` | mints the disposable credentials inside the oracle |
| `migration/tools/parity/oracle_tool.py` | finds the oracle's compose project, runs SQL, reads Canvas' encryption key |
| `migration/tools/parity/test_actor_aliases.py` | the unit tests (run in the replay job) |
| `migration/tools/parity/token_tool.py` | injects each case's actor token |
| `migration/tools/parity/seed_replay_db.py` | seeds one row per actor, then runs the identity control |
| `migration/tools/parity/dump_oracle_seed.py` | dumps `submission_comments` as well (F2) |
| `migration/tools/parity/replay-seed.json` | the `submission_comments` rows (ids 1, 2, 3 on submission 14) |
| `migration/rust/app-cases/http-imports.json` | the corpus's import history, so the knowledge facts can tell what the committed report has measured |
| `tools/knowledge/gen_knowledge.py`, `tools/knowledge/gen_capability_ledger.py` | report the unmeasured cases instead of counting them as passing |

### F2, the submission comments

The replay seed carried no `submission_comments` rows, so the three recorded
comment cases answered 404 where Canvas answered 200, 403 and 200. The seed
now carries the rows the recording was made against: comment 1 (author 1),
comment 2 (author 3) and comment 3 (author 1) on submission 14.
`dump_oracle_seed.py` dumps the table, so the next dump keeps them.
