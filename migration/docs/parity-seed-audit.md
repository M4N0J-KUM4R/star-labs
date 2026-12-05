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

## The audit

**The counts below are a SNAPSHOT, not a fact about the seed.** The oracle is
a live database that the probes keep moving -- they delete outcomes, move a
group's memberships, reactivate an enrollment -- so the numbers change with
it. The table is the TOOL'S OWN OUTPUT, pasted at the moment below, and the
tool is the source of truth:

    python3 tools/parity/audit_seed.py

Snapshot taken 2026-12-05, against the disposable oracle
`canvas-boot-postgres-1` / `canvas_production` (the pinned Canvas at
`1c9f0bb8013ed69c4f2efe11fd483025469b7e6c`, seeded by
`tools/rails_oracle/seed_from_replay_seed.rb`).

The tool's columns are `same` (the seed's row is the oracle's row, field for
field), `mapped` (the difference is a type mapping the port's schema
requires, every one declared in `MAPPINGS`), `stale` (the oracle has moved
on since the recording, so the seed keeps the recording's value) and `diff`
(the value was rewritten, or nothing declared it -- this is the class the
audit exists to catch, and it FAILS the audit).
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
    enrollments                    4     27       4      0     1  the course-1 cases read enrollments 9-12; the oracle also holds the course-3 and course-5 enrollments
        1 value(s) rewritten:
          row 12 workflow_state: oracle='active' seed='completed'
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
    
    audit_seed: 1 value(s) in the seed are not the oracle's value and nothing explains them: the seed invented them
```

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
