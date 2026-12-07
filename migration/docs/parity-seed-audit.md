# The replay seed, audited against the oracle

The replay seed is what the port is measured against. If it holds a value
the oracle does not hold, the replay measures the seed instead of the port -
and if the seed holds a value that was rewritten to work around a port
defect, the measurement hides the defect.

So the seed is audited, table by table, against the live oracle:

```sh
python3 tools/parity/audit_seed.py            # every table
python3 tools/parity/audit_seed.py --table accounts --verbose
```

The audit asks the oracle for the **raw** value behind every row the seed
carries and compares it field by field. It uses the dump tool's own
expressions, with one difference: a value that the dump rewrites stays raw
here, so it shows up as a difference instead of hiding behind a `CASE`.

Three classes of difference:

| class | what it is | is it a problem |
| --- | --- | --- |
| **mapping** | the port's schema needs a different shape: a column Canvas stores as YAML and the port as JSON, the port's own `role` and state vocabulary, the port's own column for a value Canvas keeps elsewhere | no - it is a column-level mapping, and every one is declared in `audit_seed.py`'s `MAPPINGS` |
| **stale** | the oracle has moved on since the recording (the probes deleted an outcome, moved a group's memberships, changed a timestamp's precision), so the seed holds the recording-time value | no - a stale dump looks wrong, which is the point |
| **rewrite** | the seed holds a value the oracle never held, or the dump rewrites one | **yes** - that is what this audit is for |

The classes are declared, column by column, in `audit_seed.py`. A
difference with no class is a rewrite, and the audit **fails** on it. The
STALE, MAPPED and SUBSET classes report and pass.

A difference that belongs to ONE row is declared with that row's id
(`STALE_ROWS`), because a per-column declaration would excuse every row of
the column, and one of these differences is in a column the seed must keep
exact. The lint checks that such a declaration names a row the seed really
holds, so a declaration that will never be checked is caught before it can
hide a real difference.

## The audit

**The counts below are a SNAPSHOT, not a fact about the seed.** The oracle is
a live database that the probes keep moving -- they delete outcomes, move a
group's memberships, reactivate an enrollment -- so the numbers change with
it. The table is the TOOL'S OWN OUTPUT, pasted at the moment below, and the
tool is the source of truth:

    python3 tools/parity/audit_seed.py

Snapshot taken 2026-12-07, against the disposable oracle
`canvas-boot-postgres-1` / `canvas_production` (the pinned Canvas at
`1c9f0bb8013ed69c4f2efe11fd483025469b7e6c`). This is the oracle the
recording was captured against: the compose project in `canvas-boot/`, whose
dataset was seeded by the capture session, NOT by
`tools/rails_oracle/seed_from_replay_seed.rb` -- that script runs only
inside the CI container, and its oracle is a different database.

The tool's columns are `same` (the seed's row is the oracle's row, field for
field), `mapped` (the difference is a type mapping the port's schema
requires, every one declared in `MAPPINGS`), `stale` (the oracle has moved
on since the recording, so the seed keeps the recording's value) and `diff`
(the value was rewritten, or nothing declared it -- this is the class the
audit exists to catch, and it FAILS the audit).

### The recording environment's oracle -- the independent source

```
    table                       rows   same  mapped  stale  diff  note
    account_users                  1      2       1      2     0  the recorded account case reads the parity account's membership; the oracle also holds the deleted site-admin membership
    accounts                       5     20       0      0     0  
    assignments                    1      5       0      0     0  
    calendar_events                1      7       0      2     0  
    course_sections                3     12       0      0     0  the course-1 cases read section 1; the oracle also holds the other sections
    courses                       10     40       0      0     0  the course-1 cases read course 1; the oracle also holds the other seeded courses
    discussion_entries             1      6       0      0     0  
    discussion_topic_summaries     1      8       0      0     0  
    discussion_topics              1      7       0      0     0  
    enrollments                    4     27       4      1     0  the course-1 cases read enrollments 9-12; the oracle also holds the course-3 and course-5 enrollments
    external_tools                 1      8       1      0     0  
    files                          1      7       1      3     0  the recorded file case reads file 7; the oracle also holds the other files
    folders                        4     24       0      4     0  the recorded folder cases read folders 1, 2, 4 and 7; the oracle also holds the other folders
    group_categories               1      3       0      0     0  
    group_memberships              2      3       0      7     0  
    groups                         1      6       0      0     0  the account-6 cases read group 1; the oracle also holds groups 2-5 under account 4
    learning_outcomes              4     25       0      3     0  
    lti_registrations              1      6       0      0     0  
    outcome_groups                 4     30       2      0     0  
    outcome_links                  5     18       3      3     0  
        1 row(s) the oracle does not hold: 5
    page_revisions                 1      -       -     -  the oracle holds no page revisions any more
    pages                          1      4       1      0     0  
    role_overrides                10     47      17      6     0  
    rubric_associations            1     10       0      0     0  
    rubrics                        1      5       0      0     0  
    submission_comments            3     15       0      0     0  
    submission_versions           15    105       0      0     0  
    submissions                    2     20       0      2     0  
    users                          9     27       0      0     0  
    versions                       4     20       0      0     0  

    audit_seed: every value in the seed is the oracle's value, a declared type mapping, or a row the oracle has moved on from
```

**`accounts` is 20 values the same, 0 mapped, 0 different.** That is the
ledger's claim, and it is true -- against the oracle the recording was
captured against. The row the probes deleted (`outcome_links` row 5) is
reported as a row the oracle does not hold and does not fail the audit: a
row the oracle has dropped is a fact about the oracle, not a value the seed
invented.

### The CI oracle is a DIFFERENT oracle

The "Rails oracle bootstrap" workflow boots a fresh Canvas and seeds it
**from this same fixture**, so its account rows are the fixture's account
rows only where its seeding script carried them. Measured on the run
2026-12-07 (run 47765170176), the CI oracle's `accounts` table was:

```
    accounts                       5     10       0      0     2  
        2 value(s) rewritten:
          row 1 name: oracle='Default Account' seed='Canvas Root'
          row 4 missing: oracle=None seed=None
          row 5 missing: oracle=None seed=None
          row 7 parent_account_id: oracle=None seed=7
```

That is not the seed inventing two values. It is the CI oracle's own
seeding, and `tools/rails_oracle/seed_from_replay_seed.rb` says so itself:

* **row 1's `name`** - `seed_from_replay_seed.rb:277` finds that Canvas'
  own bootstrap already owns id 1 (its default account) and leaves it alone,
  recording the difference as a deviation at `seed_from_replay_seed.rb:278`.
  The CI oracle's id 1 is a *different account* that took the id; it never
  was the recording's account 1.
* **rows 4 and 5** - the fixture's `Default Account` and `Site Admin` are
  not created: `seed_from_replay_seed.rb:180` and `:181` let Canvas own
  those two accounts (`Account.default` and `Account.site_admin`), and the
  deviation is recorded at `:194` and `:200`.
* **row 7's `parent_account_id`** - `seed_from_replay_seed.rb:160` creates
  the leftover fixture accounts with `parent_account_id: nil` hardcoded,
  and `:285` calls it without carrying the fixture's parent. The fixture
  says 7; the oracle's seeding says NULL.

**That is a defect in the oracle's seeding script, not in the seed** -- and
that script is not this lane's file. It is reported here with its
file:line, and the rows it makes diverge are declared in the audit with the
measured reason (below), so the audit keeps saying what it means.

## The two accounts rows: MEASURED, not assumed

A diff against a live oracle cannot tell you which value the recording saw.
Only a measurement can, because only a measurement compares the port
against the recording. These two rows are measured, and the measurement is
on both sides.

**What the live CI oracle says now**

| row | column | CI oracle | seed |
| --- | --- | --- | --- |
| 1 | `name` | `'Default Account'` | `'Canvas Root'` |
| 7 | `parent_account_id` | `None` | `7` |

**What the recorded corpus implies the recording saw**

The corpus never reads account 1 or account 7 -- `accounts/6` is the only
account in any recorded request URL, and no recorded body names account 1
or 7. What the corpus DOES carry is the proof of which oracle the recording
came from, in Canvas' own recorded answers:

```
    migration/rust/app-cases/http/groups-post-groups.body
      "account_id":4,"context_name":"Default Account"
    migration/rust/app-cases/http/accounts-get-course-creation-accounts.body
      {"id":8,"name":"Manually-Created Courses","parent_account_id":6
```

So the recording environment had an **account 4 named `Default Account`**
and an **account 8 named `Manually-Created Courses` hanging under account
6**. The CI oracle has **neither**: account 4 does not exist there, and
account 8 is not in the fixture at all. The recording environment is the
LOCAL disposable oracle, and the local disposable oracle holds exactly what
the seed holds:

```
    id |           name           | parent_account_id |         created_at         |         updated_at
    ----+--------------------------+-------------------+----------------------------+----------------------------
     1 | Canvas Root              |                   | 2026-11-26 20:02:57.230686 | 2026-11-26 20:02:57.230686
     4 | Default Account          |                   | 2026-11-26 20:08:03.051089 | 2026-12-07 06:54:04.196518
     6 | Parity Account           |                   | 2026-11-26 20:08:03.317648 | 2026-11-27 15:09:08.120212
     7 | Canvas Root              |                 7 | 2026-11-26 20:21:17.234783 | 2026-11-26 20:21:17.514774
     8 | Manually-Created Courses |                 6 | 2026-11-26 20:48:17.451497 | 2026-11-26 20:48:17.451497
```

Account 1 was created at 20:02:57 and its `updated_at` is the SAME
millisecond: its name has not been touched since it was created, and that
is before the recorded rows of the same session (account 4 at 20:08:03, the
group's category at 20:48:31, the group itself on 2026-11-27). Account 7's
last write is 2026-11-26 20:21:17, the same seeding operation that created
it, and that is also before the recording's own rows.

**Both rows are therefore STALE**: the seed holds the value the recording
was captured against, and the oracle's current value must never replace it.
That is not "the seed is right because the seed is right" -- it is the
recorded corpus naming account 4 and account 8, the timestamps, and the seed
matching the oracle the recording came from, field for field, 20 values out
of 20.

**Why not WRONG.** The WRONG class is for a value the recording never saw
AND no recorded case depends on, where the oracle's value is the best
available. That cannot apply here: the oracle's value is the value of a
*different account in a different database* -- one that was built FROM this
seed -- and "fixing" the seed to it would move the seed AWAY from the
recording. It would also break the audit against the recording's own
oracle, and it would give the port two accounts named `Default Account`
(account 1 and account 4) when the recorded group case needs account 4.

**Why not UNRESOLVED.** An unresolved row is one no measurement can place.
Both of these are placed: the corpus names the recording's accounts 4 and
8, and the local oracle -- the one the recording came from -- holds the
seed's values, untouched since before the recording's own rows.

Both rows are declared in `audit_seed.py`'s `STALE_ROWS`, with the row's id,
so the declaration covers exactly these two cells and nothing else.

### The rewrite that hid a port defect - gone

`accounts` row 6: the oracle says the parity account has **no parent**, and
the dump used to rewrite that to 5.

The reason was in the dump tool's own comment: the port's account-scoped
user removal was then a root-accounts-only route, and it hard-deleted the
user. With the parity account hanging under account 5 the port refused the
route; with the parity account as its own root the port would have allowed
it and the parity student would have been deleted mid-replay.

Canvas refuses the same route with 403 for a different reason: the user is
looked up **globally**, and the right is checked on the **domain root
account** (`app/controllers/users_controller.rb`, the `destroy` action):

```ruby
@user = api_find(User, params[:id])
if @user && authorized_action(@domain_root_account, @current_user, :manage_site_settings)
```

The parity teacher administers account 6, not the domain root (account 5),
so Canvas answers 403 - and the parity student survives. The recorded case
`accounts-delete-accounts-users-35` (`DELETE /api/v1/accounts/6/users/3`)
is exactly that 403.

**Lane H has now implemented Canvas' rule**, so the port refuses the route
for the same reason Canvas does and the parity student survives without the
rewrite. The `CASE` is out of the dump, the profile's overlay is out of the
seed, and the accounts rows are re-dumped: the seeded parity account hangs
under no parent, the oracle's value and the recording's value.

### The other rewrites

Three rows were hand-written values that the oracle never held. **Two of them
now carry the oracle's values and are no longer differences at all** — the
`discussion_topic_summaries` row's `dynamic_content_hash`, `llm_config_version`
and `locale`, and the `rubric_associations` row's target (the seed pointed at
the *assignment*, the oracle at the *course*). The audit's own table above
shows both tables clean.

**The third one — `enrollments` row 12's `workflow_state` — is NOT a rewrite,
and the coordinator's MEASUREMENT disproved the claim.** The seed says
`completed`; the oracle says `active`. The reasoning here used to be "the
seed invented a concluded enrollment, so this is not a stale dump". That is
wrong, because the recording is the contract, not the oracle's current state:

  * The recording was captured against the oracle as it stood THEN, and the
    oracle has moved on since.
  * The proof is a recorded case. `group-categories-get-group-categories-export`
    lists ONE member — "Student, Parity", user 3. When the seed's row 12 was
    changed to the oracle's `active`, the export listed a SECOND member —
    "Student, Parity Throwaway", user 9 — and the case FAILED.
  * So the recording saw the concluded enrollment. The seed was RIGHT and the
    oracle has since reactivated it. That is **stale**, and a stale row keeps
    the recording's value.

**The ruling was made on the seed but never landed in the audit's class
table.** Commit `eb2fca80` restored the seed's `completed` and wrote "THAT
ROW IS IN THE STALE CLASS, NOT THE WRONG CLASS" — but `audit_seed.py` never
declared `("enrollments", "workflow_state")`, so the tool kept counting the
row as a rewrite and kept failing, with the sentence "the seed invented
them". The snapshot above used to carry that failure: the document said
*stale* while the tool it quoted said *invented*. The row is now declared
in `STALE_ROWS`, with its id, and the tool's own output now says what the
document says.

The rule, in both directions:
  * **stale** — the oracle has moved on since the recording; the seed KEEPS
    the recording's value and must never be changed to the oracle's current
    one. How to tell it apart from a rewrite: MEASURE IT. If applying the
    oracle's value turns a passing case into a failing one, the seed was
    right.
  * **rewrite** — the seed holds a value the recording never saw AND no
    recorded case depends on it; the oracle's value is then the best available.
  * A row the recording cannot resolve must be reported as **unresolved** and
    left alone: changing it is a coin flip that can break a case.
  * A row the recording CAN resolve, but the oracle under audit is not the
    oracle the recording came from, is **stale** with the oracle's own
    deviation named. That is the two `accounts` rows above, and it is the
    reason the seed does not move to the CI oracle's values.

## The expired credential's moment

The expired credential's `permanent_expires_at` is a **fixed** value:
`2020-01-01T00:00:00Z`. The recording captured that moment - the corpus's
recorded answer for the expired case names it - and the oracle's row holds
it:

```
docker exec canvas-boot-postgres-1 psql -U canvas -d canvas_production \
    -tAc "select id, workflow_state, permanent_expires_at from access_tokens \
           where permanent_expires_at is not null order by id;"
47|active|2020-01-01 00:00:00
```

The replay used to hand the port a **relative** expiry - a year ago from the
moment the run happens - so the value changed every day and the fixture
drifted from the thing it claims to be. A relative timestamp in a fixture is
the same class of bug as a stale dump. The two sides now read one constant
(`actor_tool.EXPIRED_AT`), so the oracle's row and the replay's row cannot
drift apart.

## The audit as a standing gate

The audit runs in two places, because half of it needs an oracle and half
does not.

**Without an oracle** - `.github/workflows/seed-audit.yml` (new), on every
push and pull request that touches `migration/tools/parity/**`, the seed or
the oracle scripts:

```
python3 tools/parity/audit_seed.py --lint
```

The lint checks what the seed and the dump tool can be caught at without
asking Canvas anything:

* a dump expression that branches on a row's **id** rewrites that row. The
  account-6 rewrite was exactly that - `CASE WHEN id = 6 THEN 5` - and it
  made the dump disagree with its source while looking perfectly correct.
* a table the seed holds with no dump spec, or a column the seed holds that
  the spec does not, means the seed and the tool have drifted apart.
* a class the audit declares for a column the seed does not hold is a
  declaration that would never be checked.
* a class the audit declares for ONE row (`STALE_ROWS`) that names a row the
  seed does not hold is the same thing: a declaration that would never be
  checked, and a hole where a real difference could hide.
* a class that is WIDER than the cell it was measured on is the other hole.
  The lint exercises every row-scoped declaration against the seed itself --
  no oracle needed -- and asks two questions: is the declared cell actually
  classified stale, and would a rewritten value in the SAME column on a
  DIFFERENT row still fail? A declaration that excuses the whole column
  does not pass.

The lint is what keeps the class of defect that bit us from coming back
through the dump. It found two real drifts when it was written: the courses
spec had lost `workflow_state`, and the enrollments spec selected a column
it did not list.

**With an oracle** - the "Rails oracle bootstrap" workflow, which boots the
pinned Canvas and seeds it, now runs the full audit against that oracle:

```
ORACLE_PSQL_COMMAND="docker exec postgres psql -U ${PG_USER} -d ${PG_DATABASE} -At -c {sql}" \
  python3 tools/parity/audit_seed.py
```

That is the check that fails on a value the seed invented: the seed's value
against the oracle's raw value, field by field, with the classes declared
and nothing else allowed.

**That oracle is seeded FROM the seed**, so its account rows are the
fixture's account rows only where `seed_from_replay_seed.rb` carried them.
The audit therefore checks two things against it: that the seed invented
nothing, and that the oracle's own seeding carried the fixture faithfully.
The two accounts rows above are the second kind: they are declared, with
the seeding script's own deviation named, so the audit keeps reporting the
divergence instead of calling it a rewrite.

**What still needs wiring.** The oracle-side audit only runs when that
workflow is dispatched, because booting Rails for every pull request is
expensive. The coordinator's call is whether to give that workflow a
`pull_request` trigger on the seed paths, or to keep it a manual
diagnostic and run the audit locally (`python3 tools/parity/audit_seed.py`
against the disposable oracle) before a seed change is merged.

The local disposable oracle is the **independent** source: the CI oracle is
seeded from the fixture itself, so it can only show the oracle seed script's
own transformations, never a value the dump invented.

## The corpus does not move

The seed is not the corpus. `migration/rust/app-cases/http/` keeps every
pre-existing case byte for byte and only grows:

```sh
python3 tools/parity/import_recorded.py verify \
    --corpus migration/rust/app-cases/http --base <base> \
    --base-path migration/rust/app-cases/http --repo .
git diff --numstat <base>..HEAD -- migration/rust/app-cases/http/ \
    | awk '{i+=$1; d+=$2} END {print i, d}'
grep -rl "Bearer eyJ" migration/rust/      # prints nothing
```
