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

### The CI oracle now MIRRORS the recording - on the accounts table

The "Rails oracle bootstrap" workflow boots a fresh Canvas and seeds it
**from this same fixture**, so its rows are the fixture's rows only where its
seeding script carried them.

It did not carry the accounts. `tools/rails_oracle/seed_from_replay_seed.rb`
asked `Account.default` and `Account.site_admin` for their accounts FIRST, so
Canvas minted its own at ids 1 and 2: the fixture's ids 4 and 5 did not
exist, its id 1 was a different account, and its account 7 was created with
no parent. That is what the CI oracle's `accounts` table measured as (run
2026-12-07, run 47780925798):

```
    accounts                       5     10       0      0     2  
        2 value(s) rewritten:
          row 1 name: oracle='Default Account' seed='Canvas Root'
          row 4 missing: oracle=None seed=None
          row 5 missing: oracle=None seed=None
          row 7 parent_account_id: oracle=None seed=7
```

The seeding script now creates the FIXTURE's accounts at the FIXTURE's ids,
with the fixture's names and parents, and points the special-account
settings at the fixture's `Default Account` and `Site Admin`. Measured on the
run 2026-12-07 (run 47798768442, the run that carries this change with the
two declarations already REMOVED), the CI oracle's `accounts` table is:

```
    accounts                       5     20       0      0     0  
```

**20 values the same, 0 mapped, 0 stale, 0 different** - the same as the
recording environment's oracle above, and the two rows the oracle used to be
missing (4 and 5) are there. The seed summary the run archives says the same
in the same run:

```json
    "default_account_id": 4,
    "site_admin_account_id": 5,
    "parity_account_id": 6,
    "teacher_role_id": 44,
    "student_role_id": 43,
    "developer_key_id": 1,
    "access_token_id": 7
```

The ids the recording pins are still the ids the recording pins: the teacher
role 44, the student role 43, the developer key 1, the access token 7. And
the oracle still answers the recorded case: the run's equivalence artifact
says `result: "equivalent"`, Rust-vs-Rails `mismatches: 0`, every header the
same, with the only byte-level divergence being the pre-existing
`key_order` difference (not client-observable, `serde_json`'s BTreeMap).

### The three safety rules, MEASURED against the pin

The rules were checked against the pinned Canvas
(`instructure/canvas-lms@1c9f0bb8013ed69c4f2efe11fd483025469b7e6c`) before
the script was touched, because two of the three are not safe for the reason
they were given.

**1. Carrying the parent is safe - and the recording HELD that row.** The
recording environment's account 7 hung under itself: `parent_account_id` 7,
created 2026-11-26 20:21:17.234783 and updated 20:21:17.514774 - written a
fraction of a second after the row was created, which is how a parent looks
when it is set after the row exists. Canvas' own model refuses it:
`validate :account_chain_loop, if: :parent_account_id_changed?`
(`app/models/account.rb:217`, `:1340-1348`) rejects a parent that would put
the account in its own chain. The recording wrote it around the model, so the
seed writes it the same way - the row is created through the model and the
parent is written with `update_column`, which skips the validation.

**2. Creating the fixture's `Default Account`/`Site Admin` at ids 4 and 5 is
safe - but NOT for the reason it was given.** `Account.default` and
`Account.site_admin` do NOT resolve by name and they do NOT take the lowest
id. `get_special_account` (`app/models/account.rb:2122-2153`) reads the
SETTING that names the account - `Setting.get("default_account_id")` - and
mints a new account only when that setting names nothing. There is no
name-based resolution of the default account anywhere in the pinned source.

So the safe move is the opposite of "let Canvas' rows win": the settings
have to name the FIXTURE's accounts, and they have to be pointed BEFORE
anything asks for them. That is what makes the oracle's domain root account
the recording's domain root account. Measured on the recording environment:

```
    default_account_id    | 4
    site_admin_account_id | 5
```

and the pseudonyms are in account 4 - which is where they have to be,
because a bearer token only authenticates when its user owns a pseudonym in
the DOMAIN root account. The CI oracle's summary now reports the same two
ids.

**3. Renaming account 1 is NOT needed - and the mechanism that was feared is
not the one Canvas has.** Nothing is renamed. In the CI container the
accounts table starts EMPTY except for the migration's id 0 (`db:migrate`
creates only the "Dummy Root Account",
`db/migrate/20111111214312_load_initial_data.rb:39`), and
`db:load_environment` does not call `create_default_accounts` - that is
`load_initial_data` (`lib/tasks/db_load_data.rake:74-81`, `:218`). So
account 1 is CREATED from the fixture's row 1, which names it "Canvas
Root". `Account.default` then resolves to the fixture's `Default Account`
(4) through the setting, so there is no second default account to mint -
and the seed asks for it WITHOUT `force_create: true`, so a setting that
names nothing FAILS the seed loudly instead of quietly minting a row.

### The two accounts rows: no longer exceptions

These two rows were declared `STALE` because the CI oracle's seeding script
did not carry the fixture's accounts. That reason is gone, and so is the
need for the exception: the cells are now the same values, not excused
values.

The measurement that placed them is kept, because it is what makes them
safe to carry in the first place. The recording environment's accounts:

```
    id |           name           | parent_account_id |         created_at         |         updated_at
    ----+--------------------------+-------------------+----------------------------+----------------------------
     1 | Canvas Root              |                   | 2026-11-26 20:02:57.230686 | 2026-11-26 20:02:57.230686
     4 | Default Account          |                   | 2026-11-26 20:08:03.051089 | 2026-12-07 06:54:04.196518
     5 | Site Admin               |                   | 2026-11-26 20:08:03.254747 | 2026-11-26 20:08:03.254747
     6 | Parity Account           |                   | 2026-11-26 20:08:03.317648 | 2026-11-27 15:09:08.120212
     7 | Canvas Root              |                 7 | 2026-11-26 20:21:17.234783 | 2026-11-26 20:21:17.514774
```

Account 1 was created at 20:02:57 and its `updated_at` is the SAME
millisecond: its name has not been touched since it was created, and that
is before the recorded rows of the same session (account 4 at 20:08:03, the
group's category at 20:48:31, the group itself on 2026-11-27). Account 7's
last write is 2026-11-26 20:21:17, the same seeding operation that created
it, and that is also before the recording's own rows.

**The declarations are REMOVED, and the removal is checked.** With the
declarations gone, the two cells are no longer excused, and the audit's own
classification says so:

```
    accounts row 1 name: with the CI oracle's OLD value -> different=1 stale=0
    accounts row 7 parent_account_id: with the CI oracle's OLD value -> different=1 stale=0
    accounts with the oracle holding the fixture's values -> same=20 stale=0 different=0
```

So a CI oracle whose seeding script regresses will now FAIL the audit on
those two cells instead of passing on a declaration. That is the point: a
declaration is a declared exception, and this one is no longer needed.

The removal was measured on BOTH oracles, because the declarations only ever
excused the CI one:

* the CI oracle (run 47798768442, declarations removed): `accounts 5 20 0 0
  0` - 20 the same, **0 stale**, 0 different.
* the recording environment (the local disposable oracle, the independent
  source, declarations removed): `accounts 5 20 0 0 0` - the same numbers.

The `enrollments` row 12 declaration STAYS and is still exercised: it is
measured against the RECORDING environment, whose oracle has since
reactivated that enrollment. Against the recording oracle the audit reports
`enrollments 4 27 4 1 0` - one stale cell, row 12 - and against the CI oracle
`enrollments 4 28 4 0 0`, because the CI oracle is seeded with the fixture's
own `completed`.

**Why not WRONG.** The WRONG class is for a value the recording never saw
AND no recorded case depends on, where the oracle's value is the best
available. That cannot apply here: the oracle's value was the value of a
*different account in a different database* - one that was built FROM this
seed - and "fixing" the seed to it would move the seed AWAY from the
recording. It would also break the audit against the recording's own oracle,
and it would give the port two accounts named `Default Account` (account 1
and account 4) when the recorded group case needs account 4.

**Why not UNRESOLVED.** An unresolved row is one no measurement can place.
Both of these are placed: the corpus names the recording's accounts 4 and 8
(`migration/rust/app-cases/http/groups-post-groups.body` carries
`"account_id":4,"context_name":"Default Account"`), the timestamps are
untouched since before the recording's own rows, and the local oracle - the
one the recording came from - holds the seed's values, field for field, 20
values out of 20.

### The remaining gap: the seeding script still drops 21 tables

The CI audit is now a real check of the seed for the ten tables the seeding
script creates. It is still a check of the SCRIPT for the twenty-one it
does not, and the audit says so by name - a row the oracle does not hold is
reported, never hidden:

```
    assignments                    1      0       0      0     0  
        1 row(s) the oracle does not hold: 1
    folders                        4      0       0      0     0  
        4 row(s) the oracle does not hold: 1, 2, 4, 7
    role_overrides                10      0       0      0     0  
        10 row(s) the oracle does not hold: 1, 2, 3, 4, 5, 6, 7, 8, 9, 10
    submissions                    2      0       0      0     0  
        2 row(s) the oracle does not hold: 14, 15
    submission_versions           15      0       0      0     0  
    versions                       4      0       0      0     0  
    page_revisions                 1      -       -     -  the oracle holds no page revisions any more
```

(and the same for `calendar_events`, `discussion_entries`,
`discussion_topic_summaries`, `discussion_topics`, `external_tools`, `files`,
`group_categories`, `group_memberships`, `groups`, `lti_registrations`,
`pages`, `rubric_associations`, `rubrics`, `submission_comments`).

Those are the tables `seed_from_replay_seed.rb` lists in its own
`CREATED_TABLES` as "not needed by the pilot listing case". `role_overrides`
is the one that matters most: the recording environment holds ten rows that
deny the destructive permissions to the parity account's AccountAdmin and
TeacherEnrollment roles, and the CI oracle holds NONE of them, so the CI
oracle permits what the recording refused. That is the same class of defect
this commit fixed for the accounts, and it is NOT closed here: it needs the
seed's `role_overrides` rows to be carried with the roles they name, which
is a change to what the oracle permits, not to what it holds.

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

**That oracle is seeded FROM the seed**, so its rows are the fixture's rows
only where `seed_from_replay_seed.rb` carried them. The audit therefore
checks two things against it: that the seed invented nothing, and that the
oracle's own seeding carried the fixture faithfully.

For the accounts table, the second one is now a real check: the seeding
script carries the fixture's accounts, and the audit compares them field by
field with no declaration to hide behind. A CI oracle whose seeding script
regresses will FAIL the audit on the two cells that used to be declared
stale, instead of passing on a declaration. For the twenty-one tables the
seeding script does not create, the audit can still only check the script -
it says so by naming every row the oracle does not hold.

**The gate's paths.** `.github/workflows/seed-audit.yml` runs the lint on
every push and pull request that touches the seed, the dump tool, the audit
tool or the oracle's own tooling. It used to name
`migration/rust/app-cases/replay-seed.json`, which does not exist - the seed
is `migration/tools/parity/replay-seed.json` - so that line guarded
nothing. The seed, the dump tool that writes it, the audit tool that reads
it and the helper it imports are now named one by one, and the lint fails
loudly when one of them is not where the gate expects it: a path filter
covers a DIRECTORY, so a tool moved out of it would otherwise stop being
guarded, silently.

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
