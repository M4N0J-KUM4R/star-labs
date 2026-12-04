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

## The audit

The counts below are the audit's own: `same` is the number of values the
seed and the oracle hold identically, `mapped` the number that differ for a
declared reason, `diff` the number that differ for no declared reason.

| table | rows | same | mapped | diff | what the differences are |
| --- | ---: | ---: | ---: | ---: | --- |
| accounts | 5 | 19 | 0 | **1** | **rewrite**: account 6's `parent_account_id` is NULL in the oracle and 5 in the seed (the dump's `CASE WHEN id = 6 THEN 5`) |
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

### The one rewrite that hides a port defect

`accounts` row 6: the oracle says the parity account has **no parent**, and
the dump rewrites that to 5.

The reason is in the dump tool's own comment: the port's account-scoped
user removal is a root-accounts-only route, and it hard-deletes the user.
With the parity account hanging under account 5 the port refuses the route
(403, like Canvas); with the parity account as its own root the port would
allow it and the parity student would be deleted mid-replay.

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
is exactly that 403; the port answers 404 today, because it looks for the
user inside the path's account.

**So the transformation is a workaround for a port defect, and it goes when
the defect is fixed.** Lane H owns `star-users` and is implementing
Canvas' rule. The removal is prepared and held: see below.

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

## The account-6 transformation: prepared, held

The removal is two edits, and it waits for lane H's fix to land on the
candidate - without the fix, the port's account-scoped delete would hard
delete the parity student and the rest of the replay would measure a
missing fixture.

`migration/tools/parity/dump_oracle_seed.py` - the rewrite goes:

```diff
-        "canvas": "id, name, CASE WHEN id = 6 THEN 5 ELSE parent_account_id END "
-                  "AS parent_account_id, workflow_state",
+        "canvas": "id, name, parent_account_id, workflow_state",
```

`migration/tools/parity/seed_replay_db.py` - the profile that resets the
parent goes with it:

```diff
-    if row.get("id") == PARITY_ACCOUNT_ID:
-        row["parent_account_id"] = None
```

(the `root-account-sis` profile exists to make the port resolve the
`:manage_sis` right the recording captured; with the parity account as its
own root the profile has nothing to overlay, and `PARITY_ACCOUNT_ID` goes
with it.)

Then the accounts rows are re-dumped and account 6's parent is NULL, the
oracle's value.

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
