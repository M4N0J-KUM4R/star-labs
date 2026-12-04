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

The counts below are the audit's own: `same` is the number of values the
seed and the oracle hold identically, `mapped` the number that differ for a
declared reason, `diff` the number that differ for no declared reason.

| table | rows | same | mapped | diff | what the differences are |
| --- | ---: | ---: | ---: | ---: | --- |
| accounts | 5 | 20 | 0 | 0 | the parent is the oracle's own value now (the rewrite is gone) |
| account_users | 1 | 2 | 0 | **3** | **stale + mapping**: the seed holds the oracle's *row 3* (the active parity membership) under the port's own id 1; the oracle's row 1 is a deleted account-4 membership the probes left behind. The role name is the port's own short form (`admin`, `star-accounts` uses it) |
| assignments | 1 | 5 | 0 | 0 | - |
| calendar_events | 1 | 7 | 0 | 2 | **stale**: the timestamps' precision (the seed holds the recording's second precision) |
| course_sections | 3 | 12 | 0 | 0 | the seed holds sections 1-3; the oracle holds the other sections too (a deliberate subset) |
| courses | 10 | 40 | 0 | 0 | the seed holds courses 1-10; the oracle holds the other seeded courses (a deliberate subset) |
| discussion_entries | 1 | 6 | 0 | 0 | - |
| discussion_topic_summaries | 1 | 5 | 0 | **3** | **rewrite**: `dynamic_content_hash`, `llm_config_version` and `locale` are hand-written values the oracle does not hold |
| discussion_topics | 1 | 7 | 0 | 0 | - |
| enrollments | 4 | 25 | 6 | **1** | **rewrite**: enrollment 12's `workflow_state` is `active` in the oracle and `completed` in the seed (the invented "concluded" enrollment) |
| external_tools | 1 | 8 | 1 | 0 | the state name is the port's own (`active` where Canvas says `public`) |
| files | 1 | 7 | 1 | 3 | **stale**: the timestamps' precision; the state name is the port's own (`processed` where Canvas says `pending_upload`) |
| folders | 4 | 24 | 0 | 4 | **stale**: the seed's folder 7 is the recording's account "files" folder; the oracle's folder 7 is the probes' user "unfiled" folder |
| group_categories | 1 | 3 | 0 | 0 | - |
| group_memberships | 2 | 3 | 0 | **7** | **stale**: the seed holds group 1's memberships under the port's own ids; the oracle's rows 1 and 2 are the probes' memberships for groups 2 and 3 |
| groups | 1 | 6 | 0 | 0 | the seed holds group 1 (the account-6 group); the oracle also holds groups 2-5 under account 4 (a deliberate subset) |
| learning_outcomes | 4 | 25 | 0 | 3 | **stale**: the probes deleted the outcomes; the seed holds the recording's `active` |
| lti_registrations | 1 | 6 | 0 | 0 | - |
| outcome_groups | 4 | 30 | 2 | 0 | the global root group's scope is **normalised** from Canvas' NULL/NULL to the port's `Global`/0 - the port's global routes read `context_type = 'Global' AND context_id = 0`, so the normalisation is required, and it is declared |
| outcome_links | 5 | 18 | 3 | 3 | **stale**: the probes deleted the links; the seed holds the recording's `active` |
| page_revisions | 1 | - | - | - | the oracle holds no page revisions any more, so there is nothing to compare against |
| pages | 1 | 4 | 1 | 0 | the state name is the port's own (`published` where Canvas says `active`) |
| role_overrides | 10 | 47 | 7 | **16** | **stale**: the oracle's rows carry different permissions under the same ids (the ids moved); the `locked` flag is the seed's own safeguard, which keeps the corpus' DELETE routes from taking a seeded resource with it |
| rubric_associations | 1 | 7 | 1 | **2** | **rewrite**: the seed's association points at the *assignment*; the oracle's points at the *course* |
| rubrics | 1 | 5 | 0 | 0 | - |
| submission_comments | 3 | 15 | 0 | 0 | - |
| submission_versions | 15 | 105 | 0 | 0 | - |
| submissions | 2 | 20 | 0 | 2 | **stale**: the timestamps' precision |
| users | 9 | 27 | 0 | 0 | - |
| versions | 4 | 20 | 0 | 0 | the snapshot is the port's JSON where Canvas keeps Ruby's YAML |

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

Three of the remaining rewrites are hand-written values that the oracle
never held:

* `enrollments` row 12's `workflow_state` is `completed` in the seed and
  `active` in the oracle. The seed invented a concluded enrollment (the
  `concluded` actor alias leans on it). The oracle's row has been `active`
  since the seed, so this is not a stale dump.
* `discussion_topic_summaries` row 1's `dynamic_content_hash`,
  `llm_config_version` and `locale` are hand-written values.
* `rubric_associations` row 1 points at the *assignment*; the oracle's
  points at the *course*.

None of them moves a recorded answer today, but they are the same class:
a value in the seed that the oracle does not hold. They are listed here so
the coordinator can sequence them with the next baseline regeneration.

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
