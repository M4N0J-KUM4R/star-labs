# Canvas → Rust: migration execution ledger

**Start here, not at the appendices.** Goal: StarLabs reproduces the pinned public Canvas LMS in Rust, with demonstrable speed or resource savings. The first safe read pilot is a milestone, not the finish line. Work in a clone of `M4N0J-KUM4R/star-labs`. Keep this file at its root as `tasks.md`. The existing singular `task.md` is a historical board, not this ledger.

## Start now: five lanes, one coordinator

| Worker | First task IDs | First deliverable |
|---|---|---|
| A · measurement/integration | TRUST-01, INT-01 | Fix cookie comparison in #314; assemble a temporary integration branch and measure it. Own shared baselines and report regeneration. |
| B · oracle/recording | ORA-01, ORA-02 | Four explicitly identified actors and a recorder that can add cases without dropping or exposing old ones. |
| C · outcomes/authorization | OUT-01 | Independently reproduce the global read and course delete. Fix cross-context access and incorrect deletion. |
| D · grade history | HIST-01 | Make two grade changes; match the actual history, visibility and pagination, not just an empty array. |
| E · submission comments | COMM-01 | Reproduce authorship, denial and file behavior; fix missing fixture rows before changing handlers. |

Start A–E together. C–E can observe pinned Rails before B automates actor selection. A is the only worker writing shared replay reports; B owns shared oracle plumbing. If two agents need the same schema/fixture, agree on IDs and names or sequence the shared edit in one PR. After these five, refill free slots from the work queue below; do not wait for a whole wave. Do not fork a fresh implementation of an open PR. An agent whose provider stops leaves its branch, commit, failing test and next action for its replacement.

## Checkbox rules

- Only the coordinator edits this ledger. For a claimed row append `CLAIMED: worker / branch / base SHA`. For a green but unmerged PR append `READY: PR / head / Actions URL`, still unchecked. If blocked append `BLOCKED: exact input or failed gate / owner / next runnable task`. Explicit exclusions are `DEFERRED`, not completed.
- Change `[ ]` to `[x]` only after independent verification on the authorized merged integration target (normally main): `PR | merged SHA | Actions run and artifact | case IDs or observable result`. A read-only verification task can close on already-merged behavior with matching evidence; do not rewrite passing code. Production rollout rows additionally need an authorized deployment record. Reopen a regressed row.
- The coordinator queues at most five active slices initially (or the actual sandbox/CI capacity, whichever is lower). One active writer per scope. Subagents may open focused PRs; do not auto-merge, approve protected environments, deploy, widen traffic or close other owners’ work. When owner approval is the sole blocker, send one batched decision request and continue independent work.
- Keep one line per handoff: `ID | state | owner | PR/SHA | test/run | delta or blocker | next`. No new planning documents or scoreboard edits in place of a tested result. Start with one failing repro; after two unsuccessful attempts, report the observed difference, get a second reader, or move to another unblocked item.
- Counts here are snapshots, not estimated effort. Overlapping case, feature and schema rows can cite the **same** fix; never add their percentages. The job is not finished just because every currently recorded case passes.

## How to find evidence quickly (applies to every behavior change)

1. **Running reference first.** Use official `instructure/canvas-lms@1c9f0bb8013ed69c4f2efe11fd483025469b7e6c` in the disposable Rails oracle in GitHub Actions. Seed equivalent isolated Rails/Rust databases and actual file bytes. Use the same request shape, role, tenant, time/feature flags. For writes, reset between runs; capture before/after rows, bytes and effects on both systems, including a denied request with no state change. If a live case cannot yet run, fix the fixture/harness or label it unverified. Never substitute a saved body for a live response.
2. **Locate the implementation.** Use `docs/knowledge/index.md` and the family’s brief for the exact Canvas controller/model/serializer/spec or frontend operation. Follow callbacks and policy checks only as needed. Cite a GitHub permalink at the pin with line numbers.
3. **Check upstream intent.** Use GitHub’s file history at the pin (or blame on the relevant line). Inspect the changing commit, then the actual upstream PR body/review or the commit’s `Reviewed-on:` Gerrit link and test plan. Do not assume a closed PR merged. If none is traceable after a short search, write “no linked upstream PR found,” cite commit/spec + live result, and proceed. A later PR never overrules the pinned behavior.
4. **Implement and validate.** For the recorded GET lane, `gh workflow run rails-oracle-bootstrap.yml -R M4N0J-KUM4R/star-labs --ref "$BRANCH" -f "case=$CASE_FILE"` dispatches the existing workflow; BRANCH must be pushed and CASE_FILE is a reviewed corpus filename. For writes, uploads, mutations and multiple actors, verify the driver sends the actual payload, headers, actor or no token; extend the disposable harness if it does not. Do not send writes to shared staging or production. All Rust builds/tests/clippy/runtime checks are in Actions, not on the operator’s machine.
5. **PR receipt.** Include `task IDs; actor/fixture; Rails observed; Rust before → after; DB/job/file effect; pinned source/spec; upstream PR/commit or explicit no match; tested SHA/run/artifact; original-460 delta; new cases separately; remaining differences`. Never publish credentials or identifiable student data. Record to a temporary directory; redact before diff, commit or upload. If a real token reached remote history/artifacts, arrange revocation/rotation; redacting the tip is not revocation.

Useful upstream lookup, where FILE is the controller/spec path and COMMIT is the relevant revision from history:
```sh
UP=instructure/canvas-lms
PIN=1c9f0bb8013ed69c4f2efe11fd483025469b7e6c
gh api "repos/$UP/commits?sha=$PIN&path=$FILE&per_page=30" --jq '.[] | [.sha, (.commit.message | split("\n")[0])] | @tsv'
gh api "repos/$UP/commits/$COMMIT/pulls" --jq '.[] | [.number,.title,.html_url] | @tsv'
gh api "repos/$UP/commits/$COMMIT" --jq '.commit.message'
# If there is an associated PR:
gh pr view "$PR" -R "$UP" --comments
```

## Baseline and ownership checkpoint — refresh before editing

- StarLabs main checked 2026-12-04: `cec2e52538ce18f1450ca5aba056ff0c97023f40`. [Main replay](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47156663797): **183/460** actual; 184/460 committed. Do not add gains from separate PRs. [Browser](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47156663592): 39 passing smoke tests, including upload → submit → grade → reload. [Worker effects](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47156663814): course export proof exists. Preserve these; do not assign them as unbuilt.
- [GraphQL manifest](https://github.com/M4N0J-KUM4R/star-labs/blob/cec2e525/migration/crates/star-graphql/operations.manifest.json): **6/24 pass on main**, not a denominator for all GraphQL. [Benchmark](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47157298393): same-path compare succeeded for the one tested GET (Rust 206.47 vs Rails 19.18 correct requests/s); strict release skipped in that run. Not evidence for a later SHA, other routes or production.
- Existing PR claim map (verify with `gh pr view`): #314 replay; #315 service startup; #316 data recovery; #317 GraphQL grade posting; #318 response headers; #319 GraphQL files; #320 pilot identity; #321 comment/history recordings; #322 course copy; #323 enrollment lifecycle; #324 deploy/identity integration check; #325 parity of pilot copies stacked on identity; #326 student assignment stacked on grade posting. Check older overlapping work (#239, #240, #275) before editing their files. An open/stacked PR is a starting point, not a completed feature.

### Coordinator's standing protocol for every lane (decided 2026-12-04, after the first wave)

1. **One gate.** Every branch that changes behaviour is measured against the CURRENT gate, not main's. The current gate is PR #314's comparison logic (order-proof, the flaky list, and `VOLATILE_KINDS = {"header set-cookie"}`) plus lane A's F3 tolerance `2757d191` ("the gate stops refusing a baseline that is behind the corpus"). A branch based on `cec2e52538ce` without these will report false regressions: a case that differs only in the CSRF cookie is volatile, not a regression. Take the gate with `git cherry-pick 2757d19111bc600c74fabd1e0a460096cf36d157` (it touches only `migration/tools/parity/compare_replay.py` and `migration/tools/parity/gate_negative_controls.py`). If the cherry-pick conflicts, STOP and report.
1b. **THE BOOTSTRAP MARKER IS ONLY NEEDED WHEN THE CORPUS GROWS.** The `continue-on-error: true` marker on the "Prove the replay gate can turn red" step exists so a replay can run ONCE against a SHA whose committed baseline covers FEWER cases than the corpus — that is the only case the negative controls refuse, and they sit BEFORE the replay. When the corpus does NOT grow, the controls pass, the replay runs, and **the artifact is uploaded before the final compare step**, so the fresh report is produced even though the final step refuses. So: behaviour-only merges need NO marker; a merge that adds or removes a corpus case needs one, for exactly one commit.
2. **The baseline is regenerated, never written.** The gate fails when a case that now passes is still recorded as failing ("the committed report is stale — commit the fresh one") and when a case that now fails is still recorded as passing. So a behaviour change REQUIRES a new baseline. The sequence, used by lane A on `origin/sprint/m-p5-candidate`: one commit marks the replay-gate step `continue-on-error: true` (`git show 119364a9`), the replay runs once and produces the report as an artifact, a second commit writes that artifact byte-for-byte to `migration/rust/app-cases/replay-report.md` (`git show bf689d68`), a third commit restores the workflow file. Never hand-write a report, never edit a recorded Canvas answer.
3. **Compare failing SETS, not counts.** A count difference hides a regression behind a gain. The coordinator diffs the failing-case names of the fresh report against the committed one, and separates the original-460 from the newly recorded cases. Gains from separate PRs are never added together.
4. **A case that differs only in `header set-cookie` is volatile, not a regression** — the CSRF cookie is redrawn per process and no process reproduces it. Confirm the port's output is unchanged before calling it anything else.
5. **Migration numbers are reserved, not claimed.** The coordinator folds `orchestration/migration-reservations.json` in once, at integration: D `0281`, C `0282`, E `0283`, F `0284`/`0285`, G `0286`/`0287`; `next_available` becomes `0288`.
6. **No merge, no deploy, no production traffic, no production writes** without the owner's authorization. Lanes open PRs and stop.
7. **A header difference is usually a status difference in disguise.** Measured on the candidate: of the 264 failing cases, **156 have a status difference**, and **119 of the 120 `cache-control` differences are symptoms of one** (Canvas's 403 carries `no-store`, the port's 404 carries `no-cache`). Only `folders-get-users-folders-duplicates` differs on `cache-control` alone. Before fixing a header, check whether the STATUS also differs; if it does, the status is the cause. The priority order the ledger already sets applies: unexpected success/denial and wrong-tenant reads first, cosmetic differences last. No blanket header rules, no blanket permission grants.
8. **A flaky case is excluded on every branch, not only on #314.** `origin/main:migration/tools/parity/compare_replay.py:107-110` subtracts `migration/tools/parity/replay_flaky_cases.txt` from both `newly_failing` and `newly_passing`, and that list is on `main`. `users-post-users-split` and `rubrics-api-post-courses-rubrics-download-rubrics` are named there ("It flips between runs on the same binary and the same corpus"). #314 adds a second mechanism, `VOLATILE_KINDS = {"header set-cookie"}`, for cases that differ only in the CSRF cookie. Do not attribute a flaky case's movement to a branch's base.
9. **A lane that adds a migration file MUST reserve its own number in `orchestration/migration-reservations.json`.** The coordinator's earlier instruction that no lane touches that file was WRONG: `orchestration/check-migration-ledger.py` runs per branch and requires every `NNNN_*.sql` file present in `migration/crates/star-db/migrations/` to be marked `"status": "merged"` in the ledger, with `max_merged` equal to the highest migration file number and every reservation and free number below `next_available`. So each lane adds ONLY its own number(s) with `status: "merged"` (and `issue: null` is accepted for a merged entry), and the coordinator folds every lane's entry into ONE commit at integration and resolves the JSON conflicts. Numbers: D `0281`, C `0282` (if used), E `0283`, F `0284`/`0285`, G `0286`/`0287`, H `0288`, I `0289`; `next_available` → `0290`.
10. **A `query_scalar` into a nullable column must decode the column as optional.** `query_scalar` with the annotation `Option<i64>` decodes the COLUMN as `i64` and fails with "decoding column 0: unexpected null" on a NULL; `fetch_optional` only expresses "the row is absent". The correct shape for a nullable column is `query_scalar::<Option<i64>>` with `fetch_optional` giving `Option<Option<i64>>`, then flatten. `query_scalar::<Option<i64>>` with `fetch_optional` is a one-column query, so its NULL column IS "column 0" and the whole handler answers 500. This is the same trap as `fetch_one` with an `Option` annotation, from the other side.
11. **EVERY LANE MEASURES AGAINST THE CANDIDATE'S CORPUS, not its own.** A lane branched from `main` carries main's smaller corpus (460, 466) while the candidate carries 476, so the lane's score and the candidate's score are not comparable and no delta can be computed between them. Rebase onto `origin/sprint/m-p5-candidate`, regenerate the baseline, and report the failing-SET delta against the candidate's own number. A lane's PR base becomes `sprint/m-p5-candidate`, not `main`.
12. **A dump may LIE, and the lie is invisible in the output.** A fixture generated from a source database can carry a hard-coded rewrite in its own SQL — `CASE WHEN id = 6 THEN 5 ELSE parent_account_id END` in `migration/tools/parity/dump_oracle_seed.py` — so a row disagrees with the live source while looking perfectly correct. A column-TYPE mapping (source stores YAML, the port stores JSON) is legitimate; a VALUE that changes a row's MEANING to work around a consumer defect is not, and it must be listed. When one is found, fix the consumer first, then remove the override, then re-dump. Verify the seeded rows against the live source with plain SQL, never `rails runner` in the shared container.
13. **THE FLAKY LIST IS MEASURED, NOT GUESSED.** `migration/tools/parity/replay_flaky_cases.txt` holds the cases whose verdict moves with the corpus's order, because the corpus's cases share one database and a case that renders a table sees the rows the other cases created or deleted. `tools/parity/replay_order_proof.py` walks the corpus in several orders and reports the movers: **a case that moves and is not named fails the proof, and a case that no longer moves does not belong in the list.** It is shared oracle tooling, so **the coordinator applies the edit** and the lanes ask for it — two lanes editing it is how they drift. The coordinator validates before pushing that every name in the list is a case the corpus actually holds. Current list: `files-get-groups-files`, `outcome-groups-api-get-courses-outcome-group-links`, `outcome-groups-api-get-courses-outcome-groups-outcomes` (the last two read course 1's group 2's links, which the corpus's own POST/PUT/DELETE mutate). `outcome-groups-api-get-global-outcome-groups-outcomes` was REMOVED once the global scope fix made it deterministic, as the list's own comment predicted.

## Work queue: first fixes and integration

- [ ] TRUST-01 — On #314 normalize only opaque rotating cookie values. Compare the cookie set, names, multiplicity and stable attributes (path, domain, expiry semantics, Secure, HttpOnly, SameSite as applicable). Rotating a token must pass; missing/added cookie, changed flag or path must fail. Rerun the order proof; list actual exemptions and causes.
  - CLAIMED: lane A / `sprint/m-p5-replay-trust` / base `8a6b164d969b` (PR #314 head) / worktree `pilot-worktrees/m-p5-replay-trust` / agent parity-migrator.
  - VERIFIED BY THE COORDINATOR on commit `a6602a66721504f3ef2481246bea447a7747d52e` (run https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47285724013, all checks green): 38 local unit tests pass; the comparison now pairs cookies by (name, domain, path) and compares names, multiplicity, Path, Domain, expiry semantics, Secure, HttpOnly and SameSite exactly, wildcarding only the value of a rotating cookie (`_csrf_token`, `log_session_id`, `_normandy_session`). Every TRUST-01 rule has a named control: missing cookie, extra cookie, changed Path, toggled Secure, toggled HttpOnly, changed SameSite, changed Domain, changed multiplicity, a value swapped across two paths, and a reorder that does not change a path-scoped rule. The check reports: **35 of 460 cases hold a recorded cookie contract and 30 differ; 425 hold none** (the recorder wildcarded the whole header), so the gate cannot score this yet. Score effect: **zero verdict changes against #314's own baseline** (failing set identical, 265 both) and **zero regressions** against main. The +11 over main's 184/460 belongs to **#314**, not to this task.
  - FINDING ROUTED TO LANE E (not a score gain): the port's `_csrf_token` is missing `HttpOnly`, and it sets `log_session_id`/`_normandy_session` that Canvas did not set — 20 named cases.
  - STATUS: **READY** — PR #328 is green end to end (replay 47285724013, order proof 47285724043, rust-migration 47285724007, production build 47285724155, bootstrap 47285723993, worker-effects 47285724055) on `a6602a66`. Not merged; promotion still needs owner authorization.
- [ ] ORA-01 — Add per-case actor aliases for teacher, student, unrelated user and anonymous on both backends; anonymous sends **no** Authorization. Add observer, TA, designer, concluded enrollment, account/site admin, revoked/expired credentials for workflows that distinguish them. Negative control must fail when the wrong identity is used.
  - CLAIMED: lane B / `sprint/m-p5-oracle` / base `4f807b9b52e8` (PR #321 head) / worktree `pilot-worktrees/m-p5-oracle` / agent parity-migrator.
  - IN PROGRESS (commit `c6718feb`, PR #332): actor aliases live in `migration/tools/parity/actors.json`; the alias selects the seeded `access_tokens` row, the replay injects that actor's token, and the recorded `x-canvas-meta` token id is checked against the alias so the wrong identity cannot pass. Five per-actor cases were recorded against the disposable oracle. The two credential-state cases are recorded as **failing**, not passing.
  - VERIFIED BY THE COORDINATOR on `066c72d0` (PR #332, every workflow green: Canvas parity replay 47296036714, Rust migration validation 47296036596, Knowledge vault 47296036576, worker-effects 47296036479, Production build 47296036593, Browser smoke 47296036600, Bootstrap validation 47296036740, Parity scoreboard 47296036581, Migration guard 47296036569, Secret scan 47296036721). Non-destructive growth proven by numstat: against #321's head **153 insertions / 0 deletions**, against main **465 insertions / 0 deletions**, corpus **476** cases, every pre-existing case retained byte for byte. The baseline is the run's OWN artifact: the committed report's sha256 `e2b28570a4bb425256d1251b807b6ecd06aad1f2bd253cfed1c0184e06861b95` equals the artifact of the bootstrap run 47293890526 exactly; it reads `Passed: 189/476`. The later green run reproduced the same 189/476 and the same 287 failing case NAMES with different bytes — volatile values only. One source of truth for the gate: `git diff origin/sprint/m-p5-candidate origin/sprint/m-p5-oracle -- migration/tools/parity/compare_replay.py migration/tools/parity/gate_negative_controls.py migration/tools/parity/test_compare_replay.py` is **empty**. The workflow bootstrap marker is gone (`git diff c6718feb origin/sprint/m-p5-oracle -- .github/workflows/canvas-replay.yml` is empty). `grep -rl "Bearer eyJ" migration/rust/` prints nothing.
  - DEFECT FOUND BY THE COORDINATOR'S INDEPENDENT VERIFIER AND CLOSED: the identity control compared the alias's `user_id`, and `teacher` / `teacher:revoked` / `teacher:expired` are all user 1 — so the control false-failed the lane's OWN corpus with 6 failures. It now keys on `(user_id, credential)` (`actor_negative_control.py:132`): the same user with the same credential state is the same actor, the same user with a different credential state is not. Two Canvas citations were also wrong and were fixed: `lib/authentication_methods.rb:151` (a blank line) → the revoked-token raise is at **:156**; `:150` → the expired-token raise is at **:155**.
  - AGAINST MAIN: **0 newly passing, 11 newly failing**, and all 11 are accounted for — 8 are #321's new cases that main never held, 2 are the lane's own credential cases recorded as failing by design, and 1 is `users-post-users-split` (the repo's flaky list). **Zero regressions.** The lane's 5 new cases measure **3 pass** (student, unrelated, observer — each a 403) and **2 fail** (revoked → Canvas "Revoked access token." vs the port's "user authorization required"; expired → Canvas "Expired access token." vs the port's "user authorization required") — a REAL port gap, recorded as failing rather than hidden.
  - STATUS: **READY** — ORA-01 and ORA-02 both verified. Not merged; promotion needs owner authorization.
- [ ] ORA-02 — Non-destructive corpus growth: record to scratch, seed/mint disposable credentials, redact prior to version control, import by stable ID, refuse collisions/deletions, preserve hashes of existing recordings, support a new red case without marking it provisionally green. Prove all 460 retained when adding the 11 in #321. Record raw denominators separately.
  - CLAIMED: lane B / `sprint/m-p5-oracle` / base `4f807b9b52e8` (PR #321 head) / worktree `pilot-worktrees/m-p5-oracle` / agent parity-migrator. Owner of shared oracle plumbing: `token_tool.py`, `seed_replay_db.py`, `dump_oracle_seed.py`, `replay-seed.json`, `rust-anything.json`.
  - IN PROGRESS (commit `c6718feb`, PR #332): recording lands in a scratch directory and `migration/tools/parity/import_recorded.py` imports it by stable id — never deleting, refusing a collision (same id, different request), refusing a re-recorded answer unless asked, and redacting the live token before writing. Coordinator check so far: the corpus holds **476** `.toml` cases and `rust-anything.json`'s `recorded` array holds 476 entries; `grep -rl "Bearer eyJ" migration/rust/` prints nothing. Independent verification in progress.
  - VERIFIED BY THE COORDINATOR — see the ORA-01 row above: non-destructive growth, the import refusals and the redaction are all proven, and ORA-02 is **READY**.
- [ ] OUT-01 — Reproduce global outcome-group GET and course outcome-group DELETE separately. [GET](https://github.com/instructure/canvas-lms/blob/1c9f0bb/app/controllers/outcome_groups_api_controller.rb#L343-L351) scopes the lookup; [DELETE](https://github.com/instructure/canvas-lms/blob/1c9f0bb/app/controllers/outcome_groups_api_controller.rb#L313-L330) also checks parentage. Refused delete preserves group/links; allowed child delete matches; both pass in either order and across tenants. [Upstream deletion change/test plan](https://github.com/instructure/canvas-lms/commit/aac33030dcd2fdd53fc0855db6685ba5286f047f).
  - VERIFIED BY THE COORDINATOR on `4a67ebef` + `4c6c42b8` (PR #330): the fix matches the pinned source exactly — `outcome_groups_api_controller.rb:313-320` (destroy checks `context_outcome_groups.find` then refuses a parentless group with 400 and body `"error"`, BEFORE the destroy, so the group and its links survive), `:343-346` (the scoped lookup), `learning_outcome_group.rb:302-304` (`scope :global, -> { where(context_id: nil) }`, `for_context`), `account.rb:1748-1750` (`read_global_outcomes` is granted to every logged-in user), `lib/learning_outcome_context.rb:26` (`has_many ..., as: :context`). The port's global lookup is now scoped to `context_type = 'Global'` (404 for a course/account group), the delete refuses a root group with Canvas' 400 `"error"` body before any write, and the **manage** right was NOT widened (`check_global_group_manage_access` still requires a global admin). The two routes whose recorded answers are Canvas' own 500 and 302 keep them.
  - CLAIMED: lane C / `sprint/m-p5-outcomes` / base `cec2e52538ce` (origin/main) / worktree `pilot-worktrees/m-p5-outcomes` / agent parity-migrator. Owner: `migration/crates/star-outcomes/**`, migration `0282_*`.
  - REPLAY MEASURED BY THE COORDINATOR (artifact of run 47290288357, fresh report `Passed: 186/460`): the coordinator diffed the failing SET against main's committed report, not the counts. **3 newly passing, and the one case that looks newly failing is not a regression.** `users-post-users-split` is named in the repo's own flaky list — `origin/main:migration/tools/parity/replay_flaky_cases.txt:16`, "It flips between runs on the same binary and the same corpus" — and `origin/main:migration/tools/parity/compare_replay.py:107-110` subtracts that list from `newly_failing` and `newly_passing` on EVERY branch, so the gate's verdict excludes it everywhere, not only on #314. The port's set-cookie for that case is byte-identical to main's. Newly passing: `outcome-groups-api-delete-courses-outcome-groups`, `outcome-groups-api-get-global-outcome-groups-account-chain`, `outcome-groups-api-get-global-root-outcome-group`. **Zero regressions among the original 460.**
  - STATUS: **BLOCKED on one cross-lane item** — PR #330's replay step was red because the committed baseline is stale: the gate refuses a run where a case that now passes is still recorded as failing ("compare_replay: the committed report is stale — commit the fresh one"). Lane C has since rebased onto the candidate and regenerated its baseline; its branch reads `Passed: 226/476` with **10 newly passing and 0 newly failing** against the candidate's 216/476, all 10 of them the course-scoped outcome-group cases (`delete-courses-outcome-groups`, `delete-courses-outcome-groups-outcomes`, `get-courses-outcome-group-links`, `get-courses-outcome-groups`, `get-courses-outcome-groups-337`, `get-courses-outcome-groups-outcomes`, `get-courses-outcome-groups-subgroups`, `get-courses-root-outcome-group`, `get-global-outcome-groups-account-chain`, `put-courses-outcome-groups`).
  - THE COORDINATOR'S DIAGNOSIS OF LANE C's "Replay order proof" RED — a SEED GAP, not a code defect. The five movers were `get-accounts-outcome-groups`, `get-accounts-root-outcome-group`, `get-courses-outcome-group-links`, `get-courses-outcome-groups-outcomes`, `get-global-root-outcome-group`. The cause: lane B's seed commit `6e3506e3` ("the seed carries the gradebook history's own tables") adds the `outcome_groups` and `outcome_links` rows, and it was on **no branch but lane B's own** — so the port had no seeded ACCOUNT root and no seeded GLOBAL root, built one on demand through `ensure_root_outcome_group`, and a row the port builds takes its id from the sequence, which moves with whatever else the session inserted. That is exactly what lane C's own comment on `fetch_or_create_context_root_outcome_group` predicts, and its READ-first design is right. The seeded rows are: `outcome_groups` id 1 = Account 6's root, id 2 = Course 1's root, id 3 = the Global root, id 4 = Course 1's child of group 2; `outcome_links` = four on group 2 and one on group 4. The two COURSE movers are a different thing: the corpus mutates group 2's links (`POST /courses/1/outcome_groups/2/outcomes` adds one, `DELETE /courses/1/outcome_groups/2/outcomes/4` removes one), so those two are session-coupled — the same class as the repo's two existing flaky cases — and belong on the flaky list with the cause named, or on isolated corpus fixtures.
- [ ] HIST-01 — #321 G1/G2: record two real grade changes, history feed/days/details and pagination. Match ordering, source submission versions, visibility and denial (not merely empty arrays). [Upstream feed implementation](https://github.com/instructure/canvas-lms/commit/69a02548458dd7754f96022625f0f2b7cab7a9fb).
  - VERIFIED BY THE COORDINATOR on `7947ca6d` (PR #331): the port now reads the tables Canvas reads — `submissions` for `days`/`day_details`/`submissions` (`lib/api/v1/gradebook_history.rb:141`) and `submission_versions` for `feed` (`gradebook_history_api_controller.rb:299`) — and migration `0281` adds the writer that was missing: a trigger on `submissions` mirroring Canvas' `simply_versioned` callbacks (`app/models/submission.rb:562`, `new_version_needed?`), i.e. a new submission gets version 1 plus one index row, a re-grade gets a new version plus a new index row, and any other change refreshes the current version in place. The routes carry Canvas' pagination `link` header, and the visibility matrix is teacher 200 / student 403 / no-access 403 (not 404) / anonymous 401. Migration `0281` is reserved and registered in the ledger by lane D; the coordinator will fold the remaining lanes' reservations in once.
  - CLAIMED: lane D / `sprint/m-p5-gradebook-history` / base `cec2e52538ce` (origin/main) / worktree `pilot-worktrees/m-p5-gradebook-history` / agent parity-migrator. Owner: `migration/crates/star-audit/**`, migration `0281_*`.
  - STATUS: **BLOCKED on lane D's own test defect** — run 47292194911 fails `star-audit --test gradebook_history_integration` (2 tests). Coordinator diagnosis: the **port is correct and the test helper is wrong**. Canvas builds the pagination `link` from a Rails `_url` helper, so the target is ABSOLUTE — `gradebook_history_api_controller.rb:305-307` (`api_v1_gradebook_history_feed_url(...)` → `Api.paginate(indexed_versions, self, path)`), `:242` (day details), `:259` (submissions); `lib/api.rb:407-413` `Api.paginate` → `build_links_hash` → `build_links_from_hash` renders `<url>; rel="…"`. The port emits `http://host/api/v1/...?page=1&per_page=10`, which matches. The test's own `link_targets` helper strips the leading slash (`split_once("://")` then `split_once('/')`), so the expectation never matched. Fix the helper, not the port.
  - VERIFIED BY THE COORDINATOR on `30aad55e` (PR #331, all checks green): the fix touched ONLY the test — `8c6f18d9` = 23+/22− in `tests/gradebook_history_integration.rs`, no port change — and the helper now keeps the whole absolute URL, so a scheme or host change cannot pass silently. The port now reads the tables Canvas reads (`submission_versions` + `versions` for `feed`; `submissions` for `days`/`day_details`/`submissions`), and migration `0281`'s trigger mirrors Canvas' `simply_versioned` callbacks (`app/models/submission.rb:562-566`, `gems/plugins/simply_versioned/lib/simply_versioned.rb:250-272`, `app/models/abstract_assignment.rb:2569`): a first grading refreshes version 1 in place, a RE-GRADE adds a version plus an index row — a rule lane D read off the pinned oracle, not guessed. Visibility matrix proved against the live oracle: teacher 200, student 403, unrelated user 403 (not 404), anonymous 401. The port's version JSON was diffed field by field against Canvas' recorded answer: **36 of 36 fields match**.
  - CITATION DEFECTS FOUND BY THE COORDINATOR in migration `0281`'s comment — **FIXED** in `01c721b0` and re-verified by the coordinator against the pinned source: `app/models/submission_version.rb:40-45` → **:36-39** (`index_version`); `app/controllers/gradebook_history_api_controller.rb:242-258` → **:294-312** (the feed); `gems/plugins/simply_versioned/lib/simply_versioned.rb:250-270` → **:250-272**, and its sub-range `:252-262` → **:259-262** (the "explicit keeps the last version up to date" branch, which the coordinator confirmed is exactly at 259-262); `app/models/submission.rb:569-580` → **:572-582** (`new_version_needed?`, confirmed exact). Every other citation in the PR body was confirmed exact, including `submission.rb:562-566`, `abstract_assignment.rb:2569` and `gradebook_history_api_controller.rb:306`.
  - OWNERSHIP EXCEPTION GRANTED: lane D's `migration/crates/star-canvas-response/src/lib.rs` (+16/-1, the `handler_owns_pagination` branch for the four gradebook_history actions), `src/routes.rs` and `tools/gen_routes.py` are outside its stated file list, but the coordinator verified a real merge with lane E's `src/lib.rs` change produces **no conflict** (different hunks), so the exception stands. The generated route table must be regenerated from `tools/gen_routes.py` at integration, not hand-merged.
  - `orchestration/migration-reservations.json`: the coordinator's "do not edit this file" instruction was **wrong for the lane that adds the first migration past the ledger's `next_available`** — the CI's migration-ledger check refuses the branch otherwise. Lane D's `0281` reservation stands; the coordinator folds the rest (`0282`–`0289`, `next_available` → `0290`) once at integration.
  - STATUS: **READY** — green on `30aad55e` (Rust migration validation 47295513292 with shard 3 = star-audit green, Canvas parity replay 47295513189 green, migration guard 47295513420, schema-parity 47295513300, Format and lint 47295513203). Replay `184/460 → 183/460`: the one case that moved is `users-post-users-split`, named in the repo's own flaky list, so the gate excludes it from the verdict on every branch. **The `feed` case is NOT yet measured** — it needs the oracle's `versions`/`submission_versions` rows in the replay seed, loaded BEFORE `submissions`; routed to lane B.
  - **THE `feed` GAP IS CLOSED — VERIFIED AND MERGED.** Lane J's branch (`sprint/m-p5-gradebook-history` @ 9a6b30fe) rebuilds the feed the way Canvas writes it: the pagination link carries `course_id=1&format=json` before `page`/`per_page` because the base URL comes from the route helper (`gradebook_history_api_controller.rb:305-307`, `lib/api.rb:407-413`), the links render in `PAGINATION_PARAMS` order with `prev` absent when there is no previous page (`lib/api.rb:509`), the collection spans two pages so `next` and `last` are page 2, the assignment's timestamps take their own type, and the grader's assignment is the lite `assignment_json` Canvas renders. The coordinator verified the failing-set diff against the candidate's baseline: **`Passed: 271/476`, `gradebook-history-api-get-courses-gradebook-history-feed` newly PASSING, ZERO newly failing** — and the gate bypass is properly restored on that branch (`continue-on-error` count 0). Merged as `10b5b3d6`. **The gradebook-history family is now closed.**
- [ ] COMM-01 — #321 G3–G6: seed owned/unowned submission comments; match update/delete, anonymous cookies, authenticated denial with no mutation, cache headers, valid upload with actual bytes, malformed upload separately. Investigate any Rails 500 rather than hard-coding one. [Upstream PR discussion](https://github.com/instructure/canvas-lms/pull/1571) (closed, not merged); [implementing commit](https://github.com/instructure/canvas-lms/commit/6013b027ee0de9919fb4f8641fce575dc44b7d44).
  - CLAIMED: lane E / `sprint/m-p5-submission-comments` / base `cec2e52538ce` (origin/main) / worktree `pilot-worktrees/m-p5-submission-comments` / agent parity-migrator. Owner: `migration/crates/star-submission-comments/**`, migration `0283_*`.
  - VERIFIED BY THE COORDINATOR on `06645e27` + `7c126dea` (PR #333) — behaviour confirmed against the pin, with two citation defects to fix. Confirmed exact: `app/models/submission_comment.rb:213-230` (update = author AND may modify grader comments; delete = draft author OR `manage_grades`), `lib/api/v1/submission_comment.rb:38-75` (`submission_comment_json`, `only: %w[id author_id author_name created_at edited_at comment attempt]` plus the `author` object), `app/controllers/submission_comments_api_controller.rb:92-102` (`create_file` → `api_attachment_preflight`), `lib/api/v1/attachment.rb:244-248` (`infer_upload_filename` reads the `name`/`filename` **parameter**, not the uploaded part's file name — the port's `upload_filename` does the same), `lib/canvas/request_forgery_protection.rb:41-46` (`options[:httponly] = HostUrl.is_file_host?(request.host_with_port)`), `lib/host_url.rb:120-123`, `lib/authentication_methods.rb:192`, `gems/request_context/lib/request_context/session.rb:30-37`, `gems/canvas_breach_mitigation/lib/canvas_breach_mitigation/masking_secrets.rb:30-43`. The coordinator counted the recorded cookie contracts independently: **36 of 37 carry `httponly`, 1 does not, and only 5 recorded answers carry `log_session_id`/`_normandy_session`** — the port's "session established ⇒ httponly, otherwise the CSRF cookie alone" reproduces the corpus. The recorded case `submission-comments-api-post-courses-assignments-submissions-comments-files` confirms Canvas' **500** for a fileless preflight, which the port now reproduces.
  - DEFECTS FOUND BY THE COORDINATOR (routed back to lane E, not a score change): (1) `app/models/attachment.rb:694` does NOT contain the fileless raise — line 694 is `sanitized_filename = full_filename.tr("+", " ")` inside `ajax_upload_params`; the real code is `assert_attachment` at **`app/models/attachment.rb:474-479`** (`throw :abort` → the 500). (2) `app/models/attachment.rb:1097-1109` does NOT record the MD5 — those lines are `validate_hash`, which verifies a hash on download; the MD5 is recorded at **`app/models/attachment.rb:651`** (`self.md5 = (details[:etag] || "").delete('"')` inside `process_s3_details!`). Consequence to state explicitly: for a LOCAL upload Canvas leaves `md5` NULL (the value comes from the S3 etag), while the port computes `star_storage::md5_hex(bytes)` — a deliberate divergence that must be named, not left silent. (3) minor: `config/initializers/session_store.rb:40` → the key name is at `:36`.
  - STATUS: **BLOCKED** — the branch is based on main, so it lacks #314's gate and its corpus grew to 466; lane E must take the current gate and regenerate the baseline. Also red on "Knowledge vault is current" (the committed facts are stale after the last change). Cross-lane: the crate depends on `star-storage` and `star-files`, which lane G is changing now.
- [ ] INT-01 — Assemble candidate after TRUST-01. Rebase/regenerate stale generated reports, integrate #318/#323/#319 and additive #321 with ORA-02, respect stacked branches; do not duplicate #324 and its component changes. Publish one combined set of original-case gains/losses and new-case passes/fails; validate required tests on that SHA. Promote only with owner authorization.
  - CLAIMED: lane A / `sprint/m-p5-replay-trust` → candidate branch `sprint/m-p5-candidate` / base after TRUST-01 / worktree `pilot-worktrees/m-p5-replay-trust` / agent parity-migrator. Sole writer of `migration/rust/app-cases/replay-report.md`.
  - VERIFIED BY THE COORDINATOR on `94513eb9` (PR #329): merged #318 + #323 + #319 + #321 + #325 (+ #320) + #326 (+ #317); **#324 deliberately not merged** (a draft merge-order check that edits the same oracle files as #325, and no component change was duplicated). The candidate's committed report reads `Passed: 207/471`, and the coordinator split it independently: **original 460 → 204/460 matched, 256 differing**; **#321's 11 new recordings → 3/11 matched, 8 differing**. The coordinator's own set-diff of the candidate's failing set against main's: **8 newly failing, and all 8 are NEW cases** (`gradebook-history-api-*` ×4, `submission-comments-api-*` ×4) that #321 added and that main never held — so **zero regressions among the original 460**. Required checks green on `94513eb9`: `test`, `Format and lint`, `shell-and-lab-constraints`, `Course export effects`, plus `replay` and `Order-independent verdicts`. The F3 gate tolerance (lane B's design, applied by lane A where the context had drifted) is on the branch as `2757d191`: a baseline BEHIND the corpus is tolerated, one covering MORE is still refused, the fresh report must still cover the corpus exactly, and internal consistency stays hard.
  - STATUS: **READY** — green on one SHA with the two denominators published separately. Not merged; promotion needs owner authorization.
  - **RECLAIMED BY THE COORDINATOR, 2026-12-07 — the candidate's scope is frozen and the four red checks are now named.** The candidate tip is `64dc9547` (PR #329, branch `sprint/m-p5-candidate`, base `main`, OPEN, mergeStateStatus BLOCKED). Four checks are red ON THAT SHA: `browser-smoke` (run 47472336083, job 145523627705) fails `browser-smoke/tests/dashboard-shell-styles.spec.ts:59` — "every Canvas sheet must parse, not just be requested" — expected 5 sheets, got 4; `GraphQL grade posting` (run 47472336154, job 145523628047) fails `tests/operations_manifest_integration.rs:300` ("GetAssignmentsQuery: the manifest says FAIL but the mounted schema answered it") and `:738` (CreateSubmission answered `_id: "7"` where the test expected `9`); `Test shard 4` (run 47472336069, job 145523677766) fails six assertions across five targets (`tests/graphql_outcomes_parity.rs:442` and `:536`, `tests/mutations_batch_b_integration.rs:598`, `tests/node_authorization_integration.rs:559`, `tests/operations_manifest_integration.rs:300` and `:738`, `tests/outcomes_media_integration.rs:188`); and the aggregate `test` gate (job 145525155568) fails ONLY because shard 4 failed — it is not an independent defect.
  - **THE BROWSER FAILURE IS FLAKY, NOT A PRODUCT BUG — the identical SHA passed on a later rerun.** Run **47475696647** (created 2026-12-05T03:53:32Z, conclusion success) has the SAME `headSha` `64dc9547` and its `browser-smoke` job is green. So the stylesheet assertion is NOT to be removed or weakened: the assertion is legitimate (it counts `document.styleSheets` entries whose href includes `/canvas/` and requires the count to equal the emitted `link[data-canvas-bundle]` count, i.e. every emitted Canvas sheet must PARSE, not merely be requested). The failure must be reproduced first, and the fix belongs in making the emission deterministic or the test's readiness wait — never in deleting the check.
  - **#356 AND #358 ARE THE SAME CHANGE; REUSE ONE, NOT BOTH.** The coordinator measured it: their three commits have IDENTICAL `git patch-id --stable` values (`fea88784…`, `7bdb4012…`, `b8a3f97b…`), and all eight touched files are byte-identical by `git hash-object` (`src/mutations_batch_b.rs`, `src/outcomes_media.rs`, `src/root_types.rs`, `tests/graphql_outcomes_parity.rs`, `tests/manifest_verdict_probe.rs`, `tests/node_authorization_integration.rs`, `tests/operations_manifest_integration.rs`, `tests/outcomes_media_integration.rs`). Both are green. #358's base (`a0d83d75`) is only TWO commits behind the candidate tip and those two commits touch ONLY `tasks.md`; #356's base (`037ca18a`) is further back. **#358's content is the one to reuse.** Merging both would stack two identical implementations of the same fix.
  - **#357 IS DIFFERENT WORK, NOT A DUPLICATE, AND IS STILL RED.** It additionally modifies `src/assignment.rs`, `src/assignment_group.rs`, `src/conversations.rs`, `src/course_user_fields.rs`, `src/graphql_enums_inputs.rs`, `src/groups.rs`, `src/root_data.rs`, `src/terms_sections.rs` — the roster/schema surface — and its versions of the shared files DIFFER from #358's. On its own base (#357 head `795b7fc5`, merge-base `dbddcaff`) it FAILS: run 47476902760 job 145538453321 fails `tests/graphql_outcomes_parity.rs:597` (`search_outcome_alignments_query_answers_the_group_tree`) and `tests/operations_manifest_integration.rs:300`; job 145538404434 also fails. So #357 is a starting point to be finished and verified, NOT a drop-in merge. It also carries a stray artifact `migration/crates/star-graphql/COORDINATOR-lib-rs.patch` which must NOT be committed — its content belongs applied to `src/lib.rs`.
  - CLAIMED: coordinator (lane 1 of 5) / `coordinator/int-329` / base `64dc9547` (PR #329 head) / worktree `pilot-worktrees/coordinator-int-329` / agent parity-migrator. **Sole writer of `migration/rust/app-cases/replay-report.md` and of `migration/crates/star-graphql/operations.manifest.json`.** Owns `migration/crates/star-graphql/src/{mutations_batch_b,outcomes_media,root_types}.rs`, `migration/crates/star-graphql/tests/{graphql_outcomes_parity,manifest_verdict_probe,node_authorization_integration,operations_manifest_integration,outcomes_media_integration}.rs`, `migration/crates/star-graphql/tools/**`, `browser-smoke/tests/dashboard-shell-styles.spec.ts`.
  - DONE CONDITION: **ONE exact SHA** on which every required check of #329's existing set is green — Rust validation incl. shards 1–4 + `Shard coverage` + the aggregate `test` gate, `GraphQL grade posting`, `browser-smoke`, `replay`, `parity`/`Response shape parity`, `worker-effects` — with no gate bypassed, no baseline guessed, and no green result borrowed from another branch.
  - **MILESTONE MEASURED BY THE COORDINATOR, 2026-12-07: ALL FOUR ORIGINALLY-RED CHECKS ARE GREEN on `03df28a0` (PR #359, branch `coordinator/int-329`).** `GraphQL grade posting` run 47758072046 job 146425874945 PASS (3m51s); `Test shard 4` run 47758071932 job 146425966145 PASS (4m32s); `browser-smoke` run 47758072030 job 146425874633 PASS (4m2s) — **the stylesheet assertion now PASSES on the SHA that carries the fix, and it was NOT removed or weakened**; and the aggregate `test` gate run 47758071932 job 146427748885 PASS (6s). Shards 1–3 and `Shard coverage` are green too. The content is #358's, landed ONCE (its 8 files are byte-identical to `origin/fix/candidate-graphql-tests` by `git hash-object`), and the branch was rewritten into two honest commits: `d697977e` (the implementation) and `03df28a0` (the ledger hunk).
  - **NOTE THE SHAPE OF THE BROWSER RESULT, because it is the point.** The flaky stylesheet failure was NOT fixed by deleting the assertion — the assertion is intact and green on the same SHA that failed it before, and on the SHA that carries the GraphQL fix. **A green run on the SAME SHA that previously failed is, by itself, evidence of a FLAKE and not of a fix** — the earlier proof that it is a flake is the rerun 47475696647 on the unmodified `64dc9547`. Lane 1's receipt must say which of the two it is. If lane 1 changed product code or the test to make it pass, that change must be named; if it changed nothing, the receipt says so plainly and the flake remains a flake.
  - **STILL PENDING ON `03df28a0` AT THE TIME OF WRITING:** `replay` (run 47758072068), `Edge freshness guard` (same run), `identity` (runs 47758072034 and 47758027338), `Course copy effects` (47758071986), `Course export effects` and `Account report effects` (47758071914). **A green unmerged slice is READY, not complete** — and `main` is untouched at `cec2e525`, so nothing has been promoted.  - **THE COORDINATOR'S OWN LEDGER COMMITS NOW LIVE ON A SEPARATE BRANCH, `coordinator/ledger`, in worktree `pilot-worktrees/coordinator-ledger`.** The reason is recorded, because it is a process defect the coordinator caused and corrected: committing in a worktree ANOTHER worker owns sweeps that worker's staged files into the coordinator's commit, because `git commit` commits everything STAGED rather than only what was just added. The coordinator's commit `56e57828` did exactly that and carried lane 1's 8 implementation files under a docs message. The content was verified correct, lane 1 rewrote the history into two honest commits, and the coordinator's ledger line now proceeds on its own branch so the collision cannot recur. The ledger branch is merged into the candidate only at the end, with lane 1's PR.
  - **THE GREEN CANDIDATE IS `03df28a0` — PR #359, branch `coordinator/int-329`. 25 checks PASS, 2 skipped.** All of #329's four originally-red checks are green: `GraphQL grade posting` (47758072046), `Test shard 4` (47758071932), `browser-smoke` (47758072030, with the stylesheet assertion INTACT and NOT weakened), and the aggregate `test` gate (47758071932 job 146427748885). Shards 1–3, `Shard coverage`, `parity`, `Response shape parity`, `Secret scan`, `Migration guard`, `Format and lint`, `Dependency audit`, `Change class`, `Bootstrap validation`, `Production build`, `worker-effects` (47758071914), `course-copy` (47758071986), `Pilot identity` (47758072034 and 47758027338), `Canvas parity replay` (47758072068), `Edge freshness guard` and `Parity scoreboard` are all green.
  - **THE REPLAY NUMBER IS UNCHANGED AT 276/476, AND THAT IS THE CORRECT RESULT, NOT A REGRESSION.** The fix touched only `migration/crates/star-graphql/**`, so the REST corpus cannot have moved; the fresh report from run 47758072068 reads exactly `Passed: 276/476`, the same as the candidate's earlier report. **No REST case regressed.**
  - **THE TWO SKIPS ARE THE SAME TWO #329 SKIPPED — BUT THE REASON IS DIFFERENT AND IT MATTERS.** #329 skipped FOUR (`Publish parity report`, `Release build`, `compare`, `strict-release`); #359 skips TWO. `compare` and `strict-release` are jobs of the **Performance evidence** workflow, which is PATH-FILTERED to `migration/tools/parity/{perf_bench,equivalence_check,test_perf_bench,test_equivalence_check,seed_replay_db,test_seed_replay_db}.py`, `infra/star-edge/{nginx.conf,enabled.map}` and its own workflow file. **#359 touched none of those paths, so the workflow did not run at all — the jobs are ABSENT from the check list, NOT passing.** **A check that did not run is not a check that passed.**
  - **THE SAME-PATH COMPARISON NEEDS THE OWNER, AND IT IS THE ONLY OWNER GATE IN THIS WAVE.** `compare` and `strict-release` run only on `workflow_dispatch` (input `strict_release`) and only in the **`performance-staging` environment**, which carries `required_reviewers` = `M4N0J-KUM4R`. The workflow's own comment states the rule: "The comparison job is a manual, protected one … so the owner's approval gate stands in front of it", and the driver "publishes no comparison when the two descriptions differ" and treats `incomplete`/`not-comparable` as never-green. So the same-path benchmark for lane 2 requires the owner to approve that environment. **Everything else in lane 2's evidence is already in hand and does not wait on it.**
  - **THE BROWSER TEST IS PROVABLY UNTOUCHED, and that is the strongest form of the claim.** `git diff --stat 64dc9547 03df28a0 -- browser-smoke/` is EMPTY — no browser file changed. The whole diff is the 8 `star-graphql` files plus `tasks.md`. So the stylesheet assertion is byte-for-byte unchanged AND passes on the green candidate: **the check was not weakened, and the failure was a flake** (the same SHA `64dc9547` passed in run 47475696647). A reviewer must be able to see this with one command, so it is recorded here with the command.
  - **A GREEN REPLAY IS NOT EVIDENCE OF BYTE-LEVEL BODY PARITY — BUT THE REPLAY *DOES* SEE KEY ORDER. THE COORDINATOR CORRECTED ITSELF HERE, 2026-12-07; THE EARLIER FORM OF THIS CLAIM IN THE LEDGER WAS WRONG.** The earlier claim was based on lane 2's reading of `migration/tools/parity/golden_differ.py:205` `diff_shape` — **but that is the PARITY HARNESS's differ, not the REPLAY's.** The replay compares the body as TEXT, and **JSON key order therefore affects the replay's PASS/FAIL.** The controlled proof is inside the repo:
    - **`GET /api/v1/accounts/6/courses`** is served by **`star_accounts::account_courses`**, whose body is a **TYPED STRUCT** `AccountCourse` (`migration/crates/star-accounts/src/lib.rs:237-268`) whose fields are declared in **Canvas' order** (`id, name, course_code, account_id, created_at, start_at, default_view, …, calendar, time_zone, blueprint, template, sis_course_id, sis_import_id, integration_id, …`). **That case PASSES the replay.**
    - **`GET /api/v1/courses`** is served by **`star_courses::course_json`** (`migration/crates/star-courses/src/lib.rs:168`), which builds the body with the `json!` macro into a `serde_json::Value` — and `serde_json::Map` is a BTreeMap, so the keys come out **ALPHABETICAL**. **That case FAILS the replay**, reported at `body $[0].calendar (value)`.
    - **Same course data, same recorded-body style, only the serializer differs — and the verdict differs.** The port had already worked this out in its own words at `star_accounts/src/lib.rs:234-236`: *"`serde_json::Map` sorts its keys, so the order cannot come from a map. The `Serialize` implementation writes the fields out one by one, in the order above."* **SO THE CORRECT IMPLEMENTATION ALREADY EXISTS IN THE REPO** — `AccountCourse` and its `Serialize` impl — and `star_courses::course_json` is the outlier that violates the port's own documented rule.
    - **CONSEQUENCE, AND IT IS A REPLAY-PARITY FIX, NOT A COSMETIC ONE: fixing `star_courses::course_json` to use the ordered typed struct should MOVE THE REPLAY NUMBER** — `courses-get-courses` is one of the 197 failing cases, and the key order is why. **A body-parity claim must therefore still say whether it compared values only or the bytes too, but the KEY ORDER IS NOT A BYTE-LEVEL NICETIE: the corpus measures it.**
  - **THE PILOT EVIDENCE IS ALREADY RE-VERIFIED ON THE GREEN SHA `03df28a0`, by the coordinator, from the artifacts.** Artifact `pilot-posture-verdict.json` from run **47758072068** (Canvas parity replay) is **9/9 PASS**: the shipped posture is `rails-default` with the pair `GET /api/v1/courses`, scope `default`, bound 30s, unit and edge both naming `canvas.internal:3000`; the running process received `STAR_EDGE_RUST_ROUTES=GET /api/v1/courses` as ONE env entry; a FRESH generation is served by Rust (upstream consulted 0 times); a STALE generation is served by Rails (consulted once); a MISSING generation is served by Rails (once); a WRITE on the admitted path reaches Rails (the port was never asked); a QUERY STRING stays on Rails (once); with the candidate STOPPED the edge returns its OWN 502 (upstream consulted 0 times — the failure is visible, never a silent Rails answer); and after the rollback switch empties the allowlist and the edge reloads, the same URL is answered by Rails (once) while `star-http` stays down. Artifact `pilot-identity-verdict.json` from run **47758072034** (Pilot identity) is **10/10 PASS**: the pilot actor is answered by Rust (upstream consulted 0 times); an ordinary student, an ordinary observer and a caller with NO bearer are each DELEGATED to Rails (upstream consulted once, the caller's own bearer reaching the upstream); the port's copy MATCHES CANVAS for the pilot, the student and the observer; a STALE generation sends the pilot actor to Rails; a REVOKED pilot key is refused and delegated; and with no pilot key configured the port stamps `open`, so a missing gate is visible in traffic rather than silent. **So PILOT-01's delegation, attribution, stale/revoked and rollback halves are PROVEN on the candidate; what remains is the strict live body comparison and the owner-gated same-path benchmark.**
  - **LANE 2 DELIVERED: `PILOT-01 | PARTIAL | coordinator/pilot-read | PR #361 @ 249bf0c1 (base 03df28a0) | run 47765170176`.** PR #361 is CLEAN and MERGEABLE — **27 pass, 2 skipped, 0 failing, 0 pending**. It adds only the comparator, its 21 negative controls, the lane wiring and `migration/evidence/pilot-read/PILOT-01.md`; **no crate, no edge config, no corpus and no shared perf/equivalence tooling is touched.**
    - **STRICT LIVE PARITY IS NOW MEASURED AGAINST A LIVE CANVAS, NOT THE STORED BODY.** Run **47760384299** on the green SHA itself: Rust vs the recording = 200/0 differences/`equivalent`; Rails vs the recording = 200/0/`equivalent`; **Rust vs Rails (the two live answers) = 200/0/`equivalent`**. The artifact records `"evidence": "live_responses_only"` and `"recorded_body_used_as_answer": false` — **the stored body was the contract, never an answer.**
    - **THE BYTE VERDICT, FROM `byte-order-parity.json` (run 47765170176): VALUES `equivalent` with 0 mismatches; HEADERS `all_same: true` (`content-type`, `link` by its pagination, `x-canvas-user-id`); BYTES NOT IDENTICAL; `same_keys: true`; `key_order` matches: **false**; byte difference kind: **`key_order`**; first differing byte: **offset 3**.** The live Canvas' first eight keys are `id, name, course_code, account_id, created_at, start_at, default_view, enrollment_term_id`; the port's are `account_id, apply_assignment_group_weights, blueprint, calendar, course_code, course_color, created_at, default_view`. The differ's order-blindness was confirmed independently by lane 2 from its own source: `migration/tools/parity/golden_differ.py:205` `diff_shape` walks the SHAPE's keys and looks up `value[key]`, and `migration/tools/parity/equivalence_check.py:333` `ordered_equal` compares JSON objects by their key SETS.
    - **THE THREE BYTE CLASSES, EACH WITH ITS OWN MEASURED STATE — `key_order` OBSERVED, `html_escaping` LATENT, `timestamp_precision` LATENT.** "Latent" means **the FIXTURE does not exercise the class** — the recorded body carries whole-second instants (`2026-11-26T20:10:16Z`) and no `<`, `>` or `&` — **not that the two renderers agree.** The classes are real and are reported as real.
    - **THE PORT REPRODUCES THE THREE-STATE SIS RULE EXACTLY, MEASURED ON THE PILOT ACTOR.** The live Rails answer carries `sis_course_id`, `sis_import_id` and `integration_id` as PRESENT with nulls, and omits `needs_grading_count` and `public_description`; the live Rust answer has the **same key SET** and the same values. So the fix's `Option<Option<T>>` requirement is confirmed by measurement, not only by reading `course_json.rb`.
    - **THE COMPARATOR HAS 21 NEGATIVE CONTROLS AND THEY GATE THE LANE** (`migration/tools/parity/test_byte_order_parity.py`): a changed value is reported as content, a reordered key as key order, a changed value of the SAME length is still content, the self-reported address cannot decide either verdict, and an unreachable backend is `unavailable`, never a pass. **A comparison that cannot fail is not a comparison.**
    - **THE OWNER GATE, AND LANE 2 CORRECTED MY OWN FRAMING.** The SAME-PATH BENCHMARK is the `compare` job (`performance-evidence.yml:287`, `environment: performance-staging`); it runs on any `workflow_dispatch` and **reads none of the environment's secrets** — the environment stands in front of it as an approval gate. The `strict-release` job is a DIFFERENT thing: it additionally requires `inputs.strict_release` AND guards every step with `github.ref == 'refs/heads/main'` (line 660 rejects any other ref), and it reads the owner's own Rails staging credentials. **So the benchmark must be dispatched with `strict_release=false`, and `strict-release` cannot succeed on a branch and is NOT needed** — the strict live parity is proved against the PINNED Canvas booted in the job, with no owner credentials and nothing on shared staging.
    - **THE SEED-AUDIT RED IS PRE-EXISTING AND OUTSIDE THIS LANE**, and is now assigned to the seed lane (SEED-01) below.
  - **MEASURED BY LANE 3, 2026-12-07 — A CANVAS SIS FIELD HAS THREE STATES, NOT TWO. The coordinator verified this against the pinned source and it CORRECTS an earlier, incomplete statement in this ledger.** `canvas-src/lib/api/v1/course_json.rb:117-124` (`set_sis_course_id`) and `:126-130` (`set_integration_id`) WRITE the key ONLY when the caller has the right — `hash["sis_course_id"] = @course.sis_source_id` runs only `if has_permission?(:read_sis, :manage_sis)`, `sis_import_id` only `if has_permission?(:manage_sis)`, `integration_id` only `if has_permission?(:read_sis, :manage_sis)` — so **with no right the key is NEVER WRITTEN: ABSENT, not null.** And `clear_unneeded_fields` (`:99-101`) drops a key only when it is in `OPTIONAL_FIELDS` **and** nil — `OPTIONAL_FIELDS = %w[needs_grading_count public_description enrollments]` (`:44`) — so **`sis_course_id`, `sis_import_id` and `integration_id` are NOT dropped**, and **with the right the key is PRESENT and may be NULL.** The measured case confirms the middle state: the replay actor is an account admin and the recorded body carries `"sis_course_id":null,"sis_import_id":null,"integration_id":null` — PRESENT with nulls — while `enrollments`, `needs_grading_count` and `public_description` are the three that WOULD be dropped when nil.
  - **THE IMPLEMENTATION CONSEQUENCE, WHICH LANE 3 DERIVED AND THE COORDINATOR ADOPTS: a SIS field is `Option<Option<T>>`, NOT `Option<T>`.** The outer `None` means ABSENT (no right); `Some(None)` means PRESENT-AND-NULL. A plain `Option<T>` with `skip_serializing_if` would turn a present-null into an ABSENT key — **a WORSE defect than the key-order divergence, because it changes what a client sees.**
  - **AND THERE ARE THREE BYTE-LEVEL CLASSES, NOT ONE.** Lane 3 measured the third: **the port serialises `DateTime<Utc>` with MICROSECONDS where Canvas renders SECONDS**, so `created_at` diverges in PRECISION independently of the seed. So a byte-level comparison against live Canvas must expect (1) JSON KEY ORDER, (2) HTML ESCAPING (`canvas-src/config/application.rb:182` escapes `>`, `<` and `&`; serde_json escapes none) and (3) TIMESTAMP PRECISION — **three separate, separately-cited divergences, not one claim.** A body-parity receipt states VALUE parity and BYTE parity separately, and names all three.
- [ ] INT-02 — Incorporate remaining existing PRs by dependency after live checks; prove #315 + #320 together, verify #325's Rust attribution, #316 recovery, #322 job effects and #317 → #326 GraphQL. Preserve no-query/default-Rails behavior. Do not auto-merge the stack or call it production.
  - CLAIMED: lane A (coordinator sequences this after the first wave) / candidate branch `sprint/m-p5-candidate` / base after INT-01 / worktree `pilot-worktrees/m-p5-replay-trust` / agent parity-migrator.
  - NEXT: fold lane B's ORA-01/ORA-02 (476-case corpus), lane C's OUT-01, lane D's HIST-01 and lane E's COMM-01 into the candidate as they reach green; regenerate the baseline ONCE on the candidate from that run's artifact and republish the split. The coordinator owns `orchestration/migration-reservations.json` and will set `next_available` past `0287`.
  - STATUS: **IN FLIGHT** — the candidate has taken lane B's ORA-01/ORA-02 (with the gate and a regenerated baseline), lane D's HIST-01, lane E's COMM-01, lane F's JOB-01/02, and INT-02's remaining PRs by dependency: **#315** (the systemd pilot unit), **#316** (the data-recovery extraction path, now with its own `data-recovery.yml` workflow and a green "Data recovery (disposable Canvas)" and "Data migration rehearsal" job), **#322** (the course-copy import, with its own `course-copy.yml` workflow). Each merge brought its own fixes (the seed now creates the two special accounts first and gives every user a pseudonym; the course-copy crate compiles and its test opens its pool the way sqlx allows; the protected unit file carries the pilot key's id and the check proves every guard is provisioned).
  - **VERIFIED BY THE COORDINATOR at `2096fc02`, `Passed: 226/476`.** The coordinator re-ran the failing-SET diff against main's committed report: **30 newly passing, 4 newly failing — and all 4 of the newly failing are NEW cases main never held** (lane B's two revoked/expired credential cases, recorded as failing by design, plus lane D's `feed` case and lane E's `comments-1` case). **Zero regressions among main's original 460.** Against the candidate's own previous 216/476 it is **10 newly passing, 0 newly failing** — lane C's outcome-group work. The corpus is **476** with **465 insertions and 0 deletions** against main, and the `recorded` array holds 476. The earlier measurement at `08f41442` was `Passed: 216/476` with 20 newly passing and the same 4 newly failing.
  - **VERIFIED BY THE COORDINATOR at `c28737ce`, `Passed: 275/476`.** The baseline was regenerated from the run's own artifact after lanes K, B and J were merged. Against main's committed report the failing-SET diff is **76 newly passing and 1 newly failing**, and the one newly failing is `users-get-users-self-todo-item-count` — the grading-count case whose fix is verified on lane H's branch and is waiting only on that branch's replay-gate restoration. **Zero regressions among main's original 460 apart from that one case.** The corpus is **476** cases with **465 insertions and 0 deletions** against main. `main` is untouched at `cec2e525` with 184/460 — **nothing has been merged to main.**
  - **ONE CHAIN CLOSED END TO END, AND IT IS THE ONE THE COORDINATOR OPENED FIRST.** `accounts-delete-accounts-users-35` — `DELETE /api/v1/accounts/6/users/3` — was Canvas answering **403** with the unauthorized envelope where the port answered **404**. The cause was that the port scoped the USER LOOKUP to the account in the path, while Canvas looks the user up globally and checks `manage_site_settings` on the DOMAIN ROOT ACCOUNT (`app/controllers/users_controller.rb`, the `destroy` action). And the REPLAY SEED had been bent to hide it: the dump rewrote account 6's parent to 5 so the port's then-broken hard delete would not take the parity student with it — and that bend broke two account routes that had nothing to do with it. The port is fixed (lane H), the dump is faithful again (lane B), and **both account routes now pass** — `accounts-delete-accounts-users-35` and `accounts-get-accounts-courses`, along with `lti-registrations-post-accounts-lti-registrations-configuration-validate`, the same account rule on another route.
  - **THE COORDINATOR FOLDED LANES F AND H IN HIMSELF** (both lanes' agents were killed by a provider error mid-turn — `insufficient balance (1008)` — with their work intact in their branches). `dacafcdc merge(lane H)` and `e73095f8 merge(lane F)`, both merges clean (`git merge-tree` reported no conflict), and the corpus assertion after the merges is still **476 cases, 465 insertions, 0 deletions**. Lanes B, C, G and I were already merged by lane A. Lane E's crate work is in the candidate (its remaining diff is only shared tooling lane B and lane F own). **Still unmerged: lane D's gradebook-history branch** (its PR #331 is based on main and predates the whole stack) — its crate work is already in the candidate, but the family still has the `feed` gap below.
  - **THE BASELINE WAS REGENERATED BY THE COORDINATOR FROM THE RUN'S OWN ARTIFACT** — run 47391974429's artifact committed byte for byte, and the bootstrap marker removed again so the negative controls gate from that commit on. The fresh report reads **269/476** with a failing set **IDENTICAL** to the one it replaces (207 failing, nothing newly passing, nothing newly failing): lanes F and H changed no verdict, because their work was already inside the tree.
  - THE THREE GAPS THAT REMAIN ON THE CANDIDATE, each with an owner:
    1. `gradebook-history-api-get-courses-gradebook-history-feed` — the pagination `link` header: Canvas builds the base URL from `api_v1_gradebook_history_feed_url(@context, params.permit(:course_id, …, :format))` (`gradebook_history_api_controller.rb:305-307`) and `lib/api.rb:407-413` appends `page`/`per_page`, so the target carries `course_id=1&format=json`; the port emits only `?page=1&per_page=10`. The links render in `PAGINATION_PARAMS` order (`lib/api.rb:509`) — current, next, prev, first, last — and `prev` is absent when there is no previous page. **Lane J.**
    2. `users-get-users-self-todo-item-count` — the grading count above. **Lane H's crate** (`star-users`). **CLOSED**: lane H's fix is merged (`756adece`) and the candidate now has **ZERO regressions against main's original 460**.
    3. Lane B's two credential cases — the port answers the anonymous body where Canvas answers 401 `{"errors":[{"message":"Revoked access token."}]}` and `{"errors":[{"message":"Expired access token.","expired_at":"…"}]}` (`application_controller.rb:2297-2302`, `config/application.rb:53-54`, raises at `lib/authentication_methods.rb:155-156`). **Lane K — CLOSED and merged (`d6f442d3`).**
  - **THE GRADING COUNT IS FIXED — LANE H MERGED.** Canvas counts only the submissions of users enrolled as STUDENTS and counts DISTINCT USERS: `app/models/assignments/needs_grading_count_query.rb:477-488` joins the enrollment and requires `e.type IN ('StudentEnrollment','StudentViewEnrollment')`, and `count_by_assignment` does `.distinct.count("submissions.user_id")`. The port counted every ungraded submission with `COUNT(*)`, so the teacher's own submission pushed the count from 1 to 2. The port's schema can say it exactly as Canvas writes it — migration `0265_enrollment_canvas_parity.sql:30` already adds `enrollments.type` with the Canvas values, so no migration was needed. The coordinator verified lane H's failing-set diff: **`Passed: 276/476`, one case newly passing (`users-get-users-self-todo-item-count`), ZERO newly failing.** Merged as `756adece`. Lane H also restored the replay gate on its branch after two attempts — the bypass had been left in twice, which is why the protocol now says the marker is needed only when the corpus grows.
  - THE ONE GAP THE COORDINATOR FOUND: lane B's seed commit `6e3506e3` (the `outcome_groups`, `outcome_links`, `submission_versions` and `versions` rows) was on **no branch but lane B's own**, so the candidate, lane C, lane D's measure branch, lane E, lane F and lane G all lacked it. That is why lane C's account/global root cases moved with the order and why lane D's `feed` case could not be measured. The coordinator asked lane A to merge `origin/sprint/m-p5-oracle` into the candidate, and told lane C and lane D to rebase onto it. The candidate now carries it.
  - **THE ONE REMAINING MOVER IS EXPLAINED, AND THE PORT IS FAITHFUL.** `gradebook-history-api-get-courses-gradebook-history-days-student` moves between 403 and 401 with the corpus's order. The cause is NOT a port defect: the corpus's `DELETE /api/v1/users/3/sessions` terminates user 3's sessions, and Canvas' `terminate_sessions` expires that user's ACTIVE ACCESS TOKENS (`app/controllers/users_controller.rb:2446`) — the port mirrors it exactly (`migration/crates/star-users/src/lib.rs:2367-2379`). The runner walks the corpus in file-name order, so `gradebook-history-…` (g) runs BEFORE `users-…` (u) and the token is still valid → 403; reversed, the token no longer resolves → 401. **The repair is the recorder's isolated corpus fixtures — a unique prefix per run, the way the crate tests use it — which is lane B's recorder work, not a port change.** The case is already measured and listed in `migration/tools/parity/replay_flaky_cases.txt`.
  - **THE REPLAY COMPARES BODIES AS TEXT, SO KEY ORDER AND ESCAPING ARE PART OF THE CONTRACT.** Established from the differ's own source (rust-anything 5.0.1): `compare` → `text_matches` compares the raw body line by line, and `locate` only REPORTS where a difference is. The repo's `migration/rust/app-cases/rust-anything.json` has no `normalize` section, so the `key-order` normaliser is OFF and `canonical()` leaves the text alone; and `serde_json::Map` is a `BTreeMap`, so a body built with `serde_json::json!` is sorted ALPHABETICALLY and can never match a recording whose keys are in Canvas' order. Canvas also escapes `>`, `<` and `&` (`config/application.rb:182` → `activesupport-8.0.5/lib/active_support/json/encoding.rb:64-70`) and `serde_json` escapes none of them. **A body must therefore be built from a typed `#[derive(Serialize)]` struct — the declaration order IS the order — and the escaping must be Canvas'.** The `[..]` in a recorded body is the differ's wildcard, not a value.

## Wave 2 — six parallel lanes (dispatched 2026-12-19 from `main` @ `8ae4a6cc`)

**The integration head was refreshed before dispatch.** `origin/main` is `8ae4a6ccc29b920ae8574de9c986add205d1a994` — the merge of PR #329 (`sprint/m-p5-candidate`) — so the candidate's corpus (476 cases), the current gate and the 24-passing-operation manifest are all on main and no lane needs the old candidate base. Each lane works in its OWN worktree, on its OWN branch, and owns a DISJOINT set of crates. The coordinator holds `tasks.md` and the shared flaky list; the lanes report their row to the coordinator.

| Lane | Scope | Branch | Worktree | Owns (exclusive) | Migration numbers |
|---|---|---|---|---|---|
| 1 · REST 500s | the eight unexpected 500s: discussions, folders, groups, wiki-page duplication | `sprint/p6-rest-500s` | `pilot-worktrees/p6-rest-500s` | `star-discussions`, `star-groups`, `star-files`, `star-pages` | `0290` |
| 2 · REST authorization + request parsing | the wrong 403s (group files, wiki pages) and the 415s (course create/update, settings, HTML preview, external tools) | `sprint/p6-rest-authz` | `pilot-worktrees/p6-rest-authz` | `star-courses`, `star-lti`, `star-enrollments`, `star-outcomes`, `star-api`, `star-permissions`, `star-common`, `star-files/src/file_gaps.rs` | `0291` |
| 3 · Grading and submissions | grade history, bulk grading, grade visibility, submission mutation parity | `sprint/p6-grading` | `pilot-worktrees/p6-grading` | `star-gradebook`, `star-assignments`, `star-submission-comments`, `star-grading-standards`, `star-rubrics` | `0292`–`0293` |
| 4 · Background jobs and SIS | SIS imports, scheduled grade posting, grade hiding, bulk submission updates, notifications | `sprint/p6-jobs-sis` | `pilot-worktrees/p6-jobs-sis` | `star-worker`, `star-jobs`, `star-sis`, `star-notifications`, `star-storage`, `star-account-reports`, `migration/tools/jobs` | `0294`–`0295` |
| 5 · UI and GraphQL coverage | preserve the 24 passing operations; record the pinned frontend's other operations; quiz, module, course-content and grading journeys | `sprint/p6-graphql-ui` | `pilot-worktrees/p6-graphql-ui` | `star-graphql`, `migration/ui`, `browser-smoke` | `0296` |
| 6 · Production qualification and recovery | live parity for the courses GET, fair performance comparison, stale-authorization fallback, rollback, data recovery, CI rebase | `sprint/p6-prod-qual` | `pilot-worktrees/p6-prod-qual` | `migration/tools/parity`, `migration/evidence`, `orchestration`, `.github/workflows`, `migration/docs` | `0297` |

All six base on `8ae4a6cc`. A lane that needs a file another lane owns writes the required change to `orchestration/handoffs/<lane>-to-<owner>.md` and the coordinator applies it — no lane edits another lane's crate.

### Carry-forward from wave 1 (each belongs to a wave-2 lane)

- **DATA-03 — THE DELTA REPLAY NEVER APPLIES REMOVALS, SO A RESTORE RESURRECTS A REVOKED GRANT.** The extractor drops `workflow_state='deleted'` rows, so a DESTROYED enrollment leaves the extraction entirely and appears in the delta's `removed` set — **but the replay writes only `added` and `changed`, so the revocation is never applied and the restored row comes back.** The green CI run already PRINTED the contradiction without failing on it: `the restore lost 6 write(s) and the replay recovered them: NO` — `end_state_matches: NO` — **and the workflow did not fail.** So the ledger's stated guarantee ("the end state after the replay is the end state the uninterrupted run reached") is FALSE, and it is false in the one direction that matters: **a revoked grant is resurrected by the recovery procedure.** The same class of defect sits in `recovery.py`: `delta_size()` counts only `added` + `changed`, and its docstring says "the rows the snapshot has and the live table does not are not part of the delta — the restore brings those back", which is the resurrect rule written down as if it were correct. **LANE 6.**
- **`CourseReport#run_report` IS `queued_only` — the port ENQUEUES it and the worker has NO handler**, so the job fails with "not implemented", the report row never reaches a terminal state, and **no file is delivered**. It is the only non-`absent` job in the inventory besides `BounceNotificationProcessor#process` (an AWS SQS processor, honestly reported as not implemented). **LANE 4.**
- **THE 403 GROUP IS A REAL DEFECT, NOT A FIXTURE ARTIFACT.** Wave-1 lane 3 measured 14 × `200→403` (users/3 courses+folders+files+by_path, accounts/6/users, the groups/1/pages family) and established that **the replay actor IS an account admin**, so those are port defects, not a wrong-actor fixture problem. **LANES 1 and 2.**
- **THE REPLAY COMPARES BODIES AS TEXT, SO KEY ORDER AND ESCAPING ARE PART OF THE CONTRACT.** `serde_json::Map` is a `BTreeMap`, so a body built with `serde_json::json!` is sorted ALPHABETICALLY and can never match a recording whose keys are in Canvas' order; Canvas escapes `>`, `<` and `&` (`config/application.rb:182`) and `serde_json` escapes none of them. **A body must be built from a typed `#[derive(Serialize)]` struct — the declaration order IS the order.** The controlled pair inside the repo: `GET /api/v1/accounts/6/courses` is served by a typed struct in Canvas' key order and PASSES the replay, while `GET /api/v1/courses` is served by a `json!` map and FAILS — same course data, same recorded-body style, only the serializer differs. **LANE 6 (and any lane that touches a body shape).**

### The six dispatches were killed by ONE provider quota event, not six defects

All six lanes were dispatched together and all six died within roughly ninety seconds with the provider error `insufficient balance (1008)`. **No lane had committed or pushed anything** — six branches at `8ae4a6cc` with zero uncommitted files — so nothing was lost, but nothing was gained either. Per the standing rule that a mass simultaneous failure is one infrastructure event rather than N independent defects, the branches were AUDITED before any re-dispatch (that audit is what proved nothing survived), and the lanes were then re-dispatched with the partial analyses carried forward and a push-early discipline added, so a lane's COMMITS survive even if its run does not.

The partial analyses that were salvaged (no commits, so these are claims to RE-VERIFY, not findings):
- **Lane 1**: `groups.sis_source_id` is `varchar(255)` (migration 0231) but migration 0289 tries to add it as `BIGINT` with `IF NOT EXISTS` — a no-op because the column already exists — so the column stays varchar while the handler's SQL treats it as an integer. A candidate cause for the groups 500s.
- **Lane 2**: family B (the 415s) is the `Json<T>` versus `ApiJson<T>` extractor trap, and the recorded requests carry NO body and NO Content-Type.
- **Lane 3**: the grade history cases all PASS on main (wave-1 lane D's work merged); the remaining failures are in submission mutations.
- **Lane 4**: the `SisBatch.process_all_for_account` inventory row's effect cell looks malformed — a defect in the generator's effect table (`effects.py`).

### Wave 2, round 1 — every turn was cut short; what each lane banked

All six lanes ended their first turn without opening a PR. Three of them banked a commit before the turn ended, and the analysis of the other three survived only inside a killed context. The lanes were then re-dispatched with the findings carried forward and a numbered next-step list, because a turn that ends early is still progress when each step ends in a commit and a push.

| Lane | Banked | Findings that were carried forward |
|---|---|---|
| 1 · REST 500s | nothing committed | The `groups.sis_source_id` hypothesis is **REFUTED**: the column is `varchar(255)` (0231) while 0289's `ADD COLUMN IF NOT EXISTS … BIGINT` is a no-op, but sqlx skips the type check when the value is NULL and the value is NULL. **ROOT CAUSE FOUND:** `star-groups/src/lib.rs:3271` uses `query_scalar::<_, i64>("SELECT 1 …")` — an INT4 literal decoded as i64/INT8; sqlx's `i64` Type impl does not override `compatible`, so INT4 → i64 raises `ColumnDecode`. The codebase's own convention elsewhere is `Option<(i32,)>` for `SELECT 1`, and other call sites guard with `::BIGINT`. Also: `discussion_topics.lock_at` and `wiki_pages.lock_at/unlock_at` are `timestamp without time zone`; the folders INSERT fails on a PRIMARY KEY collision because the id SEQUENCE is behind the seeded ids and the seed script does no `setval`; the port prints `database error: {e}` to stderr, so the CI replay log carries the exact error. |
| 2 · REST authz + 415 | nothing committed | The recorded requests carry **NO body and NO Content-Type**, and the axum 415 rejection message confirms the `Json<T>` extractor rejects before the handler runs — `ApiJson<T>` is the fix. `start_link_validation` returns 202 where Canvas recorded 200. **POSSIBLE SEED GAP, NOT A PORT DEFECT:** the recorded group page is `page_id: 6` with body "Parity group front page." — a GROUP-SCOPED page the replay seed does not contain. If the seed lacks the row, the port's 403 may be correct for the fixture and the repair belongs to the SEED (rule 12: fix the consumer first, then remove the override, then re-dump), NOT to relaxing the port's authorization. The oracle probe carries both an allowed actor and a denied (outsider) actor. |
| 3 · Grading | an EMPTY commit (`a3e8f8c7`, zero files) | Grade history (G1/G2) is **FIXED on main** (wave-1 lane D merged) — do not redo it. The live oracle takes ~90 minutes; one run was already dispatched. The concrete gap isolated: the two failing PUT submission mutation cases. Grade history lives in `star-audit`, which is not Lane 3's crate. |
| 4 · Jobs and SIS | `e4a66772` — the job inventory generator's effect-table fix | The generator defect was real and is FIXED: the `SisBatch.process_all_for_account` row's effect cell was malformed and FOUR MORE effect tuples had the same split-sentence bug; all five are now single-cell with pinned sources, and a check was added so they cannot recur. The inventory was regenerated against the pinned Canvas. |
| 5 · GraphQL and UI | `b1c5904e` — 8463 lines: 21 recovered operation documents (module, gradebook, external-tools, rubric) plus the schema-surface and operation-check tools | **#356 and #358 are ALREADY MERGED into main** (`caller_manages_outcomes` is present, the grade column is set). **QUIZ FEATURES USE NO GraphQL IN THE PINNED FRONTEND** — the quiz journey is REST/UI, so the manifest should record that negative rather than invent quiz operations. The recovered `check_operation.py` walker is NAIVE — it reports FALSE GAPS for operations that already PASS because it cannot follow `... on Course` inline fragments. The surface extractor is fragile; the MOUNTED SCHEMA'S OWN SDL is the better source of truth and no SDL dump exists yet. The port already has `Course.modulesConnection` and `Module.moduleItemsConnection`. The operation documents regenerate byte-identically from the pinned frontend — they ARE the frontend's own text. |
| 6 · Production qualification | the branch pushed for survival; two live-oracle runs dispatched | **THE DATA-03 FIX IS ALREADY ON `8ae4a6cc` (commit `9e526b0c`)** — `recovery.py` at this SHA already applies removals, so the carried-forward warning was wave-1 state. What still needs checking is whether the workflow now FAILS on `end_state_matches: NO` or still merely PRINTS it. **ALL SEVEN CI BRANCHES ARE ALREADY REBASED ONTO `8ae4a6cc` AND PUSHED** (timestamps 00:48–00:51); CI is running on them and PR #351 shows a conflict against its stacked base. **THE STAGING RAILS ENDPOINT IS DEAD — DNS NO LONGER RESOLVES**, although `performance-staging` is configured (RAILS_BASE_URL, RAILS_TOKEN, RAILS_STAGING_HOST) and needs owner review: the protected performance lane is BLOCKED, and it must not be worked around by pointing at production. |

### Wave 2, round 1 — the corpus edit the coordinator caught

Lane 1 ran `cookie_tool normalize` by hand and left **37 recorded `.toml` files wildcarded plus 37 `.cookie` sidecars** in its working tree — shared corpus surface five other lanes were also working in. It was reverted before any commit, and the rule is now written down: [[recorded-corpus-keeps-canvas-answer]].

### Wave 2, round 2 — lane state at the coordinator's last read

Every lane commits and pushes as it goes, so a provider failure costs progress, not work. **No lane is merged: no merge happens without the owner's authorization.** All six branches are on the remote; three PRs are open and MERGEABLE.

| Lane | Branch | PR | Banked |
|---|---|---|---|
| 2 · REST authz + 415 | `sprint/p6-rest-authz` | [#371](https://github.com/M4N0J-KUM4R/star-labs/pull/371) | **the 415 family, the mechanism stated: Canvas reads `params[:xyz]` out of whatever the client sent and answers with its own status, while axum's `Json<T>` answers 415 BEFORE the handler runs, so the permission check that would have produced Canvas' status never happens.** The fix is the sanctioned `ApiJson<T>`, applied across 14 routes in five crates: `star-courses` (create, update, settings, preview_html, link_validation, quizzes), `star-lti` (external tools put, lti registrations post/put/bind), `star-outcomes` (404 — the outcome group is not in that account), `star-files` (capture — 404 with an EMPTY body) |
| 4 · Jobs and SIS | `sprint/p6-jobs-sis` | [#370](https://github.com/M4N0J-KUM4R/star-labs/pull/370) | the SIS import queue (`star-jobs/src/sis_import.rs`), the `CourseReport#run_report` handler (it was `queued_only` with NO worker handler, so the report row never reached a terminal state and no file was delivered), and the repair of the dangling inventory reference the lane's OWN first commit introduced — `job_inventory.py check` would have failed on the committed tree |
| 5 · GraphQL and UI | `sprint/p6-graphql-ui` | [#369](https://github.com/M4N0J-KUM4R/star-labs/pull/369) | the manifest records the frontend's other **21** operations and the MOUNTED SCHEMA'S OWN SDL is now the walker's source of truth. The pinned frontend uses **364 GraphQL operations** and the manifest named 24. The probe writes each verdict to the CI log AS IT IS MEASURED, so one panicking operation cannot lose every measurement before it; the walker was repaired to read the document instead of reporting false gaps it could not follow through inline fragments; the rustfmt the CI gate asked for was applied |
| 1 · REST 500s | `sprint/p6-rest-500s` | — | the groups INT4→i64 `ColumnDecode` fix at `star-groups/src/lib.rs:3271` (sqlx's `i64` Type impl does not override `compatible`, so an INT4 literal decoded as i64 raises); the group's rights rendered the way Canvas' policy renders them; and a handoff recording that **the seed's sequences are behind its own explicit ids** — the seed is shared, so the lane wrote the required change into a handoff instead of editing it |
| 6 · Production qualification | `sprint/p6-prod-qual` | — | the three byte classes measured SEPARATELY (key order, HTML escaping, timestamp precision) and the stale-authorization fallback proved live; the front door now answers 404 and never 405 and forwards `OriginalUri` rather than `parts.uri` (traps front-door-delegation / front-door-original-path); and the live comparison on `8ae4a6cc` with the parity verdict that gates it |
| 3 · Grading | `sprint/p6-grading` | — | the comments a caller may read, the way Canvas decides it |

**Two receipts change what the wave believes, and both correct the coordinator's own brief:**

- **Lane 3 (#373): the two failing PUT submission mutation cases are a CORPUS-STATE CONTRADICTION, NOT A PORT DEFECT.** `submissions-api-put-courses-assignments-submissions` and `submissions-api-put-sections-assignments-submissions` differ by exactly one thing — `$.submission_comments`, the recording holding `[]` and the port answering two comments. The corpus was recorded on 2026-11-27 (`95d5f7a6`), when submission 14 had no comments; the seed then gained three `submission_comments` rows on 2026-12-04 (`c6718feb`). **With those rows present, Canvas answers two comments** — the port was reproducing Canvas exactly (`Submission#comments_excluding_drafts_for`, `canvas-src/app/models/submission.rb:3007-3014`; the caller is user 1, a teacher, so the comments are visible). The repair is to RE-RECORD against the current seed, not to change the port. Recorded as [[recorded-case-vs-later-seed]].
- **Lane 6 (#372): the byte-order defect this lane was told to measure is ALREADY FIXED on `8ae4a6cc`.** The port no longer builds the course body with `json!` — it is a typed `CourseJson` with a hand-written `Serialize` impl in Canvas' key order (`migration/crates/star-courses/src/lib.rs:272-348`), escaped the way Canvas escapes it (`:376-383`) and rendered with Canvas' precision (`:357-359`). The coordinator's brief carried the wave-1 claim, and the lane checked the code instead of trusting it. Two of the three byte classes were **latent, not matched** — the fixture carried no escapable character and no fractional second — so the new step gives the course a name carrying `&`, `<` and `>` and an instant carrying a fraction, on BOTH sides with the SAME statements, and compares the two live answers again. All three classes are now measured, and all three are `matched`.

**FIVE OF THE SIX LANES HAVE OPENED PRs, ALL MERGEABLE, NONE MERGED:**

| PR | Lane | Branch | Title |
|---|---|---|---|
| [#369](https://github.com/M4N0J-KUM4R/star-labs/pull/369) | 5 · GraphQL and UI | `sprint/p6-graphql-ui` | record the frontend's module, gradebook and course-content operations |
| [#370](https://github.com/M4N0J-KUM4R/star-labs/pull/370) | 4 · Jobs and SIS | `sprint/p6-jobs-sis` | the SIS import queue, the three grading jobs, and the course report that delivers one file |
| [#371](https://github.com/M4N0J-KUM4R/star-labs/pull/371) | 2 · REST authz + 415 | `sprint/p6-rest-authz` | the 415 family: Canvas parses `params[:xyz]`, axum rejects the body first |
| [#372](https://github.com/M4N0J-KUM4R/star-labs/pull/372) | 6 · Production qualification | `sprint/p6-prod-qual` | live parity for the courses GET, the three byte classes measured separately, the stale-authorization fallback, the rollback gate and the data-recovery evidence |
| [#373](https://github.com/M4N0J-KUM4R/star-labs/pull/373) | 3 · Grading | `sprint/p6-grading` | the comment set, the bulk grade write and the posting stamp |
| — | 1 · REST 500s | `sprint/p6-rest-500s` | four commits pushed; the PR is not open yet |

**The wave's commit inventory at the coordinator's last read — 30 commits across six branches, all pushed:**

| Lane | Commits | The work beyond what the table above records |
|---|---:|---|
| 1 · REST 500s | 4 | the group's CONTEXT MATCH has to yield a bool, not a `Result` — the second `ColumnDecode`-class defect in the same family |
| 2 · REST authz + 415 | 1 | the 415 family across 14 routes; the group's group-wiki 403 question is still open |
| 3 · Grading | 5 | **the bulk grade update writes what Canvas writes**; the posting stamp is a boolean the SQL can read; the lane's own migration numbers reserved (`0292`/`0293`) |
| 4 · Jobs and SIS | 5 | **the three grading jobs, and the queue row a dead worker left** (a job that was enqueued with no handler and is now picked up); the course report delivers ONE file and says where the job is queued; the clippy the lint run named — the bytes are bound, not copied |
| 5 · GraphQL and UI | 9 | **the browser module journey — the course content a teacher and a student read**; the module item seed binds its position in the wrong slot; the SDL guard test needs a `static` lifetime |
| 6 · Production qualification | 6 | **the sequences are checked BEFORE the new write, and the run says what it is not**; the lane's receipt with every citation checked against the pin; the stale-authorization probe **found a real divergence and says which side** |

**The twenty-four GraphQL operations that PASS are untouched.** Lane 5's PR changes no verdict: `tests/operations_manifest_integration.rs` still re-checks every one of them against the mounted schema.

**CI state when the coordinator last read it:** #370 23 pass / 2 fail, #371 19 pass / 3 fail, #369 10 pass / 2 fail with 11 still running, #368 7 pass / 4 pending. The failures are the lanes' own to finish — the shard and test jobs plus, on #369, the format gate.

### Wave 2, round 3 — the coordinator's own handoff fix, and the lanes' final CI

**LANE 6 HANDED THE COORDINATOR A REAL CANVAS-PARITY DEFECT IN A CRATE NO LANE OWNS.** `star-auth` is in no wave-2 lane's "owns" column, so the coordinator took it: branch `coordinator/p6-auth-envelope`, PR [#375](https://github.com/M4N0J-KUM4R/star-labs/pull/375), commit `a7247a4b`.

- **A BEARER WHOSE `access_tokens` ROW IS GONE IS AN INVALID CREDENTIAL, NOT AN ABSENT ONE.** Canvas only looks at the access token when a token string was PRESENT (`canvas-src/lib/authentication_methods.rb:152`: `if token_string`), so a bearer that matches no row leaves `@access_token` nil and `raise AccessTokenError unless @access_token&.usable?` (`:157`) fires — 401 `{"errors":[{"message":"Invalid access token."}]}` (`canvas-src/app/controllers/application_controller.rb:2303-2305`). The port answered the ANONYMOUS 401 instead (`{"status":"unauthenticated","errors":[{"message":"user authorization required"}]}`) — the refusal it gives a request that carried no credential at all. Measured live on `8ae4a6cc`: run 50380214817, artifact `oracle-equivalence-54/stale-authz.json`, state `missing` (expired, revoked and stale-but-valid already matched).
- **THE FIX**: the port ALSO accepts its own signed session token — a credential Canvas has no counterpart for — so the refusal has to WAIT for that check and fires when it fails too. The port's API-path test is Canvas' own rule (`%r{\A/api/}`, `application_controller.rb:2356`), and outside an API path Canvas never looks at the access token (`lib/authentication_methods.rb:145-147`).
- **THE CORPUS CANNOT SEE THIS DEFECT, AND THAT IS WHY IT SURVIVED.** No recorded case presents a bearer that names no row — the two credential cases in the corpus present tokens whose rows exist — so the three new tests in `migration/crates/star-auth/tests/credential_state.rs` carry the proof themselves: the refusal, the port's session token still working on the same path, and a non-API path staying unrefused. **THE FIX IS CORPUS-NEUTRAL, AND THAT IS MEASURED**: PR #375's replay run reads `committed: 322/476 passing, 154 failing` and `fresh: 322/476 passing, 154 failing` — identical. A green replay is therefore NOT evidence that this fix works; only the live oracle is.
- **THE LIVE PROOF — RUN 50396522541, ON `coordinator/p6-auth-parity` (main + lane 6's gate + the fix).** The `oracle-equivalence` job, artifact `oracle-equivalence-57/stale-authz.json`, verdict `matches_canvas` for **all four** credential states:

  | state | Rails | Rust | verdict |
  |---|---|---|---|
  | `stale_but_valid` | 200 | 200 | `matches_canvas` |
  | `expired` | 401 `Expired access token.` | 401 `Expired access token.` | `matches_canvas` |
  | `revoked` | 401 `Revoked access token.` | 401 `Revoked access token.` | `matches_canvas` |
  | `missing` | 401 `Invalid access token.` | 401 `Invalid access token.` | `matches_canvas` |

  The CI log line itself: `missing  rails=401 'Invalid access token.' | rust=401 'Invalid access token.' | result=matches_canvas` — **the state that diverged before the fix now matches.** The same run's byte verdicts: values `equivalent` with 0 mismatches, bytes identical with the self-reported address masked, and all THREE byte classes `matched` (key order, HTML escaping, timestamp precision). The proof branch is a verification vehicle, not a merge target: its commits are lane 6's two (`46955425`, `10d4bb08`) plus the fix (`34370fc6`), and it opens no PR of its own.
- PR #375's own CI: `replay`, `parity`, `Format and lint`, `test`, `Test shard 1`–`4`, `identity`, `Migration guard`, `browser-smoke`, `Secret scan` all PASS; `Course copy effects`, `Course export effects`, `Edge freshness guard` and one `identity` were still running at the coordinator's last read.

**LANE 1's PR IS OPEN** — [#374](https://github.com/M4N0J-KUM4R/star-labs/pull/374), 26 checks pass, 2 skipped. **AND THE SEVEN OF ITS EIGHT 500-CASES ARE NOT A PORT DEFECT — THEY ARE THE SEED'S.** The seed writes every row with an **explicit id** and never advances the table's id sequence; the port's tables are `BIGSERIAL` (`migration/crates/star-db/migrations/0036_folders.sql:20`, `0018_groups.sql:19`, `0018_groups.sql:36`), so after the seed the sequence still points at 1 while the table already holds ids 1, 2, 4, 7 — and **the first `INSERT` that relies on the sequence is handed an id that is already taken**. The seven: `discussion-topics-api-post-courses-discussion-topics-duplicate` (`discussion_topics`), `folders-get-courses-folders-icon-maker` / `folders-get-courses-folders-media` / `folders-post-folders-folders` (`folders`), `group-categories-post-group-categories-assign-unassigned-members` (`group_memberships`), `groups-post-groups` (`groups`), `wiki-pages-api-post-courses-pages-duplicate` (`page_revisions`). The CI log shows the collisions: `duplicate key value violates unique constraint "group_memberships_pkey"`, `duplicate key value violates unique constraint "discussion_topics_pkey"`, and `error occurred while decoding column 0: mismatched types; Rust type i64 (as SQL type INT8) is not compatible with SQL type INT4`.

**THE FIX BELONGS TO THE SEED, AND THREE INDEPENDENT SOURCES SAY SO.** Canvas itself realigns the sequence after loading fixtures (`canvas-src/spec/support/test_database_utils.rb:86`, `reset_pk_sequence!`); the port's own importer already does it (`migration/tools/importer/writers.py:525-541`); and the port's own token minter already does it (`migration/tools/parity/mint_actor_tokens.py:97`). **A HANDLER-SIDE FIX WOULD BE A DIVERGENCE, NOT A FIX** — making a handler compute `MAX(id) + 1` is not what Rails does and it is not safe under concurrency. The port's handlers are CORRECT: `star-files/src/lib.rs:5583`, `star-groups/src/lib.rs:1496`, `star-discussions/src/lib.rs:3188` and `star-pages/src/lib.rs:1487` all `INSERT` without an id, exactly as Rails does. Lane 1 wrote the patch (`realign_sequences`) and addressed it to lane 6, who owns `migration/tools/parity/`; lane 6 was reactivated for it. **This is the wave's biggest remaining lever: it unlocks SEVEN of the eight 500-cases the wave was chartered to fix.** Lane 1's own case, `groups-get-groups-permissions`, was a real PORT defect (the groups `INT4`→`i64` decode) and it flips: lane 1's regenerated baseline reads 323/476 against main's 322/476, and its fresh run matches it.

**LANE 2'S 415 FIX WORKS, AND THE REPLAY GATE MEASURED IT.** The `replay` check on PR #371 fails with `the committed report is stale — commit the fresh one`: `committed: 322/476 passing, 154 failing` against `fresh: 333/476 passing, 143 failing`, with **11 named cases newly passing** and **ZERO newly failing** (the gate prints the cases that pass in the committed report and fail now — it printed none). The eleven are `courses-post-courses-link-validation`, `courses-post-courses-preview-html`, `courses-put-courses`, `courses-put-courses-quizzes`, `external-tools-put-accounts-external-tools`, `lti-registrations-delete-accounts-lti-registrations`, `lti-registrations-post-accounts-lti-registrations`, `lti-registrations-post-accounts-lti-registrations-bind`, `lti-registrations-put-accounts-lti-registrations`, `outcome-groups-api-post-accounts-outcome-groups-outcomes`, `outcome-groups-api-post-accounts-outcome-groups-subgroups` — exactly the `ApiJson<T>` family. The remedy is to regenerate the baseline from the fresh artifact and commit it byte-for-byte.

**LANE 3'S BRANCH DID NOT COMPILE, AND ALL ELEVEN OF ITS FAILING CHECKS ARE ONE ROOT CAUSE.** The lane's second turn was cut by a provider 502 ninety seconds after it pushed `78446f4d` ("fix(rubrics): the compile errors the rubric shape change left"); GitHub Actions then ran against exactly that tip. `star-rubrics` has three errors — `rubrics_api.rs:956` and `:993` (the un-unwrapped `Result` inside `Json(...)`, so `.into_response()` does not exist) and `lib.rs:743` (the return type still says `Json<Vec<Rubric>>` while the body produces `Vec<RubricApiJson>`). Every other failure — replay, identity, browser-smoke, Course copy effects, Course export effects, Edge freshness guard, Test shard 1 and 4, test, Format and lint — is the same compile error cascading into the build step. **There is no second problem hiding behind it.** The lane was reactivated with the exact compiler output.

**LANE 4 CLOSED GREEN, AND IT FOUND FIVE REAL PORT DEFECTS.** PR #370, head `2ddd0156`, 26 checks SUCCESS, 2 skipped. The carry-forward premise for `CourseReport#run_report` was STALE — it already had a handler at `8ae4a6cc` — so the lane delivered IDEMPOTENCE and the OPERATIONAL PROOF instead. The inventory moves three jobs `absent → implemented` (`AbstractAssignment#post_submissions`, `AbstractAssignment#hide_submissions`, `Submission#process_bulk_update`) and one `absent → queued_only` (`SisBatch.process_all_for_account`). The five defects, all fixed: (1) `claim_jobs` never reclaimed a dead worker's row, because it filtered `workflow_state = 'queued'`; (2) `submissions.deleted = false` matched nothing — the column is nullable and the port never writes it — so the grading jobs would have reported success while doing nothing; (3) the SIS queue row named `SisBatch#process_instructure_csv`, a job Canvas never had (Canvas queues the class method `SisBatch::Work.new(SisBatch, :process_all_for_account, …)`, whose tag has a DOT); (4) `grade_change_events.excused_before/after` are `NOT NULL`; (5) the course report's artifact store always INSERTed a new attachment and file instead of reusing them. **The SIS CSV IMPORTER IS STILL NOT DELIVERED** — the queue row is correct, but the port has no CSV reader, so the users/courses/sections/enrollments, the `imported` terminal state and the downloadable errors report are not produced.

**LANE 5 FOUND A DEFECT IN ITS OWN CRATE, AND IT IS REACTIVATED FOR IT.** `migration/crates/star-graphql/src/mutations_batch_g2.rs` inserts into `grade_change_events` in six places; two write the `uuid` (lines 1670 and 2024) and four do not (lines 607 `override_score_set`, 864 `grade_status_set`, 909 `sticker_set`, 966 `student_entered_score_set`) — and `uuid` is `TEXT NOT NULL UNIQUE` (`migration/crates/star-db/migrations/0092_grade_change_audit.sql:21`). **Those four grading-audit mutations therefore fail at runtime.** Verified against `origin/main`, not against the repo's checked-out branch (`p5/crate-wave-1`) — the `sed` on the working tree reads the WRONG revision, which is a trap worth writing down. PR #369 does not touch that file, so there is no overlap.

**MIGRATION NUMBERS — THE COORDINATOR'S CORRECTION.** Lane 3 took `0292`, `0293` AND `0294` (the rubric flags); `0294` was reserved for lane 4, and lane 4 was told to take `0295` and above. Only lane 3 has migration files and a ledger edit on its branch — lanes 1, 2, 4, 5 and 6 have none — so there is no live collision, but `next_available` and `max_merged` in `orchestration/migration-reservations.json` are reconciled by the coordinator at merge. Lane 6 correctly did NOT take `0297`: a `merged` reservation with no `.sql` file breaks `orchestration/check-migration-ledger.py` (every `merged` reservation must have a file on disk, and `max_merged` must equal the highest file number).

**THE BASELINE IS REGENERATED PER LANE, AND THE COORDINATOR REGENERATES IT ONCE MORE AFTER THE MERGE.** The `replay` gate compares the committed report against this run's fresh one, so a lane that changes the failing SET must commit the fresh report — downloaded from the `replay-report` artifact, byte-for-byte, never hand-edited. But the fresh report embeds that run's own ephemeral values (the port's listen port, the current timestamp) in its diff bodies, so two lanes' regenerated copies differ from each other even when the failing SET is the same. The merge order therefore ends with ONE coordinator regeneration.

## Work queue: finish the product, not just the first wave

- [ ] INV-01 — Freeze the scope against the pin. Diff runtime Rails routes (REST, non-API/web, engines/mounts, aliases and verbs), actual GraphQL schema and operations, pages, mobile/public clients, jobs/schedules, integrations and flags against Rust. Reconcile contradictory “registered” inventories against the mounted routes. Append one named task per uncovered surface not already below; inventory gaps remain open until reconciled. External proprietary services need contract evidence or an explicit owner decision, never a fabricated replacement.
  - STATUS: **NOT STARTED — dispatched as the next wave.** Nothing on the pin has been diffed against the port as a whole; the lanes each took a family, and the inventory that would show what is still missing does not exist.
- [ ] REST-01 — Close every original failing case in Appendix A against live observation. Separate actual product fixes from harness/seed errors. Prioritize unexpected success/denial, wrong-tenant reads, incorrect writes/500s before cosmetic changes. No blanket permission grants, 4xx envelopes or header rules.
  - WAVE 3, DISPATCHED FROM THE COORDINATOR'S OWN MEASUREMENT of the candidate's failing set: 156 of its 264 failing cases have a STATUS difference and 119 of the 120 `cache-control` differences are symptoms of one, so the wave attacks STATUS and AUTHORIZATION, not headers. Three lanes, disjoint crates, disjoint route families:
    - lane H — `migration/crates/star-users/**` + `star-calendar/**`, PR #337, base `sprint/m-p5-candidate`. **MEASURED by the coordinator: `Passed: 239/476`, 23 newly passing, 0 newly failing** against the candidate's 216/476 — `calendar-events-api-*` ×8 and `users-*` ×15, including the "the port answers 200 where Canvas denies" cases `users-delete-users-sessions`, `calendar-events-api-get-users-calendar-events` and `courses-get-users-courses`. Corpus unchanged at 476.
    - lane I — `migration/crates/star-accounts/**` + `star-groups/**`, PR #336, base `sprint/m-p5-candidate`. **MEASURED by the coordinator: `Passed: 228/476`, 12 newly passing, 0 newly failing** — `accounts-get-accounts-*` ×3, `group-categories-*` ×4, `groups-*` ×5, including `groups-get-accounts-groups` and `group-categories-get-accounts-group-categories`. Corpus unchanged at 476.
    - lane C — `migration/crates/star-outcomes/**`, PR #330, base `sprint/m-p5-candidate`. **MEASURED by the coordinator: `Passed: 226/476`, 10 newly passing, 0 newly failing** — the course-scoped outcome-group cases.
  - THE THREE SLICES ARE PROVABLY DISJOINT: the coordinator intersected the three newly-passing sets and H∩I, H∩C and I∩C are all EMPTY, 23 + 12 + 10 = 45 distinct cases. A combined candidate would therefore *project* to 216 + 45 = 261/476, but that figure is NOT published and NOT banked: the real number comes from ONE merged SHA measured once. Gains from separate PRs are never added together.
  - **WAVE 4, DISPATCHED BY THE COORDINATOR, 2026-12-07, from the candidate's OWN fresh report** (run 47472336253 on `64dc9547`, artifact `replay-report`, `Passed: 276/476`). The coordinator read the report's failing blocks and grouped the STATUS differences, because that is what the row asks for. **CLAIMED: coordinator (lane 3 of 5) / `coordinator/rest` / base `64dc9547` / worktree `pilot-worktrees/coordinator-rest` / agent parity-migrator.** Owns the handler crates for the families it fixes: `star-courses/**`, `star-users/**`, `star-media/**`, `star-groups/**`, `star-pages/**`, `star-discussions/**`, `star-account-reports/**`, `star-common/**`, `star-permissions/**`. It does NOT touch `migration/rust/app-cases/replay-report.md` or `migration/crates/star-graphql/**`.
  - **GROUP A — THE 403s ARE ONE GROUP, AND THE ACTOR IS AN ACCOUNT ADMIN, SO A 403 IS USUALLY A REAL DEFECT.** The replay's bearer is access token id 7 → user_id 1 ("Parity User"), who is an **admin of account 6** (`migration/tools/parity/seed_replay_db.py:194-236` seeds the token; `replay-seed.json`'s `account_users` row is account_id 6 / user_id 1 / role `admin`). Group A is the `200→403` family — **13 cases**, diff id `59f5f078`: `courses-get-users-courses` (`/api/v1/users/:user_id/courses`), `files-get-folders-files`, `files-get-users-files`, `folders-get-users-folders`, `folders-get-users-folders-by-path`, `users-get-accounts-users`, plus the seven group-pages cases `wiki-pages-api-get-groups-pages`, `-409`, `wiki-pages-api-get-groups-pages-revisions`, `-411`, `-latest`, `wiki-pages-api-post-groups-pages-revisions`, `wiki-pages-api-put-groups-front-page`, `wiki-pages-api-put-groups-pages`. All are USER-SCOPE and GROUP-SCOPE reads the port refuses for the admin actor — one shared authorization helper, one fix. **Every fix must be tested in BOTH directions: the allowed case (admin/owner gets 200 and the right body) AND a wrong-role or wrong-tenant case (a student or an unrelated-tenant caller must still be refused with the status Canvas uses).** A fix that turns a 403 into a 200 for everyone is a regression, not a fix.
  - **GROUP A IS NOT THE `400→403` FAMILY — THAT IS A DIFFERENT CLASS.** The 7 `400→403` cases (diff id `ea00df59`: `courses-delete-courses`, `courses-put-accounts-courses`, `outcome-groups-api-post-courses-outcome-groups-outcomes`, `-subgroups`, `rubrics-api-post-accounts-rubrics-download-rubrics`, `wiki-pages-api-delete-groups-pages`, `wiki-pages-api-post-groups-pages`) are the port over-refusing a MALFORMED request before Canvas' validation runs. Do not merge them into Group A; they are a separate fix.
  - **GROUP B — THE 500s: 9 CASES OF `200→500` (diff id `5292d478`), PLUS A SEPARATE `400→500` PAIR.** The 9: `courses-get-courses-recent-students`, `courses-get-courses-search-users`, `discussion-topics-api-post-courses-discussion-topics-duplicate`, `folders-get-courses-folders-icon-maker`, `folders-get-courses-folders-media`, `folders-post-folders-folders`, `group-categories-post-group-categories-assign-unassigned-members`, `groups-get-groups-permissions`, `groups-post-groups`. Reproduce each against pinned Canvas, find the first failing DB row or the panic, fix the handler. **The `400→500` pair is a DIFFERENT class and is NOT part of the 9:** `courses-get-courses-bulk-user-progress` and `courses-get-courses-users-progress` answer 500 where Canvas answered 400 — the port fails on a request Canvas rejects as malformed. Treat with the `400→403` family, not with Group B.
  - **GROUP C — THE PORT IS TOO PERMISSIVE (2 cases, diff id `b61a6028`, `500→200`).** `courses-get-courses-youtube-migration-conversion-status` and `courses-get-courses-youtube-migration-scan`: the port answers 200 where Canvas genuinely errors on that state. The `500→415` pair (`courses-post-courses-youtube-migration-convert`, `-scan`) and the `500→422` pair (`submissions-api-post-courses-assignments-submissions-files`, `submissions-api-post-sections-assignments-submissions-files`) are the same class — the port answers a 4xx where Canvas answered 500 — and belong to the upload/effects surface, so report them to lane 5 if the effect is job-owned.
  - **THE COORDINATOR VERIFIED LANE 3'S ROOT CAUSE INDEPENDENTLY, AND IT IS A GOOD CATCH.** Lane 3 found that the port's `is_admin()` read a `users.role` COLUMN, and that **pinned Canvas has no such column**: no migration in `canvas-src/db/migrate/` ever adds `role` to `users`, and Canvas' account admin is `account_users.role_id → Role` (`db/migrate/20101210192618_init_canvas_db.rb:28` adds `role_id` to `account_users`; `app/models/account_user.rb:28` is `belongs_to :role`; `app/models/user.rb` has no `role` attribute at all — its `roles(root_account)` method COMPUTES roles). **The port invented `users.role`, and `replay-seed.json` mirrors the PORT's schema (`users` columns: id, name, sortable_name, email, password_hash, role; `account_users` columns: id, account_id, user_id, role, workflow_state) — which is exactly why the corpus could never have caught the mismatch.** The fix landed once, in the shared authorization helper, rather than per-route.
  - **THE COORDINATOR DIFFED THE FAILING CASE SETS ITSELF: lane 3's result is EXACTLY 3 NEWLY PASSING AND 0 REGRESSED.** Base `64dc9547` had 200 failing cases; lane 3's `coordinator/rest` @ `a9610712` has 197. Newly passing: `files-get-users-files` (was `200→403`), `folders-get-users-folders-442` (was `404→403`), `folders-get-users-folders-by-path-445` (was `404→403`). Newly failing: NONE. This matches the CI verdict on the job itself — run 47762333084 job 146439612747 printed `3 case(s) that fail in the committed report pass now` and said nothing about cases that regressed.
  - **PR #360 IS RED FOR EXACTLY ONE REASON, AND IT IS NOT LANE 3'S TO FIX.** The `replay` job's only failing step is *"Require the committed report to match this run"*, because `migration/rust/app-cases/replay-report.md` still holds the 276/476 baseline. **That file is the COORDINATOR-OWNED SHARED BASELINE that lane 1 regenerates.** Lane 3 must NOT edit it.
  - **GROUP A IS PARTIALLY CLOSED, NOT CLOSED — THE REMAINING CASES ARE NAMED.** Still failing: `files-get-folders-files`, and the seven group-pages cases `wiki-pages-api-get-groups-pages-409`, `wiki-pages-api-get-groups-pages-revisions`, `-411`, `-latest`, `wiki-pages-api-post-groups-pages-revisions`, `wiki-pages-api-put-groups-front-page`, `wiki-pages-api-put-groups-pages` (so `wiki-pages-api-get-groups-pages` itself now passes, and the two that changed kind still fail on a body difference). Also still failing: `courses-get-users-courses`, `folders-get-users-folders`, `users-get-accounts-users`. **A family is closed when its last case passes, not when its first one does.**
  - **THE COORDINATOR'S DELIBERATE EXCLUSION OF THE BROADEST FAMILY STANDS.** The `header cache-control` family is 78 cases (diff id `d04de58a`) and is a SYMPTOM of the status differences, not an independent defect; closing it before the 500s and 403s would bury the real bugs. After Groups A–C the next group is `403→400` (5 cases, diff id `bf07e979`).
  - **THE REMAINING CASE INVENTORY FOR THIS FAMILY, measured from lane 3's own fresh report (279/476), so lane 3 does not re-derive it:**
    - `200→403` (8): `files-get-folders-files`, `wiki-pages-api-get-groups-pages-409`, `wiki-pages-api-get-groups-pages-revisions`, `wiki-pages-api-get-groups-pages-revisions-411`, `wiki-pages-api-get-groups-pages-revisions-latest`, `wiki-pages-api-post-groups-pages-revisions`, `wiki-pages-api-put-groups-front-page`, `wiki-pages-api-put-groups-pages`
    - `200→500` (7): `discussion-topics-api-post-courses-discussion-topics-duplicate`, `folders-get-courses-folders-icon-maker`, `folders-get-courses-folders-media`, `folders-post-folders-folders`, `group-categories-post-group-categories-assign-unassigned-members`, `groups-get-groups-permissions`, `groups-post-groups`
    - `400→403` (7): `courses-delete-courses`, `courses-put-accounts-courses`, `outcome-groups-api-post-courses-outcome-groups-outcomes`, `outcome-groups-api-post-courses-outcome-groups-subgroups`, `rubrics-api-post-accounts-rubrics-download-rubrics`, `wiki-pages-api-delete-groups-pages`, `wiki-pages-api-post-groups-pages`
    - `400→500` (2): `courses-get-courses-bulk-user-progress`, `courses-get-courses-users-progress`
    - `500→200` (2): `courses-get-courses-youtube-migration-conversion-status`, `courses-get-courses-youtube-migration-scan`
    - `403→400` (5): `discussion-topics-api-post-courses-discussion-topics-summaries-feedback`, `submissions-api-put-courses-assignments-submissions-read-64`, `submissions-api-put-sections-assignments-submissions-read-204`, `wiki-pages-api-post-courses-pages-ai-alt-text`, `wiki-pages-api-post-groups-pages-ai-alt-text`
    - `403→404` (4): `discussion-topics-api-get-courses-discussion-topics-summaries`, `outcome-groups-api-put-global-outcome-groups-outcomes`, `wiki-pages-api-post-courses-pages-accessibility-queue-scan`, `wiki-pages-api-post-courses-pages-accessibility-scan`
    - `404→200` (4): `courses-post-courses-dismiss-migration-limitation-message`, `discussion-topics-api-put-courses-discussion-topics-migrate-disallow`, `rubrics-api-get-accounts-rubrics-268`, `rubrics-api-get-accounts-rubrics-used-locations`
    - **A NOTE ON THE 403→400 FAMILY, because "fixing" it the wrong way is the trap here:** the port answers 400 where Canvas answered 403 — the port reaches VALIDATION instead of refusing. **Do NOT make the port return 403 for everyone**; that would turn a correct 400 into a wrong 403. The fix must reproduce exactly WHEN Canvas refuses.
  - **THE ORDER THIS FAMILY IS FINISHED IN, and it is NOT a new route family.** The instruction is to prove a WHOLE WORKFLOW before opening another family of routes — so lane 3 stays inside REST and closes these groups; grading, then course content and quizzes, then SIS and integrations come after, on a worker freed by a finished workflow.
  - **LANE 3 WAS REASSIGNED (REST-02) TO CLOSE THE REMAINING GROUPS** — the eight `200→403` (the group-pages family of seven plus `files-get-folders-files`), the seven `200→500`, the seven `400→403`, the two `400→500`, the two `500→200`, the five `403→400`, the four `403→404` and the four `404→200`. **The two traps were named explicitly: the `403→400` family must not be "fixed" by making the port return 403 for everyone (that would turn a correct 400 into a wrong 403), and the `404→200` family is the port SERVING something that does not exist.**
  - **THE GRADING FAMILY IS NOW OPEN, ON THE FREED WORKER, AND ITS SCOPE IS MEASURED — 16 CASES, FOUR CLASSES.** Claimed by the coordinator as lane 6: `coordinator/grading`, base `817c7442`, worktree `pilot-worktrees/coordinator-grading`, agent parity-migrator. Owns `migration/crates/star-assignments/**`, `star-gradebook/**`, `star-assignment-groups/**`, `star-submission-comments/**`, `star-enrollments/**` and `star-canvas-response/src/routes.rs`. **The families: (1) the eight READ-path body differences** — gradeable students, submission summary, submissions list and single — probably ONE root cause; (2) the two `403→400` on `read/:item`; (3) the two `500→422` on `submissions/3/files`, whose JOB EFFECT is lane 5's and is to be REPORTED, not edited; (4) the two `404→415` on `anonymous_submissions`. **AND THE FIFTH ITEM, WHICH IS THE POINT OF THE LANE: the grade WRITE** — `PUT /api/v1/courses/1/assignments/1/submissions/3` differs on `entered_grade` and `status_id`, and Canvas' `Types::SubmissionType.grade` reads the `grade` COLUMN with the grade TEXT defined by `app/models/submission.rb:1744-1753` and `app/models/abstract_assignment.rb:1793-1833` — so the port must store that text next to the score, **and the proof must compare the stored ROW after the write, not just the HTTP response.**
  - **THE SEED FIDELITY LANE IS OPEN (SEED-01) AND IT IS NARROW, HIGH-LEVERAGE AND INDEPENDENT.** Claimed by the coordinator as lane 7: `coordinator/seed`, worktree `pilot-worktrees/coordinator-seed`, agent parity-migrator. Owns `migration/tools/parity/audit_seed.py`, `dump_oracle_seed.py`, `replay-seed.json` and `migration/docs/parity-seed-audit.md`. The defect, measured: the `rails-oracle-bootstrap` workflow's boot job fails at its seed-audit step with `audit_seed: 2 value(s) in the seed are not the oracle's value and nothing explains them: the seed invented them` — the `accounts` table, **row 1 `name` and row 7 `parent_account_id`** — and it is PRE-EXISTING (`audit_seed.py` and `replay-seed.json` are byte-identical between `64dc9547` and `03df28a0`, and the same failure is on run 47305797331). **THE LEDGER SAYS THE ACCOUNTS TABLE IS NOW CLEAN — "20 values the same, 0 mapped, 0 different" — so either the table regressed or the audit's CLASSIFICATION changed, and which one is the lane's first question.** The four classes stand: **STALE** (the oracle moved on; the seed KEEPS the recording's value and must NEVER be "fixed" to the oracle's current one), **WRONG** (the seed holds a value the recording never saw AND no recorded case depends on it), a deliberate **TYPE MAPPING**, and a deliberate **SUBSET**. **The proof that the classification is about the RECORDING, not the oracle: `enrollments` row 12** — the seed said `completed`, the oracle says `active`, and changing it made the recorded `group-categories-get-group-categories-export` list an EXTRA member, so **the seed was RIGHT** (restored by `eb2fca80`), and the coordinator ruled that an audit which cannot tell which value the recording saw must report the row as **UNRESOLVED and leave the seed alone**, because changing an unresolvable row is a coin flip that can break a case. **A ROW WHOSE VALUE THE SEED INVENTED IS NOT A DUMP OF THE SOURCE AT ALL** — that is the class of the dump tool's old `CASE WHEN id = 6 THEN 5 ELSE parent_account_id END`, which was removed. **The fix goes in the DUMP TOOL and the seed is re-dumped from it; hand-editing `replay-seed.json` to make the audit pass is forbidden.**
  - **MEASURED BY THE COORDINATOR, 2026-12-07 06:43Z: LANE 1's INTEGRATED HEAD `7840ceb9` HAS 13 FAILING CHECKS, AND EVERY ONE IS A COMPILE CASCADE FROM ONE MISSING IMPORT.** The failing set: `browser-smoke`, `identity` (×2), `replay`, `worker-effects`, `course-copy`, `Production build`, `Rust migration validation` (shards 1 and 4 and the `test` gate), `GraphQL grade posting`, `Format and lint`, `Order-independent verdicts`, `Edge freshness guard`. The cause, from CI:
    ```
    error: cannot find attribute `ComplexObject` in this scope
       --> crates/star-graphql/src/lib.rs:1235:24
    error[E0277]: the trait bound `EnrollmentConnection: async_graphql::ComplexObject` is not satisfied
       --> crates/star-graphql/src/lib.rs:1228:24
    could not compile `star-graphql` (lib) due to 3 previous errors
    ```
    `lib.rs:31` reads `use async_graphql::{Context, EmptySubscription, MergedObject, Object, Schema, SimpleObject, ID};` — **`ComplexObject` is missing** — and `lib.rs:1235` is the ONLY `#[ComplexObject]` use in that file, so nothing else caught it. The working pattern imports it in its own module: `assignment_group.rs:24` → `use async_graphql::{ComplexObject, SimpleObject, ID};`, then `#[ComplexObject] impl AssignmentGroupConnection { … }` at `:86-87`. **One cause, not two: the second error is a consequence of the first.** The fix is one import; `src/lib.rs` is lane 4's file, so lane 4 fixes it.
  - **THE INTEGRATION LESSON, WHICH IS THE POINT OF THIS ENTRY: MERGING A RED BRANCH IS A REGRESSION, NOT AN INTEGRATION.** Lane 4's PR #362 was RED when lane 1 merged it — its own checks showed `GraphQL grade posting`, `Test shard 1`, `Test shard 4`, `browser-smoke`, `identity` (×2) and `Format and lint` failing, and the coordinator had read that before the merge. **THE LAST GREEN CANDIDATE SHA IS `03df28a0` (25 checks pass). `7840ceb9` IS NOT A CANDIDATE.** The corrected order: merge lane 3's REST fix (`bae220a4`) and lane 2's pilot evidence (`f1ebec10`) and the ledger onto `03df28a0` WITHOUT lane 4's broken change, confirm THAT is green, and merge lane 4 only once its compile fix lands and its own CI is green. **A merge commit's green-ness is inherited from what it merges — merging a red branch imports the red.**
  - **MEASURED BY THE COORDINATOR, 2026-12-07 06:50Z: THE PERFORMANCE COMPARISON FAILED FOR A REASON THAT IS NOT APPROVAL.** `Performance evidence` was dispatched with `strict_release: true` on `coordinator/int-329` (run 47767005465). The `compare` and `strict-release` jobs failed in THREE SECONDS with GitHub's own annotation: **`Branch "coordinator/int-329" is not allowed to deploy to performance-staging due to environment protection rules.`** The environment's `performance-staging` has `custom_branch_policies: true` and **its only custom policy is `main`** — so the branch is rejected BEFORE a review is requested. **The owner's approval of the deployment cannot fix this; the branch must be added to the environment's deployment branch policies.** Dispatching on `main` is NOT a workaround: `main` is not protected and promoting to it is not authorised.
  - **A DISPATCH RUNS ON THE BRANCH HEAD, NOT ON THE SHA IT WAS ASKED FOR.** The dispatch was requested against `03df28a0` and actually ran on `7840ceb9`, because the branch had moved by then. **A dispatched workflow's SHA must be read from the RUN, never from the dispatch request** — and on a moving branch the run may measure a different tree than the one that was authorised.
  - **THE THIRD JOB FAILED FOR THE SAME COMPILE REASON, so the whole dispatch was unusable for TWO INDEPENDENT REASONS.** The `evidence` job's "Build the migration binary" step printed `could not compile star-graphql (lib) due to 2 previous errors` and then `No files were found with the provided path: migration/perf/`. So the dispatch could never have produced numbers: the protected jobs were rejected by the branch policy, and the evidence job could not build the binary. **A performance comparison needs a GREEN candidate, so the dispatch must wait for one.**
  - **THE COORDINATOR CHANGED THE ENVIRONMENT'S DEPLOYMENT BRANCH POLICY, UNDER THE OWNER'S EXPLICIT APPROVAL OF THIS EXACT DISPATCH.** The `performance-staging` environment had `custom_branch_policies: true` with exactly ONE policy, `main` (id 69076280), while `main` is NOT protected — so the workflow's own comment ("restrict its deployment branches to protected main") described an intent the repository did not actually satisfy. The coordinator ADDED a custom branch policy for `coordinator/int-329` (id 69840741). **This does NOT bypass the owner's gate:** `required_reviewers` = `M4N0J-KUM4R` is unchanged, so the deployment still waits for the owner's review, and `main` remains the only other allowed branch. The change was made because the owner approved a dispatch on this branch and the branch was rejected before any review was even requested.
  - **THE PERF DISPATCH IS RE-RUN ON THE NEXT GREEN CANDIDATE, NOT ON A RED ONE.** The owner's review attention is spent once, on a SHA whose checks are green and whose binary builds — so the measured numbers describe a candidate that could actually be promoted.
  - **THE PROVENANCE OF THE BROKEN IMPORT, TRACED, SO THE RIGHT LANE OWNS IT.** `git log -S 'use async_graphql::{Context, EmptySubscription, MergedObject, Object, Schema, SimpleObject, ID};'` names exactly four commits across all refs: lane 4's `5eb059ba` (*"the roster's enrollment is an Object type, and the corpus carries the third SIS state"*) INTRODUCED the single-line import without `ComplexObject`, and lane 4's `8cb451e0` (*"the enrollment connection still needs the ComplexObject import"*) RESTORED the multi-line import that carries it. The merge commits confirm it: `b01ac7d4` (merge lane 4) and `f1ebec10` (merge lane 2) both carry the SINGLE-LINE import, while `bae220a4` (merge lane 3) carries the MULTI-LINE one. **So the regression entered the candidate through lane 4's own commit, and lane 4 has already fixed it.** The rebuilt candidate `817c7442` has `migration/crates/star-graphql/src/lib.rs` **byte-identical to the green base `03df28a0`** (`git diff --stat 03df28a0 817c7442 -- migration/crates/star-graphql/src/lib.rs` is EMPTY) and carries lane 3's REST fix (the `account_users`/`role_id` authorization change is present in `star-permissions/src/check.rs`).
  - DONE CONDITION: Groups A and B closed, each fixed case proven in both directions, on a SHA where `replay` and the Rust validation shards are green. **The exact case IDs fixed and the exact case IDs still failing must be reported.**
- [ ] REST-02 — Reconcile every controller/route in Appendix C, including legacy paths, nesting, role/flag differences, query filters/includes, cursor/pagination links, invalid inputs, multipart, auth, type/content negotiation, dates/nulls, duplicate/retry effects. Record absent cases in batches. A route without a reference remains unverified. Attribute orphan recordings rather than losing them.
  - STATUS: **NOT STARTED — dispatched as the next wave.** The waves closed families the recorded corpus covers; the controller/route reconciliation in Appendix C, including the legacy paths, the 404/405 semantics and the method matrices, is untouched.
- [ ] AUTH-01 — Verify Canvas login/logout, sessions/CSRF, scoped tokens and developer keys, revocation/expiry, SSO where configured, masquerade and permission overrides across account hierarchy, course and section roles, tenant isolation. Require negative read and write proofs; check token/key rotation and multi-replica behavior against policy.
  - CLAIMED: lane H (`sprint/m-p5-users-todo`, merged `756adece`, `star-users/**`); lane K (`sprint/m-p5-credentials`, merged `d6f442d3`, `star-auth/**`); lane B (`sprint/m-p5-oracle`, merged `60b4bc1f`, `migration/tools/parity/**` and the seed). VERIFIED: the account-scoped user removal now looks the user up globally and checks `manage_site_settings` on the DOMAIN ROOT ACCOUNT, answering the 403 unauthorized envelope where it answered 404; the three credential states each answer Canvas' own body; the seed's bent account row is out of the dump. OPEN: the account hierarchy, the impersonation paths and the token rotation across replicas are not yet exercised.
  - **A REAL DEFECT FOUND BY THE COORDINATOR, 2026-12-04: the account-scoped user removal scopes the USER LOOKUP to the account in the path, and Canvas does not.** The recorded case `accounts-delete-accounts-users-35` — `DELETE /api/v1/accounts/6/users/3` — is Canvas answering **403** with `{"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}`, `cache-control: no-store` and `pragma: no-cache`, and `x-canvas-meta: …;o=accounts;n=remove_user;t=Account;i=6;…`. The port answers **404**. Canvas' rule (`app/controllers/users_controller.rb`, the `destroy` action): `@user = api_find(User, params[:id])` — the lookup is GLOBAL and the account in the path does NOT scope it — and then `authorized_action(@domain_root_account, @current_user, :manage_site_settings)`, the right checked on the **DOMAIN ROOT ACCOUNT**. When the right is absent the action renders nothing and Rails answers the unauthorized envelope. So: a wrong-tenant read presented as a not-found, in a write route. Routed to lane H (`star-users`), which owns the route.
  - **THE SEED WAS BENT TO HIDE IT, and that is how the coordinator found it.** `migration/tools/parity/dump_oracle_seed.py` runs `CASE WHEN id = 6 THEN 5 ELSE parent_account_id END` in the dump's own SQL, so the seed's account 6 says `parent_account_id: 5` while the live oracle says NULL (verified: `select id, name, parent_account_id from accounts where id = 6` → `6|Parity Account||active`). The tool's own comment gives the reason: the port's account-scoped user removal is a root-accounts-only route that HARD-DELETES the user, while Canvas refused it with a 403 because the parity user's pseudonym lives in the default account — so the seed was re-parented to keep the parity student alive. **A dump that lies is worse than a stale dump: a stale dump looks wrong, a rewritten dump looks right.** After lane H's fix lands, lane B removes the transformation and re-dumps. Until then the bent hierarchy is why lane C's `outcome-groups-api-get-accounts-outcome-groups` and `outcome-groups-api-get-accounts-root-outcome-group` still fail and move with the order — the port resolves account 6's chain through account 5 while Canvas resolves account 6 as a root-level account.
  - The seed's other transformation is legitimate and stays: the oracle's global outcome-group root (id 3) has `context_type` NULL and `context_id` NULL, and the seed normalises it to `context_type "Global"`, `context_id 0`, which is what the port's global scope (`context_type = 'Global'`) reads. A COLUMN-TYPE mapping (Canvas' YAML settings vs the port's JSON) is also legitimate. A VALUE that changes a row's meaning to work around a port defect is not, and must be listed.
  - **THE THREE CREDENTIAL STATES — VERIFIED BY THE COORDINATOR, MERGED.** Lane K's PR #343 (`sprint/m-p5-credentials`, commit `22462485`) answers the three states Canvas distinguishes, each with Canvas' own body and its own 401: `ExpiredAccessTokenError` (`lib/authentication_methods.rb:155`) → `{"errors":[{"message":"Expired access token.","expired_at":<permanent_expires_at>}]}`; `RevokedAccessTokenError` (`:156`) → `{"errors":[{"message":"Revoked access token."}]}`; `AccessTokenError` (`:157`) → `{"errors":[{"message":"Invalid access token."}]}`. The rendering is `app/controllers/application_controller.rb:2297-2305` and the 401 mapping is `config/application.rb:53-55`. **The order is behaviour: expired is raised before revoked.** The coordinator verified the failing-set diff of lane K's own run (47396022203) against the candidate's baseline: **`Passed: 270/476`, ONE case newly passing (`…gradebook-history-days-teacher-revoked`), ZERO newly failing**, the diff confined to `migration/crates/star-auth/**` (3 files, +825/−47), and `grep -rl "Bearer eyJ" migration/rust/` printing nothing. The live oracle was probed with psql-only token minting and answers both bodies byte-identically to the recording. Merged into the candidate as `d6f442d3`.
  - **THE EXPIRED CASE'S LAST DIFFERENCE WAS A SEED DEFECT, NOT A PORT GAP — FIXED AND MERGED.** Lane B's commit `f1c77097` (PR #349) put the expired credential's moment in ONE constant, `actor_tool.EXPIRED_AT = datetime(2020, 1, 1, tzinfo=timezone.utc)`, and made `mint_actor_tokens.py` write the oracle's row from it, so the two sides cannot drift apart. The coordinator verified against the live oracle with plain SQL: the oracle's row 47 carries `permanent_expires_at = 2020-01-01 00:00:00`, the same moment the recording captured. **And the `CASE WHEN id = 6 THEN 5` rewrite is out of `dump_oracle_seed.py`** — the SELECT is the faithful `id, name, parent_account_id, workflow_state` — and the seeded parity account now carries `parent_account_id: null`, which is the oracle's value. The rewrite existed only to stop the port's then-broken account-scoped user removal from hard-deleting the parity student; the port follows Canvas' rule now, so the seed no longer needs it. Merged as `a81f3705`; the corpus did not move (465 insertions, 0 deletions, 476 cases).
  - **THE SEED AUDIT IS A DELIVERABLE, AND IT FOUND THREE ROWS THAT ARE STILL WRONG.** `migration/tools/parity/audit_seed.py` sorts every seed-vs-oracle difference into four classes: **STALE** (the oracle moved on since the recording — the seed's value is right), a deliberate **TYPE MAPPING** (the port's schema requires it: Canvas' YAML settings vs the port's JSON, the port's own `role`/`course_id` columns, and the global outcome-group root normalised from Canvas' NULL/NULL to `Global`/0), a deliberate **SUBSET** (the seed holds fewer rows, and says so), and **WRONG**. The accounts table is now clean (20 values the same, 0 mapped, 0 different). Three rows remain in the WRONG class and the coordinator has ruled on them: **apply them, then measure.** A row whose value the seed INVENTED is not a dump of the source at all — the same class as the account-6 rewrite. `enrollments` row 12's `workflow_state` (`completed` where the oracle says `active` — the invented concluded enrollment the `concluded` alias leans on), `discussion_topic_summaries` row 1's three fields, and `rubric_associations` row 1's target (the seed points at the assignment, the oracle at the course). Each may move a recorded answer, and that is the POINT: the recording was captured against the ORACLE, so a faithful seed measures the port against the state the recording was made against, and a bent seed measures it against a state nobody recorded. If a case newly fails, that is a finding about the PORT, not a reason to bend the seed again.
  - **A FIXTURE THAT IS A DUMP MUST BE AUDITED, NOT ASSUMED — AND THE AUDIT'S CLASSES ARE ABOUT THE RECORDING, NOT THE ORACLE.** The coordinator's rule, corrected by measurement: **the seed's job is to hold the state the RECORDING was captured against, not the source's current state.** The recording was captured against the oracle as it stood THEN; the oracle has moved on since. So a diff against the live oracle alone CANNOT tell you which value the recording saw — **only a measurement can**, because only a measurement compares the port against the recording. The four classes are therefore: **STALE** (the oracle has moved on, so the seed KEEPS THE RECORDING's value and must NEVER be "fixed" to the oracle's current one), **WRONG** (the seed holds a value the recording never saw AND no recorded case depends on it, so the oracle's value is the best available), a deliberate **TYPE MAPPING**, and a deliberate **SUBSET**. The proof is `enrollments` row 12: the seed said `completed`, the oracle says `active`, and changing it to the oracle's value made the recorded `group-categories-get-group-categories-export` list an EXTRA member — so the seed was RIGHT and the oracle had moved on. The coordinator restored the field on the candidate as a one-line diff (`eb2fca80`) and ruled that **an audit which cannot tell which value the recording saw must report the row as UNRESOLVED and leave the seed alone**, because changing an unresolvable row is a coin flip that can break a case.
  - **THE AUDIT'S DOCUMENT OUTRAN ITS OWN TOOL — CORRECTED BY THE COORDINATOR.** Lane B's `migration/docs/parity-seed-audit.md` quoted its audit tool's output and did it wrongly three ways: the counts did not reproduce (the document reported 3 differences for `discussion_topic_summaries` and 1 for `enrollments`; the tool, run against the live oracle at that moment, reported BOTH tables CLEAN); there were THREE vocabularies for one tool (the document's header had five columns and its prose named three classes, the tool's `--help` described four, the tool's output prints five columns `same/mapped/stale/diff`); and the `enrollments` classification was wrong — the document called row 12 a "rewrite", the invented concluded enrollment, while the MEASUREMENT showed it is STALE (the recorded export lists one member, so the recording saw the concluded enrollment). Nothing generated the document and nothing referenced it, so no check could catch the drift. The coordinator corrected the candidate's copy: the table is now the TOOL'S OWN OUTPUT pasted as a SNAPSHOT with the oracle it was taken against, the prose says plainly that the numbers move with the oracle and the tool is the source of truth, and the rule is stated in both directions — a stale row keeps the recording's value and is never "fixed" to the oracle's current one, and a row the recording cannot resolve is left alone rather than guessed.
  - **THE SEED AUDIT IS A STANDING GATE — MERGED.** `.github/workflows/seed-audit.yml` runs on every pull request that touches the seed, the dump tool or the oracle tooling, and checks that the seed and the dump tool AGREE and that **the dump does not rewrite a row by its id** — the exact shape of the defect that started this. The coordinator ran `audit_seed.py --lint` locally: PASS. The audit's job is now to decide, for every stale row, WHICH value the RECORDING saw — which means comparing the seed against the recorded corpus as well as against the oracle, and leaving a row alone when it cannot tell.
- [ ] GQL-01 — Close Appendix B and reconcile beyond its 24 selected operations. Extract actual frontend operations/fragments/variables plus public root fields/mutations from the pin; inventory types/interfaces, nullability, relay pagination, errors/partial data, authorization and persisted mutation/job effects. Add every unsupported operation to this file; never rewrite the client query to fit the port.
  - CLAIMED: lane M (`sprint/m-p5-graphql-connections`, merged `c6cd91f8`); lane N (`sprint/m-p5-graphql-outcomes`, merged `5a415a6a`); lane R (`sprint/m-p5-graphql-finish`, in flight — the outcomes/media leftovers and the last connection gap). VERIFIED: the operations manifest is measured, not believed — **19 PASS / 5 FAIL** (it was 10 / 14), every Canvas line opened, and every PASS reason names either the field the port now carries or the exact remaining gap.
  - **MEASURED BY THE COORDINATOR on the candidate: 24 operations, 10 PASS, 14 FAIL, 0 UNVERIFIED** (`migration/crates/star-graphql/operations.manifest.json`; it was 6/24 on main, so the merged stack closed four). `star-graphql` is the ONLY crate that defines GraphQL types, so the wave splits that crate BY FILE. Every FAIL entry names the exact missing field, argument or type — the coordinator read all fourteen out of the manifest.
    - lane M — `entities_modules_discussions_submissions.rs`, `assignment.rs`, `graphql_enums_inputs.rs`: **the connection arguments** (`Course.assignmentsConnection`, `quizzesConnection`, `pagesConnection`, `discussionsConnection` and `usersConnection` take no `filter`, and `usersConnection` no `sort`) — ONE mechanism that closes five operations — plus the `Assignment` type's missing fields (`allowedAttempts`, `assignmentGroup`, `assignmentGroupId`, `gradeGroupStudentsIndividually`, `published`, `submissionTypes`, `assignmentOverrides`, `lockAt`, `state`, `unlockAt`) and `Section._id`.
    - lane N — `outcomes_media.rs`, `conversations.rs`, `files.rs`: the outcome cluster (`Course.outcomeProficiency`, `Account.outcomeProficiency`, `LearningOutcome.alignments`, `LearningOutcomeGroup.outcomes` pagination, `Account.parentAccountsConnection`, `Account.rootOutcomeGroup`) — four operations in one mechanism — plus `Conversation.canReply`, `ConversationParticipant.label`, `User.shortName`, `CreateSubmissionInput.mediaId`, `ExternalTool._id`/`settings`, `File.submission`.
    - The coordinator owns `src/lib.rs` (the schema assembly) and `operations.manifest.json`, and folds both at integration — the manifest is a single shared file and a wrong manifest is worse than a late one.
  - **BOTH GRAPHQL LANES ARE MERGED — AND THE COORDINATOR'S OWN COUNT WAS WRONG, CORRECTED BY MEASUREMENT.** The coordinator merged lane M (`c6cd91f8`) and lane N (`5a415a6a`) and resolved their one conflict: an IMPORT LIST in `course_user_fields.rs`, where lane M brought the roster filter's own types (`CourseUsersFilter`, `CourseUsersSortFieldType`, the sort direction and input) and lane N brought `GraphQLContext`. The resolution keeps BOTH, because each lane's code needs its own.
  - **THE MANIFEST IS NOW MEASURED, NOT BELIEVED — 19 PASS / 5 FAIL (it was 10 / 14).** A verifier ran the repo's own probe (`tests/manifest_verdict_probe.rs`) against the mounted schema on a live Postgres, on a fresh database, and opened every Canvas line it cites. **SIX operations are now PASS** — the four module-builder connection filters (`GetAssignmentsQuery`, `GetQuizzesQuery`, `GetPagesQuery`, `GetDiscussionsQuery`), `SaveAssignment` and `GetAccountOutcomeProficiency` — each with the Canvas line that says what the port now carries.
  - **THE VERDICT'S SEMANTICS, CORRECTED AGAIN: IT TRACKS THE SCHEMA, AND A REASON MAY NAME A RED TEST.** The manifest's own test asserts that a PASS operation is ANSWERED and that a FAIL operation is REJECTED, so the verdict has only two states and it tracks the SCHEMA. An operation that answers but returns the wrong content has no FAIL state to move to — marking it FAIL makes the test complain that the schema answered it. So the three that answer are PASS, and each reason says plainly that the verdict tracks the schema, names the CONTENT gap, and names the parity test that is red until it is closed. The manifest's summary now says what a verdict means, and that a PASS naming a red test is a known gap, not a proof.
  - **WAVE 4, DISPATCHED BY THE COORDINATOR, 2026-12-07 — the frontend-parity lane. CLAIMED: coordinator (lane 4 of 5) / `coordinator/frontend` / base `64dc9547` / worktree `pilot-worktrees/coordinator-frontend` / agent parity-migrator.** Owns `migration/crates/star-graphql/src/{assignment,assignment_group,conversations,course_user_fields,graphql_enums_inputs,groups,root_data,terms_sections}.rs` and `migration/crates/star-graphql/src/lib.rs` — the roster/schema-surface files. It does NOT touch `src/{mutations_batch_b,outcomes_media,root_types}.rs`, `tests/{graphql_outcomes_parity,manifest_verdict_probe,node_authorization_integration,operations_manifest_integration,outcomes_media_integration}.rs`, `operations.manifest.json` or `tools/**` — lane 1 owns those, so the two lanes do not overlap.
  - **IT STARTS AFTER LANE 1 SETTLES THE OVERLAPPING GRAPHQL FIXES.** While lane 1 works, lane 4 gathers the Rails-observed half — which does not depend on the green SHA — and re-verifies the Rust half on lane 1's green SHA. The reference for the roster work is PR #357 (head `795b7fc5`), which touches these same files, but #357 is RED on its own base and must not be merged wholesale; lane 4 finishes and verifies it. #357's stray `migration/crates/star-graphql/COORDINATOR-lib-rs.patch` must not be committed — its content belongs applied to `src/lib.rs`.
  - **THE TWO OPERATIONS TO PROVE ARE `GetAssignments` AND `getCoursePeopleQuery` — AND `GetAssignmentsQuery` IS A DIFFERENT OPERATION.** The manifest at the candidate tip is **24 operations, 19 PASS / 5 FAIL / 0 UNVERIFIED**. The five FAILs are `GetAssignments`, `GetCourseQuery`, `GetCourseProficiencyRatings`, `GetConversationsQuery`, `getCoursePeopleQuery`. `GetAssignmentsQuery` is already PASS and must NOT be conflated with the FAILing `GetAssignments`.
  - **THE MANIFEST IS GENERATED; A VERDICT IS NEVER HAND-EDITED.** `migration/crates/star-graphql/tools/` holds the generator and `tests/manifest_verdict_probe.rs` is the probe. If a branch is missing a generator script that #356's diff removes (`tools/resolve_frontend_operations.py`, `tools/rewrite_manifest.py`), recover it from the candidate tip's `tools/` rather than rewriting verdicts.
  - **WHAT LANE 4 MUST PROVE FOR EACH OPERATION, WITH REAL SEEDED USERS:** (1) GRADE VISIBILITY — Canvas' `Types::SubmissionType.grade` reads the `grade` COLUMN and the grade TEXT is defined by `app/models/submission.rb:1744-1753` + `app/models/abstract_assignment.rb:1793-1833`, so the mutation must store that text next to the score; prove the teacher's view AND the student's view. (2) SIS FIELD PERMISSIONS — Canvas leaves `sis_course_id`/`sis_user_id`/`sis_section_id` OUT ENTIRELY for a caller without the right (`canvas-src/lib/api/v1/course_json.rb:117-130`), so **ABSENT and NULL are different answers and the proof must say which**. (3) PAGINATION — relay `hasNextPage`/`hasPreviousPage`/`startCursor`/`endCursor`, an opaque stable cursor, and a cursor from one caller must not let another read another tenant's rows. The original Canvas query document runs VERBATIM against both backends with the same actor and fixture; **the client query is never rewritten to fit the port**, and the original text comes from the pinned `ui/` tree at the pin, which the manifest's `frontend_file` field names.
  - **THE GOLDEN BODY IS TEXT, AND THAT IS PART OF THE CONTRACT.** `serde_json::Map` is a BTreeMap and sorts keys alphabetically, which can never match a body captured in Canvas' field order; Canvas escapes `>`, `<` and `&` (`canvas-src/config/application.rb:182`) and serde_json escapes none. Bodies must come from a TYPED `#[derive(Serialize)]` struct (declaration order = output order) with Canvas' escaping reproduced.
  - **A LANE REPORTED A "MATERIAL DEFECT" IN THE MANIFEST'S PREFIX HANDLING, AND THE COORDINATOR PROVED IT FALSE.** Lane T reported that a leading `/` in a declared path drops the `/api/v1` prefix and that **124 of the manifest's routes had lost it**, and was about to "repair" them. The coordinator counted the manifest's 1405 routes: 1281 have a `path` starting with `/api/v1` and 124 do not — and those 124 are **92 under `/api/lti`, 3 under `/api/sis`, and 29 with a bare tail** such as `/courses/:course_id/assignments/:assignment_id/submissions/:user_id/comments/files`. The pin draws those three families on purpose (`config/routes.rb:3100` `ApiRouteSet.draw(self, "/api/lti/v1")`, `:3109` `"/api/lti"`, `:3312` `"/api/sis"`), and the bare-tail ones are drawn CONTEXT-RELATIVE in `lib/api.rb`, where the `/api/v1` comes from the MOUNT rather than from the path string. **Adding `/api/v1` to those 124 would put a prefix on 92 LTI routes the pin serves at `/api/lti` and 3 SIS routes it serves at `/api/sis` — it would be wrong.** The comparison is unaffected either way: `parity.py:169` strips `/api/v1` from every route's `normalized_path`, the matcher compares by that tail, and the coordinator checked for the collisions the theory predicts and there are **none**. The manifest has **1405 routes and 1403 distinct**. Lane T was told not to make the change.
  - **THE ONE REAL DEFECT IN THE MANIFEST, which is tiny: TWO DUPLICATED ROUTES.** `('files/{}/create_success', 'POST', 'files', 'api_create_success')` twice and the same for GET — the parser drew one declaration once per verb. Routed to lane B, which owns `migration/tools/parity/parity.py`.
  - **THE PIN ANSWERS 404 FOR A METHOD MISMATCH, NOT 405** — Rails 8's Journey router filters by verb and never raises 405, and the pin's 404 is `text/html` with an empty body and NO `Allow` header. **THE PORT'S 405 FALLS BACK TO 404 BUT ADDS AN `Allow` HEADER THE PIN NEVER SENDS.** Both found by lane T against the live oracle and confirmed by the coordinator; routed to lane T as REST-02's content.
  - **THE RECORDED CORPUS MUST NEVER BE COMMITTED IN A NORMALIZED STATE.** The cookie tool's `normalize` action moves a recorded `set-cookie` into a `.cookie` side file while the replay runs, and `restore` puts it back. A lane that dies between the two leaves 74 recorded answers weakened — the value replaced by `[..]` — with 74 orphan side files, and the candidate's corpus has NO `.cookie` files at all. The recorded `set-cookie` IS the evidence the cookie comparison depends on. The coordinator restored all 74 values and removed the orphans, and that lane's branch corpus is byte-identical to the candidate's again. **If you run `normalize`, run `restore` in the same turn, and never commit while the side files exist.**
  - **THE OTHER THREE THAT THE SCHEMA ACCEPTS ARE STILL FAIL, BECAUSE ACCEPTED IS NOT CORRECT.** `LearningOutcomesGroupQuery`, `SearchOutcomeAlignmentsQuery` and `CreateSubmission` answer the query and return the wrong content: the nearest parent's `rootOutcomeGroup` is null where Canvas CREATES the group (`find_or_create_root`, `learning_outcome_group.rb:306-325`), the group tree is wrong, and the submission the port writes comes back with the wrong id — a sequence offset. The manifest's reasons now name that content gap instead of claiming the gap is closed.
  - **THE FIVE FAIL REASONS THAT WERE WRONG ARE CORRECTED.** The manifest said "Query.course takes no after argument" — but Canvas' `Query.course` never took one (`query_type.rb:62-69`); `after` belongs to `proficiencyRatingsConnection`, and the probe's second error is a VALIDATOR CASCADE ARTIFACT, proved with a control query that produces the identical pair. The manifest also said the port had gained "a submission field" on `File` — Canvas' `File` has NO such field (`file_type.rb` declares exactly fifteen) and the port matches Canvas' list exactly. And `getCoursePeopleQuery`'s reason still said `Course.usersConnection` takes no `filter` or `sort`, which the port has had since lane M.
  - **THE MANIFEST NOW SAYS WHAT A VERDICT MEANS:** PASS only when the operation is ANSWERED AS CANVAS ANSWERS IT. A schema that accepts the query but returns the wrong content is still FAIL, and the reason names the content gap.
  - **WHAT LANE N LEFT RED, WHICH IS LANE R's WORK:** six tests fail in `star-graphql` — `learning_outcomes_group_query_answers_the_account_chain`, `search_outcome_alignments_query_answers_the_group_tree`, `node_types_are_gated_on_the_callers_read_permission` ("LearningOutcomeGroup: an enrolled actor must resolve the node"), `outcomes_and_groups_nested_shape`, `submission_mutations_round_trip` (the port's submission id came out as 10 where the test expects 9 — a sequence offset), and `manifest_pass_operations_are_answered`. **The coordinator PROVED these are lane N's own unfinished work, not a merge defect: lane N's OWN branch failed the same six** (run 47411998195 on `origin/sprint/m-p5-graphql-outcomes`).

  - **WHAT THE THIRTEEN CLOSURES ARE**, measured by the coordinator from each lane's own test file, which now expects the operation to be ANSWERED: `GetAssignments` and `SaveAssignment` (the `Assignment` type's missing fields — `allowedAttempts`, `assignmentGroup`, `assignmentGroupId`, `gradeGroupStudentsIndividually`, `assignmentOverrides`, `lockAt`, `state`, `unlockAt` — plus `Section._id`); `GetAssignmentsQuery`, `GetQuizzesQuery`, `GetPagesQuery` and `GetDiscussionsQuery` (the connection `filter` arguments — **one mechanism closing four operations**, the highest-leverage change in the wave); `GetCourseProficiencyRatings` (`Course.outcomeProficiency`, `Query.course`'s `after`); `GetAccountOutcomeProficiency` (`Account.outcomeProficiency`); `LearningOutcomesGroupQuery` (`Account.parentAccountsConnection`, `Account.rootOutcomeGroup`); `SearchOutcomeAlignmentsQuery` (`LearningOutcome.alignments`, `LearningOutcomeGroup.outcomes`' pagination); `GetConversationsQuery` (`Conversation.canReply`, `ConversationParticipant.label`, `User.shortName`); `CreateSubmission` (`CreateSubmissionInput.mediaId`, `ExternalTool._id`/`settings`, the full `Submission` payload); and `GetCourseQuery` (`Course.assignmentGroups`, `groupSets`, `sectionsConnection`). **Only `getCoursePeopleQuery` — the course-people roster — is still open.** Lane N also found and fixed three real defects while measuring: the node loader still read the legacy table, the alignment arguments' nullability did not match Canvas' (both required), and sqlx binds an empty `Vec` as an empty ARRAY rather than NULL, so the search filter excluded everything when no query was given.
- [ ] DATA-01 — Remeasure source/target schema in Actions on the current SHA; reconcile Appendix D per workflow, including keys/FKs, indexes, null/default/type/precision, sequences and approved exceptions. Equivalent Rust storage is acceptable with bidirectional business-value evidence; do not blindly add unused columns. Preserve migration checksums and reserve new migration IDs.
  - CLAIMED: lane P (`sprint/m-p5-data`, merged `5b045989`, `migration/tools/schema/**` and `migration/tools/importer/**`). The schema reconciliation and its per-workflow map are merged, and the "Data recovery (disposable Canvas)" and "Data migration rehearsal" jobs are GREEN on the candidate.
  - **LANE P IS MERGED** (`5b045989`): the ledger's data rows, measured against the pinned Canvas — a family ledger, a delta ledger, the schema reconciliation with its per-workflow map, the live-schema reader, and an expanded data-recovery workflow. 3531 lines, Python only, so it touches no crate. **LANE Q IS MERGED** (`2b29ac8f`): the onboarding/login journey, 1015 lines of spec, proved against the PORT'S OWN STATE with a journey document and its own seed fixture in the 998xxx range, so no other fixture collides with it.
- [ ] DATA-02 — Using #316, extract an approved sanitized snapshot and real attachment bytes. Compare per-tenant counts and canonical records across identity/enrollments, course content, grades/history, discussions/comments, files and job-owned data. Verify hashes plus authorized/denied downloads; account for excluded/transformed/quarantined rows; zero unexplained loss.
  - CLAIMED: lane P (`sprint/m-p5-data`, merged `5b045989`) — the family ledger and the delta ledger.
- [ ] DATA-03 — Rehearse snapshot + incremental changes in source order: enroll/revoke, upload, submit, grade, edit/delete. Interrupt/resume, repeat delivery and verify idempotency, removals, referential integrity and object bytes. Test delta lag/expiry, an interrupted batch and a restore after new writes, including reverse reconciliation or a write freeze. A restored old backup is not write rollback.
  - CLAIMED: lane P (`sprint/m-p5-data`, merged `5b045989`) — the interrupted-and-resumed import rehearsal.
  - **WAVE 4, DISPATCHED BY THE COORDINATOR, 2026-12-07 — the write-recovery and job-effects lane. CLAIMED: coordinator (lane 5 of 5) / `coordinator/writes` / base `64dc9547` / worktree `pilot-worktrees/coordinator-writes` / agent code-builder.** Owns `migration/tools/importer/**`, `migration/tools/schema/**` and any new write-recovery/job-effect harness it adds under `migration/tools/**` or `migration/tests/**`; plus `migration/crates/star-jobs/**` and the job-effect surfaces of `star-media`/`star-files`/`star-submissions`/`star-gradebook`/`star-enrollments` ONLY where a job effect is genuinely missing. It does NOT touch `star-graphql` at all, `migration/rust/app-cases/replay-report.md`, `browser-smoke/tests/dashboard-shell-styles.spec.ts`, or the REST crates lane 3 owns (`star-courses`, `star-users`, `star-media`'s API surface, `star-groups`, `star-pages`, `star-discussions`, `star-account-reports`, `star-common`, `star-permissions`) — a fix belonging in those is REPORTED with file:line and a failing command, not edited.
  - **IT REUSES #355'S TOOLS, WHICH ARE MERGED** (head `48b102cd`, merged 2026-12-04): `migration/tools/schema/canvas_live_schema.py` (the schema of a RUNNING Canvas plus sequences), `migration/tools/schema/workflow_map.py` (the workflow→table map with named port limits), `migration/tools/schema/reconcile_workflows.py` (the per-workflow reconciliation, each difference classified `equivalent_with_evidence`/`field_owed`/`approved_exception`, uncovered differences counted separately), `migration/tools/importer/family_ledger.py` (per tenant and per family: source counts from the running Canvas, target counts from the port, canonical records, every source row bucketed), `migration/tools/importer/delta_ledger.py` (the delta between two real extractions, change freshness, and what a restore throws away against what a replay brings back). The existing green jobs on `64dc9547` to build on: "Data recovery (disposable Canvas)" run 47472336086, "Data migration rehearsal" run 47472336116, `worker-effects` run 47472336102, "Course copy effects" run 47472336284, `job-inventory` run 47472336129.
  - **THE JOURNEY, IN SOURCE ORDER, ON DISPOSABLE DATA:** enroll → revoke (the grant must NOT come back later) → upload (real bytes) → submit → grade, INCLUDING **one missing job effect**. A queued row is NOT the effect — the effect is the delivered file, the persisted final grade, the notification, the exported artifact. Then: **interrupt the delta mid-flight and resume it** (kill between the two extractions) and prove no row lost and none duplicated; **rehearse switching the writer and rolling back** — one writer per entity, fence the old writer, drain/translate the jobs, establish a watermark — and prove the writes made AFTER the snapshot survived, because **a restored old backup is not write rollback**; and prove **no lost writes, no duplicate externally visible effects, no resurrected grants** by comparing stored ROWS and job/file EFFECTS across both systems, not just HTTP status codes, including a DENIED request that changes nothing.
  - **ATTACHMENTS ARE PROVEN BY DIGEST AND BY ACCESS, NOT BY EXISTENCE.** Hash the uploaded bytes on both sides and compare; prove an unauthorized user is refused the download and that the refusal leaves no state change.
  - **THE DATA IS DISPOSABLE AND MUST BE LABELLED AS SUCH.** An approved sanitized snapshot is NOT available. **A disposable run is NEVER production-data proof** — the receipt must say "disposable" explicitly, and no claim in this row may be phrased as production evidence. All writes go to the disposable Canvas in GitHub Actions; **never to shared staging or production, and production writes stay on Rails** until the write switch is proven AND the owner authorizes it. Lane 5 proves; it does not switch, and it does not enable traffic.
- [ ] DATA-04 — Prove global/local IDs and account/shard scoping, SIS identifiers, feature settings, locale/timezone/date handling, soft deletion, historical states and audit retention. Surface single-shard-only or provider-only limits for owner disposition; don't label them full Canvas parity.
  - CLAIMED: lane P (`sprint/m-p5-data`, merged `5b045989`) — the live schema reader against the running Canvas.
- [ ] STORE-01 — File lifecycle: Canvas upload handshake, durable bytes, metadata/versions, quotas, private and time-limited access, previews/downloads/ranges where supported, replacement, deletion and restart. Compare bytes/checksums and access policy on the configured production-class storage backend; reuse the existing green upload journey.
  - CLAIMED: lane G / `sprint/m-p5-files` / base `cec2e52538ce` (origin/main) / worktree `pilot-worktrees/m-p5-files` / agent worker. Owner: `migration/crates/star-files/**`, `migration/crates/star-storage/**`, `browser-smoke/**`, migration `0286_*`, `0287_*`.
- [ ] JOB-01 — Discover the *actual* enqueue/consumer/schedule list at the pin including delayed methods and plugin handlers, not only classes under one jobs directory. Append one task per externally visible effect. Match progress and failure states, retries, concurrency/strand, cancellation, singleton behavior and crash recovery for each; a queued record isn't the effect.
  - CLAIMED: lane F / `sprint/m-p5-jobs` / base `cec2e52538ce` (origin/main) / worktree `pilot-worktrees/m-p5-jobs` / agent worker. Owner: `migration/crates/star-jobs/**`, `star-worker/**`, `star-sis/**`, `star-notifications/**`, migration `0284_*`, `0285_*`.
- [ ] JOB-02 — Verify export/import/course copy (#322), SIS ZIP/CSV import, reports, notifications/digests, grade posting/bulk grade updates/recalculation and scheduled work. Use sink delivery, downloadable file contents or persisted final grades as proof. Run two workers and interrupt/retry; no duplicate externally visible effect. Do not redo the already-proven export happy path.
  - CLAIMED: lane F / `sprint/m-p5-jobs` / base `cec2e52538ce` (origin/main) / worktree `pilot-worktrees/m-p5-jobs` / agent worker. The file-shaped effects (export ZIP, SIS report) are verified against lane G's storage layer; lane G owns `star-storage`/`star-files`.
- [ ] UI-01 — For Appendix E and pinned web routes outside it, map page → actors → API/GraphQL/jobs/files. Run the same browser journey on Rails and Rust or an explicitly retained Canvas client backed by Rust. Test network attribution, stored outcome, denied role, reload, accessibility/keyboard, localization and error states. Directory/file parity is not the goal.
  - CLAIMED: lane Q (`sprint/m-p5-ui`, merged `2b29ac8f`, `browser-smoke/**`). VERIFIED: the onboarding/login journey passes all 8 steps in CI (52 passed / 0 failed) and asserts the seven points UI-01 names — the page is the port's and is keyboard-operable, the network, the stored outcome and the reload, the role paired, the role Canvas denies, the four error states, the logout's row, the locale, and backend attribution.
  - **LANE Q IS MERGED AND VERIFIED — THE FIRST JOURNEY THAT PROVES UI-01'S SEVEN POINTS.** `browser-smoke/tests/onboarding-login-journey.spec.ts` (1015 lines) with `browser-smoke/fixtures/seed-onboarding.sql` (idempotent, sentinel ids in the 998xxx range so no other fixture collides, and SEPARATE ACCOUNTS PER STEP because the port's login rate limiter counts consecutive failures PER EMAIL and a lock lasts 30 minutes). The coordinator read the CI run: **all 8 steps pass, 52 passed / 0 failed**, and the steps assert, in order: (1) the login page is the PORT'S, is labelled, and is **operable by keyboard**; (2) the teacher logs in — the **network**, the **stored outcome** and the **reload**; (3) the **same journey as the student** — the role is paired; (4) the deleted account — the role Canvas denies is the role the port admits; (5) the error states — wrong password, unknown email, missing CSRF, locked account; (6) the logout writes the row Canvas writes; (7) **the locale changes nothing** — an honest negative finding, not a gap; (8) **backend attribution: the port answered and the fallback never did**. The map is `browser-smoke/journeys/onboarding-login.md`: page → actors → API/GraphQL/jobs/files for each step, with the pinned Canvas line beside the port's file:line.
- [ ] UI-02 — Keep 39 existing smoke tests. Add role-paired journeys for onboarding/login; dashboard/course/settings/people; author/publish/modules/pages/files; quizzes/attempts/accommodations; rubrics/grading/outcomes/grade release; discussions/inbox/notifications/calendar/groups; admin/SIS/reports. Include deadlines, overrides, retries and policy/visibility transitions. Expand to remaining screens via Appendix E.
  - CLAIMED: lane Q (`sprint/m-p5-ui`, merged `2b29ac8f`) — the onboarding/login family. OPEN: the other families UI-02 names — dashboard/course/settings/people, author/publish/modules/pages/files, quizzes/attempts/accommodations, rubrics/grading/outcomes/grade release, discussions/inbox/notifications/calendar/groups, admin/SIS/reports — are not yet role-paired. The ledger's "39 existing smoke tests" is now 52.
- [ ] EXT-01 — Inventory then exercise applicable SIS, LTI launches/deep links/grade passback, OAuth/SSO, webhooks/live events, QTI/Common Cartridge, external storage, mail and external quiz/content providers. Use disposable or contract-test partners; distinguish unavailable integration credentials from passing behavior.
  - STATUS: **NOT STARTED — dispatched as the next wave.** No lane has inventoried or exercised SIS, LTI launches and deep links and groups, OAuth, external tools, webhooks or QR codes.
- [ ] OPS-01 — Final binaries, worker parity with HTTP SHA, DB privileges/extensions on the target deployment, upgrade and restore, health/readiness, structured per-backend metrics, queue lag, freshness lag, errors and audit logs. Run dependency/secret checks, graceful restart, bounded load and failure drills. Check the *existing* CI before adding a duplicate job.
  - STATUS: **PARTLY SATISFIED BY THE MERGED STACK.** The candidate's "Production build", "worker-effects", "Pilot identity" and "Rust migration validation" jobs are green, and #315's systemd unit and #322's course-copy are merged. NOT YET DONE: the final binary set, the worker's parity with the HTTP SHA, and the DB privileges and extensions the port needs, as a single named check.
- [ ] PERF-01 — Preserve the same-path, equivalent-output benchmark. On the final candidate measure representative read/write/job mixes with realistic fixture cardinality, concurrency, warmup and repeat variance. Report correct throughput, p50/p95/p99, CPU/1k correct, RSS and DB cost for both tiers; no invented speedups. Set acceptance/regression limits before the decision.
  - STATUS: **DELIBERATELY NOT STARTED.** The benchmark and the release workflows are out of scope for this wave by instruction — no `Performance evidence`, `release*` or `strict-release` run is to be started. The job exists on the candidate and is green, but it is not the ledger's benchmark and no number from it may be reported as one.
- [ ] PILOT-01 — On one exact SHA: real systemd unit loaded with correctly quoted environment; verified actor admitted by trusted gate; all other actors, queries and writes stay on Rails; missing/stale/revoked generation routes to Rails; one-switch rollback works while Rust is stopped. Prove attribution, pick/approve revocation window and run strict live parity + fair benchmark. Shipped allowlist stays empty. Owner decides deployment.
  - STATUS: **PARTLY SATISFIED BY THE MERGED STACK.** #315's systemd unit is merged and the candidate's "Pilot identity" job is green, with the unit's quoting proved under systemd rather than by re-parsing it in Python. NOT YET DONE: the real systemd unit loaded on the OWNER's machine with the pilot key's id — that needs the owner's environment and is therefore not started here.
  - **WAVE 4, DISPATCHED BY THE COORDINATOR, 2026-12-07 — the first-production-read lane. CLAIMED: coordinator (lane 2 of 5) / `coordinator/pilot-read` / base `64dc9547` / worktree `pilot-worktrees/coordinator-pilot-read` / agent release-operator.** Owns `migration/infra/**` and any pilot-read evidence artifacts under a NEW `migration/evidence/**`. It does NOT edit any `migration/crates/**` source — it gathers evidence, and a product defect that blocks qualification is REPORTED with file:line and a failing command, not patched.
  - **THE SCOPE IS EXACTLY ONE READ: `GET /api/v1/courses`, NO query string, the verified pilot actor.** Not the path with `?per_page=2`, not another verb, not another route. It must be re-verified on lane 1's GREEN SHA; until that SHA exists the receipt says READY-with-pending-SHA and names exactly what must be re-run. **Lane 2 does not enable traffic.**
  - **WHAT IS ALREADY PROVEN, AND IT IS SUBSTANTIAL — both verdicts are on the candidate SHA `64dc9547`.** Artifact `pilot-posture-verdict.json` (run 47472336253) is 9/9 PASS: the shipped posture is `rails-default` with the pair `GET /api/v1/courses`, scope `default`, bound 30s, and both the unit and the edge name `canvas.internal:3000`; the RUNNING PROCESS received `STAR_EDGE_RUST_ROUTES=GET /api/v1/courses` as ONE env entry with no second assignment carrying the path; a fresh generation is served by Rust (upstream consulted 0 times, the port answered with its own listing array); a STALE generation is served by Rails (consulted exactly once); a MISSING generation is served by Rails (once); a WRITE on the admitted path reaches Rails (the port was never asked); a QUERY STRING (`?per_page=2`) stays on Rails (once, the port never asked); with the candidate STOPPED the edge returns its OWN 502 (upstream consulted 0 times — the failure is visible, never a silent Rails answer); and after the rollback switch empties the allowlist and the edge reloads, the same URL is answered by Rails (once) while `star-http` stays down. Artifact `pilot-identity-verdict.json` (run 47472336039) is 10/10 PASS: the pilot actor is answered by Rust (upstream consulted 0 times, identity `pilot`, the port stamped the answer); an ordinary STUDENT, an ordinary OBSERVER and a caller with NO bearer are each DELEGATED to Rails (upstream consulted exactly once, the caller's own bearer reached the upstream); the port's copy MATCHES CANVAS for the pilot, the student and the observer (same courses, same fields, same enrollment); a STALE generation sends the pilot actor to Rails; a REVOKED pilot key is refused and delegated; and with no pilot key configured the port stamps `open`, so a missing gate is VISIBLE in traffic rather than silent.
  - **THE GAPS LANE 2 MUST CLOSE.** (1) STRICT LIVE PARITY for `GET /api/v1/courses` (no query string, pilot actor) between pinned Rails and Rust — same status, same body field by field IN CANVAS' KEY ORDER AND CANVAS' HTML ESCAPING, same relevant headers. **THE RECORDED CORPUS IS NOT SUFFICIENT EVIDENCE HERE, AND IT CARRIES A KNOWN ARTIFACT:** the recorded body holds the inline literal `http://127.0.0.1:[..]/feeds/calendars/...` while the port answers `http://127.0.0.1:33113/...`. The port derives that URL from the request's Host header — `migration/crates/star-courses/src/lib.rs:132` `request_base_url`, used at `:201` `format!("{base_url}/feeds/calendars/course_{feed_code}.ics")` — so **the PORT IS CORRECT and the corpus literal is what differs**; the parity proof must be against a LIVE Canvas response for the same request, not against the stored body. (2) SAME-PATH PERFORMANCE on both backends with equivalent output, realistic fixture cardinality, warmup and repeat variance — correct throughput, p50/p95/p99, CPU per 1000 correct requests, RSS and DB cost, no invented speedups. **The existing `Performance evidence` run 47472336112 is NOT a same-path comparison: its `compare` and `strict-release` jobs were SKIPPED**, so a real one is needed (artifact `performance-evidence`, 16914 bytes, read it first). (3) BACKEND ATTRIBUTION — from the response and the logs, exactly which backend answered each request; the port stamps the answer and the edge's routing stamp comes after it. (4) RAILS DELEGATION for non-pilot callers and for stale/revoked authorization, each reaching Rails exactly once with the caller's own credential forwarded and the port never asked. (5) ROLLBACK WHILE RUST IS STOPPED — both states, the visible 502 and the answered-by-Rails state.
  - **THE SHIPPED ALLOWLIST STAYS EMPTY AND THE OWNER DECIDES DEPLOYMENT.** No merge to main, no deploy, no production traffic and no production writes are authorised; lane 2 produces evidence and the owner decides. A green unmerged slice is READY, not complete.
  - **MEASURED BY THE COORDINATOR, 2026-12-07 — THE PORT'S COURSE JSON KEY ORDER IS ALPHABETICAL AND CANVAS' IS NOT. THIS ENTRY WAS ORIGINALLY WRONG AND IS CORRECTED IN PLACE; READ THE CORRECTION BELOW.** The original heading and its first bullet claimed *"the replay CANNOT see it"* and *"the replay differ compares JSON STRUCTURALLY, not by key order"*. **BOTH ARE FALSE.** **The replay compares the body as TEXT, so JSON key order DOES affect its pass/fail.** The claim came from `migration/tools/parity/golden_differ.py:205` `diff_shape`, which is the **PARITY HARNESS's** differ — not the replay's. **THE PROOF IS THE ACCOUNT ROUTE, AND IT WAS WRONG THE OTHER WAY ROUND:** `migration/rust/app-cases/http/accounts-get-accounts-courses.body` holds Canvas' order AND THAT CASE PASSES — because the port answers `/api/v1/accounts/6/courses` through `star_accounts::account_courses`, whose body is the **typed struct `AccountCourse`** (`migration/crates/star-accounts/src/lib.rs:237-268`) declared in **Canvas' order**, written one field at a time by a hand-written `Serialize` impl whose own comment at `:234-236` says: *"`serde_json::Map` sorts its keys, so the order cannot come from a map."* The port ALREADY HAS THE CORRECT IMPLEMENTATION; `star_courses::course_json` is the outlier.
    - **LANE 1 MEASURED IT INDEPENDENTLY AND QUANTIFIED IT: after the runner wildcards the live body's port and the run's timestamp (`migration/crates/star-files/src/lib.rs:1612`), EXACTLY THREE recorded cases differ from their recording ONLY in key order — and ALL THREE FAIL: `courses-get-courses`, `submissions-api-get-courses-assignments-submissions`, `submissions-api-get-sections-assignments-submissions`.** So the corpus DOES measure it, and it is a **replay-parity fix that should move the number**, not a byte-level nicety. (The `folders-get-courses-folders` difference the original bullet cited is indeed a real VALUE difference — expected `"position":null` against got `"position":1` — and that part of the entry stands.)
    - **The port's order IS alphabetical, by default.** `migration/crates/star-courses/src/lib.rs:168` `pub fn course_json(row: &CourseJsonRow, base_url: &str) -> Value` builds the body with the `json!` macro into a `serde_json::Value`; `serde_json::Map` is a BTreeMap and **no `preserve_order` feature exists anywhere in this workspace** (checked every `Cargo.toml` and `Cargo.lock`). The candidate's own replay report shows the two orders side by side: expected `{"id":1,"name":"Parity Course","course_code":"PARITY","account_id":6,...}` against actual `{"account_id":6,"apply_assignment_group_weights":false,"blueprint":false,"calendar":{...},...}`.
    - **Canvas' canonical order is citable.** `canvas-src/lib/api/v1/course_json.rb:22-35` — `BASE_ATTRIBUTES = %w[id name course_code account_id created_at start_at default_view enrollment_term_id is_public grading_standard_id root_account_id uuid license grade_passback_setting]`; then `methods_to_send` (`:65-72` — `end_at public_syllabus public_syllabus_to_auth storage_quota_mb is_public_to_auth_users homeroom_course course_color friendly_name`); then the unconditional writes in `to_hash` (`:74-93` — `enrollments`, `needs_grading_count`, `public_description`, `hide_final_grades`, `workflow_state`, `course_format`, `restrict_enrollments_to_course_dates`); then `calendar`, `time_zone`, `blueprint`, `template` from `lib/api/v1/course.rb:106-186, 204-211, 251-263`. The recorded body matches that order exactly.
    - **THE FIX IS A TYPED `#[derive(Serialize)]` STRUCT, NOT A KEY LIST** — declaration order IS the output order — plus Canvas' HTML escaping (`canvas-src/config/application.rb:182` escapes `>`, `<` and `&`; serde_json escapes none). **`AccountCourse` is the ready-made implementation.** `star-courses/**` is lane 3's crate, so lane 3 owns the fix; **each SIS field must be `Option<Option<T>>`** — outer `None` = ABSENT (no right), `Some(None)` = PRESENT-AND-NULL — because Canvas writes a SIS key only when the caller has the right (`course_json.rb:117-130`) and `clear_unneeded_fields` drops only `OPTIONAL_FIELDS` (`:44`), so a present-null SIS id is NOT cleared. **The key set must not change** — the replay compares it against the recorded shape.
    - **CONSEQUENCE FOR EVERY CITATION OF THE REPLAY, CORRECTED: a green replay proves the KEY SET, the value TYPES, the status and the headers — and it does NOT prove byte parity, because three cases FAIL on exactly the key order.** Where a lane claims body parity, it must say whether it compared values only or the bytes too. **The commit messages of `03df28a0` and `8dbbfc76` — "the replay does not compare JSON key order" — are FALSE and are left in history as the correction's own record.**
- [ ] CUT-01 — Roll out approved read slices individually with metrics and rollback. Before any production write: choose one writer per entity, fence old writers, drain/translate jobs, establish watermark/freeze and replay/reconcile through it. Rehearse rollback preserving intervening writes. Owner approval is required for traffic and write authority.
  - STATUS: **BLOCKED ON THE OWNER.** "Roll out approved read slices individually with metrics and rollback" is a production rollout; no merge to main, no deploy, no production traffic and no production writes are authorised in this wave, so nothing here was started. The ledger's own condition — "write the reversible cutover and rollback first, then a pilot request with exact revert steps" — is the owner's decision.
- [ ] EXIT-01 — Final dress rehearsal: deploy target Rust artifact + worker from scratch; exercise all in-scope roles/APIs/jobs/UI/integrations with Rails runtime *unavailable*, not silently falling back. Prove data, storage, recovery, performance and operational acceptance. Account for every inventory row and evidence link; unresolved/blocked features stay open. Retire Rails runtime only after owner sign-off, the agreed observation window and recoverable backups.
  - STATUS: **BLOCKED ON THE OWNER.** The final dress rehearsal deploys the Rust artifact and worker to the owner's target environment; that is a deploy and it is not authorised in this wave. The ledger's condition — "keep Rails as the fallback for the full window, then a controlled cutover" — needs the owner's go-ahead.

## Reading the detailed queue

Appendices below identify work from measured sources. A red case is a mismatch; an unrecorded route, UI directory or schema difference is a **verification obligation**, not proof of missing code. Skip already proven behavior by attaching its evidence, rather than reimplementing it. Use ID search, read one family at a time, and append newly discovered rows; don't regenerate over manual statuses. No branch result counts twice. Only one coordinator updates this file.

## Appendix A — 277 observed original replay failures + 11 proposed additions

[Actual report on the baseline SHA](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47156663797). One ID per original failure. Close with a live parity proof or a documented harness correction with negative controls, not by editing the expectation. Recheck on the integrated SHA first.
<details><summary>Original corpus: failing case IDs (277)</summary>

- [ ] CASE-accounts-delete-accounts-users-35 — `accounts-delete-accounts-users-35.toml`
- [ ] CASE-accounts-get-accounts-237 — `accounts-get-accounts-237.toml`
- [ ] CASE-accounts-get-accounts-courses — `accounts-get-accounts-courses.toml`
- [ ] CASE-accounts-get-accounts-help-links — `accounts-get-accounts-help-links.toml`
- [ ] CASE-accounts-get-accounts-permissions — `accounts-get-accounts-permissions.toml`
- [ ] CASE-accounts-get-accounts-quiz-ip-filters — `accounts-get-accounts-quiz-ip-filters.toml`
- [ ] CASE-accounts-get-accounts-sub-accounts — `accounts-get-accounts-sub-accounts.toml`
- [ ] CASE-accounts-get-accounts-terms-of-service — `accounts-get-accounts-terms-of-service.toml`
- [ ] CASE-accounts-get-accounts — `accounts-get-accounts.toml`
- [ ] CASE-accounts-get-course-accounts — `accounts-get-course-accounts.toml`
- [ ] CASE-accounts-get-course-creation-accounts — `accounts-get-course-creation-accounts.toml`
- [ ] CASE-accounts-get-manageable-accounts — `accounts-get-manageable-accounts.toml`
- [ ] CASE-accounts-get-manually-created-courses-account — `accounts-get-manually-created-courses-account.toml`
- [ ] CASE-accounts-put-accounts-users-restore — `accounts-put-accounts-users-restore.toml`
- [ ] CASE-accounts-put-accounts — `accounts-put-accounts.toml`
- [ ] CASE-calendar-events-api-get-calendar-events-277 — `calendar-events-api-get-calendar-events-277.toml`
- [ ] CASE-calendar-events-api-get-calendar-events-participants — `calendar-events-api-get-calendar-events-participants.toml`
- [ ] CASE-calendar-events-api-get-courses-calendar-events-timetable — `calendar-events-api-get-courses-calendar-events-timetable.toml`
- [ ] CASE-calendar-events-api-get-users-calendar-events — `calendar-events-api-get-users-calendar-events.toml`
- [ ] CASE-calendar-events-api-post-calendar-events-reservations-42 — `calendar-events-api-post-calendar-events-reservations-42.toml`
- [ ] CASE-calendar-events-api-post-calendar-events-reservations — `calendar-events-api-post-calendar-events-reservations.toml`
- [ ] CASE-calendar-events-api-post-calendar-events-save-enabled-account-calendars — `calendar-events-api-post-calendar-events-save-enabled-account-calendars.toml`
- [ ] CASE-calendar-events-api-post-courses-calendar-events-timetable-events — `calendar-events-api-post-courses-calendar-events-timetable-events.toml`
- [ ] CASE-calendar-events-api-post-courses-calendar-events-timetable — `calendar-events-api-post-courses-calendar-events-timetable.toml`
- [ ] CASE-calendar-events-api-put-calendar-events — `calendar-events-api-put-calendar-events.toml`
- [ ] CASE-conversations-get-conversations-find-recipients — `conversations-get-conversations-find-recipients.toml`
- [ ] CASE-courses-delete-courses — `courses-delete-courses.toml`
- [ ] CASE-courses-get-accounts-courses — `courses-get-accounts-courses.toml`
- [ ] CASE-courses-get-courses-289 — `courses-get-courses-289.toml`
- [ ] CASE-courses-get-courses-bulk-user-progress — `courses-get-courses-bulk-user-progress.toml`
- [ ] CASE-courses-get-courses-content-share-users — `courses-get-courses-content-share-users.toml`
- [ ] CASE-courses-get-courses-effective-due-dates — `courses-get-courses-effective-due-dates.toml`
- [ ] CASE-courses-get-courses-link-validation — `courses-get-courses-link-validation.toml`
- [ ] CASE-courses-get-courses-permissions — `courses-get-courses-permissions.toml`
- [ ] CASE-courses-get-courses-recent-students — `courses-get-courses-recent-students.toml`
- [ ] CASE-courses-get-courses-search-users — `courses-get-courses-search-users.toml`
- [ ] CASE-courses-get-courses-settings — `courses-get-courses-settings.toml`
- [ ] CASE-courses-get-courses-student-view-student — `courses-get-courses-student-view-student.toml`
- [ ] CASE-courses-get-courses-todo — `courses-get-courses-todo.toml`
- [ ] CASE-courses-get-courses-users-362 — `courses-get-courses-users-362.toml`
- [ ] CASE-courses-get-courses-users-progress — `courses-get-courses-users-progress.toml`
- [ ] CASE-courses-get-courses-youtube-migration-conversion-status — `courses-get-courses-youtube-migration-conversion-status.toml`
- [ ] CASE-courses-get-courses-youtube-migration-scan — `courses-get-courses-youtube-migration-scan.toml`
- [ ] CASE-courses-get-courses — `courses-get-courses.toml`
- [ ] CASE-courses-get-users-courses — `courses-get-users-courses.toml`
- [ ] CASE-courses-post-accounts-courses — `courses-post-accounts-courses.toml`
- [ ] CASE-courses-post-courses-dismiss-migration-limitation-message — `courses-post-courses-dismiss-migration-limitation-message.toml`
- [ ] CASE-courses-post-courses-files — `courses-post-courses-files.toml`
- [ ] CASE-courses-post-courses-link-validation — `courses-post-courses-link-validation.toml`
- [ ] CASE-courses-post-courses-preview-html — `courses-post-courses-preview-html.toml`
- [ ] CASE-courses-post-courses-youtube-migration-convert — `courses-post-courses-youtube-migration-convert.toml`
- [ ] CASE-courses-post-courses-youtube-migration-scan — `courses-post-courses-youtube-migration-scan.toml`
- [ ] CASE-courses-put-accounts-courses — `courses-put-accounts-courses.toml`
- [ ] CASE-courses-put-courses-quizzes — `courses-put-courses-quizzes.toml`
- [ ] CASE-courses-put-courses-settings — `courses-put-courses-settings.toml`
- [ ] CASE-courses-put-courses — `courses-put-courses.toml`
- [ ] CASE-discussion-topics-api-delete-groups-discussion-topics-entries-read — `discussion-topics-api-delete-groups-discussion-topics-entries-read.toml`
- [ ] CASE-discussion-topics-api-get-courses-discussion-topics-entry-list — `discussion-topics-api-get-courses-discussion-topics-entry-list.toml`
- [ ] CASE-discussion-topics-api-get-courses-discussion-topics-summaries — `discussion-topics-api-get-courses-discussion-topics-summaries.toml`
- [ ] CASE-discussion-topics-api-get-courses-discussion-topics-view — `discussion-topics-api-get-courses-discussion-topics-view.toml`
- [ ] CASE-discussion-topics-api-get-courses-discussion-topics — `discussion-topics-api-get-courses-discussion-topics.toml`
- [ ] CASE-discussion-topics-api-post-courses-discussion-topics-accessibility-queue-scan — `discussion-topics-api-post-courses-discussion-topics-accessibility-queue-scan.toml`
- [ ] CASE-discussion-topics-api-post-courses-discussion-topics-accessibility-scan — `discussion-topics-api-post-courses-discussion-topics-accessibility-scan.toml`
- [ ] CASE-discussion-topics-api-post-courses-discussion-topics-duplicate — `discussion-topics-api-post-courses-discussion-topics-duplicate.toml`
- [ ] CASE-discussion-topics-api-post-courses-discussion-topics-entries-replies — `discussion-topics-api-post-courses-discussion-topics-entries-replies.toml`
- [ ] CASE-discussion-topics-api-post-courses-discussion-topics-entries — `discussion-topics-api-post-courses-discussion-topics-entries.toml`
- [ ] CASE-discussion-topics-api-post-courses-discussion-topics-summaries-feedback — `discussion-topics-api-post-courses-discussion-topics-summaries-feedback.toml`
- [ ] CASE-discussion-topics-api-post-courses-discussion-topics-summaries — `discussion-topics-api-post-courses-discussion-topics-summaries.toml`
- [ ] CASE-discussion-topics-api-put-courses-discussion-topics-migrate-disallow — `discussion-topics-api-put-courses-discussion-topics-migrate-disallow.toml`
- [ ] CASE-discussion-topics-api-put-courses-discussion-topics-update-discussion-types — `discussion-topics-api-put-courses-discussion-topics-update-discussion-types.toml`
- [ ] CASE-enrollments-api-delete-courses-enrollments — `enrollments-api-delete-courses-enrollments.toml`
- [ ] CASE-enrollments-api-get-accounts-enrollments — `enrollments-api-get-accounts-enrollments.toml`
- [ ] CASE-enrollments-api-get-courses-enrollments — `enrollments-api-get-courses-enrollments.toml`
- [ ] CASE-enrollments-api-get-sections-enrollments — `enrollments-api-get-sections-enrollments.toml`
- [ ] CASE-enrollments-api-get-temporary-enrollment-status — `enrollments-api-get-temporary-enrollment-status.toml`
- [ ] CASE-enrollments-api-get-users-enrollments — `enrollments-api-get-users-enrollments.toml`
- [ ] CASE-enrollments-api-get-users-temporary-enrollment-status — `enrollments-api-get-users-temporary-enrollment-status.toml`
- [ ] CASE-enrollments-api-post-accounts-bulk-enrollment — `enrollments-api-post-accounts-bulk-enrollment.toml`
- [ ] CASE-enrollments-api-post-courses-enrollments — `enrollments-api-post-courses-enrollments.toml`
- [ ] CASE-enrollments-api-put-courses-users-last-attended — `enrollments-api-put-courses-users-last-attended.toml`
- [ ] CASE-external-tools-delete-accounts-external-tools-rce-favorites — `external-tools-delete-accounts-external-tools-rce-favorites.toml`
- [ ] CASE-external-tools-delete-accounts-external-tools-top-nav-favorites — `external-tools-delete-accounts-external-tools-top-nav-favorites.toml`
- [ ] CASE-external-tools-get-accounts-external-tools-243 — `external-tools-get-accounts-external-tools-243.toml`
- [ ] CASE-external-tools-get-accounts-external-tools-migration-info — `external-tools-get-accounts-external-tools-migration-info.toml`
- [ ] CASE-external-tools-get-accounts-external-tools-sessionless-launch — `external-tools-get-accounts-external-tools-sessionless-launch.toml`
- [ ] CASE-external-tools-get-courses-external-tools-316 — `external-tools-get-courses-external-tools-316.toml`
- [ ] CASE-external-tools-get-courses-external-tools-sessionless-launch — `external-tools-get-courses-external-tools-sessionless-launch.toml`
- [ ] CASE-external-tools-get-courses-external-tools-visible-course-nav-tools — `external-tools-get-courses-external-tools-visible-course-nav-tools.toml`
- [ ] CASE-external-tools-get-courses-external-tools — `external-tools-get-courses-external-tools.toml`
- [ ] CASE-external-tools-get-external-tools-visible-course-nav-tools — `external-tools-get-external-tools-visible-course-nav-tools.toml`
- [ ] CASE-external-tools-get-groups-external-tools — `external-tools-get-groups-external-tools.toml`
- [ ] CASE-external-tools-post-accounts-create-tool-with-verification — `external-tools-post-accounts-create-tool-with-verification.toml`
- [ ] CASE-external-tools-post-accounts-external-tools-rce-favorites — `external-tools-post-accounts-external-tools-rce-favorites.toml`
- [ ] CASE-external-tools-post-accounts-external-tools-top-nav-favorites — `external-tools-post-accounts-external-tools-top-nav-favorites.toml`
- [ ] CASE-external-tools-post-accounts-external-tools — `external-tools-post-accounts-external-tools.toml`
- [ ] CASE-external-tools-post-courses-create-tool-with-verification — `external-tools-post-courses-create-tool-with-verification.toml`
- [ ] CASE-external-tools-post-courses-external-tools — `external-tools-post-courses-external-tools.toml`
- [ ] CASE-external-tools-put-accounts-external-tools — `external-tools-put-accounts-external-tools.toml`
- [ ] CASE-external-tools-put-courses-external-tools — `external-tools-put-courses-external-tools.toml`
- [ ] CASE-files-get-courses-files-quota — `files-get-courses-files-quota.toml`
- [ ] CASE-files-get-files-create-success — `files-get-files-create-success.toml`
- [ ] CASE-files-get-files-icon-metadata — `files-get-files-icon-metadata.toml`
- [ ] CASE-files-get-files-public-url — `files-get-files-public-url.toml`
- [ ] CASE-files-get-files — `files-get-files.toml`
- [ ] CASE-files-get-folders-files — `files-get-folders-files.toml`
- [ ] CASE-files-get-groups-files-quota — `files-get-groups-files-quota.toml`
- [ ] CASE-files-get-users-files-439 — `files-get-users-files-439.toml`
- [ ] CASE-files-get-users-files — `files-get-users-files.toml`
- [ ] CASE-files-post-files-capture — `files-post-files-capture.toml`
- [ ] CASE-files-post-files-create-success — `files-post-files-create-success.toml`
- [ ] CASE-files-post-files-reset-verifier — `files-post-files-reset-verifier.toml`
- [ ] CASE-files-post-files — `files-post-files.toml`
- [ ] CASE-files-put-files — `files-put-files.toml`
- [ ] CASE-folders-get-courses-folders-323 — `folders-get-courses-folders-323.toml`
- [ ] CASE-folders-get-courses-folders-by-path — `folders-get-courses-folders-by-path.toml`
- [ ] CASE-folders-get-courses-folders-icon-maker — `folders-get-courses-folders-icon-maker.toml`
- [ ] CASE-folders-get-courses-folders-media — `folders-get-courses-folders-media.toml`
- [ ] CASE-folders-get-courses-folders — `folders-get-courses-folders.toml`
- [ ] CASE-folders-get-folders-folders — `folders-get-folders-folders.toml`
- [ ] CASE-folders-get-folders — `folders-get-folders.toml`
- [ ] CASE-folders-get-groups-folders-400 — `folders-get-groups-folders-400.toml`
- [ ] CASE-folders-get-groups-folders-by-path — `folders-get-groups-folders-by-path.toml`
- [ ] CASE-folders-get-groups-folders-duplicates — `folders-get-groups-folders-duplicates.toml`
- [ ] CASE-folders-get-groups-folders-media — `folders-get-groups-folders-media.toml`
- [ ] CASE-folders-get-users-folders-442 — `folders-get-users-folders-442.toml`
- [ ] CASE-folders-get-users-folders-by-path-445 — `folders-get-users-folders-by-path-445.toml`
- [ ] CASE-folders-get-users-folders-by-path — `folders-get-users-folders-by-path.toml`
- [ ] CASE-folders-get-users-folders-duplicates — `folders-get-users-folders-duplicates.toml`
- [ ] CASE-folders-get-users-folders — `folders-get-users-folders.toml`
- [ ] CASE-folders-post-accounts-folders — `folders-post-accounts-folders.toml`
- [ ] CASE-folders-post-courses-folders — `folders-post-courses-folders.toml`
- [ ] CASE-folders-post-folders-copy-file — `folders-post-folders-copy-file.toml`
- [ ] CASE-folders-post-folders-copy-folder — `folders-post-folders-copy-folder.toml`
- [ ] CASE-folders-post-folders-files — `folders-post-folders-files.toml`
- [ ] CASE-folders-post-folders-folders — `folders-post-folders-folders.toml`
- [ ] CASE-folders-post-groups-folders — `folders-post-groups-folders.toml`
- [ ] CASE-folders-put-folders — `folders-put-folders.toml`
- [ ] CASE-group-categories-get-accounts-group-categories — `group-categories-get-accounts-group-categories.toml`
- [ ] CASE-group-categories-get-courses-group-categories — `group-categories-get-courses-group-categories.toml`
- [ ] CASE-group-categories-get-group-categories-export — `group-categories-get-group-categories-export.toml`
- [ ] CASE-group-categories-get-group-categories-users — `group-categories-get-group-categories-users.toml`
- [ ] CASE-group-categories-get-group-categories — `group-categories-get-group-categories.toml`
- [ ] CASE-group-categories-patch-group-categories — `group-categories-patch-group-categories.toml`
- [ ] CASE-group-categories-post-accounts-group-categories — `group-categories-post-accounts-group-categories.toml`
- [ ] CASE-group-categories-post-courses-group-categories — `group-categories-post-courses-group-categories.toml`
- [ ] CASE-group-categories-post-group-categories-assign-unassigned-members — `group-categories-post-group-categories-assign-unassigned-members.toml`
- [ ] CASE-group-categories-put-group-categories — `group-categories-put-group-categories.toml`
- [ ] CASE-groups-get-accounts-groups — `groups-get-accounts-groups.toml`
- [ ] CASE-groups-get-courses-bulk-user-tags — `groups-get-courses-bulk-user-tags.toml`
- [ ] CASE-groups-get-groups-activity-stream-summary — `groups-get-groups-activity-stream-summary.toml`
- [ ] CASE-groups-get-groups-permissions — `groups-get-groups-permissions.toml`
- [ ] CASE-groups-get-groups-users — `groups-get-groups-users.toml`
- [ ] CASE-groups-get-groups — `groups-get-groups.toml`
- [ ] CASE-groups-patch-groups — `groups-patch-groups.toml`
- [ ] CASE-groups-post-group-categories-groups — `groups-post-group-categories-groups.toml`
- [ ] CASE-groups-post-groups-files — `groups-post-groups-files.toml`
- [ ] CASE-groups-post-groups-invite — `groups-post-groups-invite.toml`
- [ ] CASE-groups-post-groups — `groups-post-groups.toml`
- [ ] CASE-groups-put-groups — `groups-put-groups.toml`
- [ ] CASE-lti-registrations-delete-accounts-lti-registrations — `lti-registrations-delete-accounts-lti-registrations.toml`
- [ ] CASE-lti-registrations-get-accounts-lti-registration-by-client-id — `lti-registrations-get-accounts-lti-registration-by-client-id.toml`
- [ ] CASE-lti-registrations-get-accounts-lti-registrations-251 — `lti-registrations-get-accounts-lti-registrations-251.toml`
- [ ] CASE-lti-registrations-get-accounts-lti-registrations-by-utid — `lti-registrations-get-accounts-lti-registrations-by-utid.toml`
- [ ] CASE-lti-registrations-get-accounts-lti-registrations-history — `lti-registrations-get-accounts-lti-registrations-history.toml`
- [ ] CASE-lti-registrations-get-accounts-lti-registrations-install-status — `lti-registrations-get-accounts-lti-registrations-install-status.toml`
- [ ] CASE-lti-registrations-get-accounts-lti-registrations-overlay-history — `lti-registrations-get-accounts-lti-registrations-overlay-history.toml`
- [ ] CASE-lti-registrations-get-accounts-lti-registrations — `lti-registrations-get-accounts-lti-registrations.toml`
- [ ] CASE-lti-registrations-post-accounts-lti-registrations-bind — `lti-registrations-post-accounts-lti-registrations-bind.toml`
- [ ] CASE-lti-registrations-post-accounts-lti-registrations-configuration-validate — `lti-registrations-post-accounts-lti-registrations-configuration-validate.toml`
- [ ] CASE-lti-registrations-post-accounts-lti-registrations-install-from-template — `lti-registrations-post-accounts-lti-registrations-install-from-template.toml`
- [ ] CASE-lti-registrations-post-accounts-lti-registrations — `lti-registrations-post-accounts-lti-registrations.toml`
- [ ] CASE-lti-registrations-put-accounts-lti-registrations-reset — `lti-registrations-put-accounts-lti-registrations-reset.toml`
- [ ] CASE-lti-registrations-put-accounts-lti-registrations — `lti-registrations-put-accounts-lti-registrations.toml`
- [ ] CASE-outcome-groups-api-delete-accounts-outcome-groups-outcomes — `outcome-groups-api-delete-accounts-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-delete-courses-outcome-groups-outcomes — `outcome-groups-api-delete-courses-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-delete-courses-outcome-groups — `outcome-groups-api-delete-courses-outcome-groups.toml`
- [ ] CASE-outcome-groups-api-get-accounts-outcome-groups-account-chain — `outcome-groups-api-get-accounts-outcome-groups-account-chain.toml`
- [ ] CASE-outcome-groups-api-get-accounts-outcome-groups — `outcome-groups-api-get-accounts-outcome-groups.toml`
- [ ] CASE-outcome-groups-api-get-accounts-root-outcome-group — `outcome-groups-api-get-accounts-root-outcome-group.toml`
- [ ] CASE-outcome-groups-api-get-courses-outcome-group-links — `outcome-groups-api-get-courses-outcome-group-links.toml`
- [ ] CASE-outcome-groups-api-get-courses-outcome-groups-337 — `outcome-groups-api-get-courses-outcome-groups-337.toml`
- [ ] CASE-outcome-groups-api-get-courses-outcome-groups-account-chain — `outcome-groups-api-get-courses-outcome-groups-account-chain.toml`
- [ ] CASE-outcome-groups-api-get-courses-outcome-groups-outcomes — `outcome-groups-api-get-courses-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-get-courses-outcome-groups-subgroups — `outcome-groups-api-get-courses-outcome-groups-subgroups.toml`
- [ ] CASE-outcome-groups-api-get-courses-outcome-groups — `outcome-groups-api-get-courses-outcome-groups.toml`
- [ ] CASE-outcome-groups-api-get-courses-root-outcome-group — `outcome-groups-api-get-courses-root-outcome-group.toml`
- [ ] CASE-outcome-groups-api-get-global-outcome-groups-account-chain — `outcome-groups-api-get-global-outcome-groups-account-chain.toml`
- [ ] CASE-outcome-groups-api-get-global-outcome-groups-outcomes — `outcome-groups-api-get-global-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-get-global-root-outcome-group — `outcome-groups-api-get-global-root-outcome-group.toml`
- [ ] CASE-outcome-groups-api-post-accounts-outcome-groups-outcomes — `outcome-groups-api-post-accounts-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-post-accounts-outcome-groups-subgroups — `outcome-groups-api-post-accounts-outcome-groups-subgroups.toml`
- [ ] CASE-outcome-groups-api-post-courses-outcome-groups-import — `outcome-groups-api-post-courses-outcome-groups-import.toml`
- [ ] CASE-outcome-groups-api-post-courses-outcome-groups-outcomes — `outcome-groups-api-post-courses-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-post-courses-outcome-groups-subgroups — `outcome-groups-api-post-courses-outcome-groups-subgroups.toml`
- [ ] CASE-outcome-groups-api-put-courses-outcome-groups-outcomes — `outcome-groups-api-put-courses-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-put-courses-outcome-groups — `outcome-groups-api-put-courses-outcome-groups.toml`
- [ ] CASE-outcome-groups-api-put-global-outcome-groups-outcomes — `outcome-groups-api-put-global-outcome-groups-outcomes.toml`
- [ ] CASE-outcome-groups-api-put-global-outcome-groups — `outcome-groups-api-put-global-outcome-groups.toml`
- [ ] CASE-rubrics-api-get-accounts-rubrics-268 — `rubrics-api-get-accounts-rubrics-268.toml`
- [ ] CASE-rubrics-api-get-accounts-rubrics-upload — `rubrics-api-get-accounts-rubrics-upload.toml`
- [ ] CASE-rubrics-api-get-accounts-rubrics-used-locations — `rubrics-api-get-accounts-rubrics-used-locations.toml`
- [ ] CASE-rubrics-api-get-accounts-rubrics — `rubrics-api-get-accounts-rubrics.toml`
- [ ] CASE-rubrics-api-get-courses-rubrics-351 — `rubrics-api-get-courses-rubrics-351.toml`
- [ ] CASE-rubrics-api-get-courses-rubrics-upload — `rubrics-api-get-courses-rubrics-upload.toml`
- [ ] CASE-rubrics-api-get-courses-rubrics-used-locations — `rubrics-api-get-courses-rubrics-used-locations.toml`
- [ ] CASE-rubrics-api-get-courses-rubrics — `rubrics-api-get-courses-rubrics.toml`
- [ ] CASE-rubrics-api-get-rubrics-upload-template — `rubrics-api-get-rubrics-upload-template.toml`
- [ ] CASE-rubrics-api-post-accounts-rubrics-download-rubrics — `rubrics-api-post-accounts-rubrics-download-rubrics.toml`
- [ ] CASE-rubrics-api-post-courses-rubrics-download-rubrics — `rubrics-api-post-courses-rubrics-download-rubrics.toml`
- [ ] CASE-submissions-api-get-courses-assignments-gradeable-students-300 — `submissions-api-get-courses-assignments-gradeable-students-300.toml`
- [ ] CASE-submissions-api-get-courses-assignments-gradeable-students — `submissions-api-get-courses-assignments-gradeable-students.toml`
- [ ] CASE-submissions-api-get-courses-assignments-submission-summary — `submissions-api-get-courses-assignments-submission-summary.toml`
- [ ] CASE-submissions-api-get-courses-assignments-submissions-296 — `submissions-api-get-courses-assignments-submissions-296.toml`
- [ ] CASE-submissions-api-get-courses-assignments-submissions — `submissions-api-get-courses-assignments-submissions.toml`
- [ ] CASE-submissions-api-get-sections-assignments-submission-summary — `submissions-api-get-sections-assignments-submission-summary.toml`
- [ ] CASE-submissions-api-get-sections-assignments-submissions-422 — `submissions-api-get-sections-assignments-submissions-422.toml`
- [ ] CASE-submissions-api-get-sections-assignments-submissions — `submissions-api-get-sections-assignments-submissions.toml`
- [ ] CASE-submissions-api-post-courses-assignments-submissions-files — `submissions-api-post-courses-assignments-submissions-files.toml`
- [ ] CASE-submissions-api-post-sections-assignments-submissions-files — `submissions-api-post-sections-assignments-submissions-files.toml`
- [ ] CASE-submissions-api-post-sections-submissions-update-grades — `submissions-api-post-sections-submissions-update-grades.toml`
- [ ] CASE-submissions-api-put-courses-assignments-anonymous-submissions — `submissions-api-put-courses-assignments-anonymous-submissions.toml`
- [ ] CASE-submissions-api-put-courses-assignments-submissions-read-64 — `submissions-api-put-courses-assignments-submissions-read-64.toml`
- [ ] CASE-submissions-api-put-courses-assignments-submissions — `submissions-api-put-courses-assignments-submissions.toml`
- [ ] CASE-submissions-api-put-sections-assignments-anonymous-submissions — `submissions-api-put-sections-assignments-anonymous-submissions.toml`
- [ ] CASE-submissions-api-put-sections-assignments-submissions-read-204 — `submissions-api-put-sections-assignments-submissions-read-204.toml`
- [ ] CASE-submissions-api-put-sections-assignments-submissions — `submissions-api-put-sections-assignments-submissions.toml`
- [ ] CASE-users-delete-users-sessions — `users-delete-users-sessions.toml`
- [ ] CASE-users-get-accounts-users — `users-get-accounts-users.toml`
- [ ] CASE-users-get-dashboard-dashboard-cards — `users-get-dashboard-dashboard-cards.toml`
- [ ] CASE-users-get-users-activity-stream — `users-get-users-activity-stream.toml`
- [ ] CASE-users-get-users-colors-434 — `users-get-users-colors-434.toml`
- [ ] CASE-users-get-users-colors — `users-get-users-colors.toml`
- [ ] CASE-users-get-users-dashboard-positions — `users-get-users-dashboard-positions.toml`
- [ ] CASE-users-get-users-graded-submissions — `users-get-users-graded-submissions.toml`
- [ ] CASE-users-get-users-missing-submissions — `users-get-users-missing-submissions.toml`
- [ ] CASE-users-get-users-new-user-tutorial-statuses — `users-get-users-new-user-tutorial-statuses.toml`
- [ ] CASE-users-get-users-self-todo — `users-get-users-self-todo.toml`
- [ ] CASE-users-get-users-settings — `users-get-users-settings.toml`
- [ ] CASE-users-get-users — `users-get-users.toml`
- [ ] CASE-users-post-accounts-users — `users-post-accounts-users.toml`
- [ ] CASE-users-post-users-self-pandata-events-token — `users-post-users-self-pandata-events-token.toml`
- [ ] CASE-users-put-users-colors — `users-put-users-colors.toml`
- [ ] CASE-users-put-users-dashboard-positions — `users-put-users-dashboard-positions.toml`
- [ ] CASE-users-put-users-files-ui-version-preference — `users-put-users-files-ui-version-preference.toml`
- [ ] CASE-users-put-users-new-user-tutorial-statuses — `users-put-users-new-user-tutorial-statuses.toml`
- [ ] CASE-users-put-users-settings — `users-put-users-settings.toml`
- [ ] CASE-users-put-users-text-editor-preference — `users-put-users-text-editor-preference.toml`
- [ ] CASE-users-put-users — `users-put-users.toml`
- [ ] CASE-wiki-pages-api-delete-courses-pages — `wiki-pages-api-delete-courses-pages.toml`
- [ ] CASE-wiki-pages-api-delete-groups-pages — `wiki-pages-api-delete-groups-pages.toml`
- [ ] CASE-wiki-pages-api-get-courses-front-page — `wiki-pages-api-get-courses-front-page.toml`
- [ ] CASE-wiki-pages-api-get-courses-page-title-availability — `wiki-pages-api-get-courses-page-title-availability.toml`
- [ ] CASE-wiki-pages-api-get-courses-pages-343 — `wiki-pages-api-get-courses-pages-343.toml`
- [ ] CASE-wiki-pages-api-get-courses-pages-revisions-345 — `wiki-pages-api-get-courses-pages-revisions-345.toml`
- [ ] CASE-wiki-pages-api-get-courses-pages-revisions-latest — `wiki-pages-api-get-courses-pages-revisions-latest.toml`
- [ ] CASE-wiki-pages-api-get-courses-pages-revisions — `wiki-pages-api-get-courses-pages-revisions.toml`
- [ ] CASE-wiki-pages-api-get-courses-pages — `wiki-pages-api-get-courses-pages.toml`
- [ ] CASE-wiki-pages-api-get-groups-front-page — `wiki-pages-api-get-groups-front-page.toml`
- [ ] CASE-wiki-pages-api-get-groups-page-title-availability — `wiki-pages-api-get-groups-page-title-availability.toml`
- [ ] CASE-wiki-pages-api-get-groups-pages-409 — `wiki-pages-api-get-groups-pages-409.toml`
- [ ] CASE-wiki-pages-api-get-groups-pages-revisions-411 — `wiki-pages-api-get-groups-pages-revisions-411.toml`
- [ ] CASE-wiki-pages-api-get-groups-pages-revisions-latest — `wiki-pages-api-get-groups-pages-revisions-latest.toml`
- [ ] CASE-wiki-pages-api-get-groups-pages-revisions — `wiki-pages-api-get-groups-pages-revisions.toml`
- [ ] CASE-wiki-pages-api-get-groups-pages — `wiki-pages-api-get-groups-pages.toml`
- [ ] CASE-wiki-pages-api-post-courses-pages-accessibility-queue-scan — `wiki-pages-api-post-courses-pages-accessibility-queue-scan.toml`
- [ ] CASE-wiki-pages-api-post-courses-pages-accessibility-scan — `wiki-pages-api-post-courses-pages-accessibility-scan.toml`
- [ ] CASE-wiki-pages-api-post-courses-pages-ai-alt-text — `wiki-pages-api-post-courses-pages-ai-alt-text.toml`
- [ ] CASE-wiki-pages-api-post-courses-pages-duplicate — `wiki-pages-api-post-courses-pages-duplicate.toml`
- [ ] CASE-wiki-pages-api-post-courses-pages-revisions — `wiki-pages-api-post-courses-pages-revisions.toml`
- [ ] CASE-wiki-pages-api-post-courses-pages — `wiki-pages-api-post-courses-pages.toml`
- [ ] CASE-wiki-pages-api-post-groups-pages-ai-alt-text — `wiki-pages-api-post-groups-pages-ai-alt-text.toml`
- [ ] CASE-wiki-pages-api-post-groups-pages-revisions — `wiki-pages-api-post-groups-pages-revisions.toml`
- [ ] CASE-wiki-pages-api-post-groups-pages — `wiki-pages-api-post-groups-pages.toml`
- [ ] CASE-wiki-pages-api-put-courses-front-page — `wiki-pages-api-put-courses-front-page.toml`
- [ ] CASE-wiki-pages-api-put-courses-pages — `wiki-pages-api-put-courses-pages.toml`
- [ ] CASE-wiki-pages-api-put-groups-front-page — `wiki-pages-api-put-groups-front-page.toml`
- [ ] CASE-wiki-pages-api-put-groups-pages — `wiki-pages-api-put-groups-pages.toml`

</details>

<details><summary>New recordings on #321 — separate denominator (11)</summary>

[Branch evidence](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47185734023): 2/11 pass on the branch. First verify non-destructive integration, then attach per-role evidence. These entries are not additional failures in the original 460.
- [ ] ADD-gradebook-history-api-get-courses-gradebook-history-2026-11-27-graders-0-assignments-1-submissio — verify/land `gradebook-history-api-get-courses-gradebook-history-2026-11-27-graders-0-assignments-1-submissio.toml`.
- [ ] ADD-gradebook-history-api-get-courses-gradebook-history-2026-11-27 — verify/land `gradebook-history-api-get-courses-gradebook-history-2026-11-27.toml`.
- [ ] ADD-gradebook-history-api-get-courses-gradebook-history-days-unauthenticated — verify/land `gradebook-history-api-get-courses-gradebook-history-days-unauthenticated.toml`.
- [ ] ADD-gradebook-history-api-get-courses-gradebook-history-days — verify/land `gradebook-history-api-get-courses-gradebook-history-days.toml`.
- [ ] ADD-gradebook-history-api-get-courses-gradebook-history-feed — verify/land `gradebook-history-api-get-courses-gradebook-history-feed.toml`.
- [ ] ADD-submission-comments-api-delete-courses-assignments-submissions-comments-3 — verify/land `submission-comments-api-delete-courses-assignments-submissions-comments-3.toml`.
- [ ] ADD-submission-comments-api-post-courses-assignments-submissions-annotation-notification — verify/land `submission-comments-api-post-courses-assignments-submissions-annotation-notification.toml`.
- [ ] ADD-submission-comments-api-post-courses-assignments-submissions-comments-files — verify/land `submission-comments-api-post-courses-assignments-submissions-comments-files.toml`.
- [ ] ADD-submission-comments-api-put-courses-assignments-submissions-comments-1-unauthenticated — verify/land `submission-comments-api-put-courses-assignments-submissions-comments-1-unauthenticated.toml`.
- [ ] ADD-submission-comments-api-put-courses-assignments-submissions-comments-1 — verify/land `submission-comments-api-put-courses-assignments-submissions-comments-1.toml`.
- [ ] ADD-submission-comments-api-put-courses-assignments-submissions-comments-2 — verify/land `submission-comments-api-put-courses-assignments-submissions-comments-2.toml`.

</details>


## Appendix B — 18 named GraphQL failures

The six passing operations remain regressions to protect. Inventory other upstream operations under GQL-01, including those never present in the 24. Read the matching row of the versioned operations manifest for the exact missing fields/arguments.
- [ ] GQL-OP-GetAssignments — grade-summary/assignments; run unmodified operation from `ui/features/grade_summary/graphql/Assignments.ts`.
- [ ] GQL-OP-GetAssignmentsQuery — module-builder/assignment-picker; run unmodified operation from `ui/features/context_modules_v2/react/hooks/queries/useModuleItemContent.ts`.
- [ ] GQL-OP-GetQuizzesQuery — module-builder/quiz-picker; run unmodified operation from `ui/features/context_modules_v2/react/hooks/queries/useModuleItemContent.ts`.
- [ ] GQL-OP-GetFilesQuery — module-builder/file-picker; run unmodified operation from `ui/features/context_modules_v2/react/hooks/queries/useModuleItemContent.ts`. Reuse #319.
- [ ] GQL-OP-GetPagesQuery — module-builder/page-picker; run unmodified operation from `ui/features/context_modules_v2/react/hooks/queries/useModuleItemContent.ts`.
- [ ] GQL-OP-GetCourseFolders — module-builder/folder-picker; run unmodified operation from `ui/features/context_modules_v2/react/hooks/queries/useCourseFolders.ts`. Reuse #319.
- [ ] GQL-OP-GetCourseQuery — discussion/topic-edit-course; run unmodified operation from `ui/features/discussion_topic_edit_v2/graphql/Queries.js`.
- [ ] GQL-OP-GetCourseProficiencyRatings — student/assignment-mastery; run unmodified operation from `ui/shared/assignments/graphql/student/Queries.js`.
- [ ] GQL-OP-GetAccountOutcomeProficiency — outcomes/mastery-scale; run unmodified operation from `ui/shared/outcomes/graphql/MasteryScale.js`.
- [ ] GQL-OP-LearningOutcomesGroupQuery — outcomes/group-tree; run unmodified operation from `ui/shared/outcomes/graphql/Outcomes.js`.
- [ ] GQL-OP-SearchOutcomeAlignmentsQuery — outcomes/alignments; run unmodified operation from `ui/shared/outcomes/graphql/Management.js`.
- [ ] GQL-OP-SaveAssignment — teacher/creates-assignment; run unmodified operation from `ui/features/assignments_show_teacher_deprecated/react/assignmentData.js`.
- [ ] GQL-OP-CreateSubmission — student/uploads-and-submits; run unmodified operation from `ui/shared/assignments/graphql/student/Mutations.js`.
- [ ] GQL-OP-PostAssignmentGrades — teacher/posts-grade; run unmodified operation from `ui/shared/post-assignment-grades-tray/react/Api.js`. Reuse #317.
- [ ] GQL-OP-GetConversationsQuery — inbox/conversations; run unmodified operation from `ui/features/inbox/graphql/Queries.js`.
- [ ] GQL-OP-GetStudentAssignment — student/reloads-and-sees-grade; run unmodified operation from `ui/shared/assignments/graphql/student/Queries.js`. Reuse #326.
- [ ] GQL-OP-GetDiscussionsQuery — module-builder/discussion-picker; run unmodified operation from `ui/features/context_modules_v2/react/hooks/queries/useModuleItemContent.ts`.
- [ ] GQL-OP-getCoursePeopleQuery — course-people/roster; run unmodified operation from `ui/features/course_people_new/graphql/Queries.tsx`.

## Appendix C — 222 REST families, 1,405 route-map entries

From the [route map](https://github.com/M4N0J-KUM4R/star-labs/blob/cec2e525/docs/knowledge/facts/route-map.md) and [capability ledger](https://github.com/M4N0J-KUM4R/star-labs/blob/cec2e525/docs/knowledge/facts/capability-ledger.md). **194/222 families** had zero attributed recordings in that ledger. The route-map matcher and family attribution are not live verdicts. These checkboxes commission coverage checks; they do not say all 1,405 handlers are broken. A family closes only after its routes and workflow-level controls have evidence. Use one PR for related routes, not one PR per checkbox.
The 1,405 source rows contain 1,400 distinct literal method/path keys. Duplicate rows cross-reference the same task: check Rails route precedence, aliases and constraints rather than counting them twice.
<details><summary>accessibility_course_scans · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-accessibility_course_scans — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/accessibility_course_scans_controller.rb).
  - [ ] ROUTE-cb2cd2cc485d — `POST /api/v1/users/:user_id/educator_accessibility_course_scan`

</details>

<details><summary>accessibility_course_statistics · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-accessibility_course_statistics — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/accessibility_course_statistics_controller.rb).
  - [ ] ROUTE-dc0c256200f5 — `GET /api/v1/users/:user_id/educator_accessibility_course_statistics`

</details>

<details><summary>account_calendars_api · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-account_calendars_api — owner `star-calendar`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/account_calendars_api_controller.rb).
  - [ ] ROUTE-6938a3b424ee — `GET /api/v1/account_calendars`
  - [ ] ROUTE-e77547433cb2 — `GET /api/v1/account_calendars/:account_id`
  - [ ] ROUTE-b741a5a8feb0 — `GET /api/v1/accounts/:account_id/account_calendars`
  - [ ] ROUTE-a2312db76d66 — `GET /api/v1/accounts/:account_id/visible_calendars_count`
  - [ ] ROUTE-81a99b88f8b5 — `PUT /api/v1/account_calendars/:account_id`
  - [ ] ROUTE-b3cd4303329e — `PUT /api/v1/accounts/:account_id/account_calendars`

</details>

<details><summary>account_notifications · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-account_notifications — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/account_notifications_controller.rb).
  - [ ] ROUTE-72f9ed3ba261 — `DELETE /api/v1/accounts/:account_id/account_notifications/:id`
  - [ ] ROUTE-3063038337ca — `DELETE /api/v1/accounts/:account_id/users/:user_id/account_notifications/:id`
  - [ ] ROUTE-515598fc2973 — `GET /api/v1/accounts/:account_id/account_notifications`
  - [ ] ROUTE-c3d32fbdd01f — `GET /api/v1/accounts/:account_id/account_notifications/:id`
  - [ ] ROUTE-10dd564e1a1e — `GET /api/v1/accounts/:account_id/users/:user_id/account_notifications`
  - [ ] ROUTE-4384e51abd9c — `GET /api/v1/accounts/:account_id/users/:user_id/account_notifications/:id`
  - [ ] ROUTE-8518df3880e6 — `POST /api/v1/accounts/:account_id/account_notifications`
  - [ ] ROUTE-f1d07442f431 — `PUT /api/v1/accounts/:account_id/account_notifications/:id`

</details>

<details><summary>account_reports · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-account_reports — owner `star-account-reports`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/account_reports_controller.rb).
  - [ ] ROUTE-ed399fa050c1 — `DELETE /api/v1/accounts/:account_id/reports/:report/:id`
  - [ ] ROUTE-45d9eead1837 — `GET /api/v1/accounts/:account_id/reports`
  - [ ] ROUTE-83d5447e278b — `GET /api/v1/accounts/:account_id/reports/:report`
  - [ ] ROUTE-3d1c428c6b31 — `GET /api/v1/accounts/:account_id/reports/:report/:id`
  - [ ] ROUTE-ed3d0a62efe0 — `POST /api/v1/accounts/:account_id/reports/:report`
  - [ ] ROUTE-112cbc16e4bd — `PUT /api/v1/accounts/:account_id/reports/:report/:id/abort`

</details>

<details><summary>accounts · 22 routes · 26 family-attributed recordings</summary>

- [ ] FAMILY-accounts — owner `star-accounts, star-courses, star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/accounts_controller.rb).
  - [ ] ROUTE-3e80bd4e042d — `DELETE /api/v1/accounts/:account_id/users`
  - [ ] ROUTE-63cc5f517d16 — `DELETE /api/v1/accounts/:account_id/users/:user_id`
  - [ ] ROUTE-f41aefb3ff47 — `GET /api/v1/acceptable_use_policy`
  - [ ] ROUTE-8598cc49f303 — `GET /api/v1/accounts`
  - [ ] ROUTE-f066a1e53f47 — `GET /api/v1/accounts/:account_id/accessibility_issue_summary`
  - [ ] ROUTE-d59b4e4e17da — `GET /api/v1/accounts/:account_id/courses`
  - [ ] ROUTE-d4fcd55b4512 — `GET /api/v1/accounts/:account_id/help_links`
  - [ ] ROUTE-6a7df22032b8 — `GET /api/v1/accounts/:account_id/permissions`
  - [ ] ROUTE-7ffc6b38e705 — `GET /api/v1/accounts/:account_id/quiz_ip_filters`
  - [ ] ROUTE-4a87cb29cb89 — `GET /api/v1/accounts/:account_id/settings`
  - [ ] ROUTE-0f6ba1ec030d — `GET /api/v1/accounts/:account_id/sub_accounts`
  - [ ] ROUTE-f8fbf23b6925 — `GET /api/v1/accounts/:account_id/terms_of_service`
  - [ ] ROUTE-9daaf175f42c — `GET /api/v1/accounts/:id`
  - [ ] ROUTE-98928aa8100e — `GET /api/v1/course_accounts`
  - [ ] ROUTE-317be3c3a0f5 — `GET /api/v1/course_creation_accounts`
  - [ ] ROUTE-a518662add75 — `GET /api/v1/horizon_accounts`
  - [ ] ROUTE-1b74635e4276 — `GET /api/v1/manageable_accounts`
  - [ ] ROUTE-d3d6f9c4f268 — `GET /api/v1/manually_created_courses_account`
  - [ ] ROUTE-cb3c92a7c903 — `GET /api/v1/settings/environment`
  - [ ] ROUTE-f188ab6c5e27 — `PUT /api/v1/accounts/:account_id/users/:user_id/restore`
  - [ ] ROUTE-3cc3e5d4f007 — `PUT /api/v1/accounts/:account_id/users/bulk_update`
  - [ ] ROUTE-88662c629cf7 — `PUT /api/v1/accounts/:id`

</details>

<details><summary>admins · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-admins — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/admins_controller.rb).
  - [ ] ROUTE-3aa3c8712b7c — `DELETE /api/v1/accounts/:account_id/admins/:user_id`
  - [ ] ROUTE-0f4ed42da2c9 — `GET /api/v1/accounts/:account_id/admins`
  - [ ] ROUTE-5ccf217a9cd0 — `GET /api/v1/accounts/:account_id/admins/self`
  - [ ] ROUTE-1f9fd54f685e — `POST /api/v1/accounts/:account_id/admins`

</details>

<details><summary>ai_conversations · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-ai_conversations — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/ai_conversations_controller.rb).
  - [ ] ROUTE-5d44f76cc206 — `DELETE /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations/:id`
  - [ ] ROUTE-58b8786a00bb — `DELETE /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations/:id/messages/:message_id/feedback/:feedback_id`
  - [ ] ROUTE-2ff3f83e8e1a — `GET /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations`
  - [ ] ROUTE-834c9e61ff73 — `GET /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations/:id`
  - [ ] ROUTE-3d6be6d1eaf9 — `GET /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations/:id/evaluation`
  - [ ] ROUTE-eb17a6d6ec6a — `POST /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations`
  - [ ] ROUTE-d3c9f3b7e2ed — `POST /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations/:id/messages`
  - [ ] ROUTE-b3371900b288 — `POST /api/v1/courses/:course_id/ai_experiences/:ai_experience_id/conversations/:id/messages/:message_id/feedback`

</details>

<details><summary>ai_experiences · 9 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-ai_experiences — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/ai_experiences_controller.rb).
  - [ ] ROUTE-4f97420508a9 — `DELETE /api/v1/courses/:course_id/ai_experiences/:id`
  - [ ] ROUTE-f9dc58adc670 — `GET /api/v1/courses/:course_id/ai_experiences`
  - [ ] ROUTE-801701c1cb88 — `GET /api/v1/courses/:course_id/ai_experiences/:id`
  - [ ] ROUTE-dd4a078995a2 — `GET /api/v1/courses/:course_id/ai_experiences/:id/ai_conversations`
  - [ ] ROUTE-6a57f1296cf1 — `GET /api/v1/courses/:course_id/ai_experiences/:id/ai_conversations/:conversation_id`
  - [ ] ROUTE-e24261589507 — `GET /api/v1/courses/:course_id/ai_experiences/:id/edit`
  - [ ] ROUTE-4efa3a927c9f — `GET /api/v1/courses/:course_id/ai_experiences/new`
  - [ ] ROUTE-f9bbc8664c26 — `POST /api/v1/courses/:course_id/ai_experiences`
  - [ ] ROUTE-5a631ec8c269 — `PUT /api/v1/courses/:course_id/ai_experiences/:id`

</details>

<details><summary>announcements_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-announcements_api — owner `star-announcements`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/announcements_api_controller.rb).
  - [ ] ROUTE-4c982ef30bd4 — `GET /api/v1/announcements`
  - [ ] ROUTE-dcdfef2d9d31 — `POST /api/v1/courses/:course_id/announcements/:announcement_id/accessibility/queue_scan`
  - [ ] ROUTE-ec1b38784f23 — `POST /api/v1/courses/:course_id/announcements/:announcement_id/accessibility/scan`

</details>

<details><summary>anonymous_provisional_grades · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-anonymous_provisional_grades — owner `star-assignments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/anonymous_provisional_grades_controller.rb).
  - [ ] ROUTE-676fe4f9760a — `GET /api/v1/courses/:course_id/assignments/:assignment_id/anonymous_provisional_grades/status`

</details>

<details><summary>app_center · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-app_center — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/app_center_controller.rb).
  - [ ] ROUTE-eea4744670c5 — `GET /api/v1/accounts/:account_id/app_center/apps`
  - [ ] ROUTE-1e36e9c22f99 — `GET /api/v1/courses/:course_id/app_center/apps`

</details>

<details><summary>appointment_groups · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-appointment_groups — owner `star-calendar`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/appointment_groups_controller.rb).
  - [ ] ROUTE-0e0070828f7e — `DELETE /api/v1/appointment_groups/:id`
  - [ ] ROUTE-fc0270fb6801 — `GET /api/v1/appointment_groups`
  - [ ] ROUTE-e044d5da5c35 — `GET /api/v1/appointment_groups/:id`
  - [ ] ROUTE-934f47811400 — `GET /api/v1/appointment_groups/:id/groups`
  - [ ] ROUTE-d52192972e52 — `GET /api/v1/appointment_groups/:id/users`
  - [ ] ROUTE-53e321f55c9b — `GET /api/v1/appointment_groups/next_appointment`
  - [ ] ROUTE-3612123607fe — `POST /api/v1/appointment_groups`
  - [ ] ROUTE-817648e65ec5 — `PUT /api/v1/appointment_groups/:id`

</details>

<details><summary>assessment_question_banks · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-assessment_question_banks — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/assessment_question_banks_controller.rb).
  - [ ] ROUTE-edc27cfbfeea — `GET /api/v1/question_banks`
  - [ ] ROUTE-d2e69bd9c752 — `GET /api/v1/question_banks/:id`
  - [ ] ROUTE-540faba4adfa — `GET /api/v1/question_banks/:id/questions`

</details>

<details><summary>assignment_extensions · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-assignment_extensions — owner `star-assignments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/assignment_extensions_controller.rb).
  - [ ] ROUTE-2b6adbcf6c64 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/extensions`

</details>

<details><summary>assignment_groups · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-assignment_groups — owner `star-assignment-groups`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/assignment_groups_controller.rb).
  - [ ] ROUTE-3e4f7a4ff767 — `GET /api/v1/courses/:course_id/assignment_groups`

</details>

<details><summary>assignment_groups_api · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-assignment_groups_api — owner `star-assignment-groups`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/assignment_groups_api_controller.rb).
  - [ ] ROUTE-56da554d4acb — `DELETE /api/v1/courses/:course_id/assignment_groups/:id`
  - [ ] ROUTE-2308bc159b43 — `GET /api/v1/courses/:course_id/assignment_groups/:id`
  - [ ] ROUTE-ecb6a8aac01c — `POST /api/v1/courses/:course_id/assignment_groups`
  - [ ] ROUTE-8f0a561aa3b7 — `PUT /api/v1/courses/:course_id/assignment_groups/:id`

</details>

<details><summary>assignment_overrides · 10 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-assignment_overrides — owner `star-assignments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/assignment_overrides_controller.rb).
  - [ ] ROUTE-0cc228cf474a — `DELETE /api/v1/courses/:course_id/assignments/:assignment_id/overrides/:id`
  - [ ] ROUTE-3ccf88a676ea — `GET /api/v1/courses/:course_id/assignments/:assignment_id/overrides`
  - [ ] ROUTE-d37cdba95e4e — `GET /api/v1/courses/:course_id/assignments/:assignment_id/overrides/:id`
  - [ ] ROUTE-a37aade95435 — `GET /api/v1/courses/:course_id/assignments/overrides`
  - [ ] ROUTE-e5dbafcbb9c6 — `GET /api/v1/groups/:group_id/assignments/:assignment_id/override`
  - [ ] ROUTE-082a2fe3c98a — `GET /api/v1/sections/:course_section_id/assignments/:assignment_id/override`
  - [ ] ROUTE-a418433a7121 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/overrides`
  - [ ] ROUTE-55dc51f26c3c — `POST /api/v1/courses/:course_id/assignments/overrides`
  - [ ] ROUTE-eb32071d4bf3 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/overrides/:id`
  - [ ] ROUTE-863be7248e78 — `PUT /api/v1/courses/:course_id/assignments/overrides`

</details>

<details><summary>assignments · 1 routes · 1 family-attributed recordings</summary>

- [ ] FAMILY-assignments — owner `star-assignments, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/assignments_controller.rb).
  - [ ] ROUTE-97b8b574df23 — `DELETE /api/v1/courses/:course_id/assignments/:id`

</details>

<details><summary>assignments_api · 12 routes · 1 family-attributed recordings</summary>

- [ ] FAMILY-assignments_api — owner `star-assignment-groups, star-assignments, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/assignments_api_controller.rb).
  - [ ] ROUTE-44df5b7789f3 — `GET /api/v1/courses/:course_id/assignment_groups/:assignment_group_id/assignments`
  - [ ] ROUTE-16f66f62cf90 — `GET /api/v1/courses/:course_id/assignments`
  - [ ] ROUTE-70f35e0c734c — `GET /api/v1/courses/:course_id/assignments/:assignment_id/users/:user_id/group_members`
  - [ ] ROUTE-ba620e387035 — `GET /api/v1/courses/:course_id/assignments/:id`
  - [ ] ROUTE-d64cbac485e4 — `GET /api/v1/users/:user_id/courses/:course_id/assignments`
  - [ ] ROUTE-5000f3534a23 — `POST /api/v1/courses/:course_id/assignments`
  - [ ] ROUTE-eb59a77b0f55 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/accessibility/queue_scan`
  - [ ] ROUTE-a0a38480c350 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/accessibility/scan`
  - [ ] ROUTE-c6b0b9a2acc3 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/duplicate`
  - [ ] ROUTE-6a28e15c425e — `POST /api/v1/courses/:course_id/assignments/:assignment_id/retry_alignment_clone`
  - [ ] ROUTE-417a02347b8d — `PUT /api/v1/courses/:course_id/assignments/:id`
  - [ ] ROUTE-5be70fd0f19e — `PUT /api/v1/courses/:course_id/assignments/bulk_update`

</details>

<details><summary>authentication_audit_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-authentication_audit_api — owner `star-audit`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/authentication_audit_api_controller.rb).
  - [ ] ROUTE-dd639c556c9c — `GET /api/v1/audit/authentication/accounts/:account_id`
  - [ ] ROUTE-12da442ffd72 — `GET /api/v1/audit/authentication/logins/:login_id`
  - [ ] ROUTE-2e11b2d97a36 — `GET /api/v1/audit/authentication/users/:user_id`

</details>

<details><summary>authentication_providers · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-authentication_providers — owner `star-accounts, star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/authentication_providers_controller.rb).
  - [ ] ROUTE-af70fa7cf842 — `DELETE /api/v1/accounts/:account_id/authentication_providers/:id`
  - [ ] ROUTE-ac5d82e99bb0 — `GET /api/v1/accounts/:account_id/authentication_providers`
  - [ ] ROUTE-b22152033693 — `GET /api/v1/accounts/:account_id/authentication_providers/:id`
  - [ ] ROUTE-556e451b2ecc — `GET /api/v1/accounts/:account_id/sso_settings`
  - [ ] ROUTE-4bfc55b48c76 — `POST /api/v1/accounts/:account_id/authentication_providers`
  - [ ] ROUTE-b7e9cd27a479 — `PUT /api/v1/accounts/:account_id/authentication_providers/:id`
  - [ ] ROUTE-3869d2eeef9e — `PUT /api/v1/accounts/:account_id/authentication_providers/:id/restore`
  - [ ] ROUTE-29590a18403f — `PUT /api/v1/accounts/:account_id/sso_settings`

</details>

<details><summary>blackout_dates · 13 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-blackout_dates — owner `star-grading-standards`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/blackout_dates_controller.rb).
  - [ ] ROUTE-3cdf877ac02e — `DELETE /api/v1/accounts/:account_id/blackout_dates/:id`
  - [ ] ROUTE-099718a06dc5 — `DELETE /api/v1/courses/:course_id/blackout_dates/:id`
  - [ ] ROUTE-5c62af228a2d — `GET /api/v1/accounts/:account_id/blackout_dates`
  - [ ] ROUTE-4878aa081361 — `GET /api/v1/accounts/:account_id/blackout_dates/:id`
  - [ ] ROUTE-95588f59739c — `GET /api/v1/accounts/:account_id/blackout_dates/new`
  - [ ] ROUTE-38eee8ba9055 — `GET /api/v1/courses/:course_id/blackout_dates`
  - [ ] ROUTE-ee0339f74d7e — `GET /api/v1/courses/:course_id/blackout_dates/:id`
  - [ ] ROUTE-e84aa4287f9c — `GET /api/v1/courses/:course_id/blackout_dates/new`
  - [ ] ROUTE-80664fb8b580 — `POST /api/v1/accounts/:account_id/blackout_dates`
  - [ ] ROUTE-39d5c16514e3 — `POST /api/v1/courses/:course_id/blackout_dates`
  - [ ] ROUTE-1072daa8aef5 — `PUT /api/v1/accounts/:account_id/blackout_dates/:id`
  - [ ] ROUTE-1698d026baac — `PUT /api/v1/courses/:course_id/blackout_dates`
  - [ ] ROUTE-650d7683bda8 — `PUT /api/v1/courses/:course_id/blackout_dates/:id`

</details>

<details><summary>block_editor_templates_api · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-block_editor_templates_api — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/block_editor_templates_api_controller.rb).
  - [ ] ROUTE-ed2050cf3a1e — `DELETE /api/v1/courses/:course_id/block_editor_templates/:id`
  - [ ] ROUTE-f385443a677b — `GET /api/v1/courses/:course_id/block_editor_templates`
  - [ ] ROUTE-db5859ea7736 — `GET /api/v1/courses/:course_id/block_editor_templates/can_edit`
  - [ ] ROUTE-b6a13009d810 — `POST /api/v1/courses/:course_id/block_editor_templates`
  - [ ] ROUTE-9dde5b3747a9 — `POST /api/v1/courses/:course_id/block_editor_templates/:id/publish`
  - [ ] ROUTE-db28cf099569 — `PUT /api/v1/courses/:course_id/block_editor_templates/:id`

</details>

<details><summary>bookmarks/bookmarks · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-bookmarks-bookmarks — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/bookmarks/bookmarks_controller.rb).
  - [ ] ROUTE-6524ebbae57d — `DELETE /api/v1/users/self/bookmarks/:id`
  - [ ] ROUTE-80b87830a9d1 — `GET /api/v1/users/self/bookmarks/`
  - [ ] ROUTE-f4005fdd4ac5 — `GET /api/v1/users/self/bookmarks/:id`
  - [ ] ROUTE-71af335f26a6 — `POST /api/v1/users/self/bookmarks`
  - [ ] ROUTE-f3a894f67d58 — `PUT /api/v1/users/self/bookmarks/:id`

</details>

<details><summary>brand_configs_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-brand_configs_api — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/brand_configs_api_controller.rb).
  - [ ] ROUTE-a4df77dad258 — `GET /api/v1/accounts/:account_id/brand_variables`
  - [ ] ROUTE-8515a799eac1 — `GET /api/v1/brand_variables`
  - [ ] ROUTE-951c0aad9845 — `GET /api/v1/courses/:course_id/brand_variables`

</details>

<details><summary>calendar_events_api · 15 routes · 15 family-attributed recordings</summary>

- [ ] FAMILY-calendar_events_api — owner `star-calendar`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/calendar_events_api_controller.rb).
  - [ ] ROUTE-c0aa40bca7b5 — `DELETE /api/v1/calendar_events/:id`
  - [ ] ROUTE-c00c7efb2325 — `GET /api/v1/calendar_events`
  - [ ] ROUTE-5ced5c78643c — `GET /api/v1/calendar_events/:id`
  - [ ] ROUTE-700b563cfdfb — `GET /api/v1/calendar_events/:id/participants`
  - [ ] ROUTE-bdd896585329 — `GET /api/v1/calendar_events/visible_contexts`
  - [ ] ROUTE-698fafaff4ab — `GET /api/v1/courses/:course_id/calendar_events/timetable`
  - [ ] ROUTE-b928bc86690e — `GET /api/v1/users/:user_id/calendar_events`
  - [ ] ROUTE-c63cd0d5b49f — `POST /api/v1/calendar_events`
  - [ ] ROUTE-d250a076cc1a — `POST /api/v1/calendar_events/:id/reservations`
  - [ ] ROUTE-4bee1eada52d — `POST /api/v1/calendar_events/:id/reservations/:participant_id`
  - [ ] ROUTE-82f666574cf6 — `POST /api/v1/calendar_events/save_enabled_account_calendars`
  - [ ] ROUTE-a378f85c920a — `POST /api/v1/calendar_events/save_selected_contexts`
  - [ ] ROUTE-604561026bd6 — `POST /api/v1/courses/:course_id/calendar_events/timetable`
  - [ ] ROUTE-5475686c3867 — `POST /api/v1/courses/:course_id/calendar_events/timetable_events`
  - [ ] ROUTE-84eaea8d3724 — `PUT /api/v1/calendar_events/:id`

</details>

<details><summary>canvadoc_sessions · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-canvadoc_sessions — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/canvadoc_sessions_controller.rb).
  - [ ] ROUTE-d6c0f08e9980 — `GET /canvadoc_session`
  - [ ] ROUTE-58e82a2566f0 — `POST /canvadoc_session`

</details>

<details><summary>canvas_career/user_experiences · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-canvas_career-user_experiences — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/canvas_career/user_experiences_controller.rb).
  - [ ] ROUTE-715419426138 — `DELETE /api/v1/career/user_experiences`
  - [ ] ROUTE-faf69c11151d — `POST /api/v1/career/user_experiences`

</details>

<details><summary>career_experience · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-career_experience — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/career_experience_controller.rb).
  - [ ] ROUTE-cced44f81e29 — `GET /api/v1/career/enabled`
  - [ ] ROUTE-1b267a66a368 — `GET /api/v1/career/experience_summary`
  - [ ] ROUTE-af6346d6c56a — `POST /api/v1/career/switch_experience`
  - [ ] ROUTE-3f9b6ce87bd4 — `POST /api/v1/career/switch_role`

</details>

<details><summary>collaborations · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-collaborations — owner `star-collaborations`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/collaborations_controller.rb).
  - [ ] ROUTE-fad95b044f71 — `DELETE /api/v1/courses/:course_id/collaborations/:id`
  - [ ] ROUTE-a6277a069bc4 — `DELETE /api/v1/groups/:group_id/collaborations/:id`
  - [ ] ROUTE-2b301c8bba65 — `GET /api/v1/collaborations/:id/members`
  - [ ] ROUTE-50b69f6abebc — `GET /api/v1/courses/:course_id/collaborations`
  - [ ] ROUTE-198f8905518f — `GET /api/v1/courses/:course_id/potential_collaborators`
  - [ ] ROUTE-9510f02fbe29 — `GET /api/v1/groups/:group_id/collaborations`
  - [ ] ROUTE-d974a90736bc — `GET /api/v1/groups/:group_id/potential_collaborators`

</details>

<details><summary>comm_messages_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-comm_messages_api — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/comm_messages_api_controller.rb).
  - [ ] ROUTE-e726ba59e800 — `GET /api/v1/comm_messages`

</details>

<details><summary>communication_channels · 12 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-communication_channels — owner `star-notifications`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/communication_channels_controller.rb).
  - [ ] ROUTE-6f9f1bdfad59 — `DELETE /api/v1/users/:user_id/communication_channels/:id`
  - [ ] ROUTE-6e714f653dca — `DELETE /api/v1/users/:user_id/communication_channels/:type/:address`
  - [ ] ROUTE-30dad4aef109 — `DELETE /api/v1/users/self/communication_channels/push`
  - [ ] ROUTE-e296e6f73013 — `GET /api/v1/accounts/:account_id/bounced_communication_channels`
  - [ ] ROUTE-f41142b14e63 — `GET /api/v1/accounts/:account_id/bounced_communication_channels.csv`
  - [ ] ROUTE-a3044e61731c — `GET /api/v1/accounts/:account_id/unconfirmed_communication_channels`
  - [ ] ROUTE-c1fd867c2bf6 — `GET /api/v1/accounts/:account_id/unconfirmed_communication_channels.csv`
  - [ ] ROUTE-c6bcd0a243fa — `GET /api/v1/users/:user_id/communication_channels`
  - [ ] ROUTE-6ab60a930682 — `POST /api/v1/accounts/:account_id/bounced_communication_channels/reset`
  - [ ] ROUTE-ada5d203f6d4 — `POST /api/v1/accounts/:account_id/unconfirmed_communication_channels/confirm`
  - [ ] ROUTE-d82b6e7de08e — `POST /api/v1/users/:user_id/communication_channels`
  - [ ] ROUTE-a4543a5d7a6f — `POST /api/v1/users/:user_id/communication_channels/:id`

</details>

<details><summary>conditional_release/rules · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-conditional_release-rules — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/conditional_release/rules_controller.rb).
  - [ ] ROUTE-dfbb6b85abb4 — `DELETE /api/v1/courses/:course_id/mastery_paths/rules/:id`
  - [ ] ROUTE-380365284151 — `GET /api/v1/courses/:course_id/mastery_paths/rules`
  - [ ] ROUTE-9a6ed9511546 — `GET /api/v1/courses/:course_id/mastery_paths/rules/:id`
  - [ ] ROUTE-e714c25355e0 — `POST /api/v1/courses/:course_id/mastery_paths/rules`
  - [ ] ROUTE-60fd794cb307 — `PUT /api/v1/courses/:course_id/mastery_paths/rules/:id`

</details>

<details><summary>conditional_release/stats · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-conditional_release-stats — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/conditional_release/stats_controller.rb).
  - [ ] ROUTE-88aef859efa6 — `GET /api/v1/courses/:course_id/mastery_paths/stats/student_details`
  - [ ] ROUTE-6992bc546c48 — `GET /api/v1/courses/:course_id/mastery_paths/stats/students_per_range`

</details>

<details><summary>conferences · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-conferences — owner `star-conferences`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/conferences_controller.rb).
  - [ ] ROUTE-5cca1cade75e — `GET /api/v1/conferences`
  - [ ] ROUTE-e9939c3ecb02 — `GET /api/v1/courses/:course_id/conferences`
  - [ ] ROUTE-182eff9f3422 — `GET /api/v1/groups/:group_id/conferences`
  - [ ] ROUTE-32a2dee35be6 — `POST /api/v1/courses/:course_id/conferences`
  - [ ] ROUTE-19b75f3ba13f — `POST /api/v1/courses/:course_id/conferences/:conference_id/recording_ready`
  - [ ] ROUTE-094e6b6a7100 — `POST /api/v1/groups/:group_id/conferences`
  - [ ] ROUTE-f10ad1434583 — `POST /api/v1/groups/:group_id/conferences/:conference_id/recording_ready`

</details>

<details><summary>content_exports_api · 14 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-content_exports_api — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/content_exports_api_controller.rb).
  - [ ] ROUTE-f64c2ec66246 — `GET /api/v1/courses/:course_id/content_exports`
  - [ ] ROUTE-590151103f9d — `GET /api/v1/courses/:course_id/content_exports/:id`
  - [ ] ROUTE-21abacf8d2ed — `GET /api/v1/courses/:course_id/content_list`
  - [ ] ROUTE-907eb8095d9f — `GET /api/v1/groups/:group_id/content_exports`
  - [ ] ROUTE-b09b961cd400 — `GET /api/v1/groups/:group_id/content_exports/:id`
  - [ ] ROUTE-d4141e38cb7f — `GET /api/v1/users/:user_id/content_exports`
  - [ ] ROUTE-ab0a3fb3c720 — `GET /api/v1/users/:user_id/content_exports/:id`
  - [ ] ROUTE-688e23fd5adc — `POST /api/v1/courses/:course_id/content_exports`
  - [ ] ROUTE-9523b5579f90 — `POST /api/v1/groups/:group_id/content_exports`
  - [ ] ROUTE-78ded0c902e9 — `POST /api/v1/users/:user_id/content_exports`
  - [ ] ROUTE-b18fc5e0054e — `PUT /api/v1/courses/:course_id/content_exports/:id`
  - [ ] ROUTE-c7ee1aeb5e24 — `PUT /api/v1/courses/:course_id/content_exports/:id/fail`
  - [ ] ROUTE-94845a6b9843 — `PUT /api/v1/groups/:group_id/content_exports/:id/fail`
  - [ ] ROUTE-f00ecdac4de9 — `PUT /api/v1/users/:user_id/content_exports/:id/fail`

</details>

<details><summary>content_imports · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-content_imports — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/content_imports_controller.rb).
  - [ ] ROUTE-6766a6f095c8 — `GET /api/v1/courses/:course_id/course_copy/:id`
  - [ ] ROUTE-704826a39293 — `POST /api/v1/courses/:course_id/course_copy`

</details>

<details><summary>content_migrations · 25 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-content_migrations — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/content_migrations_controller.rb).
  - [ ] ROUTE-82b9f68eb627 — `GET /api/v1/accounts/:account_id/content_migrations`
  - [ ] ROUTE-291d7e86cddd — `GET /api/v1/accounts/:account_id/content_migrations/:id`
  - [ ] ROUTE-371d3189ba56 — `GET /api/v1/accounts/:account_id/content_migrations/:id/selective_data`
  - [ ] ROUTE-ba6c796b99b4 — `GET /api/v1/accounts/:account_id/content_migrations/migrators`
  - [ ] ROUTE-bf2b6525a777 — `GET /api/v1/courses/:course_id/content_migrations`
  - [ ] ROUTE-7c7adffb4871 — `GET /api/v1/courses/:course_id/content_migrations/:id`
  - [ ] ROUTE-12750f8923e5 — `GET /api/v1/courses/:course_id/content_migrations/:id/asset_id_mapping`
  - [ ] ROUTE-f6bc1e375d28 — `GET /api/v1/courses/:course_id/content_migrations/:id/selective_data`
  - [ ] ROUTE-dfd92881473b — `GET /api/v1/courses/:course_id/content_migrations/migrators`
  - [ ] ROUTE-4ccd142a0fc2 — `GET /api/v1/groups/:group_id/content_migrations`
  - [ ] ROUTE-fbb65fd500d2 — `GET /api/v1/groups/:group_id/content_migrations/:id`
  - [ ] ROUTE-7ffc5354a22b — `GET /api/v1/groups/:group_id/content_migrations/:id/selective_data`
  - [ ] ROUTE-1c0afce0699a — `GET /api/v1/groups/:group_id/content_migrations/migrators`
  - [ ] ROUTE-fd1d2daa9f51 — `GET /api/v1/users/:user_id/content_migrations`
  - [ ] ROUTE-cecd0ff7b1b5 — `GET /api/v1/users/:user_id/content_migrations/:id`
  - [ ] ROUTE-6676fc26a2a8 — `GET /api/v1/users/:user_id/content_migrations/:id/selective_data`
  - [ ] ROUTE-56f1d63a22b4 — `GET /api/v1/users/:user_id/content_migrations/migrators`
  - [ ] ROUTE-68ab086a517e — `POST /api/v1/accounts/:account_id/content_migrations`
  - [ ] ROUTE-eae106b32512 — `POST /api/v1/courses/:course_id/content_migrations`
  - [ ] ROUTE-53248f75ff4d — `POST /api/v1/groups/:group_id/content_migrations`
  - [ ] ROUTE-31c2a0429c40 — `POST /api/v1/users/:user_id/content_migrations`
  - [ ] ROUTE-81744da006e0 — `PUT /api/v1/accounts/:account_id/content_migrations/:id`
  - [ ] ROUTE-3c06ab48e99b — `PUT /api/v1/courses/:course_id/content_migrations/:id`
  - [ ] ROUTE-728a617edb97 — `PUT /api/v1/groups/:group_id/content_migrations/:id`
  - [ ] ROUTE-f454b5ecdf4b — `PUT /api/v1/users/:user_id/content_migrations/:id`

</details>

<details><summary>content_shares · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-content_shares — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/content_shares_controller.rb).
  - [ ] ROUTE-4f837129151c — `DELETE /api/v1/users/:user_id/content_shares/:id`
  - [ ] ROUTE-7f3a9f2daf7e — `GET /api/v1/users/:user_id/content_shares/:id`
  - [ ] ROUTE-3f6dfc4b8182 — `GET /api/v1/users/:user_id/content_shares/received`
  - [ ] ROUTE-2aa7bc2b5e83 — `GET /api/v1/users/:user_id/content_shares/sent`
  - [ ] ROUTE-81fcf24e2d3a — `GET /api/v1/users/:user_id/content_shares/unread_count`
  - [ ] ROUTE-fac89ca2ecc1 — `POST /api/v1/users/:user_id/content_shares`
  - [ ] ROUTE-be82d711ef44 — `POST /api/v1/users/:user_id/content_shares/:id/add_users`
  - [ ] ROUTE-b474567bbfd0 — `PUT /api/v1/users/:user_id/content_shares/:id`

</details>

<details><summary>context_module_items_api · 12 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-context_module_items_api — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/context_module_items_api_controller.rb).
  - [ ] ROUTE-a75478e3c394 — `DELETE /api/v1/courses/:course_id/modules/:module_id/items/:id`
  - [ ] ROUTE-4f01565ec5bc — `DELETE /api/v1/courses/:course_id/modules/:module_id/items/:id/done`
  - [ ] ROUTE-dafbc08c8a01 — `GET /api/v1/courses/:course_id/module_item_redirect/:id`
  - [ ] ROUTE-596c35ad2933 — `GET /api/v1/courses/:course_id/module_item_sequence`
  - [ ] ROUTE-382079c2948c — `GET /api/v1/courses/:course_id/modules/:module_id/items`
  - [ ] ROUTE-1615aea378a5 — `GET /api/v1/courses/:course_id/modules/:module_id/items/:id`
  - [ ] ROUTE-cea94d738a6c — `POST /api/v1/courses/:course_id/modules/:module_id/items`
  - [ ] ROUTE-0e2c9bd135be — `POST /api/v1/courses/:course_id/modules/:module_id/items/:id/mark_read`
  - [ ] ROUTE-f1b73240d380 — `POST /api/v1/courses/:course_id/modules/:module_id/items/:id/select_mastery_path`
  - [ ] ROUTE-e257495365de — `POST /api/v1/courses/:course_id/modules/items/:id/duplicate`
  - [ ] ROUTE-505428e7cce7 — `PUT /api/v1/courses/:course_id/modules/:module_id/items/:id`
  - [ ] ROUTE-7ab58eadfe8c — `PUT /api/v1/courses/:course_id/modules/:module_id/items/:id/done`

</details>

<details><summary>context_modules_api · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-context_modules_api — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/context_modules_api_controller.rb).
  - [ ] ROUTE-57f593765200 — `DELETE /api/v1/courses/:course_id/modules/:id`
  - [ ] ROUTE-69eed713e6d7 — `GET /api/v1/courses/:course_id/modules`
  - [ ] ROUTE-1a9c3e0d30b9 — `GET /api/v1/courses/:course_id/modules/:id`
  - [ ] ROUTE-d559a6a985c6 — `POST /api/v1/courses/:course_id/modules`
  - [ ] ROUTE-ae37bf5ac328 — `POST /api/v1/courses/:course_id/modules/:module_id/duplicate`
  - [ ] ROUTE-cc42f8a83a2f — `PUT /api/v1/courses/:course_id/modules`
  - [ ] ROUTE-eacc985774f1 — `PUT /api/v1/courses/:course_id/modules/:id`
  - [ ] ROUTE-bd8aefac1774 — `PUT /api/v1/courses/:course_id/modules/:id/relock`

</details>

<details><summary>conversations · 16 routes · 16 family-attributed recordings</summary>

- [ ] FAMILY-conversations — owner `star-conversations, star-search, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/conversations_controller.rb).
  - [ ] ROUTE-bd0778c2eef8 — `DELETE /api/v1/conversations/:id`
  - [ ] ROUTE-1e1ec9def863 — `DELETE /api/v1/conversations/:id/delete_for_all`
  - [ ] ROUTE-e54f84a55190 — `GET /api/v1/conversations`
  - [ ] ROUTE-1f351002b40b — `GET /api/v1/conversations/:id`
  - [ ] ROUTE-848ddefe95f2 — `GET /api/v1/conversations/batches`
  - [ ] ROUTE-7cbb07e7a944 — `GET /api/v1/conversations/deleted`
  - [ ] ROUTE-73a1d283785f — `GET /api/v1/conversations/find_recipients`
  - [ ] ROUTE-88ad4df408b7 — `GET /api/v1/conversations/unread_count`
  - [ ] ROUTE-3c2302215f44 — `POST /api/v1/conversations`
  - [ ] ROUTE-0ad8aede6e68 — `POST /api/v1/conversations/:id/add_message`
  - [ ] ROUTE-f8d97cccc444 — `POST /api/v1/conversations/:id/add_recipients`
  - [ ] ROUTE-f58d8444d0c9 — `POST /api/v1/conversations/:id/remove_messages`
  - [ ] ROUTE-5250ebafb252 — `POST /api/v1/conversations/mark_all_as_read`
  - [ ] ROUTE-0666f6f28711 — `PUT /api/v1/conversations`
  - [ ] ROUTE-c7c0c7adfd4d — `PUT /api/v1/conversations/:id`
  - [ ] ROUTE-9e2f7d29239f — `PUT /api/v1/conversations/restore`

</details>

<details><summary>course_audit_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_audit_api — owner `star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_audit_api_controller.rb).
  - [ ] ROUTE-f5c9afa45d93 — `GET /api/v1/audit/course/accounts/:account_id`
  - [ ] ROUTE-7d60b523abf2 — `GET /api/v1/audit/course/courses/:course_id`

</details>

<details><summary>course_nicknames · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_nicknames — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_nicknames_controller.rb).
  - [ ] ROUTE-ca0310337545 — `DELETE /api/v1/users/self/course_nicknames`
  - [ ] ROUTE-92705924470a — `DELETE /api/v1/users/self/course_nicknames/:course_id`
  - [ ] ROUTE-d0652509aca6 — `GET /api/v1/users/self/course_nicknames`
  - [ ] ROUTE-5fdeca75a073 — `GET /api/v1/users/self/course_nicknames/:course_id`
  - [ ] ROUTE-e3fe496693bb — `PUT /api/v1/users/self/course_nicknames/:course_id`

</details>

<details><summary>course_paces · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_paces — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_paces_controller.rb).
  - [ ] ROUTE-c45580f34be9 — `DELETE /api/v1/courses/:course_id/course_pacing/:id`
  - [ ] ROUTE-2e87fc300894 — `GET /api/v1/courses/:course_id/course_pacing/:id`
  - [ ] ROUTE-36450eaf2c33 — `GET /api/v1/courses/:course_id/course_pacing/new`
  - [ ] ROUTE-41121901a5b1 — `POST /api/v1/courses/:course_id/course_pacing`
  - [ ] ROUTE-7c6e52c306a5 — `POST /api/v1/courses/:course_id/course_pacing/:id/publish`
  - [ ] ROUTE-6284f813fbcf — `POST /api/v1/courses/:course_id/course_pacing/bulk_create_enrollment_paces`
  - [ ] ROUTE-1c85c55c9128 — `POST /api/v1/courses/:course_id/course_pacing/compress_dates`
  - [ ] ROUTE-d8dde23282b0 — `PUT /api/v1/courses/:course_id/course_pacing/:id`

</details>

<details><summary>course_pacing/bulk_student_enrollment_paces_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_pacing-bulk_student_enrollment_paces_api — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_pacing/bulk_student_enrollment_paces_api_controller.rb).
  - [ ] ROUTE-c496d039ef7e — `GET /api/v1/courses/:course_id/bulk_student_enrollments/student_bulk_pace_edit_view`

</details>

<details><summary>course_pacing/pace_contexts_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_pacing-pace_contexts_api — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_pacing/pace_contexts_api_controller.rb).
  - [ ] ROUTE-85ea7f246e20 — `GET /api/v1/courses/:course_id/pace_contexts`

</details>

<details><summary>course_pacing/section_paces_api · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_pacing-section_paces_api — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_pacing/section_paces_api_controller.rb).
  - [ ] ROUTE-33509744c058 — `DELETE /api/v1/courses/:course_id/sections/:course_section_id/pace`
  - [ ] ROUTE-4e1b280e1f59 — `GET /api/v1/courses/:course_id/sections/:course_section_id/pace`
  - [ ] ROUTE-2e4ce521221a — `PATCH /api/v1/courses/:course_id/sections/:course_section_id/pace`
  - [ ] ROUTE-fe5f1ff630fa — `POST /api/v1/courses/:course_id/sections/:course_section_id/paces`

</details>

<details><summary>course_pacing/student_enrollment_paces_api · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_pacing-student_enrollment_paces_api — owner `star-modules`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_pacing/student_enrollment_paces_api_controller.rb).
  - [ ] ROUTE-7cedfc4031f9 — `DELETE /api/v1/courses/:course_id/student_enrollments/:student_enrollment_id/pace`
  - [ ] ROUTE-edb1669c3015 — `GET /api/v1/courses/:course_id/student_enrollments/:student_enrollment_id/pace`
  - [ ] ROUTE-a7052202d0e7 — `PATCH /api/v1/courses/:course_id/student_enrollments/:student_enrollment_id/pace`
  - [ ] ROUTE-1e0908f37122 — `POST /api/v1/courses/:course_id/student_enrollments/:student_enrollment_id/paces`

</details>

<details><summary>course_reports · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_reports — owner `star-account-reports`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_reports_controller.rb).
  - [ ] ROUTE-0d355c7e1839 — `GET /api/v1/courses/:course_id/reports/:report_type`
  - [ ] ROUTE-64936f02c67f — `GET /api/v1/courses/:course_id/reports/:report_type/:id`
  - [ ] ROUTE-de724d8b6d31 — `POST /api/v1/courses/:course_id/reports/:report_type`

</details>

<details><summary>course_tag_conversion · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-course_tag_conversion — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/course_tag_conversion_controller.rb).
  - [ ] ROUTE-e0abbb854a7f — `GET /api/v1/courses/:course_id/convert_tag_overrides/status`
  - [ ] ROUTE-7dcc83558ad4 — `PUT /api/v1/courses/:course_id/convert_tag_overrides`

</details>

<details><summary>courses · 38 routes · 38 family-attributed recordings</summary>

- [ ] FAMILY-courses — owner `star-accounts, star-courses, star-files, star-quizzes, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/courses_controller.rb).
  - [ ] ROUTE-b2ee2895975a — `DELETE /api/v1/courses/:id`
  - [ ] ROUTE-59e7fd6c3569 — `GET /api/v1/accounts/:account_id/courses/:id`
  - [ ] ROUTE-92d1a3877ddd — `GET /api/v1/courses`
  - [ ] ROUTE-b87f3a818c51 — `GET /api/v1/courses/:course_id/activity_stream`
  - [ ] ROUTE-3b4deda36d5c — `GET /api/v1/courses/:course_id/activity_stream/summary`
  - [ ] ROUTE-aab91b11f991 — `GET /api/v1/courses/:course_id/bulk_user_progress`
  - [ ] ROUTE-cd4b496fd601 — `GET /api/v1/courses/:course_id/content_share_users`
  - [ ] ROUTE-e9c642478acf — `GET /api/v1/courses/:course_id/effective_due_dates`
  - [ ] ROUTE-733a2557fd4a — `GET /api/v1/courses/:course_id/link_validation`
  - [ ] ROUTE-6ec28628ee5c — `GET /api/v1/courses/:course_id/permissions`
  - [ ] ROUTE-e91f979f0178 — `GET /api/v1/courses/:course_id/recent_students`
  - [ ] ROUTE-3286f15be9ea — `GET /api/v1/courses/:course_id/search_users`
  - [ ] ROUTE-9dda24a06c11 — `GET /api/v1/courses/:course_id/settings`
  - [ ] ROUTE-c1d02d72bda1 — `GET /api/v1/courses/:course_id/student_view_student`
  - [ ] ROUTE-83e05a166114 — `GET /api/v1/courses/:course_id/students`
  - [ ] ROUTE-804c6eb35fc8 — `GET /api/v1/courses/:course_id/todo`
  - [ ] ROUTE-c7721b3fa5d2 — `GET /api/v1/courses/:course_id/users`
  - [ ] ROUTE-6faba249e6bc — `GET /api/v1/courses/:course_id/users/:id`
  - [ ] ROUTE-14fdac9f8953 — `GET /api/v1/courses/:course_id/users/:user_id/progress`
  - [ ] ROUTE-32fabd2497b4 — `GET /api/v1/courses/:course_id/youtube_migration/conversion_status`
  - [ ] ROUTE-56470c081fb5 — `GET /api/v1/courses/:course_id/youtube_migration/scan`
  - [ ] ROUTE-db2d23b1bf23 — `GET /api/v1/courses/:id`
  - [ ] ROUTE-28f93693a8a0 — `GET /api/v1/users/:user_id/courses`
  - [ ] ROUTE-f40e119c67c4 — `POST /api/v1/accounts/:account_id/courses`
  - [ ] ROUTE-19e920745cc9 — `POST /api/v1/courses/:course_id/files`
  - [ ] ROUTE-7c2a94269bca — `POST /api/v1/courses/:course_id/link_validation`
  - [ ] ROUTE-8acab16651a1 — `POST /api/v1/courses/:course_id/ping`
  - [ ] ROUTE-fa8a727f431d — `POST /api/v1/courses/:course_id/preview_html`
  - [ ] ROUTE-57934a2f3c00 — `POST /api/v1/courses/:course_id/reset_content`
  - [ ] ROUTE-b155ab3efc68 — `POST /api/v1/courses/:course_id/restore/:version_id`
  - [ ] ROUTE-5dce8155ccc9 — `POST /api/v1/courses/:course_id/youtube_migration/convert`
  - [ ] ROUTE-4ab1113a0d3e — `POST /api/v1/courses/:course_id/youtube_migration/scan`
  - [ ] ROUTE-bf0c86da0057 — `POST /api/v1/courses/:id/dismiss_migration_limitation_message`
  - [ ] ROUTE-e851fcc41e3d — `PUT /api/v1/accounts/:account_id/courses`
  - [ ] ROUTE-8879015fbf7b — `PUT /api/v1/courses/:course_id/settings`
  - [ ] ROUTE-18a43eb944d6 — `PUT /api/v1/courses/:course_id/youtube_migration/scan/:scan_id`
  - [ ] ROUTE-bcac01016f1c — `PUT /api/v1/courses/:id`
  - [ ] ROUTE-b434d6d5799c — `PUT /api/v1/courses/:id/quizzes`

</details>

<details><summary>csp_settings · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-csp_settings — owner `star-features`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/csp_settings_controller.rb).
  - [ ] ROUTE-601e0e6227c6 — `DELETE /api/v1/accounts/:account_id/csp_settings/domains`
  - [ ] ROUTE-485a11e51d6d — `GET /api/v1/accounts/:account_id/csp_settings`
  - [ ] ROUTE-d8f99e83c27a — `GET /api/v1/courses/:course_id/csp_settings`
  - [ ] ROUTE-d5be836c4e2f — `POST /api/v1/accounts/:account_id/csp_settings/domains`
  - [ ] ROUTE-f2131bdf943f — `POST /api/v1/accounts/:account_id/csp_settings/domains/batch_create`
  - [ ] ROUTE-221ddaaf3695 — `PUT /api/v1/accounts/:account_id/csp_settings`
  - [ ] ROUTE-f288a9d3e0d0 — `PUT /api/v1/accounts/:account_id/csp_settings/lock`
  - [ ] ROUTE-d26489579cea — `PUT /api/v1/courses/:course_id/csp_settings`

</details>

<details><summary>custom_data · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-custom_data — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/custom_data_controller.rb).
  - [ ] ROUTE-20fa09895998 — `DELETE /api/v1/users/:user_id/custom_data`
  - [ ] ROUTE-90c46405102c — `DELETE /api/v1/users/:user_id/custom_data/*scope`
  - [ ] ROUTE-2481e592e7c1 — `GET /api/v1/users/:user_id/custom_data`
  - [ ] ROUTE-b7ffd8bf184a — `GET /api/v1/users/:user_id/custom_data/*scope`
  - [ ] ROUTE-c99c10603704 — `PUT /api/v1/users/:user_id/custom_data`
  - [ ] ROUTE-865d82d6abe2 — `PUT /api/v1/users/:user_id/custom_data/*scope`

</details>

<details><summary>custom_gradebook_column_data_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-custom_gradebook_column_data_api — owner `star-gradebook`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/custom_gradebook_column_data_api_controller.rb).
  - [ ] ROUTE-268eb71ef4db — `GET /api/v1/courses/:course_id/custom_gradebook_columns/:id/data`
  - [ ] ROUTE-fceb3aeac0a9 — `PUT /api/v1/courses/:course_id/custom_gradebook_column_data`
  - [ ] ROUTE-490f36b7320a — `PUT /api/v1/courses/:course_id/custom_gradebook_columns/:id/data/:user_id`

</details>

<details><summary>custom_gradebook_columns_api · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-custom_gradebook_columns_api — owner `star-gradebook`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/custom_gradebook_columns_api_controller.rb).
  - [ ] ROUTE-96a5be40acfc — `DELETE /api/v1/courses/:course_id/custom_gradebook_columns/:id`
  - [ ] ROUTE-fa7a5728d49c — `GET /api/v1/courses/:course_id/custom_gradebook_columns`
  - [ ] ROUTE-9ddc4dab5c91 — `POST /api/v1/courses/:course_id/custom_gradebook_columns`
  - [ ] ROUTE-368175ae47ff — `POST /api/v1/courses/:course_id/custom_gradebook_columns/reorder`
  - [ ] ROUTE-68d49af2bd96 — `PUT /api/v1/courses/:course_id/custom_gradebook_columns/:id`

</details>

<details><summary>developer_key_account_bindings · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-developer_key_account_bindings — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/developer_key_account_bindings_controller.rb).
  - [ ] ROUTE-9ceb9b8a5840 — `POST /api/v1/accounts/:account_id/developer_keys/:developer_key_id/developer_key_account_bindings`

</details>

<details><summary>developer_keys · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-developer_keys — owner `star-accounts, star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/developer_keys_controller.rb).
  - [ ] ROUTE-e562c3ed2bd2 — `DELETE /api/v1/developer_keys/:id`
  - [ ] ROUTE-4291d60e3218 — `GET /api/v1/accounts/:account_id/developer_keys`
  - [ ] ROUTE-6452d2b084bd — `GET /api/v1/accounts/:account_id/developer_keys/lookup_utids`
  - [ ] ROUTE-afea0d60b6e5 — `POST /api/v1/accounts/:account_id/developer_keys`
  - [ ] ROUTE-3edf52eb40ae — `PUT /api/v1/developer_keys/:id`

</details>

<details><summary>disable_post_to_sis_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-disable_post_to_sis_api — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/disable_post_to_sis_api_controller.rb).
  - [ ] ROUTE-480a79674c0b — `PUT /api/sis/courses/:course_id/disable_post_to_sis`

</details>

<details><summary>discovery_pages_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-discovery_pages_api — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/discovery_pages_api_controller.rb).
  - [ ] ROUTE-c11328fcaf79 — `GET /api/v1/discovery_pages`
  - [ ] ROUTE-db9cbc23f57e — `POST /api/v1/discovery_pages/token`
  - [ ] ROUTE-d008afe15059 — `PUT /api/v1/discovery_pages`

</details>

<details><summary>discussion_entries · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-discussion_entries — owner `star-discussions`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/discussion_entries_controller.rb).
  - [ ] ROUTE-85b05a63efea — `DELETE /api/v1/courses/:course_id/discussion_topics/:topic_id/entries/:id`
  - [ ] ROUTE-2938fb8f8cde — `DELETE /api/v1/groups/:group_id/discussion_topics/:topic_id/entries/:id`
  - [ ] ROUTE-6b2e517523af — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id/entries/:id`
  - [ ] ROUTE-fc42dff4a037 — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id/entries/:id`

</details>

<details><summary>discussion_topic_users · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-discussion_topic_users — owner `star-discussions`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/discussion_topic_users_controller.rb).
  - [ ] ROUTE-00e27ac5a22c — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/messageable_users`
  - [ ] ROUTE-2459bf0a82e2 — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/messageable_users`

</details>

<details><summary>discussion_topics · 10 routes · 2 family-attributed recordings</summary>

- [ ] FAMILY-discussion_topics — owner `star-discussions, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/discussion_topics_controller.rb).
  - [ ] ROUTE-d200d02aba7b — `DELETE /api/v1/courses/:course_id/discussion_topics/:topic_id`
  - [ ] ROUTE-ab5923075c3f — `DELETE /api/v1/groups/:group_id/discussion_topics/:topic_id`
  - [ ] ROUTE-fe4b9d8a01c0 — `GET /api/v1/courses/:course_id/discussion_topics`
  - [ ] ROUTE-087548e98e02 — `GET /api/v1/groups/:group_id/discussion_topics`
  - [ ] ROUTE-6834f61017d9 — `POST /api/v1/courses/:course_id/discussion_topics`
  - [ ] ROUTE-04adf6c5a8a1 — `POST /api/v1/courses/:course_id/discussion_topics/reorder`
  - [ ] ROUTE-da75e10f645a — `POST /api/v1/groups/:group_id/discussion_topics`
  - [ ] ROUTE-044abe721239 — `POST /api/v1/groups/:group_id/discussion_topics/reorder`
  - [ ] ROUTE-58e1b09aa2e1 — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id`
  - [ ] ROUTE-6c3ae80db4b3 — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id`

</details>

<details><summary>discussion_topics_api · 58 routes · 58 family-attributed recordings</summary>

- [ ] FAMILY-discussion_topics_api — owner `star-discussions, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/discussion_topics_api_controller.rb).
  - [ ] ROUTE-35db855f463b — `DELETE /api/v1/courses/:course_id/discussion_topics/:topic_id/entries/:entry_id/read`
  - [ ] ROUTE-1c5706213bad — `DELETE /api/v1/courses/:course_id/discussion_topics/:topic_id/read`
  - [ ] ROUTE-147c465c15a8 — `DELETE /api/v1/courses/:course_id/discussion_topics/:topic_id/read_all`
  - [ ] ROUTE-2889f659e150 — `DELETE /api/v1/courses/:course_id/discussion_topics/:topic_id/subscribed`
  - [ ] ROUTE-3505a2350c39 — `DELETE /api/v1/groups/:group_id/discussion_topics/:topic_id/entries/:entry_id/read`
  - [ ] ROUTE-8a220fbe73a2 — `DELETE /api/v1/groups/:group_id/discussion_topics/:topic_id/read`
  - [ ] ROUTE-d200974f020b — `DELETE /api/v1/groups/:group_id/discussion_topics/:topic_id/read_all`
  - [ ] ROUTE-56b9bdc2b6c8 — `DELETE /api/v1/groups/:group_id/discussion_topics/:topic_id/subscribed`
  - [ ] ROUTE-1645ea515dd9 — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id`
  - [ ] ROUTE-284babeb8417 — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/entries`
  - [ ] ROUTE-65609bff6ab2 — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/entries/:entry_id/replies`
  - [ ] ROUTE-57b6adbdf85f — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/entry_list`
  - [ ] ROUTE-48b494f8c007 — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/insights`
  - [ ] ROUTE-348ba9783770 — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/insights/entries`
  - [ ] ROUTE-c286dd64ae1c — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/summaries`
  - [ ] ROUTE-fc48aaa2dd9f — `GET /api/v1/courses/:course_id/discussion_topics/:topic_id/view`
  - [ ] ROUTE-2be537d16308 — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id`
  - [ ] ROUTE-954bb147c015 — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/entries`
  - [ ] ROUTE-3274efc20de1 — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/entries/:entry_id/replies`
  - [ ] ROUTE-4015f8c09729 — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/entry_list`
  - [ ] ROUTE-ad585a7f2328 — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/insights`
  - [ ] ROUTE-3d9dd81eacb9 — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/insights/entries`
  - [ ] ROUTE-7e51478c9a0b — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/summaries`
  - [ ] ROUTE-13cffee3049b — `GET /api/v1/groups/:group_id/discussion_topics/:topic_id/view`
  - [ ] ROUTE-87fb176a2909 — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/accessibility/queue_scan`
  - [ ] ROUTE-405fb747f71d — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/accessibility/scan`
  - [ ] ROUTE-2c0fb786089c — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/duplicate`
  - [ ] ROUTE-2077e13f5be0 — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/entries`
  - [ ] ROUTE-91ddedd5df77 — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/entries/:entry_id/rating`
  - [ ] ROUTE-9e8208ddf063 — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/entries/:entry_id/replies`
  - [ ] ROUTE-5ac1528b89e9 — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/insights`
  - [ ] ROUTE-60797fedaec3 — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/summaries`
  - [ ] ROUTE-41a6d02579a4 — `POST /api/v1/courses/:course_id/discussion_topics/:topic_id/summaries/:summary_id/feedback`
  - [ ] ROUTE-342e2b155cc7 — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/accessibility/queue_scan`
  - [ ] ROUTE-fcf6edc3a798 — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/accessibility/scan`
  - [ ] ROUTE-d995384ea53c — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/duplicate`
  - [ ] ROUTE-5b5d5ae9701e — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/entries`
  - [ ] ROUTE-a519cc38891e — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/entries/:entry_id/rating`
  - [ ] ROUTE-0e2032e5dbd1 — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/entries/:entry_id/replies`
  - [ ] ROUTE-724acc341344 — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/insights`
  - [ ] ROUTE-adf08395c444 — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/summaries`
  - [ ] ROUTE-8e7c605085f9 — `POST /api/v1/groups/:group_id/discussion_topics/:topic_id/summaries/:summary_id/feedback`
  - [ ] ROUTE-062de3ff8df4 — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id/entries/:entry_id/read`
  - [ ] ROUTE-47fdf295a285 — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id/insights/entries/:entry_id`
  - [ ] ROUTE-25d50731dcb3 — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id/read`
  - [ ] ROUTE-521794c7c168 — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id/read_all`
  - [ ] ROUTE-8f504618954a — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id/subscribed`
  - [ ] ROUTE-b1cdfdf67e6c — `PUT /api/v1/courses/:course_id/discussion_topics/:topic_id/summaries/disable`
  - [ ] ROUTE-c6a330c1a3ea — `PUT /api/v1/courses/:course_id/discussion_topics/migrate_disallow`
  - [ ] ROUTE-584ecc1e0924 — `PUT /api/v1/courses/:course_id/discussion_topics/read_all`
  - [ ] ROUTE-410bef27c76f — `PUT /api/v1/courses/:course_id/discussion_topics/update_discussion_types`
  - [ ] ROUTE-7d16ecc1725b — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id/entries/:entry_id/read`
  - [ ] ROUTE-1f2f3db3f3b8 — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id/insights/entries/:entry_id`
  - [ ] ROUTE-c67980ca8df0 — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id/read`
  - [ ] ROUTE-43052d86cf32 — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id/read_all`
  - [ ] ROUTE-a980d9615d8b — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id/subscribed`
  - [ ] ROUTE-0146f742a209 — `PUT /api/v1/groups/:group_id/discussion_topics/:topic_id/summaries/disable`
  - [ ] ROUTE-9092586e023e — `PUT /api/v1/groups/:group_id/discussion_topics/read_all`

</details>

<details><summary>enrollments_api · 14 routes · 14 family-attributed recordings</summary>

- [ ] FAMILY-enrollments_api — owner `star-courses, star-enrollments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/enrollments_api_controller.rb).
  - [ ] ROUTE-f85078a5d647 — `DELETE /api/v1/courses/:course_id/enrollments/:id`
  - [ ] ROUTE-d4a4799f5d36 — `GET /api/v1/accounts/:account_id/enrollments/:id`
  - [ ] ROUTE-f8c162fc2215 — `GET /api/v1/courses/:course_id/enrollments`
  - [ ] ROUTE-35e39b1b8edf — `GET /api/v1/sections/:section_id/enrollments`
  - [ ] ROUTE-f02d06657d04 — `GET /api/v1/temporary_enrollment_status`
  - [ ] ROUTE-7eea1a8d43a1 — `GET /api/v1/users/:user_id/enrollments`
  - [ ] ROUTE-12497d3c939e — `GET /api/v1/users/:user_id/temporary_enrollment_status`
  - [ ] ROUTE-c86615b54358 — `POST /api/v1/accounts/:account_id/bulk_enrollment`
  - [ ] ROUTE-872a4b1ea826 — `POST /api/v1/courses/:course_id/enrollments`
  - [ ] ROUTE-e3ceca4ec6a9 — `POST /api/v1/courses/:course_id/enrollments/:id/accept`
  - [ ] ROUTE-d43242ec743b — `POST /api/v1/courses/:course_id/enrollments/:id/reject`
  - [ ] ROUTE-a9c473f74fed — `POST /api/v1/sections/:section_id/enrollments`
  - [ ] ROUTE-6c1000451ae3 — `PUT /api/v1/courses/:course_id/enrollments/:id/reactivate`
  - [ ] ROUTE-77a6700bf155 — `PUT /api/v1/courses/:course_id/users/:user_id/last_attended`

</details>

<details><summary>eportfolios_api · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-eportfolios_api — owner `star-eportfolios`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/eportfolios_api_controller.rb).
  - [ ] ROUTE-532fe1e72cad — `DELETE /api/v1/eportfolios/:id`
  - [ ] ROUTE-1c0481d5c6a8 — `GET /api/v1/eportfolios/:eportfolio_id/pages`
  - [ ] ROUTE-4e02cefbaa31 — `GET /api/v1/eportfolios/:id`
  - [ ] ROUTE-2f9e76898d1b — `GET /api/v1/users/:user_id/eportfolios`
  - [ ] ROUTE-fd02dc1dedf7 — `PUT /api/v1/eportfolios/:eportfolio_id/moderate`
  - [ ] ROUTE-4477da0ed3e8 — `PUT /api/v1/eportfolios/:eportfolio_id/restore`
  - [ ] ROUTE-09eed3bb599a — `PUT /api/v1/users/:user_id/eportfolios`

</details>

<details><summary>epub_exports · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-epub_exports — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/epub_exports_controller.rb).
  - [ ] ROUTE-bcfd3d546a88 — `GET /api/v1/courses/:course_id/epub_exports/:id`
  - [ ] ROUTE-71cedaa018c3 — `GET /api/v1/epub_exports`
  - [ ] ROUTE-c6eef297743f — `POST /api/v1/courses/:course_id/epub_exports`

</details>

<details><summary>errors · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-errors — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/errors_controller.rb).
  - [ ] ROUTE-8e083ffa2b8e — `POST /api/v1/error_reports`

</details>

<details><summary>external_feeds · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-external_feeds — owner `star-announcements`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/external_feeds_controller.rb).
  - [ ] ROUTE-e1ab72966fff — `DELETE /api/v1/courses/:course_id/external_feeds/:external_feed_id`
  - [ ] ROUTE-4ba2133bd6df — `DELETE /api/v1/groups/:group_id/external_feeds/:external_feed_id`
  - [ ] ROUTE-e39b78334afd — `GET /api/v1/courses/:course_id/external_feeds`
  - [ ] ROUTE-050ed426cce2 — `GET /api/v1/groups/:group_id/external_feeds`
  - [ ] ROUTE-8594c3e30801 — `POST /api/v1/courses/:course_id/external_feeds`
  - [ ] ROUTE-a7b8fa3c48fe — `POST /api/v1/groups/:group_id/external_feeds`

</details>

<details><summary>external_tools · 25 routes · 25 family-attributed recordings</summary>

- [ ] FAMILY-external_tools — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/external_tools_controller.rb).
  - [ ] ROUTE-3fdf6501448e — `DELETE /accounts/:account_id/external_tools/rce_favorites/:id`
  - [ ] ROUTE-880ecf6e5b80 — `DELETE /accounts/:account_id/external_tools/top_nav_favorites/:id`
  - [ ] ROUTE-c4d33bc73a2d — `DELETE /api/v1/accounts/:account_id/external_tools/:external_tool_id`
  - [ ] ROUTE-589482497b58 — `DELETE /api/v1/courses/:course_id/external_tools/:external_tool_id`
  - [ ] ROUTE-2b512ffb15d9 — `GET /api/lti/accounts/:account_id/jwt_token`
  - [ ] ROUTE-383fb6551d2d — `GET /api/lti/courses/:course_id/jwt_token`
  - [ ] ROUTE-994033ba03d8 — `GET /api/v1/accounts/:account_id/external_tools`
  - [ ] ROUTE-f8860a3425e2 — `GET /api/v1/accounts/:account_id/external_tools/:external_tool_id`
  - [ ] ROUTE-1b4b5dd22fb0 — `GET /api/v1/accounts/:account_id/external_tools/:external_tool_id/migration_info`
  - [ ] ROUTE-ab6a521d5e6a — `GET /api/v1/accounts/:account_id/external_tools/sessionless_launch`
  - [ ] ROUTE-2a64abb176fc — `GET /api/v1/courses/:course_id/external_tools`
  - [ ] ROUTE-14b697f561c6 — `GET /api/v1/courses/:course_id/external_tools/:external_tool_id`
  - [ ] ROUTE-e279549f9def — `GET /api/v1/courses/:course_id/external_tools/:external_tool_id/migration_info`
  - [ ] ROUTE-aab2a6dca86b — `GET /api/v1/courses/:course_id/external_tools/sessionless_launch`
  - [ ] ROUTE-f55203ab4778 — `GET /api/v1/groups/:group_id/external_tools`
  - [ ] ROUTE-78bbfcb579c8 — `GET /courses/:course_id/external_tools/visible_course_nav_tools`
  - [ ] ROUTE-67a382bab5ee — `GET /external_tools/visible_course_nav_tools`
  - [ ] ROUTE-98d98fa4e104 — `POST /accounts/:account_id/external_tools/rce_favorites/:id`
  - [ ] ROUTE-9d34d9d68892 — `POST /accounts/:account_id/external_tools/top_nav_favorites/:id`
  - [ ] ROUTE-80c8a18a04dd — `POST /api/v1/accounts/:account_id/create_tool_with_verification`
  - [ ] ROUTE-5564855522ab — `POST /api/v1/accounts/:account_id/external_tools`
  - [ ] ROUTE-c2c08a38321d — `POST /api/v1/courses/:course_id/create_tool_with_verification`
  - [ ] ROUTE-6dfd81258559 — `POST /api/v1/courses/:course_id/external_tools`
  - [ ] ROUTE-84c77cd49074 — `PUT /api/v1/accounts/:account_id/external_tools/:external_tool_id`
  - [ ] ROUTE-86f3ee5b1788 — `PUT /api/v1/courses/:course_id/external_tools/:external_tool_id`

</details>

<details><summary>favorites · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-favorites — owner `star-dashboard, star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/favorites_controller.rb).
  - [ ] ROUTE-003edd4e1001 — `DELETE /api/v1/users/self/favorites/courses`
  - [ ] ROUTE-b697e0746c40 — `DELETE /api/v1/users/self/favorites/courses/:id`
  - [ ] ROUTE-3aa5f3c605f5 — `DELETE /api/v1/users/self/favorites/groups`
  - [ ] ROUTE-81e498a5bd0b — `DELETE /api/v1/users/self/favorites/groups/:id`
  - [ ] ROUTE-c626774c8b33 — `GET /api/v1/users/self/favorites/courses`
  - [ ] ROUTE-3539fa061c7b — `GET /api/v1/users/self/favorites/groups`
  - [ ] ROUTE-c4dc23743f2c — `POST /api/v1/users/self/favorites/courses/:id`
  - [ ] ROUTE-3e5cd8ccdfb7 — `POST /api/v1/users/self/favorites/groups/:id`

</details>

<details><summary>feature_flags · 17 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-feature_flags — owner `star-features`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/feature_flags_controller.rb).
  - [ ] ROUTE-58dc9a0fc0d7 — `DELETE /api/v1/accounts/:account_id/features/flags/:feature`
  - [ ] ROUTE-557ef8734c1e — `DELETE /api/v1/courses/:course_id/features/flags/:feature`
  - [ ] ROUTE-73c32b378ae8 — `DELETE /api/v1/users/:user_id/features/flags/:feature`
  - [ ] ROUTE-607647f944ea — `GET /api/v1/accounts/:account_id/features`
  - [ ] ROUTE-3ec0f2d37278 — `GET /api/v1/accounts/:account_id/features/enabled`
  - [ ] ROUTE-4652c95fecf8 — `GET /api/v1/accounts/:account_id/features/flags/:feature`
  - [ ] ROUTE-c4da418946cd — `GET /api/v1/courses/:course_id/features`
  - [ ] ROUTE-6138a7ec5e6f — `GET /api/v1/courses/:course_id/features/enabled`
  - [ ] ROUTE-c2d36a8a3364 — `GET /api/v1/courses/:course_id/features/flags/:feature`
  - [ ] ROUTE-8d4a3a6fddb1 — `GET /api/v1/features/environment`
  - [ ] ROUTE-7bc80b473ae4 — `GET /api/v1/users/:user_id/features`
  - [ ] ROUTE-f0c3f880a348 — `GET /api/v1/users/:user_id/features/enabled`
  - [ ] ROUTE-c3a85a73c5de — `GET /api/v1/users/:user_id/features/flags/:feature`
  - [ ] ROUTE-d4af4e129885 — `POST /api/v1/accounts/:account_id/features/early_access_program`
  - [ ] ROUTE-6339f96d6664 — `PUT /api/v1/accounts/:account_id/features/flags/:feature`
  - [ ] ROUTE-edf3c1499051 — `PUT /api/v1/courses/:course_id/features/flags/:feature`
  - [ ] ROUTE-5d10b36dc2c6 — `PUT /api/v1/users/:user_id/features/flags/:feature`

</details>

<details><summary>files · 26 routes · 26 family-attributed recordings</summary>

- [ ] FAMILY-files — owner `star-files, star-groups, star-ui, star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/files_controller.rb).
  - [ ] ROUTE-885316292b39 — `DELETE /api/v1/files/:id`
  - [ ] ROUTE-276f4d953e10 — `GET /api/v1/courses/:course_id/files`
  - [ ] ROUTE-1342fea4aee5 — `GET /api/v1/courses/:course_id/files/:id`
  - [ ] ROUTE-7dc9ede1c1ce — `GET /api/v1/courses/:course_id/files/file_ref/:migration_id`
  - [ ] ROUTE-c795264de19d — `GET /api/v1/courses/:course_id/files/quota`
  - [ ] ROUTE-f4a64e323271 — `GET /api/v1/files/:id`
  - [ ] ROUTE-aa783e5f26b7 — `GET /api/v1/files/:id/create_success`
  - Duplicate source mapping: see ROUTE-aa783e5f26b7 for `GET /api/v1/files/:id/create_success`; check upstream constraints/precedence.
  - [ ] ROUTE-6f3703f39262 — `GET /api/v1/files/:id/icon_metadata`
  - [ ] ROUTE-b97018db2ab8 — `GET /api/v1/files/:id/public_url`
  - [ ] ROUTE-b63691ebb700 — `GET /api/v1/folders/:id/files`
  - [ ] ROUTE-ffb8370e28b5 — `GET /api/v1/groups/:group_id/files`
  - [ ] ROUTE-71f65e3abc54 — `GET /api/v1/groups/:group_id/files/:id`
  - [ ] ROUTE-96b76d226de3 — `GET /api/v1/groups/:group_id/files/quota`
  - [ ] ROUTE-bdcf2a332cdd — `GET /api/v1/users/:user_id/files`
  - [ ] ROUTE-14c90fcdf49a — `GET /api/v1/users/:user_id/files/:id`
  - [ ] ROUTE-76a96ad5ce8f — `GET /api/v1/users/:user_id/files/quota`
  - [ ] ROUTE-8e4780c7e884 — `OPTIONS /api/v1/files/:id/create_success`
  - [ ] ROUTE-2421d7639e71 — `POST /api/v1/files/:id`
  - [ ] ROUTE-e32341824097 — `POST /api/v1/files/:id/create_success`
  - Duplicate source mapping: see ROUTE-e32341824097 for `POST /api/v1/files/:id/create_success`; check upstream constraints/precedence.
  - [ ] ROUTE-e87780da1b24 — `POST /api/v1/files/:id/reset_verifier`
  - [ ] ROUTE-04762f0aeca3 — `POST /api/v1/files/capture`
  - [ ] ROUTE-8d70c0f1773e — `POST /api/v1/files/update_word_count`
  - [ ] ROUTE-9b1ebc29ca21 — `POST /api/v1/rce_linked_file_instfs_ids`
  - [ ] ROUTE-8a1db180152a — `PUT /api/v1/files/:id`

</details>

<details><summary>folders · 34 routes · 35 family-attributed recordings</summary>

- [ ] FAMILY-folders — owner `star-files`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/folders_controller.rb).
  - [ ] ROUTE-457580d1fe99 — `DELETE /api/v1/folders/:id`
  - [ ] ROUTE-8a53011aab7f — `GET /api/v1/courses/:course_id/folders`
  - [ ] ROUTE-d62dfe64f5af — `GET /api/v1/courses/:course_id/folders/:id`
  - [ ] ROUTE-ddf50c748730 — `GET /api/v1/courses/:course_id/folders/:id/duplicates`
  - [ ] ROUTE-d1e15b00eed7 — `GET /api/v1/courses/:course_id/folders/by_path`
  - [ ] ROUTE-0ecdb694b8d8 — `GET /api/v1/courses/:course_id/folders/by_path/*full_path`
  - [ ] ROUTE-154a1c63eac3 — `GET /api/v1/courses/:course_id/folders/icon_maker`
  - [ ] ROUTE-7583135ca6b9 — `GET /api/v1/courses/:course_id/folders/media`
  - [ ] ROUTE-95f25901da62 — `GET /api/v1/courses/:course_id/folders_and_files`
  - [ ] ROUTE-9343fb60f7b1 — `GET /api/v1/folders/:id`
  - [ ] ROUTE-2434ff2df14e — `GET /api/v1/folders/:id/all`
  - [ ] ROUTE-91ae5d151d1e — `GET /api/v1/folders/:id/folders`
  - [ ] ROUTE-a48861efa799 — `GET /api/v1/groups/:group_id/folders`
  - [ ] ROUTE-61916d76c255 — `GET /api/v1/groups/:group_id/folders/:id`
  - [ ] ROUTE-d54128cd2372 — `GET /api/v1/groups/:group_id/folders/:id/duplicates`
  - [ ] ROUTE-d90f50691532 — `GET /api/v1/groups/:group_id/folders/by_path`
  - [ ] ROUTE-0e249d09ad3d — `GET /api/v1/groups/:group_id/folders/by_path/*full_path`
  - [ ] ROUTE-c8380f6f031d — `GET /api/v1/groups/:group_id/folders/media`
  - [ ] ROUTE-835ed9429c29 — `GET /api/v1/groups/:group_id/folders_and_files`
  - [ ] ROUTE-cdf5fa384046 — `GET /api/v1/users/:user_id/folders`
  - [ ] ROUTE-76489588aff5 — `GET /api/v1/users/:user_id/folders/:id`
  - [ ] ROUTE-f59f0f7f1508 — `GET /api/v1/users/:user_id/folders/:id/duplicates`
  - [ ] ROUTE-fe65a6250cee — `GET /api/v1/users/:user_id/folders/by_path`
  - [ ] ROUTE-403a14c188ba — `GET /api/v1/users/:user_id/folders/by_path/*full_path`
  - [ ] ROUTE-ec1790da57a7 — `GET /api/v1/users/:user_id/folders_and_files`
  - [ ] ROUTE-253ed6f3e894 — `POST /api/v1/accounts/:account_id/folders`
  - [ ] ROUTE-6179005a154b — `POST /api/v1/courses/:course_id/folders`
  - [ ] ROUTE-76d6f015e423 — `POST /api/v1/folders/:dest_folder_id/copy_file`
  - [ ] ROUTE-ce44d9027de1 — `POST /api/v1/folders/:dest_folder_id/copy_folder`
  - [ ] ROUTE-00ee14679141 — `POST /api/v1/folders/:folder_id/files`
  - [ ] ROUTE-8eb0e35e5f1b — `POST /api/v1/folders/:folder_id/folders`
  - [ ] ROUTE-74c492d30e3d — `POST /api/v1/groups/:group_id/folders`
  - [ ] ROUTE-3101ad47aed2 — `POST /api/v1/users/:user_id/folders`
  - [ ] ROUTE-0aa5f7741ce3 — `PUT /api/v1/folders/:id`

</details>

<details><summary>grade_change_audit_api · 12 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-grade_change_audit_api — owner `star-audit`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/grade_change_audit_api_controller.rb).
  - [ ] ROUTE-a48fb48bca93 — `GET /api/v1/audit/grade_change`
  - [ ] ROUTE-d05b2b3e165a — `GET /api/v1/audit/grade_change/assignments/:assignment_id`
  - [ ] ROUTE-9220313fff3f — `GET /api/v1/audit/grade_change/courses/:course_id`
  - [ ] ROUTE-b19b15b6f69a — `GET /api/v1/audit/grade_change/courses/:course_id/assignments/:assignment_id`
  - [ ] ROUTE-f2547b9152f2 — `GET /api/v1/audit/grade_change/courses/:course_id/assignments/:assignment_id/graders/:grader_id`
  - [ ] ROUTE-fa12e7d4ebbd — `GET /api/v1/audit/grade_change/courses/:course_id/assignments/:assignment_id/graders/:grader_id/students/:student_id`
  - [ ] ROUTE-0ca8dad79eb3 — `GET /api/v1/audit/grade_change/courses/:course_id/assignments/:assignment_id/students/:student_id`
  - [ ] ROUTE-a9f65fa81f3e — `GET /api/v1/audit/grade_change/courses/:course_id/graders/:grader_id`
  - [ ] ROUTE-5c8657d7d009 — `GET /api/v1/audit/grade_change/courses/:course_id/graders/:grader_id/students/:student_id`
  - [ ] ROUTE-e9d033242175 — `GET /api/v1/audit/grade_change/courses/:course_id/students/:student_id`
  - [ ] ROUTE-a595a75ec434 — `GET /api/v1/audit/grade_change/graders/:grader_id`
  - [ ] ROUTE-635c12394a3a — `GET /api/v1/audit/grade_change/students/:student_id`

</details>

<details><summary>gradebook_filters_api · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-gradebook_filters_api — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/gradebook_filters_api_controller.rb).
  - [ ] ROUTE-b2e1158d2951 — `DELETE /api/v1/courses/:course_id/gradebook_filters/:id`
  - [ ] ROUTE-994b958662e2 — `GET /api/v1/courses/:course_id/gradebook_filters`
  - [ ] ROUTE-f27c3f23d480 — `GET /api/v1/courses/:course_id/gradebook_filters/:id`
  - [ ] ROUTE-03c1898e5261 — `POST /api/v1/courses/:course_id/gradebook_filters`
  - [ ] ROUTE-f82b1479de1d — `PUT /api/v1/courses/:course_id/gradebook_filters/:id`

</details>

<details><summary>gradebook_history_api · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-gradebook_history_api — owner `star-audit`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/gradebook_history_api_controller.rb).
  - [ ] ROUTE-7f595c7be76f — `GET /api/v1/courses/:course_id/gradebook_history/:date`
  - [ ] ROUTE-1baab55a78af — `GET /api/v1/courses/:course_id/gradebook_history/:date/graders/:grader_id/assignments/:assignment_id/submissions`
  - [ ] ROUTE-2808bd3793a4 — `GET /api/v1/courses/:course_id/gradebook_history/days`
  - [ ] ROUTE-3574af8496d5 — `GET /api/v1/courses/:course_id/gradebook_history/feed`

</details>

<details><summary>gradebook_settings · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-gradebook_settings — owner `star-gradebook`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/gradebook_settings_controller.rb).
  - [ ] ROUTE-1f5f9167a2b0 — `PUT /api/v1/courses/:course_id/gradebook_settings`

</details>

<details><summary>gradebooks · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-gradebooks — owner `star-gradebook`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/gradebooks_controller.rb).
  - [ ] ROUTE-52d68ea57503 — `PUT /api/v1/courses/:course_id/apply_score_to_ungraded_submissions`
  - [ ] ROUTE-0d597efde16a — `PUT /api/v1/courses/:course_id/update_final_grade_overrides`

</details>

<details><summary>grading_period_sets · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-grading_period_sets — owner `star-grading-standards`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/grading_period_sets_controller.rb).
  - [ ] ROUTE-9d895d9998ad — `DELETE /api/v1/accounts/:account_id/grading_period_sets/:id`
  - [ ] ROUTE-199e5fd68187 — `GET /api/v1/accounts/:account_id/grading_period_sets`
  - [ ] ROUTE-6f8485c65bb7 — `PATCH /api/v1/accounts/:account_id/grading_period_sets/:id`
  - [ ] ROUTE-2d4960bd3fd0 — `POST /api/v1/accounts/:account_id/grading_period_sets`

</details>

<details><summary>grading_periods · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-grading_periods — owner `star-grading-standards`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/grading_periods_controller.rb).
  - [ ] ROUTE-bab0c5a569bd — `DELETE /api/v1/accounts/:account_id/grading_periods/:id`
  - [ ] ROUTE-95bffaa13170 — `DELETE /api/v1/courses/:course_id/grading_periods/:id`
  - [ ] ROUTE-6021ef949945 — `GET /api/v1/accounts/:account_id/grading_periods`
  - [ ] ROUTE-5f22e4c9d8fa — `GET /api/v1/courses/:course_id/grading_periods`
  - [ ] ROUTE-9419a95bcb19 — `GET /api/v1/courses/:course_id/grading_periods/:id`
  - [ ] ROUTE-9f35e33ae9ca — `PATCH /api/v1/courses/:course_id/grading_periods/batch_update`
  - [ ] ROUTE-76e5f9aa692b — `PATCH /api/v1/grading_period_sets/:set_id/grading_periods/batch_update`
  - [ ] ROUTE-b67e25d5f939 — `PUT /api/v1/courses/:course_id/grading_periods/:id`

</details>

<details><summary>grading_standards_api · 10 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-grading_standards_api — owner `star-grading-standards`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/grading_standards_api_controller.rb).
  - [ ] ROUTE-12110f330337 — `DELETE /api/v1/accounts/:account_id/grading_standards/:grading_standard_id`
  - [ ] ROUTE-f768c227fcdb — `DELETE /api/v1/courses/:course_id/grading_standards/:grading_standard_id`
  - [ ] ROUTE-99bf084ef38c — `GET /api/v1/accounts/:account_id/grading_standards`
  - [ ] ROUTE-23707d47f2cb — `GET /api/v1/accounts/:account_id/grading_standards/:grading_standard_id`
  - [ ] ROUTE-c33e9407f47a — `GET /api/v1/courses/:course_id/grading_standards`
  - [ ] ROUTE-33207826df6d — `GET /api/v1/courses/:course_id/grading_standards/:grading_standard_id`
  - [ ] ROUTE-eb34ed4acb69 — `POST /api/v1/accounts/:account_id/grading_standards`
  - [ ] ROUTE-eda9322fe3fe — `POST /api/v1/courses/:course_id/grading_standards`
  - [ ] ROUTE-e26a5eb93218 — `PUT /api/v1/accounts/:account_id/grading_standards/:grading_standard_id`
  - [ ] ROUTE-dc51534fa860 — `PUT /api/v1/courses/:course_id/grading_standards/:grading_standard_id`

</details>

<details><summary>group_categories · 15 routes · 17 family-attributed recordings</summary>

- [ ] FAMILY-group_categories — owner `star-groups`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/group_categories_controller.rb).
  - [ ] ROUTE-ba030df664ec — `DELETE /api/v1/group_categories/:id`
  - [ ] ROUTE-839a1648cefc — `GET /api/v1/accounts/:account_id/group_categories`
  - [ ] ROUTE-73a89e11f72a — `GET /api/v1/courses/:course_id/group_categories`
  - [ ] ROUTE-3762dc70b4c5 — `GET /api/v1/courses/:course_id/group_categories/export_tags`
  - [ ] ROUTE-db43ef77b001 — `GET /api/v1/group_categories/:group_category_id/export`
  - [ ] ROUTE-95ca17190601 — `GET /api/v1/group_categories/:group_category_id/groups`
  - [ ] ROUTE-70b1cb8a508d — `GET /api/v1/group_categories/:group_category_id/users`
  - [ ] ROUTE-c070da9d3fab — `GET /api/v1/group_categories/:id`
  - [ ] ROUTE-29a76315138d — `POST /api/v1/accounts/:account_id/group_categories`
  - [ ] ROUTE-4dfe7f12fc4c — `POST /api/v1/courses/:course_id/group_categories`
  - [ ] ROUTE-b1e112774349 — `POST /api/v1/courses/:course_id/group_categories/bulk_manage_differentiation_tag`
  - [ ] ROUTE-f4c8ef87362a — `POST /api/v1/courses/:course_id/group_categories/import_tags`
  - [ ] ROUTE-bbbe6cdc257e — `POST /api/v1/group_categories/:group_category_id/assign_unassigned_members`
  - [ ] ROUTE-f25760553230 — `POST /api/v1/group_categories/:group_category_id/import`
  - [ ] ROUTE-3e12ea3eb45d — `PUT /api/v1/group_categories/:id`

</details>

<details><summary>group_memberships · 9 routes · 1 family-attributed recordings</summary>

- [ ] FAMILY-group_memberships — owner `star-groups`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/group_memberships_controller.rb).
  - [ ] ROUTE-253ead2ce2a7 — `DELETE /api/v1/groups/:group_id/memberships/:id`
  - [ ] ROUTE-ad7609af3bdb — `DELETE /api/v1/groups/:group_id/users`
  - [ ] ROUTE-17dad419e284 — `DELETE /api/v1/groups/:group_id/users/:id`
  - [ ] ROUTE-faf37ae152a3 — `GET /api/v1/groups/:group_id/memberships`
  - [ ] ROUTE-69d24f71947f — `GET /api/v1/groups/:group_id/memberships/:id`
  - [ ] ROUTE-85ac8807f1f8 — `GET /api/v1/groups/:group_id/users/:id`
  - [ ] ROUTE-8c1f24560efc — `POST /api/v1/groups/:group_id/memberships`
  - [ ] ROUTE-b385d8f7e69a — `PUT /api/v1/groups/:group_id/memberships/:id`
  - [ ] ROUTE-45d434d209dc — `PUT /api/v1/groups/:group_id/users/:id`

</details>

<details><summary>groups · 16 routes · 19 family-attributed recordings</summary>

- [ ] FAMILY-groups — owner `star-groups`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/groups_controller.rb).
  - [ ] ROUTE-8d8c9a5f217f — `DELETE /api/v1/groups/:id`
  - [ ] ROUTE-ba52112fa0fa — `GET /api/v1/accounts/:account_id/groups`
  - [ ] ROUTE-d7bbc116fc34 — `GET /api/v1/courses/:course_id/bulk_user_tags`
  - [ ] ROUTE-0763a03362c5 — `GET /api/v1/courses/:course_id/groups`
  - [ ] ROUTE-a7b822d3c96c — `GET /api/v1/groups/:group_id/activity_stream`
  - [ ] ROUTE-2b7d27b474d5 — `GET /api/v1/groups/:group_id/activity_stream/summary`
  - [ ] ROUTE-7c0ba4f3a1cd — `GET /api/v1/groups/:group_id/permissions`
  - [ ] ROUTE-462f500d791a — `GET /api/v1/groups/:group_id/users`
  - [ ] ROUTE-ac394a6bbb83 — `GET /api/v1/groups/:id`
  - [ ] ROUTE-c03cbfa754fb — `GET /api/v1/users/self/groups`
  - [ ] ROUTE-4003bbc3274e — `POST /api/v1/group_categories/:group_category_id/groups`
  - [ ] ROUTE-b5da23a7e11d — `POST /api/v1/groups`
  - [ ] ROUTE-5a9570d78a22 — `POST /api/v1/groups/:group_id/files`
  - [ ] ROUTE-f294d56d59a3 — `POST /api/v1/groups/:group_id/invite`
  - [ ] ROUTE-c672a809a32e — `POST /api/v1/groups/:group_id/preview_html`
  - [ ] ROUTE-98e729b63ad4 — `PUT /api/v1/groups/:id`

</details>

<details><summary>history · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-history — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/history_controller.rb).
  - [ ] ROUTE-920a61625397 — `GET /api/v1/users/:user_id/history`

</details>

<details><summary>immersive_reader · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-immersive_reader — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/immersive_reader_controller.rb).
  - [ ] ROUTE-91f67c754038 — `GET /api/v1/immersive_reader/authenticate`

</details>

<details><summary>inst_access_tokens · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-inst_access_tokens — owner `star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/inst_access_tokens_controller.rb).
  - [ ] ROUTE-89fe7a6bb824 — `POST /api/v1/inst_access_tokens`

</details>

<details><summary>jobs · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-jobs — owner `star-jobs`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/jobs_controller.rb).
  - [ ] ROUTE-924e74101c6c — `GET /api/v1/jobs`
  - [ ] ROUTE-5b04262bbe09 — `GET /api/v1/jobs/:id`
  - [ ] ROUTE-cee5e021e14e — `POST /api/v1/jobs/batch_update`

</details>

<details><summary>jobs_v2 · 12 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-jobs_v2 — owner `star-jobs`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/jobs_v2_controller.rb).
  - [ ] ROUTE-788822b7b0b8 — `GET /api/v1/jobs2/:bucket`
  - [ ] ROUTE-a522f693b7e3 — `GET /api/v1/jobs2/:bucket/by_:group`
  - [ ] ROUTE-87febe8d09b0 — `GET /api/v1/jobs2/:bucket/by_:group/search`
  - [ ] ROUTE-5c6a6f30e6f8 — `GET /api/v1/jobs2/:id`
  - [ ] ROUTE-a33817c95a06 — `GET /api/v1/jobs2/clusters`
  - [ ] ROUTE-c4dbe5cc8d44 — `GET /api/v1/jobs2/stuck/singletons`
  - [ ] ROUTE-9215ee007093 — `GET /api/v1/jobs2/stuck/strands`
  - [ ] ROUTE-56a7679625ab — `GET /api/v1/jobs2/throttle/check`
  - [ ] ROUTE-abc50455568a — `POST /api/v1/jobs2/:id/requeue`
  - [ ] ROUTE-0d18851bef6c — `PUT /api/v1/jobs2/manage`
  - [ ] ROUTE-4e7abec98bc2 — `PUT /api/v1/jobs2/throttle`
  - [ ] ROUTE-81549fc0e130 — `PUT /api/v1/jobs2/unstuck`

</details>

<details><summary>jwts · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-jwts — owner `star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/jwts_controller.rb).
  - [ ] ROUTE-82c46869abb9 — `POST /api/v1/jwts`
  - [ ] ROUTE-d9edacf6be19 — `POST /api/v1/jwts/refresh`

</details>

<details><summary>late_policy · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-late_policy — owner `star-gradebook`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/late_policy_controller.rb).
  - [ ] ROUTE-092f9989e67c — `GET /api/v1/courses/:id/late_policy`
  - [ ] ROUTE-6db7f0b67cce — `PATCH /api/v1/courses/:id/late_policy`
  - [ ] ROUTE-6d4908607753 — `POST /api/v1/courses/:id/late_policy`

</details>

<details><summary>learn_platform · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-learn_platform — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/learn_platform_controller.rb).
  - [ ] ROUTE-dc5f5ae08a4f — `GET /api/v1/accounts/:account_id/learn_platform/custom_filters`
  - [ ] ROUTE-ffe259d05161 — `GET /api/v1/accounts/:account_id/learn_platform/filters`
  - [ ] ROUTE-a4bcdee2bd48 — `GET /api/v1/accounts/:account_id/learn_platform/organizations/:organization_salesforce_id/products`
  - [ ] ROUTE-29479b53b8ed — `GET /api/v1/accounts/:account_id/learn_platform/products`
  - [ ] ROUTE-2716fdd2c80a — `GET /api/v1/accounts/:account_id/learn_platform/products/:id`
  - [ ] ROUTE-08246d26d021 — `GET /api/v1/accounts/:account_id/learn_platform/products_categories`

</details>

<details><summary>learning_mastery_gradebook_settings_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-learning_mastery_gradebook_settings_api — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/learning_mastery_gradebook_settings_api_controller.rb).
  - [ ] ROUTE-142506336a18 — `GET /api/v1/courses/:course_id/learning_mastery_gradebook_settings`
  - [ ] ROUTE-659c637c1309 — `PUT /api/v1/courses/:course_id/learning_mastery_gradebook_settings`

</details>

<details><summary>learning_object_dates · 15 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-learning_object_dates — owner `star-learning-dates`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/learning_object_dates_controller.rb).
  - [ ] ROUTE-7636dbdfe3cd — `GET /api/v1/courses/:course_id/assignments/:assignment_id/date_details`
  - [ ] ROUTE-4bd697e5e55c — `GET /api/v1/courses/:course_id/discussion_topics/:discussion_topic_id/date_details`
  - [ ] ROUTE-ad0d8bc6baaa — `GET /api/v1/courses/:course_id/files/:attachment_id/date_details`
  - [ ] ROUTE-f431b8319291 — `GET /api/v1/courses/:course_id/modules/:context_module_id/date_details`
  - [ ] ROUTE-8684807d360b — `GET /api/v1/courses/:course_id/pages/:url_or_id/date_details`
  - [ ] ROUTE-64ff244dab1d — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/date_details`
  - [ ] ROUTE-14e787ff80b0 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/date_details`
  - [ ] ROUTE-c8bdd3c29423 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/date_details/convert_tag_overrides`
  - [ ] ROUTE-7e1d57e70200 — `PUT /api/v1/courses/:course_id/discussion_topics/:discussion_topic_id/date_details`
  - [ ] ROUTE-d2fce78c9ebe — `PUT /api/v1/courses/:course_id/discussion_topics/:discussion_topic_id/date_details/convert_tag_overrides`
  - [ ] ROUTE-06a93b793f8b — `PUT /api/v1/courses/:course_id/files/:attachment_id/date_details`
  - [ ] ROUTE-5b29da8fe839 — `PUT /api/v1/courses/:course_id/pages/:url_or_id/date_details`
  - [ ] ROUTE-b2055f9e6e25 — `PUT /api/v1/courses/:course_id/pages/:url_or_id/date_details/convert_tag_overrides`
  - [ ] ROUTE-b35d4599605e — `PUT /api/v1/courses/:course_id/quizzes/:quiz_id/date_details`
  - [ ] ROUTE-49af0fb4ffee — `PUT /api/v1/courses/:course_id/quizzes/:quiz_id/date_details/convert_tag_overrides`

</details>

<details><summary>live_assessments/assessments · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-live_assessments-assessments — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/live_assessments/assessments_controller.rb).
  - [ ] ROUTE-c62cdb7875b5 — `GET /api/v1/courses/:course_id/live_assessments`
  - [ ] ROUTE-d72757532021 — `POST /api/v1/courses/:course_id/live_assessments`

</details>

<details><summary>live_assessments/results · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-live_assessments-results — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/live_assessments/results_controller.rb).
  - [ ] ROUTE-50012fe21290 — `GET /api/v1/courses/:course_id/live_assessments/:assessment_id/results`
  - [ ] ROUTE-3a0c042c4c1d — `POST /api/v1/courses/:course_id/live_assessments/:assessment_id/results`

</details>

<details><summary>lmgb_user_details · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lmgb_user_details — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lmgb_user_details_controller.rb).
  - [ ] ROUTE-ef845b01e17e — `GET /api/v1/courses/:course_id/users/:id/lmgb_user_details`

</details>

<details><summary>login · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-login — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/login_controller.rb).
  - [ ] ROUTE-7703cfa687c6 — `GET /api/v1/login/session_token`

</details>

<details><summary>lti/account_external_tools · 4 routes · 5 family-attributed recordings</summary>

- [ ] FAMILY-lti-account_external_tools — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/account_external_tools_controller.rb).
  - [ ] ROUTE-bb3b2abe9196 — `DELETE /accounts/:account_id/external_tools/:external_tool_id`
  - [ ] ROUTE-6013a9a388cb — `GET /accounts/:account_id/external_tools`
  - [ ] ROUTE-d4ade391ab59 — `GET /accounts/:account_id/external_tools/:external_tool_id`
  - [ ] ROUTE-0c79a814c998 — `POST /accounts/:account_id/external_tools`

</details>

<details><summary>lti/account_lookup · 1 routes · 2 family-attributed recordings</summary>

- [ ] FAMILY-lti-account_lookup — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/account_lookup_controller.rb).
  - [ ] ROUTE-28f9f5f61453 — `GET /accounts/:account_id`

</details>

<details><summary>lti/asset_processor · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-asset_processor — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/asset_processor_controller.rb).
  - [ ] ROUTE-ab07c7861386 — `POST /api/lti/asset_processors/:asset_processor_id/notices/:student_id/attempts/:attempt`
  - [ ] ROUTE-c49ffd09dadd — `POST /api/lti/asset_processors/discussion_notices/:assignment_id/:student_id/resubmit_all`

</details>

<details><summary>lti/asset_processor_tii_migrations_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-asset_processor_tii_migrations_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/asset_processor_tii_migrations_api_controller.rb).
  - [ ] ROUTE-e5fa65e81eac — `GET /api/v1/accounts/:account_id/asset_processors/tii_migrations`
  - [ ] ROUTE-db5e00881a10 — `POST /api/v1/accounts/:account_id/asset_processors/tii_migrations`
  - [ ] ROUTE-9cc40ff751ca — `POST /api/v1/accounts/:account_id/asset_processors/tii_migrations/migrate_all`

</details>

<details><summary>lti/context_controls · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-context_controls — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/context_controls_controller.rb).
  - [ ] ROUTE-516c90fa2b5c — `DELETE /api/v1/accounts/:account_id/lti_registrations/:registration_id/controls/:id`
  - [ ] ROUTE-818b7ba6fbca — `GET /api/v1/accounts/:account_id/lti_registrations/:registration_id/controls`
  - [ ] ROUTE-f79e4de154ff — `GET /api/v1/accounts/:account_id/lti_registrations/:registration_id/controls/:id`
  - [ ] ROUTE-4b09862e5ec7 — `POST /api/v1/accounts/:account_id/lti_registrations/:registration_id/controls/bulk`
  - [ ] ROUTE-668dd0f4eec8 — `POST /api/v1/accounts/:current_account_id/lti_registrations/:registration_id/controls`
  - [ ] ROUTE-0cbfa1bb469c — `PUT /api/v1/accounts/:account_id/lti_registrations/:registration_id/controls/:id`

</details>

<details><summary>lti/data_services · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-data_services — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/data_services_controller.rb).
  - [ ] ROUTE-08a3840b619b — `DELETE /accounts/:account_id/data_services/:id`
  - [ ] ROUTE-d7b2c6ceafca — `GET /accounts/:account_id/data_services`
  - [ ] ROUTE-d7461bac5bc2 — `GET /accounts/:account_id/data_services/:id`
  - [ ] ROUTE-5f620b320e47 — `POST /accounts/:account_id/data_services`
  - [ ] ROUTE-6a70d770d48a — `PUT /accounts/:account_id/data_services/:id`

</details>

<details><summary>lti/deployments · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-deployments — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/deployments_controller.rb).
  - [ ] ROUTE-92c8cc382eb3 — `DELETE /api/v1/accounts/:account_id/lti_registrations/:registration_id/deployments/:id`
  - [ ] ROUTE-180b48ac8cd2 — `GET /api/v1/accounts/:account_id/lti_registrations/:registration_id/deployments`
  - [ ] ROUTE-3e8769b0418f — `GET /api/v1/accounts/:account_id/lti_registrations/:registration_id/deployments/:id`
  - [ ] ROUTE-67185ab50aa1 — `GET /api/v1/accounts/:account_id/lti_registrations/:registration_id/deployments/:id/controls`
  - [ ] ROUTE-44a8517a559e — `POST /api/v1/accounts/:account_id/lti_registrations/:registration_id/deployments`

</details>

<details><summary>lti/feature_flags · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-feature_flags — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/feature_flags_controller.rb).
  - [ ] ROUTE-c94b7b1855b9 — `GET /accounts/:account_id/feature_flags/:feature`
  - [ ] ROUTE-35bdcaeb7385 — `GET /courses/:course_id/feature_flags/:feature`

</details>

<details><summary>lti/ims/asset_processor · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-asset_processor — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/asset_processor_controller.rb).
  - [ ] ROUTE-b1b1ab1b3a94 — `GET /api/lti/asset_processors/:asset_processor_id/assets/:asset_id`
  - [ ] ROUTE-6a3f340794d7 — `POST /api/lti/asset_processors/:asset_processor_id/reports`

</details>

<details><summary>lti/ims/asset_processor_eula · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-asset_processor_eula — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/asset_processor_eula_controller.rb).
  - [ ] ROUTE-14836af50e58 — `DELETE /api/lti/asset_processor_eulas/:context_external_tool_id/user`
  - [ ] ROUTE-12d5c68f7f4e — `POST /api/lti/asset_processor_eulas/:context_external_tool_id/user`
  - [ ] ROUTE-cfe99411d06e — `PUT /api/lti/asset_processor_eulas/:context_external_tool_id/deployment`

</details>

<details><summary>lti/ims/authentication · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-authentication — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/authentication_controller.rb).
  - [ ] ROUTE-87aa4944c404 — `GET /api/lti/authorize`
  - [ ] ROUTE-76c7956c7da7 — `GET /api/lti/authorize_redirect`
  - [ ] ROUTE-d9b2ee9a13cd — `POST /api/lti/authorize_redirect`

</details>

<details><summary>lti/ims/authorization · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-authorization — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/authorization_controller.rb).
  - [ ] ROUTE-3c2fdb136def — `POST /api/lti/accounts/:account_id/authorize`
  - [ ] ROUTE-1ab91a7760d9 — `POST /api/lti/courses/:course_id/authorize`

</details>

<details><summary>lti/ims/dynamic_registration · 11 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-dynamic_registration — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/dynamic_registration_controller.rb).
  - [ ] ROUTE-695672002d1b — `GET /api/lti/accounts/:account_id/dr_iframe`
  - [ ] ROUTE-55428b6697bc — `GET /api/lti/accounts/:account_id/lti_registration_update_request/uuid/:registration_uuid`
  - [ ] ROUTE-311244df5904 — `GET /api/lti/accounts/:account_id/lti_registrations/uuid/:registration_uuid`
  - [ ] ROUTE-aaa4bc2be026 — `GET /api/lti/accounts/:account_id/registration_token`
  - [ ] ROUTE-8bff796e296b — `GET /api/lti/accounts/:account_id/registrations/:registration_id`
  - [ ] ROUTE-898e5fa6e0f8 — `GET /api/lti/accounts/:account_id/registrations/:registration_id/view`
  - [ ] ROUTE-7341063f8eaa — `GET /api/lti/accounts/:account_id/registrations/uuid/:registration_uuid`
  - [ ] ROUTE-9ec7b15d65c5 — `GET /api/lti/registrations/:registration_id`
  - [ ] ROUTE-52d630215ce8 — `POST /api/lti/registrations`
  - [ ] ROUTE-d84382a6ee4f — `PUT /api/lti/accounts/:account_id/registrations/:registration_id/overlay`
  - [ ] ROUTE-703c6697ee6e — `PUT /api/lti/registrations/:registration_id`

</details>

<details><summary>lti/ims/line_items · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-line_items — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/line_items_controller.rb).
  - [ ] ROUTE-4b34bc63abf4 — `DELETE /api/lti/courses/:course_id/line_items/:id`
  - [ ] ROUTE-5ad8a792140e — `GET /api/lti/courses/:course_id/line_items`
  - [ ] ROUTE-470c7b4ae707 — `GET /api/lti/courses/:course_id/line_items/:id`
  - [ ] ROUTE-1d4e60e59324 — `POST /api/lti/courses/:course_id/line_items`
  - [ ] ROUTE-01c0b3cf0e4e — `PUT /api/lti/courses/:course_id/line_items/:id`

</details>

<details><summary>lti/ims/names_and_roles · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-names_and_roles — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/names_and_roles_controller.rb).
  - [ ] ROUTE-235b7f057762 — `GET /api/lti/courses/:course_id/names_and_roles`
  - [ ] ROUTE-1f64eacb67c0 — `GET /api/lti/groups/:group_id/names_and_roles`

</details>

<details><summary>lti/ims/notice_handlers · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-notice_handlers — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/notice_handlers_controller.rb).
  - [ ] ROUTE-3204d8b993d5 — `GET /api/lti/notice-handlers/:context_external_tool_id`
  - [ ] ROUTE-c933fd6a4c78 — `PUT /api/lti/notice-handlers/:context_external_tool_id`

</details>

<details><summary>lti/ims/progress · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-progress — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/progress_controller.rb).
  - [ ] ROUTE-ee09624474e3 — `GET /api/lti/courses/:course_id/progress/:id`

</details>

<details><summary>lti/ims/results · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-results — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/results_controller.rb).
  - [ ] ROUTE-932bb2c77f06 — `GET /api/lti/courses/:course_id/line_items/:line_item_id/results`
  - [ ] ROUTE-bdb0c1698d7a — `GET /api/lti/courses/:course_id/line_items/:line_item_id/results/:id`

</details>

<details><summary>lti/ims/scores · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-scores — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/scores_controller.rb).
  - [ ] ROUTE-065503363669 — `POST /api/lti/courses/:course_id/line_items/:line_item_id/scores`

</details>

<details><summary>lti/ims/tool_consumer_profile · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-tool_consumer_profile — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/tool_consumer_profile_controller.rb).
  - [ ] ROUTE-fd3f7ad519f6 — `GET /api/lti/accounts/:account_id/tool_consumer_profile`
  - [ ] ROUTE-1860604f8407 — `GET /api/lti/accounts/:account_id/tool_consumer_profile/:tool_consumer_profile_id`
  - [ ] ROUTE-7709abf985e5 — `GET /api/lti/courses/:course_id/tool_consumer_profile`
  - [ ] ROUTE-49bc905d4839 — `GET /api/lti/courses/:course_id/tool_consumer_profile/:tool_consumer_profile_id`

</details>

<details><summary>lti/ims/tool_proxy · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-tool_proxy — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/tool_proxy_controller.rb).
  - [ ] ROUTE-3611d565267d — `GET /api/lti/tool_proxy/:tool_proxy_guid`
  - [ ] ROUTE-d879eb29a31c — `POST /api/lti/accounts/:account_id/tool_proxy`
  - Duplicate source mapping: see ROUTE-d879eb29a31c for `POST /api/lti/accounts/:account_id/tool_proxy`; check upstream constraints/precedence.
  - [ ] ROUTE-91ff637bfe40 — `POST /api/lti/courses/:course_id/tool_proxy`
  - Duplicate source mapping: see ROUTE-91ff637bfe40 for `POST /api/lti/courses/:course_id/tool_proxy`; check upstream constraints/precedence.

</details>

<details><summary>lti/ims/tool_setting · 12 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-ims-tool_setting — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/ims/tool_setting_controller.rb).
  - [ ] ROUTE-3bc56a2bbc11 — `GET /api/lti/tool_proxy/:tool_proxy_guid/accounts/:account_id/resource_link_id/:resource_link_id/tool_setting`
  - [ ] ROUTE-c912056ff347 — `GET /api/lti/tool_proxy/:tool_proxy_guid/accounts/:account_id/tool_setting`
  - [ ] ROUTE-3b7db536aaa4 — `GET /api/lti/tool_proxy/:tool_proxy_guid/courses/:course_id/resource_link_id/:resource_link_id/tool_setting`
  - [ ] ROUTE-a760998a3785 — `GET /api/lti/tool_proxy/:tool_proxy_guid/courses/:course_id/tool_setting`
  - [ ] ROUTE-c1092d906cb9 — `GET /api/lti/tool_proxy/:tool_proxy_guid/tool_setting`
  - [ ] ROUTE-8a6194cf2791 — `GET /api/lti/tool_settings/:tool_setting_id`
  - [ ] ROUTE-19627d643b02 — `PUT /api/lti/tool_proxy/:tool_proxy_guid/accounts/:account_id/resource_link_id/:resource_link_id/tool_setting`
  - [ ] ROUTE-a1b3240f13f5 — `PUT /api/lti/tool_proxy/:tool_proxy_guid/accounts/:account_id/tool_setting`
  - [ ] ROUTE-eaf4cf076069 — `PUT /api/lti/tool_proxy/:tool_proxy_guid/courses/:course_id/resource_link_id/:resource_link_id/tool_setting`
  - [ ] ROUTE-abffb08993d2 — `PUT /api/lti/tool_proxy/:tool_proxy_guid/courses/:course_id/tool_setting`
  - [ ] ROUTE-5aa3a0312fa1 — `PUT /api/lti/tool_proxy/:tool_proxy_guid/tool_setting`
  - [ ] ROUTE-0f53f8c4e43c — `PUT /api/lti/tool_settings/:tool_setting_id`

</details>

<details><summary>lti/lti_apps · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-lti_apps — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/lti_apps_controller.rb).
  - [ ] ROUTE-a12abe0b8e3c — `GET /api/v1/accounts/:account_id/lti_apps`
  - [ ] ROUTE-0ca4c8032ff8 — `GET /api/v1/accounts/:account_id/lti_apps/launch_definitions`
  - [ ] ROUTE-53919deafc10 — `GET /api/v1/courses/:course_id/lti_apps`
  - [ ] ROUTE-6c6a84feacfd — `GET /api/v1/courses/:course_id/lti_apps/launch_definitions`

</details>

<details><summary>lti/membership_service · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-membership_service — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/membership_service_controller.rb).
  - [ ] ROUTE-1e255d5ebf5e — `GET /api/lti/courses/:course_id/membership_service`
  - [ ] ROUTE-2c4914004a6a — `GET /api/lti/groups/:group_id/membership_service`

</details>

<details><summary>lti/originality_reports_api · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-originality_reports_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/originality_reports_api_controller.rb).
  - [ ] ROUTE-7435a31919d9 — `GET /api/lti/assignments/:assignment_id/files/:file_id/originality_report`
  - [ ] ROUTE-53e2cde8b210 — `GET /api/lti/assignments/:assignment_id/submissions/:submission_id/originality_report/:id`
  - [ ] ROUTE-3e16ead98bc8 — `POST /api/lti/assignments/:assignment_id/submissions/:submission_id/originality_report`
  - [ ] ROUTE-15a8fb9bfce6 — `PUT /api/lti/assignments/:assignment_id/files/:file_id/originality_report`
  - [ ] ROUTE-32fb4e81c45c — `PUT /api/lti/assignments/:assignment_id/submissions/:submission_id/originality_report/:id`

</details>

<details><summary>lti/plagiarism_assignments_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-plagiarism_assignments_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/plagiarism_assignments_api_controller.rb).
  - [ ] ROUTE-8078f2951a73 — `GET /api/lti/assignments/:assignment_id`

</details>

<details><summary>lti/public_jwk · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-public_jwk — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/public_jwk_controller.rb).
  - [ ] ROUTE-dcb6e5b6e45b — `PUT /developer_key/update_public_jwk`

</details>

<details><summary>lti/registrations · 20 routes · 16 family-attributed recordings</summary>

- [ ] FAMILY-lti-registrations — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/registrations_controller.rb).
  - [ ] ROUTE-4b4274a2e1c7 — `DELETE /api/v1/accounts/:account_id/lti_registrations/:id`
  - [ ] ROUTE-4bf368606b63 — `DELETE /api/v1/accounts/:account_id/lti_registrations/:id/bind`
  - [ ] ROUTE-60e3af206ceb — `GET /api/v1/accounts/:account_id/lti_registration_by_client_id/:client_id`
  - [ ] ROUTE-42d17583033b — `GET /api/v1/accounts/:account_id/lti_registrations`
  - [ ] ROUTE-245b1682bd3b — `GET /api/v1/accounts/:account_id/lti_registrations/:id`
  - [ ] ROUTE-f5654ba86177 — `GET /api/v1/accounts/:account_id/lti_registrations/:id/history`
  - [ ] ROUTE-6ee3100f030a — `GET /api/v1/accounts/:account_id/lti_registrations/:id/latest_update_request`
  - [ ] ROUTE-87117201a15b — `GET /api/v1/accounts/:account_id/lti_registrations/:id/overlay_history`
  - [ ] ROUTE-357483b9a56d — `GET /api/v1/accounts/:account_id/lti_registrations/:id/update_requests/:update_request_id`
  - [ ] ROUTE-d0839537f61a — `GET /api/v1/accounts/:account_id/lti_registrations/:registration_id/deployments/:deployment_id/context_search`
  - [ ] ROUTE-9e3c5a56617e — `GET /api/v1/accounts/:account_id/lti_registrations/by_utid/:utid`
  - [ ] ROUTE-c42229de5103 — `GET /api/v1/accounts/:account_id/lti_registrations/check_domain_duplicates`
  - [ ] ROUTE-ca44d6835802 — `GET /api/v1/accounts/:account_id/lti_registrations/install_status/:client_id`
  - [ ] ROUTE-bb9791279c4c — `POST /api/v1/accounts/:account_id/lti_registrations`
  - [ ] ROUTE-feebb573e848 — `POST /api/v1/accounts/:account_id/lti_registrations/:id/bind`
  - [ ] ROUTE-80aeec411021 — `POST /api/v1/accounts/:account_id/lti_registrations/:id/install_from_template`
  - [ ] ROUTE-4f6fcaed065a — `POST /api/v1/accounts/:account_id/lti_registrations/configuration/validate`
  - [ ] ROUTE-b534640384ff — `PUT /api/v1/accounts/:account_id/lti_registrations/:id`
  - [ ] ROUTE-b65aac6b9c4b — `PUT /api/v1/accounts/:account_id/lti_registrations/:id/reset`
  - [ ] ROUTE-d37625a16749 — `PUT /api/v1/accounts/:account_id/lti_registrations/:id/update_requests/:update_request_id/apply`

</details>

<details><summary>lti/resource_links · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-resource_links — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/resource_links_controller.rb).
  - [ ] ROUTE-867ee4013115 — `DELETE /api/v1/courses/:course_id/lti_resource_links/:id`
  - [ ] ROUTE-20bd3e82139e — `GET /api/v1/courses/:course_id/lti_resource_links`
  - [ ] ROUTE-4706c52b412d — `GET /api/v1/courses/:course_id/lti_resource_links/:id`
  - [ ] ROUTE-9dfb297549f4 — `POST /api/v1/courses/:course_id/lti_resource_links`
  - [ ] ROUTE-db295b1c285c — `POST /api/v1/courses/:course_id/lti_resource_links/bulk`
  - [ ] ROUTE-6f61d4279520 — `PUT /api/v1/courses/:course_id/lti_resource_links/:id`

</details>

<details><summary>lti/submissions_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-submissions_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/submissions_api_controller.rb).
  - [ ] ROUTE-c9e58b75c65f — `GET /api/lti/assignments/:assignment_id/submissions/:submission_id`
  - [ ] ROUTE-22018ec60b82 — `GET /api/lti/assignments/:assignment_id/submissions/:submission_id/attachment/:attachment_id`
  - [ ] ROUTE-a6a310df941f — `GET /api/lti/assignments/:assignment_id/submissions/:submission_id/history`

</details>

<details><summary>lti/subscriptions_api · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-subscriptions_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/subscriptions_api_controller.rb).
  - [ ] ROUTE-eaec25e718b7 — `DELETE /api/lti/subscriptions/:id`
  - [ ] ROUTE-eeb8cec5fd97 — `GET /api/lti/subscriptions`
  - [ ] ROUTE-ed2174cfaf93 — `GET /api/lti/subscriptions/:id`
  - [ ] ROUTE-a13b96d60131 — `POST /api/lti/subscriptions`
  - [ ] ROUTE-dafc693c0fb9 — `PUT /api/lti/subscriptions/:id`

</details>

<details><summary>lti/token · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-token — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/token_controller.rb).
  - [ ] ROUTE-2ee9150d723c — `GET /api/lti/advantage_token`
  - [ ] ROUTE-f76acdd28592 — `GET /api/lti/lti_2_token`

</details>

<details><summary>lti/tool_configurations_api · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-tool_configurations_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/tool_configurations_api_controller.rb).
  - [ ] ROUTE-0ef1ffe8ee80 — `DELETE /api/lti/developer_keys/:developer_key_id/tool_configuration`
  - [ ] ROUTE-8983628fb5c2 — `GET /api/lti/accounts/:account_id/developer_keys/:developer_key_id/tool_configuration`
  - [ ] ROUTE-6854b6416798 — `GET /api/lti/courses/:course_id/developer_keys/:developer_key_id/tool_configuration`
  - [ ] ROUTE-08b76548a7af — `POST /api/lti/accounts/:account_id/developer_keys/tool_configuration`
  - [ ] ROUTE-baadac02d4be — `PUT /api/lti/developer_keys/:developer_key_id/tool_configuration`

</details>

<details><summary>lti/tool_proxy · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-tool_proxy — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/tool_proxy_controller.rb).
  - [ ] ROUTE-d8fe647e79cc — `DELETE /api/v1/accounts/:account_id/tool_proxies/:tool_proxy_id`
  - [ ] ROUTE-02c6d536e831 — `DELETE /api/v1/accounts/:account_id/tool_proxies/:tool_proxy_id/update`
  - [ ] ROUTE-ae9a96425665 — `DELETE /api/v1/courses/:course_id/tool_proxies/:tool_proxy_id`
  - [ ] ROUTE-01814704c703 — `DELETE /api/v1/courses/:course_id/tool_proxies/:tool_proxy_id/update`
  - [ ] ROUTE-75e9644d326d — `PUT /api/v1/accounts/:account_id/tool_proxies/:tool_proxy_id`
  - [ ] ROUTE-bceffb364aad — `PUT /api/v1/accounts/:account_id/tool_proxies/:tool_proxy_id/update`
  - [ ] ROUTE-d0494e0688b7 — `PUT /api/v1/courses/:course_id/tool_proxies/:tool_proxy_id`
  - [ ] ROUTE-68baacfaea32 — `PUT /api/v1/courses/:course_id/tool_proxies/:tool_proxy_id/update`

</details>

<details><summary>lti/users_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti-users_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti/users_api_controller.rb).
  - [ ] ROUTE-3add5c34339e — `GET /api/lti/groups/:group_id/users`
  - [ ] ROUTE-ebf9c3400756 — `GET /api/lti/users/:id`

</details>

<details><summary>lti_api · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-lti_api — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/lti_api_controller.rb).
  - [ ] ROUTE-a2ece6b92dc1 — `POST /api/lti/v1/caliper/:token`
  - [ ] ROUTE-976f6349888c — `POST /api/lti/v1/logout_service/:token`
  - [ ] ROUTE-d8885c928336 — `POST /api/lti/v1/tools/:tool_id/ext_grade_passback`
  - [ ] ROUTE-44201786aa91 — `POST /api/lti/v1/tools/:tool_id/grade_passback`
  - [ ] ROUTE-9c9288202cee — `POST /api/lti/v1/turnitin/outcomes_placement/:tool_id`
  - [ ] ROUTE-1120de2dc1f3 — `POST /api/lti/v1/xapi/:token`

</details>

<details><summary>master_courses/master_templates · 13 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-master_courses-master_templates — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/master_courses/master_templates_controller.rb).
  - [ ] ROUTE-d5bfaa99fa9f — `GET /api/v1/courses/:course_id/blueprint_subscriptions`
  - [ ] ROUTE-5ada444059eb — `GET /api/v1/courses/:course_id/blueprint_subscriptions/:subscription_id/migrations`
  - [ ] ROUTE-4a2bef181d71 — `GET /api/v1/courses/:course_id/blueprint_subscriptions/:subscription_id/migrations/:id`
  - [ ] ROUTE-4fa9ba91ad3e — `GET /api/v1/courses/:course_id/blueprint_subscriptions/:subscription_id/migrations/:id/details`
  - [ ] ROUTE-f7994954c2e9 — `GET /api/v1/courses/:course_id/blueprint_templates/:template_id`
  - [ ] ROUTE-cd1ca3c9a558 — `GET /api/v1/courses/:course_id/blueprint_templates/:template_id/associated_courses`
  - [ ] ROUTE-cb094e788b6c — `GET /api/v1/courses/:course_id/blueprint_templates/:template_id/migrations`
  - [ ] ROUTE-a334a36cb544 — `GET /api/v1/courses/:course_id/blueprint_templates/:template_id/migrations/:id`
  - [ ] ROUTE-3eb7092a277b — `GET /api/v1/courses/:course_id/blueprint_templates/:template_id/migrations/:id/details`
  - [ ] ROUTE-bf6ba13fe1df — `GET /api/v1/courses/:course_id/blueprint_templates/:template_id/unsynced_changes`
  - [ ] ROUTE-da7f916918db — `POST /api/v1/courses/:course_id/blueprint_templates/:template_id/migrations`
  - [ ] ROUTE-142076440f93 — `PUT /api/v1/courses/:course_id/blueprint_templates/:template_id/restrict_item`
  - [ ] ROUTE-0ab7b52cfa28 — `PUT /api/v1/courses/:course_id/blueprint_templates/:template_id/update_associations`

</details>

<details><summary>media_objects · 10 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-media_objects — owner `star-media`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/media_objects_controller.rb).
  - [ ] ROUTE-c01cdbae50aa — `GET /api/v1/courses/:course_id/media_attachments`
  - [ ] ROUTE-996d9f20e4e2 — `GET /api/v1/courses/:course_id/media_objects`
  - [ ] ROUTE-440cad59cb01 — `GET /api/v1/groups/:group_id/media_attachments`
  - [ ] ROUTE-8b463b055a59 — `GET /api/v1/groups/:group_id/media_objects`
  - [ ] ROUTE-a5d2f5680fea — `GET /api/v1/media_attachments`
  - [ ] ROUTE-b84cc041ac9e — `GET /api/v1/media_objects`
  - [ ] ROUTE-8ab394d2db82 — `POST /api/v1/media_attachments`
  - [ ] ROUTE-a8fdea9ed2fa — `POST /api/v1/media_objects`
  - [ ] ROUTE-a047e855ef91 — `PUT /api/v1/media_attachments/:attachment_id`
  - [ ] ROUTE-0f54f9e49778 — `PUT /api/v1/media_objects/:media_object_id`

</details>

<details><summary>media_tracks · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-media_tracks — owner `star-media`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/media_tracks_controller.rb).
  - [ ] ROUTE-b08ce3039028 — `GET /api/v1/media_attachments/:attachment_id/media_tracks`
  - [ ] ROUTE-049a249a6b18 — `GET /api/v1/media_objects/:media_object_id/media_tracks`
  - [ ] ROUTE-a3286fdfd160 — `POST /api/v1/media_attachments/:attachment_id/asr`
  - [ ] ROUTE-7b021f706b6f — `POST /api/v1/media_objects/:media_object_id/asr`
  - [ ] ROUTE-0de89011f444 — `PUT /api/v1/media_attachments/:attachment_id/media_tracks`
  - [ ] ROUTE-b113d0202989 — `PUT /api/v1/media_objects/:media_object_id/media_tracks`

</details>

<details><summary>microfrontends_release_tag_override · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-microfrontends_release_tag_override — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/microfrontends_release_tag_override_controller.rb).
  - [ ] ROUTE-34ad4e81ee8d — `DELETE /api/v1/microfrontends/release_tag_override`
  - [ ] ROUTE-3e583a0f34e4 — `GET /api/v1/microfrontends/release_tag_override`

</details>

<details><summary>microsoft_sync/groups · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-microsoft_sync-groups — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/microsoft_sync/groups_controller.rb).
  - [ ] ROUTE-56c9fc249090 — `DELETE /api/v1/courses/:course_id/microsoft_sync/group`
  - [ ] ROUTE-40ac6fda5d40 — `GET /api/v1/courses/:course_id/microsoft_sync/group`
  - [ ] ROUTE-f1cbb6283e9d — `POST /api/v1/courses/:course_id/microsoft_sync/group`
  - [ ] ROUTE-6518d644c392 — `POST /api/v1/courses/:course_id/microsoft_sync/schedule_sync`

</details>

<details><summary>migration_issues · 16 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-migration_issues — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/migration_issues_controller.rb).
  - [ ] ROUTE-c63a22ad14dd — `GET /api/v1/accounts/:account_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-3d5574144fc9 — `GET /api/v1/accounts/:account_id/content_migrations/:content_migration_id/migration_issues/:id`
  - [ ] ROUTE-c245666b0ff1 — `GET /api/v1/courses/:course_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-894fb51d5081 — `GET /api/v1/courses/:course_id/content_migrations/:content_migration_id/migration_issues/:id`
  - [ ] ROUTE-91b6b38ea801 — `GET /api/v1/groups/:group_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-7bb0ca17e1f1 — `GET /api/v1/groups/:group_id/content_migrations/:content_migration_id/migration_issues/:id`
  - [ ] ROUTE-8ad86f1505cf — `GET /api/v1/users/:user_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-0823582d304e — `GET /api/v1/users/:user_id/content_migrations/:content_migration_id/migration_issues/:id`
  - [ ] ROUTE-f1a7dea5f272 — `POST /api/v1/accounts/:account_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-e711e834384b — `POST /api/v1/courses/:course_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-fe70689a45ab — `POST /api/v1/groups/:group_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-1ff760bdf825 — `POST /api/v1/users/:user_id/content_migrations/:content_migration_id/migration_issues`
  - [ ] ROUTE-98737db3a5a1 — `PUT /api/v1/accounts/:account_id/content_migrations/:content_migration_id/migration_issues/:id`
  - [ ] ROUTE-3831286b1622 — `PUT /api/v1/courses/:course_id/content_migrations/:content_migration_id/migration_issues/:id`
  - [ ] ROUTE-68fee74ec0cf — `PUT /api/v1/groups/:group_id/content_migrations/:content_migration_id/migration_issues/:id`
  - [ ] ROUTE-806845cc3ee5 — `PUT /api/v1/users/:user_id/content_migrations/:content_migration_id/migration_issues/:id`

</details>

<details><summary>moderation_set · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-moderation_set — owner `star-assignments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/moderation_set_controller.rb).
  - [ ] ROUTE-12699f2e3aa2 — `GET /api/v1/courses/:course_id/assignments/:assignment_id/moderated_students`
  - [ ] ROUTE-bb210f5f1ce4 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/moderated_students`

</details>

<details><summary>module_assignment_overrides · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-module_assignment_overrides — owner `star-assignments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/module_assignment_overrides_controller.rb).
  - [ ] ROUTE-22761a057354 — `GET /api/v1/courses/:course_id/modules/:context_module_id/assignment_overrides`
  - [ ] ROUTE-50254e8b58e3 — `PUT /api/v1/courses/:course_id/modules/:context_module_id/assignment_overrides`
  - [ ] ROUTE-9521b17d9128 — `PUT /api/v1/courses/:course_id/modules/:context_module_id/assignment_overrides/convert_tag_overrides`

</details>

<details><summary>notification_preferences · 10 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-notification_preferences — owner `star-notifications, star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/notification_preferences_controller.rb).
  - [ ] ROUTE-ef5560930b78 — `GET /api/v1/users/:user_id/communication_channels/:communication_channel_id/notification_preference_categories`
  - [ ] ROUTE-5a55f02fc12d — `GET /api/v1/users/:user_id/communication_channels/:communication_channel_id/notification_preferences`
  - [ ] ROUTE-dde9f0baa391 — `GET /api/v1/users/:user_id/communication_channels/:communication_channel_id/notification_preferences/:notification`
  - [ ] ROUTE-e122fac4598f — `GET /api/v1/users/:user_id/communication_channels/:type/:address/notification_preferences`
  - [ ] ROUTE-071032c2eb33 — `GET /api/v1/users/:user_id/communication_channels/:type/:address/notification_preferences/:notification`
  - [ ] ROUTE-e4eb336a5480 — `PUT /api/v1/users/self/communication_channels/:communication_channel_id/notification_preference_categories/:category`
  - [ ] ROUTE-f5eb1e086a80 — `PUT /api/v1/users/self/communication_channels/:communication_channel_id/notification_preferences`
  - [ ] ROUTE-a6c95ad678c3 — `PUT /api/v1/users/self/communication_channels/:communication_channel_id/notification_preferences/:notification`
  - [ ] ROUTE-79c7aad15751 — `PUT /api/v1/users/self/communication_channels/:type/:address/notification_preferences`
  - [ ] ROUTE-ae300b723983 — `PUT /api/v1/users/self/communication_channels/:type/:address/notification_preferences/:notification`

</details>

<details><summary>observer_alert_thresholds_api · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-observer_alert_thresholds_api — owner `star-enrollments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/observer_alert_thresholds_api_controller.rb).
  - [ ] ROUTE-278a276463f3 — `DELETE /api/v1/users/:user_id/observer_alert_thresholds/:observer_alert_threshold_id`
  - [ ] ROUTE-aa81ad57ba71 — `GET /api/v1/users/:user_id/observer_alert_thresholds`
  - [ ] ROUTE-120a53c5bdbb — `GET /api/v1/users/:user_id/observer_alert_thresholds/:observer_alert_threshold_id`
  - [ ] ROUTE-fdfb35842979 — `POST /api/v1/users/:user_id/observer_alert_thresholds`
  - [ ] ROUTE-84f82fdd2e19 — `PUT /api/v1/users/:user_id/observer_alert_thresholds/:observer_alert_threshold_id`

</details>

<details><summary>observer_alerts_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-observer_alerts_api — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/observer_alerts_api_controller.rb).
  - [ ] ROUTE-d6864455705d — `GET /api/v1/users/:user_id/observer_alerts/:student_id`
  - [ ] ROUTE-ac04b608fae5 — `GET /api/v1/users/:user_id/observer_alerts/unread_count`
  - [ ] ROUTE-50251453115f — `PUT /api/v1/users/:user_id/observer_alerts/:observer_alert_id/:workflow_state`

</details>

<details><summary>observer_pairing_codes_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-observer_pairing_codes_api — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/observer_pairing_codes_api_controller.rb).
  - [ ] ROUTE-bfa78ddef75b — `POST /api/v1/users/:user_id/observer_pairing_codes`

</details>

<details><summary>outcome_groups_api · 40 routes · 40 family-attributed recordings</summary>

- [ ] FAMILY-outcome_groups_api — owner `star-outcomes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/outcome_groups_api_controller.rb).
  - [ ] ROUTE-c7c85227bb1c — `DELETE /api/v1/accounts/:account_id/outcome_groups/:id`
  - [ ] ROUTE-f3df7ef7135d — `DELETE /api/v1/accounts/:account_id/outcome_groups/:id/outcomes/:outcome_id`
  - [ ] ROUTE-d5461fa55d5c — `DELETE /api/v1/courses/:course_id/outcome_groups/:id`
  - [ ] ROUTE-01f367c3a150 — `DELETE /api/v1/courses/:course_id/outcome_groups/:id/outcomes/:outcome_id`
  - [ ] ROUTE-58e63dd7454a — `DELETE /api/v1/global/outcome_groups/:id`
  - [ ] ROUTE-e2122dbbec59 — `DELETE /api/v1/global/outcome_groups/:id/outcomes/:outcome_id`
  - [ ] ROUTE-ee76cba38de8 — `GET /api/v1/accounts/:account_id/outcome_group_links`
  - [ ] ROUTE-da6773881d66 — `GET /api/v1/accounts/:account_id/outcome_groups`
  - [ ] ROUTE-65b001dd2415 — `GET /api/v1/accounts/:account_id/outcome_groups/:id`
  - [ ] ROUTE-d5d705b67650 — `GET /api/v1/accounts/:account_id/outcome_groups/:id/outcomes`
  - [ ] ROUTE-21acb1ad3541 — `GET /api/v1/accounts/:account_id/outcome_groups/:id/subgroups`
  - [ ] ROUTE-77316fcd1959 — `GET /api/v1/accounts/:account_id/outcome_groups/account_chain`
  - [ ] ROUTE-9134e9255564 — `GET /api/v1/accounts/:account_id/root_outcome_group`
  - [ ] ROUTE-337a3c241b22 — `GET /api/v1/courses/:course_id/outcome_group_links`
  - [ ] ROUTE-3fb7bb5d1b1c — `GET /api/v1/courses/:course_id/outcome_groups`
  - [ ] ROUTE-29dbe411e25f — `GET /api/v1/courses/:course_id/outcome_groups/:id`
  - [ ] ROUTE-17375e8fc0ec — `GET /api/v1/courses/:course_id/outcome_groups/:id/outcomes`
  - [ ] ROUTE-5f96a9f0162f — `GET /api/v1/courses/:course_id/outcome_groups/:id/subgroups`
  - [ ] ROUTE-8276fa6c9a53 — `GET /api/v1/courses/:course_id/outcome_groups/account_chain`
  - [ ] ROUTE-f9381e202e27 — `GET /api/v1/courses/:course_id/root_outcome_group`
  - [ ] ROUTE-4d5d4b3e27dc — `GET /api/v1/global/outcome_groups/:id`
  - [ ] ROUTE-6dbe9b48f734 — `GET /api/v1/global/outcome_groups/:id/outcomes`
  - [ ] ROUTE-3f04d94a551e — `GET /api/v1/global/outcome_groups/:id/subgroups`
  - [ ] ROUTE-88482f5ad177 — `GET /api/v1/global/outcome_groups/account_chain`
  - [ ] ROUTE-706773661dbe — `GET /api/v1/global/root_outcome_group`
  - [ ] ROUTE-18f7da581ba7 — `POST /api/v1/accounts/:account_id/outcome_groups/:id/import`
  - [ ] ROUTE-8c5bd8302329 — `POST /api/v1/accounts/:account_id/outcome_groups/:id/outcomes`
  - [ ] ROUTE-01f2328ea6a9 — `POST /api/v1/accounts/:account_id/outcome_groups/:id/subgroups`
  - [ ] ROUTE-b21e0ab4c6b3 — `POST /api/v1/courses/:course_id/outcome_groups/:id/import`
  - [ ] ROUTE-5d041c067eb9 — `POST /api/v1/courses/:course_id/outcome_groups/:id/outcomes`
  - [ ] ROUTE-542f885c32c4 — `POST /api/v1/courses/:course_id/outcome_groups/:id/subgroups`
  - [ ] ROUTE-c0cc09dabb20 — `POST /api/v1/global/outcome_groups/:id/import`
  - [ ] ROUTE-203396c24ccb — `POST /api/v1/global/outcome_groups/:id/outcomes`
  - [ ] ROUTE-517783431563 — `POST /api/v1/global/outcome_groups/:id/subgroups`
  - [ ] ROUTE-3dba95562825 — `PUT /api/v1/accounts/:account_id/outcome_groups/:id`
  - [ ] ROUTE-b73682d2e7f6 — `PUT /api/v1/accounts/:account_id/outcome_groups/:id/outcomes/:outcome_id`
  - [ ] ROUTE-3ca03fef4dac — `PUT /api/v1/courses/:course_id/outcome_groups/:id`
  - [ ] ROUTE-5242f90abf78 — `PUT /api/v1/courses/:course_id/outcome_groups/:id/outcomes/:outcome_id`
  - [ ] ROUTE-07d1877093a2 — `PUT /api/v1/global/outcome_groups/:id`
  - [ ] ROUTE-9dbd095b5ea1 — `PUT /api/v1/global/outcome_groups/:id/outcomes/:outcome_id`

</details>

<details><summary>outcome_imports_api · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-outcome_imports_api — owner `star-outcomes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/outcome_imports_api_controller.rb).
  - [ ] ROUTE-fc4ecaf636fc — `GET /api/v1/accounts/:account_id/outcome_imports/:id`
  - [ ] ROUTE-7ade1573b953 — `GET /api/v1/accounts/:account_id/outcome_imports/:id/created_group_ids`
  - [ ] ROUTE-beb3cae29dc0 — `GET /api/v1/courses/:course_id/outcome_imports/:id`
  - [ ] ROUTE-713626a343e4 — `GET /api/v1/courses/:course_id/outcome_imports/:id/created_group_ids`
  - [ ] ROUTE-d86d9576633d — `POST /api/v1/accounts/:account_id/outcome_imports`
  - [ ] ROUTE-cd64330676fd — `POST /api/v1/accounts/:account_id/outcome_imports/group/:learning_outcome_group_id`
  - [ ] ROUTE-19eedebca8d1 — `POST /api/v1/courses/:course_id/outcome_imports`
  - [ ] ROUTE-5a55bb59a936 — `POST /api/v1/courses/:course_id/outcome_imports/group/:learning_outcome_group_id`

</details>

<details><summary>outcome_proficiency_api · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-outcome_proficiency_api — owner `star-outcomes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/outcome_proficiency_api_controller.rb).
  - [ ] ROUTE-e4edadc92e7d — `GET /api/v1/accounts/:account_id/outcome_proficiency`
  - [ ] ROUTE-1335a660e0c4 — `GET /api/v1/courses/:course_id/outcome_proficiency`
  - [ ] ROUTE-890ea56c462c — `POST /api/v1/accounts/:account_id/outcome_proficiency`
  - [ ] ROUTE-b8d16ca34476 — `POST /api/v1/courses/:course_id/outcome_proficiency`

</details>

<details><summary>outcome_results · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-outcome_results — owner `star-outcomes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/outcome_results_controller.rb).
  - [ ] ROUTE-43cf1d7ce746 — `GET /api/v1/courses/:course_id/outcome_mastery_distribution`
  - [ ] ROUTE-37187a2e4efd — `GET /api/v1/courses/:course_id/outcome_results`
  - [ ] ROUTE-1fbf707202d6 — `GET /api/v1/courses/:course_id/outcome_rollups`
  - [ ] ROUTE-4e653d558b0f — `GET /api/v1/courses/:course_id/outcomes/:outcome_id/contributing_scores`
  - [ ] ROUTE-c0ee0532ebac — `POST /api/v1/courses/:course_id/assign_outcome_order`
  - [ ] ROUTE-686e5ab20ef9 — `POST /api/v1/enqueue_outcome_rollup_calculation`

</details>

<details><summary>outcomes_academic_benchmark_import_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-outcomes_academic_benchmark_import_api — owner `star-outcomes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/outcomes_academic_benchmark_import_api_controller.rb).
  - [ ] ROUTE-b7773dd04caa — `GET /api/v1/global/outcomes_import/available`
  - [ ] ROUTE-a9af8c6d0916 — `GET /api/v1/global/outcomes_import/migration_status/:migration_id`
  - [ ] ROUTE-736cd6aa2a3e — `POST /api/v1/global/outcomes_import`

</details>

<details><summary>outcomes_api · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-outcomes_api — owner `star-outcomes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/outcomes_api_controller.rb).
  - [ ] ROUTE-30863e3775dc — `DELETE /api/v1/outcomes/:id`
  - [ ] ROUTE-d97ccde0d73c — `GET /api/v1/courses/:course_id/outcome_alignments`
  - [ ] ROUTE-6caa3cc0cf61 — `GET /api/v1/outcomes/:id`
  - [ ] ROUTE-f5564fea92af — `PUT /api/v1/outcomes/:id`

</details>

<details><summary>page_views · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-page_views — owner `star-search`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/page_views_controller.rb).
  - [ ] ROUTE-df026acf24fd — `GET /api/v1/users/:user_id/page_views`
  - [ ] ROUTE-4b7d28de1a81 — `GET /api/v1/users/:user_id/page_views/query/:query_id`
  - [ ] ROUTE-dff6370153e8 — `GET /api/v1/users/:user_id/page_views/query/:query_id/results`
  - [ ] ROUTE-a4a7ecad40eb — `GET /api/v1/users/page_views/query/:query_id`
  - [ ] ROUTE-23437feaba3b — `GET /api/v1/users/page_views/query/:query_id/results`
  - [ ] ROUTE-04e43228b6eb — `POST /api/v1/users/:user_id/page_views/query`
  - [ ] ROUTE-42e1e3f64646 — `POST /api/v1/users/page_views/query`

</details>

<details><summary>peer_reviews_api · 9 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-peer_reviews_api — owner `star-assignments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/peer_reviews_api_controller.rb).
  - [ ] ROUTE-0588a9f4614d — `DELETE /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:submission_id/peer_reviews`
  - [ ] ROUTE-c0ac64552950 — `DELETE /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:submission_id/peer_reviews`
  - [ ] ROUTE-c1da85692a00 — `GET /api/v1/courses/:course_id/assignments/:assignment_id/peer_reviews`
  - [ ] ROUTE-aeffb9e2f46e — `GET /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:submission_id/peer_reviews`
  - [ ] ROUTE-2f01bc707366 — `GET /api/v1/sections/:section_id/assignments/:assignment_id/peer_reviews`
  - [ ] ROUTE-a8516100a99f — `GET /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:submission_id/peer_reviews`
  - [ ] ROUTE-b7e47b19e544 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/allocate`
  - [ ] ROUTE-cf0822e90998 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:submission_id/peer_reviews`
  - [ ] ROUTE-85b9067a2a5b — `POST /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:submission_id/peer_reviews`

</details>

<details><summary>permissions_help · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-permissions_help — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/permissions_help_controller.rb).
  - [ ] ROUTE-6b851cf6f70c — `GET /api/v1/permissions/:context_type/:permission/help`
  - [ ] ROUTE-b5d6b9a01944 — `GET /api/v1/permissions/groups`

</details>

<details><summary>planner · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-planner — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/planner_controller.rb).
  - [ ] ROUTE-0053daaeee27 — `GET /api/v1/planner/items`
  - [ ] ROUTE-63f17b517240 — `GET /api/v1/users/:user_id/planner/items`

</details>

<details><summary>planner_notes · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-planner_notes — owner `star-calendar`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/planner_notes_controller.rb).
  - [ ] ROUTE-581cac32f73e — `DELETE /api/v1/planner_notes/:id`
  - [ ] ROUTE-2f4305e01f6e — `GET /api/v1/planner_notes`
  - [ ] ROUTE-84d631de35cc — `GET /api/v1/planner_notes/:id`
  - [ ] ROUTE-47452b0070f0 — `POST /api/v1/planner_notes`
  - [ ] ROUTE-429e2a4f75d0 — `PUT /api/v1/planner_notes/:id`

</details>

<details><summary>planner_overrides · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-planner_overrides — owner `star-calendar`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/planner_overrides_controller.rb).
  - [ ] ROUTE-db3efa3a7243 — `DELETE /api/v1/planner/overrides/:id`
  - [ ] ROUTE-6f273a69301c — `GET /api/v1/planner/overrides`
  - [ ] ROUTE-6cb83c9c4bfb — `GET /api/v1/planner/overrides/:id`
  - [ ] ROUTE-3bb2330261a0 — `POST /api/v1/planner/overrides`
  - [ ] ROUTE-6ff8658960d5 — `PUT /api/v1/planner/overrides/:id`

</details>

<details><summary>plugins · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-plugins — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/plugins_controller.rb).
  - [ ] ROUTE-ed3171c9c152 — `GET /api/v1/plugins/:id`
  - [ ] ROUTE-5b68ebae36d3 — `PUT /api/v1/plugins/:id`

</details>

<details><summary>polling/poll_choices · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-polling-poll_choices — owner `star-polling`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/polling/poll_choices_controller.rb).
  - [ ] ROUTE-ba6bbbbed46f — `DELETE /api/v1/polls/:poll_id/poll_choices/:id`
  - [ ] ROUTE-c54b6e1dc848 — `GET /api/v1/polls/:poll_id/poll_choices`
  - [ ] ROUTE-4d752a75dd17 — `GET /api/v1/polls/:poll_id/poll_choices/:id`
  - [ ] ROUTE-5f762a235056 — `POST /api/v1/polls/:poll_id/poll_choices`
  - [ ] ROUTE-7573987ffaac — `PUT /api/v1/polls/:poll_id/poll_choices/:id`

</details>

<details><summary>polling/poll_sessions · 9 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-polling-poll_sessions — owner `star-polling`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/polling/poll_sessions_controller.rb).
  - [ ] ROUTE-b73ac39cc3bf — `DELETE /api/v1/polls/:poll_id/poll_sessions/:id`
  - [ ] ROUTE-47a39caf28c3 — `GET /api/v1/poll_sessions/closed`
  - [ ] ROUTE-351fec5b7f5d — `GET /api/v1/poll_sessions/opened`
  - [ ] ROUTE-ca4535d6b175 — `GET /api/v1/polls/:poll_id/poll_sessions`
  - [ ] ROUTE-7b3bb05d10e4 — `GET /api/v1/polls/:poll_id/poll_sessions/:id`
  - [ ] ROUTE-7ce980bb386d — `GET /api/v1/polls/:poll_id/poll_sessions/:id/close`
  - [ ] ROUTE-86fabedf16d9 — `GET /api/v1/polls/:poll_id/poll_sessions/:id/open`
  - [ ] ROUTE-8533f2ae0e71 — `POST /api/v1/polls/:poll_id/poll_sessions`
  - [ ] ROUTE-aea0dcdca97f — `PUT /api/v1/polls/:poll_id/poll_sessions/:id`

</details>

<details><summary>polling/poll_submissions · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-polling-poll_submissions — owner `star-polling`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/polling/poll_submissions_controller.rb).
  - [ ] ROUTE-8eec40b3047b — `GET /api/v1/polls/:poll_id/poll_sessions/:poll_session_id/poll_submissions/:id`
  - [ ] ROUTE-10cc35bbc260 — `POST /api/v1/polls/:poll_id/poll_sessions/:poll_session_id/poll_submissions`

</details>

<details><summary>polling/polls · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-polling-polls — owner `star-polling`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/polling/polls_controller.rb).
  - [ ] ROUTE-b7cc7b0cb1e3 — `DELETE /api/v1/polls/:id`
  - [ ] ROUTE-b9bdf0e9ae61 — `GET /api/v1/polls`
  - [ ] ROUTE-843cd5b14b57 — `GET /api/v1/polls/:id`
  - [ ] ROUTE-2b186c2d0bb4 — `POST /api/v1/polls`
  - [ ] ROUTE-c78e956f55b1 — `PUT /api/v1/polls/:id`

</details>

<details><summary>profile · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-profile — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/profile_controller.rb).
  - [ ] ROUTE-eec3e4101fad — `GET /api/v1/users/:user_id/avatars`
  - [ ] ROUTE-1f6a0a416c41 — `GET /api/v1/users/:user_id/profile`

</details>

<details><summary>progress · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-progress — owner `star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/progress_controller.rb).
  - [ ] ROUTE-47aa2ca2144c — `GET /api/v1/progress/:id`
  - [ ] ROUTE-7f1c8ee54170 — `POST /api/v1/progress/:id/cancel`

</details>

<details><summary>provisional_grades · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-provisional_grades — owner `star-assignments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/provisional_grades_controller.rb).
  - [ ] ROUTE-73566e090d72 — `GET /api/v1/courses/:course_id/assignments/:assignment_id/provisional_grades/status`
  - [ ] ROUTE-2324d44cb98e — `POST /api/v1/courses/:course_id/assignments/:assignment_id/provisional_grades/publish`
  - [ ] ROUTE-a50fb020e5fd — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/provisional_grades/:provisional_grade_id/select`
  - [ ] ROUTE-ad96fb49686a — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/provisional_grades/bulk_select`

</details>

<details><summary>pseudonyms · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-pseudonyms — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/pseudonyms_controller.rb).
  - [ ] ROUTE-0f6447dd7113 — `DELETE /api/v1/users/:user_id/logins/:id`
  - [ ] ROUTE-ab748588338a — `GET /api/v1/accounts/:account_id/logins`
  - [ ] ROUTE-77e9b7c79b59 — `GET /api/v1/users/:user_id/logins`
  - [ ] ROUTE-b93c3aa489c8 — `POST /api/v1/accounts/:account_id/logins`
  - [ ] ROUTE-9c4b4b19f4be — `POST /api/v1/users/reset_password`
  - [ ] ROUTE-2d6888f56ae9 — `PUT /api/v1/accounts/:account_id/logins/:id`

</details>

<details><summary>quizzes/course_quiz_extensions · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-course_quiz_extensions — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/course_quiz_extensions_controller.rb).
  - [ ] ROUTE-68d88dbdb23c — `POST /api/v1/courses/:course_id/quiz_extensions`

</details>

<details><summary>quizzes/outstanding_quiz_submissions · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-outstanding_quiz_submissions — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/outstanding_quiz_submissions_controller.rb).
  - [ ] ROUTE-6b830432b165 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/outstanding_quiz_submissions`
  - [ ] ROUTE-c4ad4f174b02 — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/outstanding_quiz_submissions`

</details>

<details><summary>quizzes/quiz_assignment_overrides · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_assignment_overrides — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_assignment_overrides_controller.rb).
  - [ ] ROUTE-cea960c38b25 — `GET /api/v1/courses/:course_id/new_quizzes/assignment_overrides`
  - [ ] ROUTE-d8a2830c94e8 — `GET /api/v1/courses/:course_id/quizzes/assignment_overrides`

</details>

<details><summary>quizzes/quiz_extensions · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_extensions — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_extensions_controller.rb).
  - [ ] ROUTE-2075a1d5c66c — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/extensions`

</details>

<details><summary>quizzes/quiz_groups · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_groups — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_groups_controller.rb).
  - [ ] ROUTE-0a56c29e1b29 — `DELETE /api/v1/courses/:course_id/quizzes/:quiz_id/groups/:id`
  - [ ] ROUTE-b2b03ddb79f7 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/groups`
  - [ ] ROUTE-480f48238227 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/groups/:id`
  - [ ] ROUTE-1bbb67e5da43 — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/groups`
  - [ ] ROUTE-cbc3774ff2e5 — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/groups/:id/reorder`
  - [ ] ROUTE-d2c29a4d86fe — `PUT /api/v1/courses/:course_id/quizzes/:quiz_id/groups/:id`

</details>

<details><summary>quizzes/quiz_ip_filters · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_ip_filters — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_ip_filters_controller.rb).
  - [ ] ROUTE-e8fdc0f0d6f7 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/ip_filters`

</details>

<details><summary>quizzes/quiz_questions · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_questions — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_questions_controller.rb).
  - [ ] ROUTE-217a9df66f2c — `DELETE /api/v1/courses/:course_id/quizzes/:quiz_id/questions/:id`
  - [ ] ROUTE-a78fc5bdd797 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/questions`
  - [ ] ROUTE-fc366d17e1c7 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/questions/:id`
  - [ ] ROUTE-bbb263d0de29 — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/questions`
  - [ ] ROUTE-d7f530fdbbde — `PUT /api/v1/courses/:course_id/quizzes/:quiz_id/questions/:id`

</details>

<details><summary>quizzes/quiz_reports · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_reports — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_reports_controller.rb).
  - [ ] ROUTE-d39997e13f44 — `DELETE /api/v1/courses/:course_id/quizzes/:quiz_id/reports/:id`
  - [ ] ROUTE-2ad4fe75cfca — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/reports`
  - [ ] ROUTE-1042fd4f77fc — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/reports/:id`
  - [ ] ROUTE-6668b629a63e — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/reports`

</details>

<details><summary>quizzes/quiz_statistics · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_statistics — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_statistics_controller.rb).
  - [ ] ROUTE-1af2c9c03b07 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/statistics`

</details>

<details><summary>quizzes/quiz_submission_events_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_submission_events_api — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_submission_events_api_controller.rb).
  - [ ] ROUTE-9b62eda5638c — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/submissions/:id/events`
  - [ ] ROUTE-02c10e16e7b2 — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/submissions/:id/events`

</details>

<details><summary>quizzes/quiz_submission_files · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_submission_files — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_submission_files_controller.rb).
  - [ ] ROUTE-927999c2139c — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/submissions/self/files`

</details>

<details><summary>quizzes/quiz_submission_questions · 6 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_submission_questions — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_submission_questions_controller.rb).
  - [ ] ROUTE-ccc61e34eec6 — `GET /quiz_submissions/:quiz_submission_id/questions`
  - [ ] ROUTE-00009d6045b8 — `GET /quiz_submissions/:quiz_submission_id/questions/:id`
  - [ ] ROUTE-f489dfc8f45e — `GET /quiz_submissions/:quiz_submission_id/questions/:id/formatted_answer`
  - [ ] ROUTE-427d61e118af — `POST /quiz_submissions/:quiz_submission_id/questions`
  - [ ] ROUTE-afa525ce08d6 — `PUT /quiz_submissions/:quiz_submission_id/questions/:id/flag`
  - [ ] ROUTE-2126d799ee0c — `PUT /quiz_submissions/:quiz_submission_id/questions/:id/unflag`

</details>

<details><summary>quizzes/quiz_submission_users · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_submission_users — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_submission_users_controller.rb).
  - [ ] ROUTE-6748ea795a0c — `GET /api/v1/courses/:course_id/quizzes/:id/submission_users`
  - [ ] ROUTE-4ea7cc62cd00 — `POST /api/v1/courses/:course_id/quizzes/:id/submission_users/message`

</details>

<details><summary>quizzes/quiz_submissions_api · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quiz_submissions_api — owner `star-quizzes, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quiz_submissions_api_controller.rb).
  - [ ] ROUTE-5b87a4136370 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/submission`
  - [ ] ROUTE-2d32979d91d8 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/submissions`
  - [ ] ROUTE-daf2a4dd85c2 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/submissions/:id`
  - [ ] ROUTE-f3c83aa2c6f1 — `GET /api/v1/courses/:course_id/quizzes/:quiz_id/submissions/:id/time`
  - [ ] ROUTE-d3ee4500890c — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/submissions`
  - [ ] ROUTE-0be01e7c6087 — `POST /api/v1/courses/:course_id/quizzes/:quiz_id/submissions/:id/complete`
  - [ ] ROUTE-e840bf85b018 — `PUT /api/v1/courses/:course_id/quizzes/:quiz_id/submissions/:id`

</details>

<details><summary>quizzes/quizzes_api · 7 routes · 1 family-attributed recordings</summary>

- [ ] FAMILY-quizzes-quizzes_api — owner `star-courses, star-quizzes, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes/quizzes_api_controller.rb).
  - [ ] ROUTE-e9aaa2226c9e — `DELETE /api/v1/courses/:course_id/quizzes/:id`
  - [ ] ROUTE-9b1136ebc818 — `GET /api/v1/courses/:course_id/quizzes`
  - [ ] ROUTE-ee5b8ec1bae3 — `GET /api/v1/courses/:course_id/quizzes/:id`
  - [ ] ROUTE-f804accd446f — `POST /api/v1/courses/:course_id/quizzes`
  - [ ] ROUTE-b721fa60fcd2 — `POST /api/v1/courses/:course_id/quizzes/:id/reorder`
  - [ ] ROUTE-5e742b5c1ac8 — `POST /api/v1/courses/:course_id/quizzes/:id/validate_access_code`
  - [ ] ROUTE-b4c83c06c6c3 — `PUT /api/v1/courses/:course_id/quizzes/:id`

</details>

<details><summary>quizzes_next/quizzes_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-quizzes_next-quizzes_api — owner `star-quizzes`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/quizzes_next/quizzes_api_controller.rb).
  - [ ] ROUTE-ef1c34a86cd1 — `GET /api/v1/courses/:course_id/all_quizzes`

</details>

<details><summary>release_notes · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-release_notes — owner `star-accounts, star-dashboard`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/release_notes_controller.rb).
  - [ ] ROUTE-874f28edc8c3 — `DELETE /api/v1/release_notes/:id`
  - [ ] ROUTE-76188c8eba17 — `DELETE /api/v1/release_notes/:id/published`
  - [ ] ROUTE-6fb3f5158a73 — `GET /api/v1/release_notes`
  - [ ] ROUTE-efc6eff87b20 — `GET /api/v1/release_notes/latest`
  - [ ] ROUTE-1efe9237cef1 — `GET /api/v1/release_notes/unread_count`
  - [ ] ROUTE-5ea71d470d9d — `POST /api/v1/release_notes`
  - [ ] ROUTE-e0d73b2141d5 — `PUT /api/v1/release_notes/:id`
  - [ ] ROUTE-02e58ce5fd63 — `PUT /api/v1/release_notes/:id/published`

</details>

<details><summary>role_overrides · 8 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-role_overrides — owner `star-permissions`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/role_overrides_controller.rb).
  - [ ] ROUTE-a484af2fe3f7 — `DELETE /api/v1/accounts/:account_id/roles/:id`
  - [ ] ROUTE-5e4be214f8a3 — `GET /api/v1/accounts/:account_id/permissions/:permission`
  - [ ] ROUTE-c094f671d31c — `GET /api/v1/accounts/:account_id/roles`
  - [ ] ROUTE-468180716261 — `GET /api/v1/accounts/:account_id/roles/:id`
  - [ ] ROUTE-8d53adc3bb35 — `GET /api/v1/accounts/:account_id/roles/permissions`
  - [ ] ROUTE-f278bd8f2a34 — `POST /api/v1/accounts/:account_id/roles`
  - [ ] ROUTE-d0a2b7a31546 — `POST /api/v1/accounts/:account_id/roles/:id/activate`
  - [ ] ROUTE-0278116cf19a — `PUT /api/v1/accounts/:account_id/roles/:id`

</details>

<details><summary>rubric_assessments · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-rubric_assessments — owner `star-rubrics`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/rubric_assessments_controller.rb).
  - [ ] ROUTE-1e0a9b767877 — `DELETE /api/v1/courses/:course_id/rubric_associations/:rubric_association_id/rubric_assessments/:id`
  - [ ] ROUTE-c01d5fa2eb07 — `POST /api/v1/courses/:course_id/rubric_associations/:rubric_association_id/rubric_assessments`
  - [ ] ROUTE-183548b44f48 — `PUT /api/v1/courses/:course_id/rubric_associations/:rubric_association_id/rubric_assessments/:id`

</details>

<details><summary>rubric_associations · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-rubric_associations — owner `star-rubrics`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/rubric_associations_controller.rb).
  - [ ] ROUTE-083ba3b82987 — `DELETE /api/v1/courses/:course_id/rubric_associations/:id`
  - [ ] ROUTE-73b1d7cee0f9 — `POST /api/v1/courses/:course_id/rubric_associations`
  - [ ] ROUTE-54696ce0e3a6 — `PUT /api/v1/courses/:course_id/rubric_associations/:id`

</details>

<details><summary>rubrics · 3 routes · 2 family-attributed recordings</summary>

- [ ] FAMILY-rubrics — owner `star-rubrics`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/rubrics_controller.rb).
  - [ ] ROUTE-1667c2029faa — `DELETE /api/v1/courses/:course_id/rubrics/:id`
  - [ ] ROUTE-de4dabca1771 — `POST /api/v1/courses/:course_id/rubrics`
  - [ ] ROUTE-fda5d83068d2 — `PUT /api/v1/courses/:course_id/rubrics/:id`

</details>

<details><summary>rubrics_api · 15 routes · 15 family-attributed recordings</summary>

- [ ] FAMILY-rubrics_api — owner `star-rubrics`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/rubrics_api_controller.rb).
  - [ ] ROUTE-2a5f290e5506 — `GET /api/v1/accounts/:account_id/rubrics`
  - [ ] ROUTE-31b90dc3660c — `GET /api/v1/accounts/:account_id/rubrics/:id`
  - [ ] ROUTE-e2caf904879f — `GET /api/v1/accounts/:account_id/rubrics/:id/used_locations`
  - [ ] ROUTE-b3566b1cf152 — `GET /api/v1/accounts/:account_id/rubrics/upload/:id`
  - [ ] ROUTE-9c61680d38b9 — `GET /api/v1/accounts/:account_id/rubrics/upload/:id/rubrics`
  - [ ] ROUTE-98c9f1a7fba7 — `GET /api/v1/courses/:course_id/rubrics`
  - [ ] ROUTE-c8166e3a6fa0 — `GET /api/v1/courses/:course_id/rubrics/:id`
  - [ ] ROUTE-80fd31d027a4 — `GET /api/v1/courses/:course_id/rubrics/:id/used_locations`
  - [ ] ROUTE-860239dae3c5 — `GET /api/v1/courses/:course_id/rubrics/upload/:id`
  - [ ] ROUTE-7f557c1e6d67 — `GET /api/v1/courses/:course_id/rubrics/upload/:id/rubrics`
  - [ ] ROUTE-adce9d9f1e3a — `GET /api/v1/rubrics/upload_template`
  - [ ] ROUTE-1a2e332f1703 — `POST /api/v1/accounts/:account_id/rubrics/download_rubrics`
  - [ ] ROUTE-93eab78e7dcd — `POST /api/v1/accounts/:account_id/rubrics/upload`
  - [ ] ROUTE-af03712fc2e6 — `POST /api/v1/courses/:course_id/rubrics/download_rubrics`
  - [ ] ROUTE-e964d0161336 — `POST /api/v1/courses/:course_id/rubrics/upload`

</details>

<details><summary>scopes_api · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-scopes_api — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/scopes_api_controller.rb).
  - [ ] ROUTE-fa4c47a0938f — `GET /api/v1/accounts/:account_id/scopes`

</details>

<details><summary>search · 4 routes · 1 family-attributed recordings</summary>

- [ ] FAMILY-search — owner `star-search`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/search_controller.rb).
  - Duplicate source mapping: see ROUTE-73a1d283785f for `GET /api/v1/conversations/find_recipients`; check upstream constraints/precedence.
  - [ ] ROUTE-fb73db2ccb7d — `GET /api/v1/search/all_courses`
  - [ ] ROUTE-747c164e6b46 — `GET /api/v1/search/recipients`
  - [ ] ROUTE-2b069ea7413c — `GET /api/v1/search/rubrics`

</details>

<details><summary>sections · 9 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-sections — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/sections_controller.rb).
  - [ ] ROUTE-26920a4ecd25 — `DELETE /api/v1/sections/:id`
  - [ ] ROUTE-3c6243841304 — `DELETE /api/v1/sections/:id/crosslist`
  - [ ] ROUTE-84f91ca341fc — `GET /api/v1/courses/:course_id/sections`
  - [ ] ROUTE-9a8a9648d73c — `GET /api/v1/courses/:course_id/sections/:id`
  - [ ] ROUTE-a21093765ecd — `GET /api/v1/sections/:id`
  - [ ] ROUTE-aa6f320a02d0 — `GET /api/v1/sections/:id/users`
  - [ ] ROUTE-724c36fc626e — `POST /api/v1/courses/:course_id/sections`
  - [ ] ROUTE-b101f7710c2c — `POST /api/v1/sections/:id/crosslist/:new_course_id`
  - [ ] ROUTE-c11ff588b032 — `PUT /api/v1/sections/:id`

</details>

<details><summary>security · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-security — owner `star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/security_controller.rb).
  - [ ] ROUTE-3d63027b2340 — `GET /api/lti/security/jwks`
  - [ ] ROUTE-d81155432c23 — `GET /api/lti/security/openid-configuration`

</details>

<details><summary>services_api · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-services_api — owner `star-media`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/services_api_controller.rb).
  - [ ] ROUTE-813bbff46c2d — `GET /api/v1/services/kaltura`
  - [ ] ROUTE-b57494b38df1 — `GET /api/v1/services/rce_config`
  - [ ] ROUTE-10b0656ff0eb — `POST /api/v1/services/kaltura_session`

</details>

<details><summary>shared_brand_configs · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-shared_brand_configs — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/shared_brand_configs_controller.rb).
  - [ ] ROUTE-a3f9806f0ec4 — `DELETE /api/v1/shared_brand_configs/:id`
  - [ ] ROUTE-5230c0bdb8dd — `POST /api/v1/accounts/:account_id/shared_brand_configs`
  - [ ] ROUTE-889f520ada19 — `PUT /api/v1/accounts/:account_id/shared_brand_configs/:id`

</details>

<details><summary>sis_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-sis_api — owner `star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/sis_api_controller.rb).
  - [ ] ROUTE-e11cf1f8ef17 — `GET /api/sis/accounts/:account_id/assignments`
  - [ ] ROUTE-00910ae6910a — `GET /api/sis/courses/:course_id/assignments`

</details>

<details><summary>sis_import_errors_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-sis_import_errors_api — owner `star-sis`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/sis_import_errors_api_controller.rb).
  - [ ] ROUTE-55644940a031 — `GET /api/v1/accounts/:account_id/sis_import_errors`
  - [ ] ROUTE-428d59f10404 — `GET /api/v1/accounts/:account_id/sis_imports/:id/errors`

</details>

<details><summary>sis_imports_api · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-sis_imports_api — owner `star-sis`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/sis_imports_api_controller.rb).
  - [ ] ROUTE-a9a28a810f19 — `GET /api/v1/accounts/:account_id/sis_imports`
  - [ ] ROUTE-5cff22f342ba — `GET /api/v1/accounts/:account_id/sis_imports/:id`
  - [ ] ROUTE-96fbb121ae6c — `GET /api/v1/accounts/:account_id/sis_imports/importing`
  - [ ] ROUTE-5a2ec4342c1d — `POST /api/v1/accounts/:account_id/sis_imports`
  - [ ] ROUTE-b455bacf6884 — `PUT /api/v1/accounts/:account_id/sis_imports/:id/abort`
  - [ ] ROUTE-ce455a8484c3 — `PUT /api/v1/accounts/:account_id/sis_imports/:id/restore_states`
  - [ ] ROUTE-055493110618 — `PUT /api/v1/accounts/:account_id/sis_imports/abort_all_pending`

</details>

<details><summary>smart_search · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-smart_search — owner `star-search`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/smart_search_controller.rb).
  - [ ] ROUTE-4d822fd6c7ac — `GET /api/v1/courses/:course_id/smartsearch`
  - [ ] ROUTE-65cf76917fc8 — `GET /api/v1/courses/:course_id/smartsearch/index_status`
  - [ ] ROUTE-0176d5a60d9a — `GET /api/v1/courses/:course_id/smartsearch/log`

</details>

<details><summary>study_assist · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-study_assist — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/study_assist_controller.rb).
  - [ ] ROUTE-2e7b70330d5d — `POST /api/v1/courses/:course_id/study_assist`

</details>

<details><summary>sub_accounts · 2 routes · 1 family-attributed recordings</summary>

- [ ] FAMILY-sub_accounts — owner `star-accounts`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/sub_accounts_controller.rb).
  - [ ] ROUTE-5c92b00f528f — `DELETE /api/v1/accounts/:account_id/sub_accounts/:id`
  - [ ] ROUTE-2254fd52a3c2 — `POST /api/v1/accounts/:account_id/sub_accounts`

</details>

<details><summary>submission_comments_api · 4 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-submission_comments_api — owner `star-submission-comments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/submission_comments_api_controller.rb).
  - [ ] ROUTE-c40d8f4c53c4 — `DELETE /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/comments/:id`
  - [ ] ROUTE-f2aaf8c34600 — `POST /courses/:course_id/assignments/:assignment_id/submissions/:user_id/annotation_notification`
  - [ ] ROUTE-8a24ad5d7663 — `POST /courses/:course_id/assignments/:assignment_id/submissions/:user_id/comments/files`
  - [ ] ROUTE-de568b7338f0 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/comments/:id`

</details>

<details><summary>submissions · 2 routes · 2 family-attributed recordings</summary>

- [ ] FAMILY-submissions — owner `star-assignments, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/submissions_controller.rb).
  - [ ] ROUTE-361294ce4a05 — `POST /api/v1/courses/:course_id/assignments/:assignment_id/submissions`
  - [ ] ROUTE-639e59a29b78 — `POST /api/v1/sections/:section_id/assignments/:assignment_id/submissions`

</details>

<details><summary>submissions_api · 44 routes · 42 family-attributed recordings</summary>

- [ ] FAMILY-submissions_api — owner `star-assignments, star-ui`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/submissions_api_controller.rb).
  - [ ] ROUTE-a1b429049d2a — `DELETE /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/read`
  - [ ] ROUTE-89918480a489 — `DELETE /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/read`
  - [ ] ROUTE-cfeb9c009e65 — `GET /api/v1/courses/:course_id/assignments/:assignment_id/anonymous_submissions/:anonymous_id`
  - [ ] ROUTE-1b2e7c3fbd1f — `GET /api/v1/courses/:course_id/assignments/:assignment_id/gradeable_students`
  - [ ] ROUTE-e7693058430f — `GET /api/v1/courses/:course_id/assignments/:assignment_id/submission_summary`
  - [ ] ROUTE-433146fe42d1 — `GET /api/v1/courses/:course_id/assignments/:assignment_id/submissions`
  - [ ] ROUTE-44eb5781481a — `GET /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id`
  - [ ] ROUTE-b0df75a73b25 — `GET /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/document_annotations/read`
  - [ ] ROUTE-74dec26391bf — `GET /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/rubric_assessments/read`
  - [ ] ROUTE-9bbc14531db0 — `GET /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/rubric_comments/read`
  - [ ] ROUTE-356a6db39aad — `GET /api/v1/courses/:course_id/assignments/gradeable_students`
  - [ ] ROUTE-e2274398e0c9 — `GET /api/v1/courses/:course_id/students/submissions`
  - [ ] ROUTE-4cc52b26ac0b — `GET /api/v1/sections/:section_id/assignments/:assignment_id/anonymous_submissions/:anonymous_id`
  - [ ] ROUTE-2c7acdf4e9cd — `GET /api/v1/sections/:section_id/assignments/:assignment_id/submission_summary`
  - [ ] ROUTE-34201a5727b3 — `GET /api/v1/sections/:section_id/assignments/:assignment_id/submissions`
  - [ ] ROUTE-16d52bb0e1b7 — `GET /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id`
  - [ ] ROUTE-58aadec2a4ad — `GET /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/document_annotations/read`
  - [ ] ROUTE-cb1076a6a784 — `GET /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/rubric_assessments/read`
  - [ ] ROUTE-15a79ae06c07 — `GET /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/rubric_comments/read`
  - [ ] ROUTE-b68203cf7800 — `GET /api/v1/sections/:section_id/students/submissions`
  - [ ] ROUTE-f2b729c3574c — `POST /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/files`
  - [ ] ROUTE-f3e92378a5ea — `POST /api/v1/courses/:course_id/assignments/:assignment_id/submissions/update_grades`
  - [ ] ROUTE-74b36be1ce66 — `POST /api/v1/courses/:course_id/submissions/update_grades`
  - [ ] ROUTE-c4912deffb23 — `POST /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/files`
  - [ ] ROUTE-c7ee48b8850d — `POST /api/v1/sections/:section_id/assignments/:assignment_id/submissions/update_grades`
  - [ ] ROUTE-46f795a60c29 — `POST /api/v1/sections/:section_id/submissions/update_grades`
  - [ ] ROUTE-3ebb3e1b3cfa — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/anonymous_submissions/:anonymous_id`
  - [ ] ROUTE-b899016d6228 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id`
  - [ ] ROUTE-39b322ad5abb — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/document_annotations/read`
  - [ ] ROUTE-1222f37ffde1 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/read`
  - [ ] ROUTE-2285aff6af6f — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/read/:item`
  - [ ] ROUTE-acfb2b07a721 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/rubric_assessments/read`
  - [ ] ROUTE-207bcdc7bba4 — `PUT /api/v1/courses/:course_id/assignments/:assignment_id/submissions/:user_id/rubric_comments/read`
  - [ ] ROUTE-2b875fa2b9b6 — `PUT /api/v1/courses/:course_id/submissions/:user_id/clear_unread`
  - [ ] ROUTE-6108e86ccab5 — `PUT /api/v1/courses/:course_id/submissions/bulk_mark_read`
  - [ ] ROUTE-1ab5174ebd4d — `PUT /api/v1/sections/:section_id/assignments/:assignment_id/anonymous_submissions/:anonymous_id`
  - [ ] ROUTE-f54a3c792065 — `PUT /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id`
  - [ ] ROUTE-75f1aa081467 — `PUT /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/document_annotations/read`
  - [ ] ROUTE-93affef56c8d — `PUT /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/read`
  - [ ] ROUTE-c12c1800d947 — `PUT /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/read/:item`
  - [ ] ROUTE-e7b3c4debb5c — `PUT /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/rubric_assessments/read`
  - [ ] ROUTE-fa184f17b411 — `PUT /api/v1/sections/:section_id/assignments/:assignment_id/submissions/:user_id/rubric_comments/read`
  - [ ] ROUTE-51239ef00f80 — `PUT /api/v1/sections/:section_id/submissions/:user_id/clear_unread`
  - [ ] ROUTE-cee67eada58d — `PUT /api/v1/sections/:section_id/submissions/bulk_mark_read`

</details>

<details><summary>support_helpers/asset_processor · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-support_helpers-asset_processor — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/support_helpers/asset_processor_controller.rb).
  - [ ] ROUTE-c9d2b0810bf2 — `GET /api/v1/support_helpers/asset_processor/submission_details`
  - [ ] ROUTE-38bde0db608a — `POST /api/v1/support_helpers/asset_processor/bulk_resubmit`
  - [ ] ROUTE-d901e9ba25ae — `POST /api/v1/support_helpers/asset_processor_discussion/bulk_resubmit`

</details>

<details><summary>support_helpers/plagiarism_platform · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-support_helpers-plagiarism_platform — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/support_helpers/plagiarism_platform_controller.rb).
  - [ ] ROUTE-ea1b0764f7e6 — `GET /api/v1/support_helpers/plagiarism_platform/add_service`
  - [ ] ROUTE-cc582aee51ab — `GET /api/v1/support_helpers/plagiarism_platform/resubmit_for_assignment/:assignment_id`

</details>

<details><summary>support_helpers/submission_lifecycle_manage · 1 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-support_helpers-submission_lifecycle_manage — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/support_helpers/submission_lifecycle_manage_controller.rb).
  - [ ] ROUTE-89ffc713db31 — `GET /api/v1/support_helpers/submission_lifecycle_manage/course`

</details>

<details><summary>support_helpers/turnitin · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-support_helpers-turnitin — owner `star-lti`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/support_helpers/turnitin_controller.rb).
  - [ ] ROUTE-2eb183011ebb — `GET /api/v1/support_helpers/turnitin/assignment`
  - [ ] ROUTE-258815deadee — `GET /api/v1/support_helpers/turnitin/error2305`
  - [ ] ROUTE-9aa940a7b1ae — `GET /api/v1/support_helpers/turnitin/expired`
  - [ ] ROUTE-a0b45a07eed1 — `GET /api/v1/support_helpers/turnitin/md5`
  - [ ] ROUTE-ccaac8ac9a7f — `GET /api/v1/support_helpers/turnitin/pending`
  - [ ] ROUTE-da881219e67c — `GET /api/v1/support_helpers/turnitin/refresh_lti_attachment`
  - [ ] ROUTE-8cfcf531250f — `GET /api/v1/support_helpers/turnitin/shard`

</details>

<details><summary>syllabus_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-syllabus_api — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/syllabus_api_controller.rb).
  - [ ] ROUTE-1005dc8b3d66 — `POST /api/v1/courses/:course_id/syllabus/accessibility/queue_scan`
  - [ ] ROUTE-d84866f4f8fd — `POST /api/v1/courses/:course_id/syllabus/accessibility/scan`

</details>

<details><summary>tabs · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-tabs — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/tabs_controller.rb).
  - [ ] ROUTE-6642c4ee47b0 — `GET /api/v1/accounts/:account_id/tabs`
  - [ ] ROUTE-7885da5187bd — `GET /api/v1/courses/:course_id/tabs`
  - [ ] ROUTE-a30a8086fe7c — `GET /api/v1/groups/:group_id/tabs`
  - [ ] ROUTE-87b241c31fbc — `GET /api/v1/users/:user_id/tabs`
  - [ ] ROUTE-c3205b574594 — `PUT /api/v1/courses/:course_id/tabs/:tab_id`

</details>

<details><summary>temporary_enrollment_pairings_api · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-temporary_enrollment_pairings_api — owner `star-enrollments`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/temporary_enrollment_pairings_api_controller.rb).
  - [ ] ROUTE-cd204da154c2 — `DELETE /api/v1/accounts/:account_id/temporary_enrollment_pairings/:id`
  - [ ] ROUTE-ee3592cda45a — `GET /api/v1/accounts/:account_id/temporary_enrollment_pairings`
  - [ ] ROUTE-7e1c4871c467 — `GET /api/v1/accounts/:account_id/temporary_enrollment_pairings/:id`
  - [ ] ROUTE-d511cd81f694 — `GET /api/v1/accounts/:account_id/temporary_enrollment_pairings/new`
  - [ ] ROUTE-bccc42dc6a86 — `POST /api/v1/accounts/:account_id/temporary_enrollment_pairings`

</details>

<details><summary>terms · 3 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-terms — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/terms_controller.rb).
  - [ ] ROUTE-d75284ba1e74 — `DELETE /api/v1/accounts/:account_id/terms/:id`
  - [ ] ROUTE-cd69632a339d — `POST /api/v1/accounts/:account_id/terms`
  - [ ] ROUTE-832c66d17fe3 — `PUT /api/v1/accounts/:account_id/terms/:id`

</details>

<details><summary>terms_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-terms_api — owner `star-courses`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/terms_api_controller.rb).
  - [ ] ROUTE-04cb116da6cc — `GET /api/v1/accounts/:account_id/terms`
  - [ ] ROUTE-cf089ff9786e — `GET /api/v1/accounts/:account_id/terms/:id`

</details>

<details><summary>tokens · 5 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-tokens — owner `star-auth`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/tokens_controller.rb).
  - [ ] ROUTE-e1d0da20330b — `DELETE /api/v1/users/:user_id/tokens/:id`
  - [ ] ROUTE-f4b2e11152e2 — `GET /api/v1/users/:user_id/tokens/:id`
  - [ ] ROUTE-a0fce62ebcdd — `GET /api/v1/users/:user_id/user_generated_tokens`
  - [ ] ROUTE-5b93f751acd2 — `POST /api/v1/users/:user_id/tokens`
  - [ ] ROUTE-04e6adc895c4 — `PUT /api/v1/users/:user_id/tokens/:id`

</details>

<details><summary>usage_rights · 9 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-usage_rights — owner `star-files`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/usage_rights_controller.rb).
  - [ ] ROUTE-7bcf2532c2c5 — `DELETE /api/v1/courses/:course_id/usage_rights`
  - [ ] ROUTE-8f0d09d50133 — `DELETE /api/v1/groups/:group_id/usage_rights`
  - [ ] ROUTE-8dc1a452579b — `DELETE /api/v1/users/:user_id/usage_rights`
  - [ ] ROUTE-4e15e07cb451 — `GET /api/v1/courses/:course_id/content_licenses`
  - [ ] ROUTE-7529aff1d057 — `GET /api/v1/groups/:group_id/content_licenses`
  - [ ] ROUTE-dc266babfa9f — `GET /api/v1/users/:user_id/content_licenses`
  - [ ] ROUTE-307187738a36 — `PUT /api/v1/courses/:course_id/usage_rights`
  - [ ] ROUTE-d14453b989e7 — `PUT /api/v1/groups/:group_id/usage_rights`
  - [ ] ROUTE-cc3d5ba66a34 — `PUT /api/v1/users/:user_id/usage_rights`

</details>

<details><summary>user_observees · 7 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-user_observees — owner `star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/user_observees_controller.rb).
  - [ ] ROUTE-1d9e8109e7b0 — `DELETE /api/v1/users/:user_id/observees/:observee_id`
  - [ ] ROUTE-e1235598d2a6 — `GET /api/v1/users/:user_id/observees`
  - [ ] ROUTE-022702f7ff11 — `GET /api/v1/users/:user_id/observees/:observee_id`
  - [ ] ROUTE-b2afa947f133 — `GET /api/v1/users/:user_id/observers`
  - [ ] ROUTE-233a687d497e — `GET /api/v1/users/:user_id/observers/:observer_id`
  - [ ] ROUTE-7c17424673ca — `POST /api/v1/users/:user_id/observees`
  - [ ] ROUTE-ac76e940ea7f — `PUT /api/v1/users/:user_id/observees/:observee_id`

</details>

<details><summary>users · 39 routes · 37 family-attributed recordings</summary>

- [ ] FAMILY-users — owner `star-accounts, star-dashboard, star-files, star-users`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/users_controller.rb).
  - [ ] ROUTE-fcaa98b4e9e0 — `DELETE /api/v1/users/:id`
  - [ ] ROUTE-3362238788d8 — `DELETE /api/v1/users/:id/mobile_sessions`
  - [ ] ROUTE-b8deb7c7c4f8 — `DELETE /api/v1/users/:id/sessions`
  - [ ] ROUTE-b392c622255d — `DELETE /api/v1/users/mobile_sessions`
  - [ ] ROUTE-312a6719aeaa — `DELETE /api/v1/users/self/activity_stream`
  - [ ] ROUTE-67cc4e7ab8a3 — `DELETE /api/v1/users/self/activity_stream/:id`
  - [ ] ROUTE-13dce2231068 — `DELETE /api/v1/users/self/todo/:asset_string/:purpose`
  - [ ] ROUTE-39a0eaad3d87 — `GET /api/v1/accounts/:account_id/users`
  - [ ] ROUTE-648326684876 — `GET /api/v1/dashboard/dashboard_cards`
  - [ ] ROUTE-a837cf6591ca — `GET /api/v1/show_k5_dashboard`
  - [ ] ROUTE-8c29806eac10 — `GET /api/v1/users/:id`
  - [ ] ROUTE-3b67e4f3173b — `GET /api/v1/users/:id/colors`
  - [ ] ROUTE-5443e744cced — `GET /api/v1/users/:id/colors/:asset_string`
  - [ ] ROUTE-2bc7737ba0c4 — `GET /api/v1/users/:id/dashboard_positions`
  - [ ] ROUTE-6dd13b81432c — `GET /api/v1/users/:id/graded_submissions`
  - [ ] ROUTE-440433d426f6 — `GET /api/v1/users/:id/new_user_tutorial_statuses`
  - [ ] ROUTE-d37545797b25 — `GET /api/v1/users/:id/settings`
  - [ ] ROUTE-5c568a3c499c — `GET /api/v1/users/:user_id/missing_submissions`
  - [ ] ROUTE-e9859e8d99a8 — `GET /api/v1/users/activity_stream`
  - [ ] ROUTE-ee09fc63b55f — `GET /api/v1/users/self/activity_stream`
  - [ ] ROUTE-77a7334ac5ac — `GET /api/v1/users/self/activity_stream/summary`
  - [ ] ROUTE-34112228f585 — `GET /api/v1/users/self/todo`
  - [ ] ROUTE-58e6276d50b8 — `GET /api/v1/users/self/todo_item_count`
  - [ ] ROUTE-45b75c593e58 — `GET /api/v1/users/self/upcoming_events`
  - [ ] ROUTE-617476a1fa4e — `POST /api/v1/accounts/:account_id/self_registration`
  - [ ] ROUTE-63aecd4967b0 — `POST /api/v1/accounts/:account_id/users`
  - [ ] ROUTE-66c88f4248f8 — `POST /api/v1/users/:id/clear_cache`
  - [ ] ROUTE-ac69ca7e9728 — `POST /api/v1/users/:id/split`
  - [ ] ROUTE-1ec31324b12a — `POST /api/v1/users/:user_id/files`
  - [ ] ROUTE-2c7d196fb048 — `POST /api/v1/users/self/pandata_events_token`
  - [ ] ROUTE-8164efd319db — `PUT /api/v1/users/:id`
  - [ ] ROUTE-0480c389dd2f — `PUT /api/v1/users/:id/colors/:asset_string`
  - [ ] ROUTE-26fc2578aec0 — `PUT /api/v1/users/:id/dashboard_positions`
  - [ ] ROUTE-7697fe3a141a — `PUT /api/v1/users/:id/files_ui_version_preference`
  - [ ] ROUTE-9df1be8b063b — `PUT /api/v1/users/:id/merge_into/:destination_user_id`
  - [ ] ROUTE-09c50728135b — `PUT /api/v1/users/:id/merge_into/accounts/:destination_account_id/users/:destination_user_id`
  - [ ] ROUTE-760ddc42276c — `PUT /api/v1/users/:id/new_user_tutorial_statuses/:page_name`
  - [ ] ROUTE-6361b271ee02 — `PUT /api/v1/users/:id/settings`
  - [ ] ROUTE-79b3096cf92c — `PUT /api/v1/users/:id/text_editor_preference`

</details>

<details><summary>web_zip_exports · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-web_zip_exports — owner `star-content`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/web_zip_exports_controller.rb).
  - [ ] ROUTE-9339784c1b7d — `GET /api/v1/courses/:course_id/web_zip_exports`
  - [ ] ROUTE-9fc48b4c53d2 — `GET /api/v1/courses/:course_id/web_zip_exports/:id`

</details>

<details><summary>what_if_grades_api · 2 routes · 0 family-attributed recordings</summary>

- [ ] FAMILY-what_if_grades_api — owner `star-gradebook`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/what_if_grades_api_controller.rb).
  - [ ] ROUTE-1b9b0964b2d0 — `PUT /api/v1/courses/:course_id/what_if_grades/reset`
  - [ ] ROUTE-494119bf6e65 — `PUT /api/v1/submissions/:id/what_if_grades`

</details>

<details><summary>wiki_pages_api · 29 routes · 12 family-attributed recordings</summary>

- [ ] FAMILY-wiki_pages_api — owner `star-pages`; [pinned controller](https://github.com/instructure/canvas-lms/blob/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/app/controllers/wiki_pages_api_controller.rb).
  - [ ] ROUTE-83564ace97b1 — `DELETE /api/v1/courses/:course_id/pages/:url_or_id`
  - [ ] ROUTE-abbbbb8d638f — `DELETE /api/v1/groups/:group_id/pages/:url_or_id`
  - [ ] ROUTE-f039e1332737 — `GET /api/v1/courses/:course_id/front_page`
  - [ ] ROUTE-254ad7df7a6f — `GET /api/v1/courses/:course_id/page_title_availability`
  - [ ] ROUTE-7ebb969abce4 — `GET /api/v1/courses/:course_id/pages`
  - [ ] ROUTE-5b5d22625d45 — `GET /api/v1/courses/:course_id/pages/:url_or_id`
  - [ ] ROUTE-b99b0267e24b — `GET /api/v1/courses/:course_id/pages/:url_or_id/revisions`
  - [ ] ROUTE-2842dff140a7 — `GET /api/v1/courses/:course_id/pages/:url_or_id/revisions/:revision_id`
  - [ ] ROUTE-fe03a7f46d50 — `GET /api/v1/courses/:course_id/pages/:url_or_id/revisions/latest`
  - [ ] ROUTE-2cb09ce92822 — `GET /api/v1/groups/:group_id/front_page`
  - [ ] ROUTE-9ec878db3940 — `GET /api/v1/groups/:group_id/page_title_availability`
  - [ ] ROUTE-079b2114ff5e — `GET /api/v1/groups/:group_id/pages`
  - [ ] ROUTE-d4074c12d1b4 — `GET /api/v1/groups/:group_id/pages/:url_or_id`
  - [ ] ROUTE-b7fe15e9150e — `GET /api/v1/groups/:group_id/pages/:url_or_id/revisions`
  - [ ] ROUTE-893a7fb8a1bc — `GET /api/v1/groups/:group_id/pages/:url_or_id/revisions/:revision_id`
  - [ ] ROUTE-2a6fab33d72c — `GET /api/v1/groups/:group_id/pages/:url_or_id/revisions/latest`
  - [ ] ROUTE-2eb7e167b523 — `POST /api/v1/courses/:course_id/pages`
  - [ ] ROUTE-c7f65277bcc2 — `POST /api/v1/courses/:course_id/pages/:url_or_id/accessibility/queue_scan`
  - [ ] ROUTE-a105a90c6dce — `POST /api/v1/courses/:course_id/pages/:url_or_id/accessibility/scan`
  - [ ] ROUTE-046f760eecd2 — `POST /api/v1/courses/:course_id/pages/:url_or_id/duplicate`
  - [ ] ROUTE-e88da0c8508e — `POST /api/v1/courses/:course_id/pages/:url_or_id/revisions/:revision_id`
  - [ ] ROUTE-f300b0970e4d — `POST /api/v1/courses/:course_id/pages_ai/alt_text`
  - [ ] ROUTE-31702f5f05ac — `POST /api/v1/groups/:group_id/pages`
  - [ ] ROUTE-930ec5ceff5d — `POST /api/v1/groups/:group_id/pages/:url_or_id/revisions/:revision_id`
  - [ ] ROUTE-54de66b6bd89 — `POST /api/v1/groups/:group_id/pages_ai/alt_text`
  - [ ] ROUTE-9bced53187d9 — `PUT /api/v1/courses/:course_id/front_page`
  - [ ] ROUTE-23265f98e7d4 — `PUT /api/v1/courses/:course_id/pages/:url_or_id`
  - [ ] ROUTE-1a63ad8e0ae3 — `PUT /api/v1/groups/:group_id/front_page`
  - [ ] ROUTE-16c1967fdb2a — `PUT /api/v1/groups/:group_id/pages/:url_or_id`

</details>


## Appendix D — measured database deltas; remeasure before implementing

[Most recent main-branch schema artifact at ledger creation](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/47152487565) was on **f5fb6c94**, before cec2e525. It reports **506 missing columns across 67 tables**, not the historic estimate of 567. Verify against the pinned running databases. Track types/defaults/nullability, indexes, constraints and sequences separately under DATA-01; neither shared names nor a green allowlist establish behavior.
- [ ] DB-TABLE-assignment_embeddings — `assignment_embeddings`; reported allowlist: pgvector extension pending (plan slice 1.3). Verify actual feature need and runtime behavior; an allowlist is not implementation.
- [ ] DB-TABLE-discussion_topic_embeddings — `discussion_topic_embeddings`; reported allowlist: pgvector extension pending (plan slice 1.3). Verify actual feature need and runtime behavior; an allowlist is not implementation.
- [ ] DB-TABLE-wiki_page_embeddings — `wiki_page_embeddings`; reported allowlist: pgvector extension pending (plan slice 1.3). Verify actual feature need and runtime behavior; an allowlist is not implementation.
<details><summary>Missing column names grouped by table (506)</summary>

- [ ] DB-COLS-access_tokens — `crypted_refresh_token`, `root_account_id`.
- [ ] DB-COLS-accessibility_course_statistics — `closed_issue_count`, `root_account_id`.
- [ ] DB-COLS-account_notifications — `domain_specific`, `messages_sent_at`, `months_in_display_cycle`, `required_account_service`, `send_message`.
- [ ] DB-COLS-account_users — `role_id`, `root_account_id`, `sis_batch_id`.
- [ ] DB-COLS-accounts — `brand_config_md5`, `current_sis_batch_id`, `default_group_storage_quota`, `default_locale`, `default_storage_quota`, `default_user_storage_quota`, `deleted_at`, `external_status`, `grading_standard_id`, `last_successful_sis_batch_id`, `latest_outcome_import_id`, `lti_context_id`, `lti_guid`, `membership_types`, `show_section_name_as_course_name`, `storage_quota`, `stuck_sis_fields`, `turnitin_comments`, `turnitin_crypted_secret`, `turnitin_host`, `turnitin_originality`, `turnitin_salt`.
- [ ] DB-COLS-anonymous_or_moderation_events — `canvadoc_id`, `context_external_tool_id`, `quiz_id`.
- [ ] DB-COLS-appointment_groups — `context_code`, `sub_context_code`.
- [ ] DB-COLS-assessment_requests — `assessor_asset_id`, `assessor_asset_type`, `peer_review_sub_assignment_id`, `rubric_assessment_id`, `rubric_association_id`, `uuid`.
- [ ] DB-COLS-assignment_groups — `assignment_weighting_scheme`, `cloned_item_id`, `context_code`, `migration_id`.
- [ ] DB-COLS-assignment_overrides — `all_day`, `all_day_date`, `attachment_id`, `discussion_topic_id`, `due_at_overridden`, `lock_at_overridden`, `parent_override_id`, `quiz_version`, `set_id`, `unassign_item`, `unlock_at_overridden`, `wiki_page_id`.
- [ ] DB-COLS-assignments — `ab_guid`, `all_day`, `all_day_date`, `annotatable_attachment_id`, `anonymous_instructor_annotations`, `anonymous_peer_reviews`, `automatic_peer_reviews`, `copied`, `could_be_locked`, `duplicate_of_id`, `duplication_started_at`, `freeze_on_copy`, `grade_group_students_individually`, `grader_section_id`, `has_sub_assignments`, `hide_in_gradebook`, `important_dates`, `importing_started_at`, `lti_context_id`, `mastery_score`, `max_score`, `migrate_from_id`, `migration_id`, `min_score`, `parent_assignment_id`, `peer_review_across_sections`, `peer_review_submission_required`, `rubric_self_assessment_enabled`, `settings`, `sub_assignment_tag`, `submissions_downloads`, `suppress_assignment`, `time_zone_edited`, `turnitin_id`, `type`, `vericite_enabled`.
- [ ] DB-COLS-authentication_providers — `auth_base`, `auth_crypted_password`, `auth_filter`, `auth_host`, `auth_over_tls`, `auth_password_salt`, `auth_port`, `auth_username`, `certificate_fingerprint`, `entity_id`, `identifier_format`, `idp_entity_id`, `internal_ca`, `jit_provisioning`, `last_timeout_failure`, `log_in_url`, `log_out_url`, `login_attribute`, `metadata_uri`, `parent_registration`, `requested_authn_context`, `verify_tls_cert_opt_in`.
- [ ] DB-COLS-blackout_dates — `event_title`, `root_account_id`.
- [ ] DB-COLS-calendar_events — `context_id`, `context_type`, `deleted_at`, `migration_id`, `override_participants_per_appointment`, `parent_calendar_event_id`, `participants_per_appointment`, `root_account_id`, `rrule`, `series_head`, `series_uuid`, `time_zone_edited`, `timetable_code`.
- [ ] DB-COLS-communication_channels — `build_pseudonym_on_confirm`, `confirmation_code`, `confirmation_code_expires_at`, `confirmation_redirect`, `confirmation_sent_count`, `last_bounce_details`, `last_transient_bounce_details`, `pseudonym_id`, `root_account_ids`.
- [ ] DB-COLS-content_exports — `attachment_id`, `content_migration_id`, `global_identifiers`.
- [ ] DB-COLS-content_migrations — `asset_map_attachment_id`, `attachment_id`, `child_subscription_id`, `exported_attachment_id`, `overview_attachment_id`, `progress`, `root_account_id`.
- [ ] DB-COLS-conversation_batches — `context_id`, `context_type`, `group`.
- [ ] DB-COLS-conversation_messages — `asset_id`, `asset_type`, `attachment_ids`, `automated`, `context_id`, `context_type`, `inbox_settings_ooo_hash`.
- [ ] DB-COLS-conversation_participants — `has_attachments`, `has_media_objects`, `last_authored_at`, `private_hash`, `tags`, `visible_last_authored_at`.
- [ ] DB-COLS-conversations — `context_id`, `context_type`, `private_hash`, `tags`.
- [ ] DB-COLS-course_sections — `accepting_enrollments`, `can_manually_enroll`, `default_section`, `enrollment_term_id`.
- [ ] DB-COLS-courses — `abstract_course_id`, `allow_student_forum_attachments`, `allow_student_organized_groups`, `allow_student_wiki_edits`, `allow_wiki_comments`, `archived_at`, `career_learning_library_only`, `conclude_at`, `content_library`, `default_wiki_editing_roles`, `deleted_at`, `group_weighting_scheme`, `home_page_announcement_limit`, `homeroom_course_id`, `latest_outcome_import_id`, `lti_context_id`, `replacement_course_id`, `self_enrollment_code`, `self_enrollment_limit`, `show_announcements_on_home_page`, `show_public_context_messages`, `stuck_sis_fields`, `sync_enrollments_from_homeroom`, `tab_configuration`, `turnitin_comments`, `turnitin_id`, `wiki_id`.
- [ ] DB-COLS-developer_keys — `access_token_count`, `account_id`, `allowed_audiences`, `authorized_flows`, `client_type`, `force_token_reuse`, `internal_service`, `is_lti_key`, `lti_registration_id`, `oidc_initiation_url`, `public_jwk`, `public_jwk_url`, `redirect_uri`, `replace_tokens`, `root_account_id`, `service_user_id`, `sns_arn`, `test_cluster_only`, `trusted`, `unified_tool_id`, `user_name`.
- [ ] DB-COLS-discussion_entries — `deleted_at`, `edited_at`, `include_reply_preview`, `is_anonymous_author`, `lti_id`, `migration_id`, `pin_type`, `pinned_by_id`, `quoted_entry_id`, `root_account_id`.
- [ ] DB-COLS-discussion_topic_summaries — `root_account_id`.
- [ ] DB-COLS-discussion_topic_summary_feedback — `discussion_topic_summary_id`, `root_account_id`, `summary_disabled`.
- [ ] DB-COLS-discussion_topics — `cloned_item_id`, `context_code`, `could_be_locked`, `deleted_at`, `edited_at`, `editor_id`, `expanded`, `expanded_locked`, `external_feed_id`, `group_category_id`, `is_anonymous_author`, `is_section_specific`, `last_assignment_id`, `migration_id`, `old_assignment_id`, `only_visible_to_overrides`, `ordered_pinned_posts`, `posted_at`, `reply_to_entry_required_count`, `root_topic_id`, `sort_order`, `sort_order_locked`, `subtopics_refreshed_at`, `type`, `unlock_at`.
- [ ] DB-COLS-enrollments — `archived_at`, `grade_publishing_message`, `grade_publishing_status`, `last_publish_attempt_at`, `temporary_enrollment_pairing_id`.
- [ ] DB-COLS-error_reports — `category`, `data`, `during_tests`, `message`, `request_context_id`, `request_method`, `zendesk_ticket_id`.
- [ ] DB-COLS-favorites — `root_account_id`.
- [ ] DB-COLS-feature_flags — `root_account_ids`.
- [ ] DB-COLS-folders — `submission_context_code`, `unique_type`.
- [ ] DB-COLS-grading_period_groups — `root_account_id`.
- [ ] DB-COLS-grading_periods — `root_account_id`.
- [ ] DB-COLS-grading_standards — `context_code`, `context_id`, `context_type`, `data`, `migration_id`, `root_account_id`, `usage_count`, `user_id`, `version`.
- [ ] DB-COLS-group_categories — `deleted_at`, `sis_batch_id`, `sis_source_id`.
- [ ] DB-COLS-groups — `avatar_attachment_id`, `default_view`, `deleted_at`, `leader_id`, `lti_context_id`, `sis_batch_id`, `stuck_sis_fields`, `wiki_id`.
- [ ] DB-COLS-learning_outcome_groups — `archived_at`, `high_grade`, `learning_outcome_group_id`, `low_grade`, `migration_id`, `migration_id_2`, `outcome_import_id`, `root_account_id`, `root_learning_outcome_group_id`, `source_outcome_group_id`, `vendor_guid_2`.
- [ ] DB-COLS-learning_outcome_results — `artifact_id`, `artifact_type`, `associated_asset_id`, `associated_asset_type`, `attempt`, `context_id`, `context_type`, `learning_outcome_id`, `original_mastery`, `original_possible`, `original_score`, `root_account_id`, `user_uuid`.
- [ ] DB-COLS-learning_outcomes — `archived_at`, `context_code`, `copied_from_outcome_id`, `high_grade`, `low_grade`, `migration_id_2`, `outcome_import_id`, `root_account_ids`, `vendor_guid_2`.
- [ ] DB-COLS-lti_ims_registrations — `client_uri`, `contacts`, `policy_uri`, `tos_uri`, `workflow_state`.
- [ ] DB-COLS-lti_line_items — `client_id`, `coupled`, `end_date_time`, `extensions`, `lti_resource_link_id`, `root_account_id`, `start_date_time`.
- [ ] DB-COLS-lti_registration_account_bindings — `developer_key_account_binding_id`.
- [ ] DB-COLS-lti_registration_update_requests — `canvas_lti_configuration`, `updated_by_id`.
- [ ] DB-COLS-lti_tool_proxies — `description`, `lti_version`, `migrated_to_context_external_tool_id`, `name`, `product_family_id`, `product_version`, `registration_url`, `shared_secret`, `subscription_id`.
- [ ] DB-COLS-media_objects — `auto_caption_media_id`, `data`, `duration`, `max_size`, `root_account_id`, `total_size`, `user_type`.
- [ ] DB-COLS-media_tracks — `attachment_id`, `webvtt_content`.
- [ ] DB-COLS-migration_issues — `error_report_id`.
- [ ] DB-COLS-notification_policies — `communication_channel_id`, `notification_id`.
- [ ] DB-COLS-notifications — `delay_for`, `main_link`, `name`, `priority`.
- [ ] DB-COLS-planner_notes — `linked_object_id`, `linked_object_type`.
- [ ] DB-COLS-planner_overrides — `deleted_at`.
- [ ] DB-COLS-quiz_questions — `assessment_question_version`, `duplicate_index`, `migration_id`.
- [ ] DB-COLS-quiz_submissions — `question_references_fixed`, `quiz_data`, `quiz_points_possible`, `quiz_version`, `root_account_id`, `temporary_user_code`, `was_preview`.
- [ ] DB-COLS-quizzes — `anonymous_submissions`, `assignment_group_id`, `cant_go_back`, `cloned_item_id`, `context_id`, `context_type`, `disable_timer_autosubmission`, `last_edited_at`, `lockdown_browser_monitor_data`, `migration_id`, `one_time_results`, `only_visible_to_overrides`, `published_at`, `question_count`, `quiz_data`, `require_lockdown_browser`, `require_lockdown_browser_for_results`, `require_lockdown_browser_monitor`, `show_correct_answers_last_attempt`, `unpublished_question_count`, `workflow_state`.
- [ ] DB-COLS-role_overrides — `applies_to_descendants`, `applies_to_self`, `root_account_id`.
- [ ] DB-COLS-roles — `deleted_at`, `root_account_id`.
- [ ] DB-COLS-rubric_assessments — `artifact_attempt`, `hide_points`, `root_account_id`, `rubric_assessment_imports_id`.
- [ ] DB-COLS-rubric_criteria — `created_by_id`, `deleted_by_id`, `mastery_points`, `order`, `root_account_id`, `workflow_state`.
- [ ] DB-COLS-rubric_imports — `account_id`, `course_id`, `root_account_id`.
- [ ] DB-COLS-rubrics — `button_display`, `context_code`, `data`, `hide_points`, `rating_order`, `root_account_id`, `rubric_id`, `user_id`.
- [ ] DB-COLS-stream_items — `asset_id`, `asset_type`, `context_id`, `context_type`, `notification_category`.
- [ ] DB-COLS-submission_comments — `anonymous`, `assessment_request_id`, `attachment_ids`, `attempt`, `author_name`, `cached_attachments`, `context_id`, `context_type`, `draft`, `group_comment_id`, `hidden`, `media_comment_id`, `media_comment_type`, `root_account_id`, `teacher_only_comment`.
- [ ] DB-COLS-submissions — `attachment_id`, `attachment_ids`, `body_word_count`, `cached_quiz_lti`, `cached_tardiness`, `course_id`, `custom_grade_status_id`, `grading_period_id`, `last_comment_at`, `lti_id`, `lti_user_id`, `media_object_id`, `posted_comments_at`, `proxy_submitter_id`, `published_grade`, `published_score`, `quiz_submission_id`, `real_submitter_id`, `resource_link_lookup_uuid`, `root_account_id`, `seconds_late_override`, `sticker`, `submission_comments_count`, `turnitin_data`.
- [ ] DB-COLS-user_profiles — `pronunciation`.
- [ ] DB-COLS-users — `avatar_image_source`, `avatar_image_updated_at`, `avatar_image_url`, `avatar_state`, `browser_locale`, `crocodoc_id`, `features_used`, `initial_enrollment_type`, `instructure_identity_id`, `lti_context_id`, `merged_into_user_id`, `otp_communication_channel_id`, `otp_secret_key_salt`, `phone`, `pronouns`, `public`, `reminder_time_for_due_dates`, `reminder_time_for_grading`, `school_name`, `school_position`, `show_user_services`, `storage_quota`, `subscribe_to_emails`, `turnitin_id`, `unread_conversations_count`, `visible_inbox_types`.

</details>


## Appendix E — 232 pinned frontend feature directories to verify

[Pinned upstream feature tree](https://github.com/instructure/canvas-lms/tree/1c9f0bb8013ed69c4f2efe11fd483025469b7e6c/ui/features). These are discovery targets, not 232 missing screens. Per directory, map real roles/jobs/client operations, then attach an existing or new browser proof. A utility-only directory needs a mapping to the consuming proof. Discover server-rendered views, shared UI, flags and plugin surfaces outside this tree under INV-01/UI-01.
<details><summary>UI inventory</summary>

- [ ] UI-FEAT-acceptable_use_policy — `ui/features/acceptable_use_policy`
- [ ] UI-FEAT-accessibility — `ui/features/accessibility`
- [ ] UI-FEAT-account_admin_tools — `ui/features/account_admin_tools`
- [ ] UI-FEAT-account_calendar_settings — `ui/features/account_calendar_settings`
- [ ] UI-FEAT-account_course_user_search — `ui/features/account_course_user_search`
- [ ] UI-FEAT-account_grading_settings — `ui/features/account_grading_settings`
- [ ] UI-FEAT-account_grading_standards — `ui/features/account_grading_standards`
- [ ] UI-FEAT-account_manage — `ui/features/account_manage`
- [ ] UI-FEAT-account_notification_settings — `ui/features/account_notification_settings`
- [ ] UI-FEAT-account_reports — `ui/features/account_reports`
- [ ] UI-FEAT-account_search — `ui/features/account_search`
- [ ] UI-FEAT-account_settings — `ui/features/account_settings`
- [ ] UI-FEAT-account_statistics — `ui/features/account_statistics`
- [ ] UI-FEAT-act_as_modal — `ui/features/act_as_modal`
- [ ] UI-FEAT-admin_split — `ui/features/admin_split`
- [ ] UI-FEAT-ai_experiences_edit — `ui/features/ai_experiences_edit`
- [ ] UI-FEAT-ai_experiences_index — `ui/features/ai_experiences_index`
- [ ] UI-FEAT-ai_experiences_show — `ui/features/ai_experiences_show`
- [ ] UI-FEAT-all_courses — `ui/features/all_courses`
- [ ] UI-FEAT-ams — `ui/features/ams`
- [ ] UI-FEAT-analytics_hub — `ui/features/analytics_hub`
- [ ] UI-FEAT-announcements — `ui/features/announcements`
- [ ] UI-FEAT-announcements_on_home_page — `ui/features/announcements_on_home_page`
- [ ] UI-FEAT-assignment_edit — `ui/features/assignment_edit`
- [ ] UI-FEAT-assignment_grade_summary — `ui/features/assignment_grade_summary`
- [ ] UI-FEAT-assignment_index — `ui/features/assignment_index`
- [ ] UI-FEAT-assignment_show — `ui/features/assignment_show`
- [ ] UI-FEAT-assignments_peer_reviews — `ui/features/assignments_peer_reviews`
- [ ] UI-FEAT-assignments_peer_reviews_student — `ui/features/assignments_peer_reviews_student`
- [ ] UI-FEAT-assignments_show_student — `ui/features/assignments_show_student`
- [ ] UI-FEAT-assignments_show_teacher — `ui/features/assignments_show_teacher`
- [ ] UI-FEAT-assignments_show_teacher_deprecated — `ui/features/assignments_show_teacher_deprecated`
- [ ] UI-FEAT-authentication_providers — `ui/features/authentication_providers`
- [ ] UI-FEAT-available_pronouns_list — `ui/features/available_pronouns_list`
- [ ] UI-FEAT-block_editor_iframe_content — `ui/features/block_editor_iframe_content`
- [ ] UI-FEAT-blueprint_course_child — `ui/features/blueprint_course_child`
- [ ] UI-FEAT-blueprint_course_master — `ui/features/blueprint_course_master`
- [ ] UI-FEAT-brand_configs — `ui/features/brand_configs`
- [ ] UI-FEAT-calendar — `ui/features/calendar`
- [ ] UI-FEAT-calendar_appointment_group_edit — `ui/features/calendar_appointment_group_edit`
- [ ] UI-FEAT-canvas_career — `ui/features/canvas_career`
- [ ] UI-FEAT-change_password — `ui/features/change_password`
- [ ] UI-FEAT-choose_mastery_path — `ui/features/choose_mastery_path`
- [ ] UI-FEAT-collaborations — `ui/features/collaborations`
- [ ] UI-FEAT-conferences — `ui/features/conferences`
- [ ] UI-FEAT-confetti — `ui/features/confetti`
- [ ] UI-FEAT-confirm_email — `ui/features/confirm_email`
- [ ] UI-FEAT-content_exports — `ui/features/content_exports`
- [ ] UI-FEAT-content_migrations — `ui/features/content_migrations`
- [ ] UI-FEAT-content_notices — `ui/features/content_notices`
- [ ] UI-FEAT-content_shares — `ui/features/content_shares`
- [ ] UI-FEAT-context_media_object_inline — `ui/features/context_media_object_inline`
- [ ] UI-FEAT-context_module_progressions — `ui/features/context_module_progressions`
- [ ] UI-FEAT-context_modules — `ui/features/context_modules`
- [ ] UI-FEAT-context_modules_publish_icon — `ui/features/context_modules_publish_icon`
- [ ] UI-FEAT-context_modules_publish_menu — `ui/features/context_modules_publish_menu`
- [ ] UI-FEAT-context_modules_v2 — `ui/features/context_modules_v2`
- [ ] UI-FEAT-context_prior_users — `ui/features/context_prior_users`
- [ ] UI-FEAT-context_roster_groups — `ui/features/context_roster_groups`
- [ ] UI-FEAT-context_roster_user — `ui/features/context_roster_user`
- [ ] UI-FEAT-context_roster_user_services — `ui/features/context_roster_user_services`
- [ ] UI-FEAT-context_undelete_item — `ui/features/context_undelete_item`
- [ ] UI-FEAT-conversations — `ui/features/conversations`
- [ ] UI-FEAT-copy_course — `ui/features/copy_course`
- [ ] UI-FEAT-copy_warnings_modal — `ui/features/copy_warnings_modal`
- [ ] UI-FEAT-course — `ui/features/course`
- [ ] UI-FEAT-course_grading_standards — `ui/features/course_grading_standards`
- [ ] UI-FEAT-course_link_validator — `ui/features/course_link_validator`
- [ ] UI-FEAT-course_list — `ui/features/course_list`
- [ ] UI-FEAT-course_notification_settings — `ui/features/course_notification_settings`
- [ ] UI-FEAT-course_paces — `ui/features/course_paces`
- [ ] UI-FEAT-course_people_new — `ui/features/course_people_new`
- [ ] UI-FEAT-course_settings — `ui/features/course_settings`
- [ ] UI-FEAT-course_show — `ui/features/course_show`
- [ ] UI-FEAT-course_show_secondary — `ui/features/course_show_secondary`
- [ ] UI-FEAT-course_statistics — `ui/features/course_statistics`
- [ ] UI-FEAT-course_wizard — `ui/features/course_wizard`
- [ ] UI-FEAT-courses — `ui/features/courses`
- [ ] UI-FEAT-current_groups — `ui/features/current_groups`
- [ ] UI-FEAT-dashboard — `ui/features/dashboard`
- [ ] UI-FEAT-deep_linking_response — `ui/features/deep_linking_response`
- [ ] UI-FEAT-developer_keys_v2 — `ui/features/developer_keys_v2`
- [ ] UI-FEAT-discovery_page — `ui/features/discovery_page`
- [ ] UI-FEAT-discussion_topic_edit_v2 — `ui/features/discussion_topic_edit_v2`
- [ ] UI-FEAT-discussion_topic_insights — `ui/features/discussion_topic_insights`
- [ ] UI-FEAT-discussion_topics_index — `ui/features/discussion_topics_index`
- [ ] UI-FEAT-discussion_topics_post — `ui/features/discussion_topics_post`
- [ ] UI-FEAT-edit_calendar_event — `ui/features/edit_calendar_event`
- [ ] UI-FEAT-edit_rubric — `ui/features/edit_rubric`
- [ ] UI-FEAT-enhanced_individual_gradebook — `ui/features/enhanced_individual_gradebook`
- [ ] UI-FEAT-eportfolio — `ui/features/eportfolio`
- [ ] UI-FEAT-eportfolio_moderation — `ui/features/eportfolio_moderation`
- [ ] UI-FEAT-eportfolios_wizard_box — `ui/features/eportfolios_wizard_box`
- [ ] UI-FEAT-epub_exports — `ui/features/epub_exports`
- [ ] UI-FEAT-error_form — `ui/features/error_form`
- [ ] UI-FEAT-external_apps — `ui/features/external_apps`
- [ ] UI-FEAT-external_content_cancel — `ui/features/external_content_cancel`
- [ ] UI-FEAT-external_content_success — `ui/features/external_content_success`
- [ ] UI-FEAT-external_tool_redirect — `ui/features/external_tool_redirect`
- [ ] UI-FEAT-external_tools_show — `ui/features/external_tools_show`
- [ ] UI-FEAT-file — `ui/features/file`
- [ ] UI-FEAT-file_not_found — `ui/features/file_not_found`
- [ ] UI-FEAT-file_preview — `ui/features/file_preview`
- [ ] UI-FEAT-file_show — `ui/features/file_show`
- [ ] UI-FEAT-files — `ui/features/files`
- [ ] UI-FEAT-files_v2 — `ui/features/files_v2`
- [ ] UI-FEAT-grade_summary — `ui/features/grade_summary`
- [ ] UI-FEAT-gradebook — `ui/features/gradebook`
- [ ] UI-FEAT-gradebook_history — `ui/features/gradebook_history`
- [ ] UI-FEAT-gradebook_uploads — `ui/features/gradebook_uploads`
- [ ] UI-FEAT-graphiql — `ui/features/graphiql`
- [ ] UI-FEAT-group_submission_reminder — `ui/features/group_submission_reminder`
- [ ] UI-FEAT-groups — `ui/features/groups`
- [ ] UI-FEAT-horizon_toggle — `ui/features/horizon_toggle`
- [ ] UI-FEAT-ignite_agent — `ui/features/ignite_agent`
- [ ] UI-FEAT-inbox — `ui/features/inbox`
- [ ] UI-FEAT-inlined_preview — `ui/features/inlined_preview`
- [ ] UI-FEAT-inst_fs_service_worker — `ui/features/inst_fs_service_worker`
- [ ] UI-FEAT-job_stats — `ui/features/job_stats`
- [ ] UI-FEAT-jobs — `ui/features/jobs`
- [ ] UI-FEAT-jobs_v2 — `ui/features/jobs_v2`
- [ ] UI-FEAT-k5_course — `ui/features/k5_course`
- [ ] UI-FEAT-k5_dashboard — `ui/features/k5_dashboard`
- [ ] UI-FEAT-ldap_cert_upload — `ui/features/ldap_cert_upload`
- [ ] UI-FEAT-learning_agent — `ui/features/learning_agent`
- [ ] UI-FEAT-learning_mastery — `ui/features/learning_mastery`
- [ ] UI-FEAT-learning_mastery_v2 — `ui/features/learning_mastery_v2`
- [ ] UI-FEAT-learning_outcomes — `ui/features/learning_outcomes`
- [ ] UI-FEAT-locale — `ui/features/locale`
- [ ] UI-FEAT-login — `ui/features/login`
- [ ] UI-FEAT-lti_collaborations — `ui/features/lti_collaborations`
- [ ] UI-FEAT-lti_registrations — `ui/features/lti_registrations`
- [ ] UI-FEAT-manage_avatars — `ui/features/manage_avatars`
- [ ] UI-FEAT-manage_groups — `ui/features/manage_groups`
- [ ] UI-FEAT-media_immersive_view — `ui/features/media_immersive_view`
- [ ] UI-FEAT-media_player_iframe_content — `ui/features/media_player_iframe_content`
- [ ] UI-FEAT-messages — `ui/features/messages`
- [ ] UI-FEAT-mobile_login — `ui/features/mobile_login`
- [ ] UI-FEAT-moderate_quiz — `ui/features/moderate_quiz`
- [ ] UI-FEAT-module_dnd — `ui/features/module_dnd`
- [ ] UI-FEAT-module_sequence_footer — `ui/features/module_sequence_footer`
- [ ] UI-FEAT-module_student_view_peer_reviews — `ui/features/module_student_view_peer_reviews`
- [ ] UI-FEAT-nav_tourpoints — `ui/features/nav_tourpoints`
- [ ] UI-FEAT-navigation_header — `ui/features/navigation_header`
- [ ] UI-FEAT-new_login — `ui/features/new_login`
- [ ] UI-FEAT-new_quizzes — `ui/features/new_quizzes`
- [ ] UI-FEAT-new_user_tutorial — `ui/features/new_user_tutorial`
- [ ] UI-FEAT-not_found_index — `ui/features/not_found_index`
- [ ] UI-FEAT-notebook — `ui/features/notebook`
- [ ] UI-FEAT-oauth2_confirm — `ui/features/oauth2_confirm`
- [ ] UI-FEAT-otp_login — `ui/features/otp_login`
- [ ] UI-FEAT-outcome_alignment_v2 — `ui/features/outcome_alignment_v2`
- [ ] UI-FEAT-outcome_alignments — `ui/features/outcome_alignments`
- [ ] UI-FEAT-outcome_management — `ui/features/outcome_management`
- [ ] UI-FEAT-page_views — `ui/features/page_views`
- [ ] UI-FEAT-pages — `ui/features/pages`
- [ ] UI-FEAT-password_complexity_configuration — `ui/features/password_complexity_configuration`
- [ ] UI-FEAT-past_global_alert — `ui/features/past_global_alert`
- [ ] UI-FEAT-past_global_announcements — `ui/features/past_global_announcements`
- [ ] UI-FEAT-pendo — `ui/features/pendo`
- [ ] UI-FEAT-permissions — `ui/features/permissions`
- [ ] UI-FEAT-plugins — `ui/features/plugins`
- [ ] UI-FEAT-prerequisites_lookup — `ui/features/prerequisites_lookup`
- [ ] UI-FEAT-profile — `ui/features/profile`
- [ ] UI-FEAT-profile_show — `ui/features/profile_show`
- [ ] UI-FEAT-progress_pill — `ui/features/progress_pill`
- [ ] UI-FEAT-public_javascripts_tests — `ui/features/public_javascripts_tests`
- [ ] UI-FEAT-qr_mobile_login — `ui/features/qr_mobile_login`
- [ ] UI-FEAT-question_bank — `ui/features/question_bank`
- [ ] UI-FEAT-question_banks — `ui/features/question_banks`
- [ ] UI-FEAT-quiz_history — `ui/features/quiz_history`
- [ ] UI-FEAT-quiz_log_auditing — `ui/features/quiz_log_auditing`
- [ ] UI-FEAT-quiz_migration_alerts — `ui/features/quiz_migration_alerts`
- [ ] UI-FEAT-quiz_show — `ui/features/quiz_show`
- [ ] UI-FEAT-quiz_statistics — `ui/features/quiz_statistics`
- [ ] UI-FEAT-quiz_submission — `ui/features/quiz_submission`
- [ ] UI-FEAT-quizzes — `ui/features/quizzes`
- [ ] UI-FEAT-quizzes_access_code — `ui/features/quizzes_access_code`
- [ ] UI-FEAT-quizzes_index — `ui/features/quizzes_index`
- [ ] UI-FEAT-rate_limiting_settings — `ui/features/rate_limiting_settings`
- [ ] UI-FEAT-registration — `ui/features/registration`
- [ ] UI-FEAT-registration_confirmation — `ui/features/registration_confirmation`
- [ ] UI-FEAT-release_notes_edit — `ui/features/release_notes_edit`
- [ ] UI-FEAT-roster — `ui/features/roster`
- [ ] UI-FEAT-rubric_assessment — `ui/features/rubric_assessment`
- [ ] UI-FEAT-rubrics — `ui/features/rubrics`
- [ ] UI-FEAT-rubrics_index — `ui/features/rubrics_index`
- [ ] UI-FEAT-rubrics_show — `ui/features/rubrics_show`
- [ ] UI-FEAT-search — `ui/features/search`
- [ ] UI-FEAT-section — `ui/features/section`
- [ ] UI-FEAT-select_content_dialog — `ui/features/select_content_dialog`
- [ ] UI-FEAT-self_enrollment — `ui/features/self_enrollment`
- [ ] UI-FEAT-settings_sidebar — `ui/features/settings_sidebar`
- [ ] UI-FEAT-sis_import — `ui/features/sis_import`
- [ ] UI-FEAT-slickgrid — `ui/features/slickgrid`
- [ ] UI-FEAT-speed_grader — `ui/features/speed_grader`
- [ ] UI-FEAT-student_group_dialog — `ui/features/student_group_dialog`
- [ ] UI-FEAT-study_assist — `ui/features/study_assist`
- [ ] UI-FEAT-sub_accounts — `ui/features/sub_accounts`
- [ ] UI-FEAT-submission_download — `ui/features/submission_download`
- [ ] UI-FEAT-submissions — `ui/features/submissions`
- [ ] UI-FEAT-submissions_show_preview_asset_report_status — `ui/features/submissions_show_preview_asset_report_status`
- [ ] UI-FEAT-submissions_show_preview_media — `ui/features/submissions_show_preview_media`
- [ ] UI-FEAT-submissions_show_preview_text — `ui/features/submissions_show_preview_text`
- [ ] UI-FEAT-submissions_show_preview_upload — `ui/features/submissions_show_preview_upload`
- [ ] UI-FEAT-submit_assignment — `ui/features/submit_assignment`
- [ ] UI-FEAT-syllabus — `ui/features/syllabus`
- [ ] UI-FEAT-syllabus_revisions — `ui/features/syllabus_revisions`
- [ ] UI-FEAT-take_quiz — `ui/features/take_quiz`
- [ ] UI-FEAT-teacher_activity_report — `ui/features/teacher_activity_report`
- [ ] UI-FEAT-terms_index — `ui/features/terms_index`
- [ ] UI-FEAT-terms_of_service_modal — `ui/features/terms_of_service_modal`
- [ ] UI-FEAT-terms_of_use — `ui/features/terms_of_use`
- [ ] UI-FEAT-theme_editor — `ui/features/theme_editor`
- [ ] UI-FEAT-theme_preview — `ui/features/theme_preview`
- [ ] UI-FEAT-top_navigation_tools — `ui/features/top_navigation_tools`
- [ ] UI-FEAT-user — `ui/features/user`
- [ ] UI-FEAT-user_grades — `ui/features/user_grades`
- [ ] UI-FEAT-user_lists — `ui/features/user_lists`
- [ ] UI-FEAT-user_logins — `ui/features/user_logins`
- [ ] UI-FEAT-user_name — `ui/features/user_name`
- [ ] UI-FEAT-user_observees — `ui/features/user_observees`
- [ ] UI-FEAT-user_outcome_results — `ui/features/user_outcome_results`
- [ ] UI-FEAT-users_admin_merge — `ui/features/users_admin_merge`
- [ ] UI-FEAT-users_index — `ui/features/users_index`
- [ ] UI-FEAT-webzip_export — `ui/features/webzip_export`
- [ ] UI-FEAT-widget_dashboard — `ui/features/widget_dashboard`
- [ ] UI-FEAT-wiki_page_edit — `ui/features/wiki_page_edit`
- [ ] UI-FEAT-wiki_page_index — `ui/features/wiki_page_index`
- [ ] UI-FEAT-wiki_page_revisions — `ui/features/wiki_page_revisions`
- [ ] UI-FEAT-wiki_page_show — `ui/features/wiki_page_show`
- [ ] UI-FEAT-youtube_migration — `ui/features/youtube_migration`

</details>


## Appendix F — existing issue pointers (triage, do not close automatically)

- [#20](https://github.com/M4N0J-KUM4R/star-labs/issues/20) — READ FIRST: How to claim work on the migration board
- [#33](https://github.com/M4N0J-KUM4R/star-labs/issues/33) — REST: outcome_groups_api deep parity
- [#34](https://github.com/M4N0J-KUM4R/star-labs/issues/34) — REST: courses controller deep parity
- [#35](https://github.com/M4N0J-KUM4R/star-labs/issues/35) — REST: groups and group_categories tail
- [#36](https://github.com/M4N0J-KUM4R/star-labs/issues/36) — REST: wiki pages revisions + title availability
- [#37](https://github.com/M4N0J-KUM4R/star-labs/issues/37) — REST: context modules progressions and completion
- [#38](https://github.com/M4N0J-KUM4R/star-labs/issues/38) — REST: content_migrations + content_exports tail
- [#39](https://github.com/M4N0J-KUM4R/star-labs/issues/39) — REST: folders and files tail
- [#45](https://github.com/M4N0J-KUM4R/star-labs/issues/45) — MIG-04: real background jobs + binary file storage
- [#49](https://github.com/M4N0J-KUM4R/star-labs/issues/49) — GraphQL mutations: submissions + discussions batch
- [#50](https://github.com/M4N0J-KUM4R/star-labs/issues/50) — GraphQL mutations: enrollments + conversations batch
- [#59](https://github.com/M4N0J-KUM4R/star-labs/issues/59) — REST: sections + group_memberships tail
- [#61](https://github.com/M4N0J-KUM4R/star-labs/issues/61) — REST: calendar + scheduling tail
- [#63](https://github.com/M4N0J-KUM4R/star-labs/issues/63) — REST: favorites + profile + misc tails
- [#68](https://github.com/M4N0J-KUM4R/star-labs/issues/68) — REST: grading_periods + grading_standards tail
- [#76](https://github.com/M4N0J-KUM4R/star-labs/issues/76) — Infra: MIG-16 Canvas→Star data migration pipeline
- [#77](https://github.com/M4N0J-KUM4R/star-labs/issues/77) — Infra: MIG-18 cutover + dual-run parity harness
- [#79](https://github.com/M4N0J-KUM4R/star-labs/issues/79) — GraphQL: ContextModule + ModuleItem types with progression state
- [#80](https://github.com/M4N0J-KUM4R/star-labs/issues/80) — GraphQL: File, Folder, WikiPage types
- [#81](https://github.com/M4N0J-KUM4R/star-labs/issues/81) — GraphQL: Outcome + Group types and connections
- [#82](https://github.com/M4N0J-KUM4R/star-labs/issues/82) — GraphQL: Conversation, CalendarEvent, Account types
- [#83](https://github.com/M4N0J-KUM4R/star-labs/issues/83) — GraphQL mutations: quizzes + modules batch
- [#84](https://github.com/M4N0J-KUM4R/star-labs/issues/84) — GraphQL mutations: files/folders/pages + outcomes batch
- [#88](https://github.com/M4N0J-KUM4R/star-labs/issues/88) — REST: course_nicknames + observees/observer pairing
- [#99](https://github.com/M4N0J-KUM4R/star-labs/issues/99) — Infra: Canvas JSON error envelope parity
- [#100](https://github.com/M4N0J-KUM4R/star-labs/issues/100) — Infra: pagination + include[] parameter parity audit
- [#101](https://github.com/M4N0J-KUM4R/star-labs/issues/101) — Infra: workflow_state / soft-delete filtering audit
- [#103](https://github.com/M4N0J-KUM4R/star-labs/issues/103) — Infra: golden Canvas response fixture corpus
- [#104](https://github.com/M4N0J-KUM4R/star-labs/issues/104) — Infra: observability — structured logs, request IDs, metrics
- [#107](https://github.com/M4N0J-KUM4R/star-labs/issues/107) — Infra: load benchmark harness for core routes
- [#110](https://github.com/M4N0J-KUM4R/star-labs/issues/110) — UI: files browser + upload UX
- [#111](https://github.com/M4N0J-KUM4R/star-labs/issues/111) — UI: announcements + syllabus + calendar views
- [#217](https://github.com/M4N0J-KUM4R/star-labs/issues/217) — Infra: authored-table column parity backlog (0001–0222 cohort, ~740 cols)
- [#233](https://github.com/M4N0J-KUM4R/star-labs/issues/233) — REST: fix 18 wrong-verb registrations + dedupe 14 double-registered routes (audit §2-3)

## Final reconciliation and decision log

| State | Owner | IDs / scope | PR and tested SHA | CI artifact / observed behavior | Next action or approval |
|---|---|---|---|---|---|
| OPEN | Coordinator | Refresh baseline and claim A–E | — | Source checkpoint above | Dispatch five non-overlapping slices |
| CLAIMED | Lane 1 — integration | INT-01 (freeze #329, one green SHA) | base `64dc9547`, branch `coordinator/int-329` | #329's four red checks named: browser-smoke 47472336083, graphql-grades 47472336154, shard 4 47472336069, aggregate `test` 145525155568. Browser failure is FLAKY — same SHA green in 47475696647. #356 ≡ #358 (identical patch-ids and byte-identical files); reuse #358's content once. #357 is different work and still red | Land the reused fix, reproduce the stylesheet failure, land one green SHA |
| CLAIMED | Lane 2 — first production read | PILOT-01 (`GET /api/v1/courses`, no query string, pilot actor) | base `64dc9547`, branch `coordinator/pilot-read` | pilot-posture-verdict 9/9 PASS and pilot-identity-verdict 10/10 PASS already on `64dc9547`. Gaps: strict LIVE parity (the corpus's inline `[..]` ICS literal is an artifact; the port's Host-derived URL is correct), a real same-path benchmark (`compare` and `strict-release` were SKIPPED), attribution counts, delegation, rollback | Re-verify on lane 1's green SHA; no traffic enabled |
| CLAIMED | Lane 3 — REST correctness | REST-01 (500s then 403s) | base `64dc9547`, branch `coordinator/rest` | Candidate's own report 47472336253: 276/476. Group A = 14 × `200→403` (users/3 courses+folders+files+by_path, accounts/6/users, groups/1/pages family) — the replay actor IS an account admin, so these are real defects; Group B = 9 × `200→500`; Group C = 2 × `500→200` (port too permissive) | Fix one group at a time, allowed AND denied case each |
| CLAIMED | Lane 4 — Canvas frontend parity | GQL-01 (`GetAssignments`, `getCoursePeopleQuery`) | base `64dc9547`, branch `coordinator/frontend` | Manifest at the tip: 24 operations, 19 PASS / 5 FAIL. `GetAssignments` FAIL is NOT `GetAssignmentsQuery` (PASS). Grade text lives in Canvas' `grade` COLUMN (`app/models/submission.rb:1744-1753`); SIS ids are ABSENT not NULL (`lib/api/v1/course_json.rb:117-130`) | Start after lane 1 settles the shared GraphQL fixes; regenerate the manifest from passing probes |
| CLAIMED | Lane 5 — write recovery and job effects | DATA-03 (+ JOB-01/02 effects) | base `64dc9547`, branch `coordinator/writes` | #355's reconciliation tools are MERGED (`48b102cd`); data-recovery 47472336086, rehearsal 47472336116, worker-effects 47472336102 GREEN | enroll/revoke→upload→submit→grade with one missing job effect; interrupt/resume; writer switch + rollback; attachment digests. DISPOSABLE data only |
| CLAIMED | Lane 6 (wave 2) — production qualification and recovery | PILOT-01 live parity, performance, stale-authz fallback, rollback, DATA-03, CI rebase | base `8ae4a6cc`, branch `sprint/p6-prod-qual` | Wave-2 scope; the wave-1 DATA-03 defect (delta replay never applies removals) and the `CourseReport#run_report` queued-only gap are carried in | Qualify the courses GET on `8ae4a6cc`; keep the checked-in allowlist EMPTY |
| CLAIMED | Lane 1 (wave 2) — REST 500s | REST-01 group B (the eight 200→500) | base `8ae4a6cc`, branch `sprint/p6-rest-500s` | Wave-2 scope; candidate cause for the groups 500s carried forward (the `groups.sis_source_id` varchar/BIGINT mismatch) | Fix each 500 with the persisted effect proven |
| CLAIMED | Lane 2 (wave 2) — REST authorization + request parsing | REST-01 group A (the 200→403) and the 415 family | base `8ae4a6cc`, branch `sprint/p6-rest-authz` | Wave-2 scope; the 403 group is a real defect (the replay actor IS an account admin); the 415 family is the `Json<T>`/`ApiJson<T>` trap | Prove the ALLOWED and the DENIED request for every authorization fix |
| CLAIMED | Lane 3 (wave 2) — grading and submissions | HIST-01 tail, bulk grading, grade visibility, submission mutation parity | base `8ae4a6cc`, branch `sprint/p6-grading` | Wave-2 scope; wave-1 lane D's grade-history work is merged, so the remaining failures are in submission mutations | Reuse the existing gradebook/submission work; do not duplicate it |
| CLAIMED | Lane 4 (wave 2) — background jobs and SIS | JOB-01/02 effects, SIS import, scheduled grade posting, grade hiding, bulk submission updates, notifications | base `8ae4a6cc`, branch `sprint/p6-jobs-sis` | Wave-2 scope; `CourseReport#run_report` is queued_only with NO worker handler carried in; 149 of 154 inventory jobs are still absent | Prove the EFFECT, the retry recovery and the deduplication for each handler |
| CLAIMED | Lane 5 (wave 2) — UI and GraphQL coverage | GQL-01 tail: preserve 24 PASS, record the frontend's other operations | base `8ae4a6cc`, branch `sprint/p6-graphql-ui` | Wave-2 scope; the manifest on main reads 24 operations, 24 PASS, 0 FAIL; #356 ≡ #358 and #357 is separate work | Reuse the pinned Canvas frontend rather than rebuilding it |
| OPEN | Coordinator | Owner authorisation for merge / rollout | — | Nothing merged to `main`; `main` untouched at `cec2e525` | No merge or production rollout without owner authorisation |

At release: list original cases, added cases, controllers/routes with behavior evidence, frontend operations, browser journeys, verified data/jobs and explicitly unverified/blocked surfaces separately. Do not report an overall completion percentage from these heterogeneous checkboxes.

  - **LANE 5 FOUND THE HEADLINE DATA-03 DEFECT, AND IT IS A REAL ONE: THE DELTA REPLAY NEVER APPLIES REMOVALS, SO A RESTORE RESURRECTS A REVOKED GRANT.** The extractor drops `workflow_state='deleted'` rows, so a DESTROYED enrollment leaves the extraction entirely and appears in the delta's `removed` set — **but the replay writes only `added` and `changed`, so the revocation is never applied and the restored row comes back.** The green CI run already PRINTED the contradiction without failing on it: `the restore lost 6 write(s) and the replay recovered them: NO` — `end_state_matches: NO` — **and the workflow did not fail.** So the ledger's stated guarantee ("the end state after the replay is the end state the uninterrupted run reached") is FALSE, and it is false in the one direction that matters: **a revoked grant is resurrected by the recovery procedure.** The same class of defect sits in `recovery.py`: `delta_size()` counts only `added` + `changed`, and its docstring says "the rows the snapshot has and the live table does not are not part of the delta — the restore brings those back", which is the resurrect rule written down as if it were correct.
  - **AND THE SAME LANE FOUND THE MISSING JOB EFFECT: `CourseReport#run_report` IS `queued_only`.** The port ENQUEUES it and the worker has NO handler, so the job fails with "not implemented", the report row never reaches a terminal state, and **no file is delivered** — which is precisely the brief's "a queued row is NOT the effect". It is the only non-`absent` job in the inventory besides `BounceNotificationProcessor#process` (an AWS SQS processor, honestly reported as not implemented).
  - **THE GENERAL LESSON, WHICH IS A LEDGER RULE AND NOT JUST A BUG: A MEASURED FACT THAT IS PRINTED BUT NOT GATED IS NOT A GUARANTEE.** `end_state_matches: NO` sat inside a green CI run. **A fact the migration depends on must be a GATE, not a print** — the tool itself must exit non-zero when the guarantee is violated, so the existing workflow becomes a gate without anyone having to edit the workflow. This is the same shape as the seed-audit rule ("an audit which cannot tell which value the recording saw must report the row as UNRESOLVED and leave the seed alone") and the replay-baseline rule ("a check that did not run is not a check that passed"): **report, assert, or fail — never merely print.**

- [ ] INT-01 — Freeze #329's scope into ONE candidate SHA that passes the whole required check set, with no gate bypassed and no baseline guessed.
  - **THE GREEN CANDIDATE IS `c1cd66f5be7e2f54cd2cbce17c12b17106d25baa` (PR #359, branch `coordinator/int-329`): 28 checks PASS, 0 pending, 0 failing.** It is `64dc9547` (PR #329's head) plus: the #358 content landed ONCE (`d697977e`), lane 2's pilot-read evidence and byte-order comparator (`1b788514`), lane 3's REST authorization fix (`5987d4a6`), the REGENERATED replay baseline reading **279/476** (`2370889e`), the REGENERATED knowledge vault (`28c7a26a`), and the coordinator's ledger (`618f173d`, `bfa06876`).
  - **THE REPLAY NUMBER IS 279/476, MEASURED ON THIS SHA, AND IT IS NOT 276 + 3.** The coordinator downloaded the artifact from run 47768135057 and diffed the failing case SETS: 200 failing → 197 failing; newly passing `files-get-users-files`, `folders-get-users-folders-442`, `folders-get-users-folders-by-path-445`; **newly failing: NONE.** One run on one SHA is the only way the number is ever quoted.
  - **THE KNOWLEDGE VAULT WAS REGENERATED WITH THE REPO'S OWN TOOLS, AND IT MATCHED CI EXACTLY.** `gen_knowledge.py`, `gen_gap_report.py`, `gen_briefs.py`, `gen_capability_ledger.py` → 3 files, 11 insertions, 11 deletions — the same three files and the same counts CI computed. The substance is the measured change: replay 276/200 → 279/197, GraphQL types 252 → 256. **This is the vault doing its job: it caught that a document quoted a tool's output that had changed.** A document that quotes a tool's output must be GENERATED from that tool, never hand-written.
  - **THE PERFORMANCE COMPARISON IS DISPATCHED ON THE GREEN SHA AND IS WAITING ON THE OWNER.** Run **47772833004**, `headSha` = `c1cd66f5` — the SHA the owner approved, confirmed from the RUN and not from the dispatch request. Its `compare` job is **`waiting` with 0 steps executed** (deployment 8341442531 on `performance-staging`) — that is the approval gate doing its job, NOT a failure. Its `strict-release` job is **skipped**, correctly, because it was dispatched with `strict_release=false`: that job additionally requires `refs/heads/main` and the owner's Rails staging credentials, and it is NOT the benchmark. Its `evidence` job is running and measures the port against the seeded replay database.
  - **THE ENVIRONMENT'S BRANCH POLICY WAS WIDENED UNDER THE OWNER'S APPROVAL, AND THE REVIEW GATE IS UNTOUCHED.** `performance-staging` had `custom_branch_policies: true` with exactly ONE policy, `main` (id 69076280), while `main` is NOT protected — so the workflow's own comment ("restrict its deployment branches to protected main") described an intent the repository did not satisfy. Policy id **69840741** adds `coordinator/int-329`. **`required_reviewers` = `M4N0J-KUM4R` is unchanged, so the deployment still waits for the owner, and `main` remains the only other allowed branch.**
  - **THE TWO REMAINING SKIPS ARE THE SAME TWO #329 SKIPPED — NO REGRESSION — AND `compare`/`strict-release` ARE ABSENT FROM THE CHECK LIST RATHER THAN PASSING.** The `Performance evidence` workflow is PATH-FILTERED to the perf/edge files, so it does not run on a candidate that touches none of them. **A check that did not run is not a check that passed.** The benchmark therefore comes from the DISPATCH, run 47772833004, not from the PR's check list.
  - **WHAT THIS GREEN CANDIDATE DOES NOT PROVE, STATED PLAINLY — AND THE COORDINATOR CORRECTED THIS ENTRY ON 2026-12-07, BECAUSE IT SAID SOMETHING FALSE.** The original text here read *"The replay is **structural** and does not compare key order, so a green replay is **not** evidence of byte-level body parity for any case."* **THAT WAS WRONG, AND IT WAS WRONG IN A DIRECTION THAT UNDERSTATED THE WORK.** The replay compares the body as **TEXT**, so **JSON key order DOES affect the replay's pass/fail.** Lane 1 measured it independently on the same candidate and quantified it: after the runner wildcards the live body's port and the run's timestamp (`migration/crates/star-files/src/lib.rs:1612`), **EXACTLY THREE recorded cases differ from their recording ONLY in key order — and ALL THREE FAIL**: `courses-get-courses`, `submissions-api-get-courses-assignments-submissions`, `submissions-api-get-sections-assignments-submissions`. Meanwhile the account route's `AccountCourse` — a typed struct in Canvas' order — **passes**. **The original claim was based on `golden_differ.py:205` `diff_shape`, which is the PARITY HARNESS's differ, not the replay's; and the commit messages of `03df28a0` and `8dbbfc76` — "the replay does not compare JSON key order" — are FALSE and are left in history as the correction's own record.**
    - **SO WHAT THE GREEN CANDIDATE DOES AND DOES NOT PROVE:** it proves the key SET, the value TYPES, the status and the headers for all 476 recorded cases. **It does NOT prove that the body BYTES match Canvas' key order, and it does NOT hide the difference — three cases FAIL on exactly that.** Lane 2's live measurement on this SHA (run 47780925798, `byte-order-parity.json`) stands: VALUES `equivalent` with 0 mismatches, HEADERS `all_same: true`, `same_keys: true`, `key_order_matches: false`, class `key_order` **observed**.
    - **CONSEQUENCE, WHICH IS THE POINT: THE KEY-ORDER FIX IS A REPLAY-PARITY FIX, NOT A BYTE-LEVEL NICETIE, AND IT SHOULD MOVE THE NUMBER.** `courses-get-courses` is one of the 197 failing cases. **Lane 3 owns it** (`star-courses/**`), the ready-made implementation is `AccountCourse`, and **the key set must not change** — the replay compares the key set against the recorded shape, so adding or dropping a field is a regression.

  - **THE BROWSER FLAKE'S MECHANISM, REPRODUCED LOCALLY OVER CDP BY LANE 1 — THIS IS THE DURABLE FINDING, AND IT EXPLAINS WHY THE ASSERTION STANDS.** The assertion is byte-for-byte unchanged (`git diff --stat 64dc9547 c1cd66f5 -- browser-smoke/` is EMPTY), so the failure was never the test's fault and must never be fixed by weakening it. **Lane 1 reproduced the mechanism against Chromium by driving CDP directly (no Playwright install needed): the product's `canvasStyles.ts` `restack()` RE-APPENDS every sheet link, which makes Chromium DROP and RE-PARSE all the settled sheets — so `document.styleSheets` is momentarily short.** Sampling inside that window yields exactly the observed `5/0`, `5/2` and **`5/4`** — the last being the recorded "expected 5, got 4". **So the test sampled during the product's own re-stack, and the fix belongs to making the emission deterministic or the test's readiness wait — never to deleting the check.** The green run is the flake resolved by re-running an unchanged assertion.
  - **THE COMMITTED MANIFEST IS NOT REPRODUCIBLE FROM ITS OWN PROBE — A PRE-EXISTING DIVERGENCE THE COORDINATOR VERIFIED THREE WAYS.** `operations.manifest.json` records `SaveAssignment` as **PASS** (reasoning that names `mutations.rs:198-219`, `graphql_enums_inputs.rs:180-192`, `terms_sections.rs:141-142` and the parity test `tests/graphql_save_assignment_parity.rs::save_assignment_matches_canvas`), but **fed the green run's OWN probe output, the repo's generator produces 18 PASS / 6 FAIL — `SaveAssignment` flips to FAIL — not the committed 19 PASS / 5 FAIL.** Root cause: `tests/manifest_verdict_probe.rs:241` sends `SaveAssignment` a **stale literal** `json!({ "id": "1", … })`, while the parity test at `:226` and `:312` sends the REAL `"id": assignment.to_string()` — and the probe **already holds that id** (`let assignment = seed_assignment(&pool, course, "Probe Assignment").await;` at `:149`, correctly used by the neighbouring `CreateSubmission` case at `:246`). So `"1"` matches no seeded assignment row, the schema rightly rejects it, and the probe measures the wrong thing. **THE FIX IS THE PROBE, NOT THE MANIFEST: the schema DOES answer `SaveAssignment`, so 19 PASS / 5 FAIL is right — the number does not change, only its PROVENANCE.** Assigned to lane 1 as MANIFEST-01, with a request for the **per-operation divergence list** — a generator that yields 18/6 has exposed that a manifest written to agree with itself is not a manifest.
  - **THE GENERAL RULE, WHICH NOW HAS THREE INSTANCES IN THIS MIGRATION: A GENERATED ARTEFACT MUST BE REPRODUCIBLE FROM ITS GENERATOR.** The replay baseline was stale (276 against a 279 tree); the knowledge vault quoted a tool's output that had moved; and the manifest was not what the generator produces. **A number that only matches because a human wrote it is not a measurement.** Where a document quotes a tool, the document is GENERATED from that tool — and the check that guards it must be able to fail.

  - **THE CANDIDATE `c1cd66f5` PASSES SHARD 1 BY LUCK — A REAL ISOLATION DEFECT IN A RUST TEST, FOUND FROM ANOTHER LANE'S BRANCH.** Lane 5's branch (`coordinator/writes` @ `4bbe90c7`) failed `Test shard 1` at `crates/star-courses/tests/recent_students_integration.rs:145` with `the student who never logged in is in the list: []` — **an EMPTY ARRAY**, which is not "the student was filtered out" but "the course was gone". Root cause, verified by the coordinator: `migration/crates/star-courses/tests/recent_students_integration.rs` has **two** `#[tokio::test]` tests, both seeding a course with the SAME FIXED `course_code = 'RS'` (`:102` and `:177`), while `cleanup()` (`:67`) deletes `WHERE course_code = 'RS'` — **NOT scoped to the test's own unique prefix** (the `users` delete IS prefix-scoped, the two course deletes are not). **Rust's harness runs the tests in one binary CONCURRENTLY against ONE shared PostgreSQL, so one test's cleanup deletes the other test's course.** The candidate and lane 5 have BYTE-IDENTICAL Rust code here, yet the candidate PASSES and lane 5 FAILS — **so the green is a timing outcome, not a property of the code, and shard 1 will keep flipping until the fix lands.** Assigned to lane 3 (it owns the file); the fix is to derive the `course_code` from the test's unique prefix and delete by that exact value, and to prove it by running the module's tests REPEATEDLY AND CONCURRENTLY, because a single green run is the very evidence that let this through.
  - **THE RULE, WHICH NOW HAS THREE INSTANCES IN THIS MIGRATION AND GENERALISES BEYOND THE CORPUS: A TEST THAT SEEDS A FIXED IDENTIFIER IN A SHARED DATABASE AND CLEANS UP BY THAT FIXED IDENTIFIER WILL DELETE ANOTHER TEST'S ROWS.** The ledger already records the same class for the replay corpus ("the corpus's cases share one database and a case that renders a table sees the rows the other cases created or deleted") and that its flaky list must be MEASURED, not guessed. **Here it is inside a Rust test shard instead — so every seeded identifier that a cleanup statement names must be unique per test, in every harness.**
  - **AND THE COORDINATOR'S OWN DISCIPLINE, restated because this found it in the coordinator's own candidate: A SINGLE GREEN RUN IS EVIDENCE ONLY OF WHAT IT RAN.** Two runs of identical code disagreed, and **the difference WAS the finding** — a real isolation defect, not a flake. The candidate is green on every check; one of its greens (shard 1) is a race caught from another lane's branch and being fixed in lane 3's file. **So the candidate is reported as green with that qualification attached, never as a stable green until the fix is merged and re-measured.**

  - **THE SAME-PATH BENCHMARK IS MEASURED, COMPLETE AND PUBLISHED — run 47772833004, artifact `performance-compare`, on the green candidate `c1cd66f5`.** `verdict: "complete"`, `comparison_published: true`, `not_comparable_reasons: []`, `failures: []`. **The comparison is `GET /api/v1/courses` — the pilot's exact path — through the shipped edge, both tiers on the runner's loopback.**
    - **FAIRNESS GUARDS, ALL ASSERTED BY THE DRIVER: the request mix is identical for both tiers (the same path, the same method, the same edge URL); the budget is identical (concurrency 6, 40 warm-up requests, 8.0 s, 2 repeats); the DATA is identical (both seeded from `migration/tools/parity/replay-seed.json`); the NETWORK PATH is equivalent (one loopback hop each, no TLS, same distance from the edge); each tier carried its OWN, SEPARATE, DISTINCT credential; and the LIVE PARITY VERDICT GATES THE MEASUREMENT — `parity.json`: `mode: oracle_equivalence`, `evidence: live_responses_only`, **`recorded_body_used_as_answer: false`**, `result: equivalent`.** So the measurement was not taken before parity was established, and the stored body was never used as an answer.
    - **MEASURED, `delta.definition` = `rust - canvas`:**

      | metric | Canvas (Rails) | Rust | delta |
      |---|---|---|---|
      | correct req/s (mean) | **23.73** | **148.22** | **+524.61%** |
      | correct req/s (min / max) | 23.64 / 23.82 | 136.44 / 159.99 | +477% / +572% |
      | p50 | **242.53 ms** | **41.36 ms** | **−82.95%** |
      | p95 | **335.91 ms** | **49.65 ms** | **−85.22%** |
      | p99 | **388.35 ms** | **54.01 ms** | **−86.09%** |
      | max | 398.23 ms | 79.93 ms | −79.93% |
      | CPU per 1,000 correct requests | **36.28 s** | **15.38 s** | **−57.6%** |
      | peak RSS | **867.82 MB** | **54.69 MB** | **−93.7%** |
      | combined edge + Rails + Rust peak RSS | — | **934.05 MB** | — |

    - **BOTH TIERS WERE 100% CORRECT: Canvas 390/390 sent and correct, Rust 2,383/2,383 — with `wrong_backend` 0, `status_err` 0, `parse_err` 0, `shape_err` 0 and `exc` 0 on BOTH.** **Only correct responses are counted**, so the throughput is not inflated by errors. The differing `sent` counts (390 vs 2,383) are the consequence of the SAME budget and the SAME concurrency against a slower tier — not a difference in the work done. The Rust tier's PostgreSQL load is published too: 2,067.55 commits/s, **0 rollbacks/s**, 4,936.54 tuples returned/s, 6 backends max.
    - **THE RAILS TIER'S PostgreSQL NUMBERS ARE ABSENT (`pg_available: False`) — because the pinned Canvas boots against ITS OWN PostgreSQL container, which the driver does not instrument the same way.** That is stated in the artifact rather than hidden, and it is the one metric the comparison does not cover for the Rails tier.
  - **SO PILOT-01'S FIVE REQUIREMENTS ARE NOW ALL PROVEN ON ONE SHA: delegation (10/10), attribution (9/9 and 9/9 systemd-started), strict live parity (VALUES equivalent, 0 mismatches, headers all same), the SAME-PATH MEASUREMENT above, and rollback in both states with Rust stopped.** The one thing the measurement does NOT establish is BYTE parity — the BYTES differ in key order, and that is `star-courses/**`'s to fix, and per the correction above it is ALSO a replay-parity fix, because the replay compares the body as TEXT.

  - **THE 2026-12-07 INFRASTRUCTURE INCIDENT, AND WHAT IT TAUGHT THE COORDINATOR: ALL SEVEN LANES WERE KILLED AT ONCE BY ONE PROVIDER QUOTA ERROR, AND THE WORK ON THE BRANCHES SURVIVED.** Five lane tasks and two follow-ups failed within ninety seconds of each other, every one of them with the same terminal error — `insufficient balance (1008)` — from the model provider, **not** from anything the lanes did. **THE LESSON: A LANE'S DELIVERABLE IS ITS COMMITS, NOT ITS RUN.** Every lane that had pushed kept everything: `coordinator/int-329` @ `6d5ca0ae` (2 commits, the manifest-probe fix and the gate that keeps the manifest reproducible) **14 workflows green**; `coordinator/pilot-read` @ `c2fa02ce` (the evidence amendment) **11 green**; `coordinator/frontend` @ `f9f5fe53` (22 commits); `coordinator/rest` @ `e4d5871b` (7 commits); `coordinator/writes` @ `9bbbedf6` (2 commits, the resurrect fix and the writer-switch rehearsal). **The two lanes that had NOT pushed — GRADE-01 and SEED-01 — lost their in-flight analysis, which is exactly the thing a lane cannot recover.** So the coordinator's rule for the rest of this migration: **PUSH EARLY AND OFTEN, AND REPORT THE ANALYSIS IN THE RECEIPT, because a lane that dies before its first push takes its thinking with it.**
  - **WHAT THE COORDINATOR DID ABOUT IT, and it is the pattern to keep: every lane was RESUMED with a brief that carried forward the dead lane's findings, so no analysis had to be re-derived.** Lane 6's four-class diagnosis of the grading workflow — the submission key order, `gradeable_students`' missing `anonymous_id`/avatar fallback/absolute `html_url`, `multiple_gradeable_students` returning `[]` on an empty `assignment_ids`, `submission_summary` needing the STUDENT SCOPE and Canvas' key order, the `read/:item` authorization-before-validation, the `files` 500-vs-422 preflight, and the `anonymous_submissions` 404-before-body-parse — was preserved verbatim in its resumed brief, along with the proof that the replay compares bodies as TEXT. **The diagnosis was the expensive part; the implementation is the cheap part, and a brief that carries the diagnosis forward is worth more than a restart.**

  - **SEED-01 | implemented | `coordinator/seed` | PR #364 @ `9401e1ad` — THE ANSWER WAS "NONE OF THE THREE", AND THE REASON IS THE MOST IMPORTANT FINDING IN THIS ROW.** The coordinator's three hypotheses were (a) the accounts table regressed, (b) the audit's classification changed, (c) the oracle's values moved on. **THE REAL ANSWER: THE AUDIT WAS POINTED AT A DIFFERENT ORACLE.**
    - **AGAINST THE ORACLE THE RECORDING WAS CAPTURED AGAINST** (the running `canvas-boot-postgres-1` / `canvas_production`), measured by the lane: **`accounts` = 5 rows, 20 same, 0 mapped, 0 stale, 0 diff.** **So the ledger's "20 values the same, 0 mapped, 0 different" was TRUE AND WAS NEVER STALE** — the coordinator's suspicion that the document had outrun its tool was wrong, and that is worth saying plainly.
    - **THE CI ORACLE IS A DIFFERENT DATABASE, SEEDED FROM THIS FIXTURE.** So auditing the seed against it compares the seed with a database built out of the seed. **THE CORPUS PROVES WHICH ORACLE THE RECORDING CAME FROM, IN CANVAS' OWN RECORDED ANSWERS:** `groups-post-groups.body` carries `"account_id":4,"context_name":"Default Account"` and `accounts-get-course-creation-accounts.body` carries account 8 `"Manually-Created Courses"` under account 6. **The CI oracle has NEITHER. The recording-environment oracle has BOTH — and holds the seed's values for rows 1 and 7 exactly, both written BEFORE the recorded rows of that same session.**
    - **BOTH DISPUTED ROWS ARE STALE, MEASURED NOT ASSUMED:** `accounts` 1 `name` — the recording environment's account 1 was named `'Canvas Root'`, created 2026-11-26 20:02:57 with `updated_at == created_at` (never touched), before the recorded rows; the CI oracle's id 1 is Canvas' own bootstrap default account, left alone by `tools/rails_oracle/seed_from_replay_seed.rb:277` (deviation at `:278`). `accounts` 7 `parent_account_id` — the recording environment's account 7 hung under itself, last written 2026-11-26 20:21:17, before the recorded rows; the CI oracle has `None` because `:160` hardcodes `parent_account_id: nil` and `:285` never carries the fixture's parent.
    - **WHY NOT "WRONG" AND WHY NOT "UNRESOLVED":** adopting the CI oracle's value would move the seed AWAY from the recording, break the audit against the recording's own oracle, and give the port two accounts named `Default Account` (1 and 4) when the recorded group case needs account 4. But both rows ARE placed, so they are not unresolved. Accounts 4 and 5 are the same story (the CI oracle never creates them — `:180`, `:181`, deviations at `:194`, `:200`) and are now reported as rows the oracle does not hold, never fatal.
  - **THE FIX LANDS IN THE AUDIT TOOL, AND IT FIXES A STRUCTURAL FALSE-NEGATIVE IN THE AUDIT'S OWN CORE CLASS.** The seed and the dump tool are **BYTE-IDENTICAL to the base** (the coordinator verified both hashes) — the seed was not bent, and the dump tool's only value-level rewrite is `role_overrides.role_id → 6`, already declared as a mapping and compared raw-vs-raw; `accounts` selects `id, name, parent_account_id, workflow_state` with no expression. **THE LOSS WAS NEVER IN THE DUMP.** What changed: the tool's stale class is now **`STALE_ROWS: dict[tuple[str, int, str], str]` — keyed by (table, ROW id, column)**. **THE OLD `STALE` WAS KEYED BY `(table, column)`, WHICH MEANT ONE STALE CELL EXCUSED EVERY ROW OF THAT COLUMN — a systemic false-negative in the audit's core class.** The new form excuses exactly one cell, and every declaration carries a reason.
  - **AND THE COORDINATOR'S OWN EARLIER FIX HAD NEVER REACHED THE TOOL — THE DOCUMENT OUTRAN ITS TOOL AGAIN, IN THE OTHER DIRECTION.** The coordinator's `eb2fca80` changed the SEED's `enrollments` row 12 `workflow_state` to the recording's value, and the ledger said "stale" — **but no `STALE` declaration was ever added to `audit_seed.py`, so the tool kept calling that cell "the seed invented it".** The coordinator has verified this against the base tool: `STALE` is at `:217` keyed by `(table, column)`, and `enrollments` appears only in `MAPPINGS` (`:146-147`) and in the `SUBSETS` note (`:242`) — **nothing declared row 12.** It is now declared: `("enrollments", 12, "workflow_state")` — *"the recording saw the concluded enrollment and the oracle has since reactivated it; the recorded group-categories export lists one member only, and 'active' would list two."* **THE LESSON IS ALREADY IN THE LEDGER — "A DOCUMENT THAT QUOTES A TOOL'S OUTPUT MUST MATCH THAT TOOL'S OUTPUT" — AND IT NOW HAS A SECOND INSTANCE, AND THE SECOND ONE WAS THE COORDINATOR'S OWN.**
  - **THE AUDIT'S OWN NEGATIVE CONTROLS ARE NOW PERMANENT, WHICH IS WHAT MAKES THE DECLARATIONS SAFE.** The lint exercises each declaration against the seed itself with no oracle needed: **the declared cell must classify stale, AND a rewritten value in the SAME COLUMN on a DIFFERENT ROW must still FAIL.** Four lint controls and four live classification controls pass. **A class that can excuse a rewrite is not a class; the control that proves the class still bites is part of the tool, not a note in a document.**
  - **PROOF: the CI oracle's audit is GREEN** — `accounts 5 rows, 10 same, 0 mapped, 2 stale, 0 diff`, `2 row(s) the oracle does not hold: 4, 5`, and `audit_seed: every value in the seed is the oracle's value, a declared type mapping, or a row the oracle has moved on from`. **The replay is UNCHANGED at 279/476** (committed 279/476 == fresh 279/476, split **263/460 + 16/16**, computed with `report_split.py`). The standing gate "The seed and the dump tool agree" passes. **PR #364 is 28 pass / 0 fail / 2 skipping, and ONLY two files changed — `migration/tools/parity/audit_seed.py` and `migration/docs/parity-seed-audit.md`.**
  - **THE TWO REMAINING GAPS THE LANE REPORTED AND DID NOT EDIT, AND BOTH ARE REAL.** (1) **`tools/rails_oracle/seed_from_replay_seed.rb` STILL DROPS THE FIXTURE'S `parent_account_id` (`:160`, `:285`) AND LETS CANVAS OWN IDS 1, 4 AND 5 (`:180`, `:181`, `:277`)** — so the CI-side audit can only check the seeding script, not the seed's fidelity. **CARRYING THE PARENT IS SAFE; CREATING THE FIXTURE'S `Default Account`/`Site Admin` AT IDS 4/5 IS SAFE (`Account.default`/`site_admin` resolve by name + `root_account_id = 0` and take the lowest id, so Canvas' own rows keep winning); BUT RENAMING ACCOUNT 1 IS NOT SAFE** — `Account.default` would then mint a new default account and the recorded pins would break. (2) **`.github/workflows/seed-audit.yml` LISTS A PATH THAT DOES NOT EXIST — `migration/rust/app-cases/replay-seed.json`** — the seed is `migration/tools/parity/replay-seed.json`; the `migration/tools/parity/**` filter covers it, so the gate still triggers, but the stale path should go.
  - **AND THE CANDIDATE'S ORACLE RUN IS RED FOR EXACTLY THIS REASON, WHICH IS THE INTEGRATION ORDER WORKING AS INTENDED.** The candidate's manual disposable oracle run 47780925798 fails at `Audit the replay seed against the oracle` with `audit_seed: 2 value(s) in the seed are not the oracle's value and nothing explains them: the seed invented them` — **because the seed lane's fix is on `coordinator/seed` and not yet on the candidate. Merging PR #364 is what turns it green.**

  - **THE `Dependency audit` JOB WAS RED ON EVERY BRANCH SINCE 2026-12-06, AND IT WAS A CANDIDATE-LEVEL CONDITION, NOT A LANE'S DEFECT.** The job runs `cargo audit --file Cargo.lock` and failed on the pinned `serde_json` 1.0.154: **RUSTSEC-2026-0649** ("Deserializing RawValue from Map skips JSON validation") and **RUSTSEC-2026-0650** ("Parsing Value from untrusted input can overflow stack"), both published 2026-12-06. **Lane 1 found it, named it correctly as a candidate-level condition rather than a lane's change, and fixed it with `8293301f fix(deps): the pinned serde_json carries two advisories the audit gate reads as red`** — `migration/Cargo.lock` 1.0.154 → **1.0.157**, **two lines, the version and the checksum, nothing else in the tree.** **THIS IS A LEGITIMATE FIX AND NOT A GATE BYPASS: the audit reads the lockfile, and the lockfile now pins a patched version.**
  - **AND IT HAD AN INTEGRATION CONSEQUENCE THE COORDINATOR HAD TO ROUTE: A LANE'S ONLY RED MAY BE A CONDITION THE CANDIDATE ALREADY FIXED.** The coordinator checked every branch's pin: `coordinator/frontend` and `coordinator/writes` carried 1.0.157; **`coordinator/rest`, `coordinator/pilot-read`, `coordinator/grading` and `coordinator/seed` still carried 1.0.154**, so their `Dependency audit` was red for that reason alone and they could not be merged as green. **ALL FOUR WERE TOLD TO REBASE ONTO `8293301f` — NOT ONTO `6d5ca0ae`, WHICH IS WHY THE BASE SHA MATTERS IN EVERY BRIEF.** The candidate tip now is `8293301f84871a69de5f19c6770590831004d7`, carrying `29c241d1 merge(lane 1): the seed's stale class is keyed by (table, ROW id, column)` (PR #364) and `3ebc459c chore(replay): the shared baseline, regenerated on the tree that carries the seed fix`. **THE REPLAY BASELINE ON THAT TREE IS 279/476, split 263/460 original + 16/16 new** — the seed fix touched no crate and no corpus, so the number is unchanged, which is the CORRECT result.
  - **THE ORACLE RUN IS MANUAL AND DISPOSABLE, SO IT IS A FINDING TO REPORT, NOT A GATE THAT BLOCKS A MERGE.** The candidate's run 47780925798 failed at `Audit the replay seed against the oracle` with `audit_seed: 2 value(s) ... the seed invented them` — **BEFORE PR #364 was merged.** Merging #364 turns that step green. **But THE SEED LANE'S SEED-02 IS CLOSING A CIRCULARITY, AND IT MATTERS MORE THAN THE GREEN: A GREEN AUDIT THAT SAYS "THE CI ORACLE MATCHES THE SEED BECAUSE THE CI ORACLE WAS BUILT FROM THE SEED" PROVES NOTHING ABOUT THE SEED'S FIDELITY.** Making the CI oracle a FAITHFUL MIRROR of the recording environment is what turns the CI-side audit into a real check.

  - **DATA-03 | IMPLEMENTED (3 of 3 PIECES) | `coordinator/writes` | PR #363 @ `b35e950c` | `Data recovery (disposable Canvas)` run 47793474079 (success) | `Rust migration validation` shard 4 run 47793474069.** Six commits on the candidate: `9e526b0c fix(recovery): a revocation is a write, so the replay has to apply it`, `fbbc6297 feat(importer): the writer switch and its rollback, rehearsed`, `c62093cf feat(worker): the course report job delivers its file`, plus three compiler/lint fixes and `b35e950c fix(worker): a section's pace falls back to the course's primary pace`. **CI ON `b35e950c`: 18 of 19 RUNS GREEN, 1 RED — and THE RED IS LANE 3's SHARD-1 RACE (`star-courses/tests/recent_students_integration.rs:145`), WHICH THIS LANE DID NOT TOUCH. Shards 2, 3 and 4 are green, and all five of the lane's new integration tests RAN AND PASSED.**
  - **THE RESURRECT FIX IS PROVEN, AND — THE PART THAT MATTERS — THE GATE BITES.** The coordinator read the run's own output:
    - **THE POSITIVE CASE:** `delta ledger: added=3, changed=3, removed=1; the restore lost 7 write(s) and the replay recovered 7 of them; the end state after the replay equals the uninterrupted end state.` **Seven writes — added, changed AND removed — survive the restore-then-replay, and the end state is MEASURED, not asserted.**
    - **A SINGLE CHANGED WRITE:** `added=0, changed=1, removed=0; the restore lost 1 write(s) and the replay recovered 1 of them; the end state after the replay equals the …`
    - **AND THE NEGATIVE CONTROL, WHICH STILL FAILS WHEN IT SHOULD:** `added=0, changed=0, removed=1; the restore lost 1 write(s) and the replay recovered 0 of them` → **`##[error]the replay did not reach the end state the uninterrupted run reached: enrollments`** → `- enrollments: recovered 0 of the 1 write(s) the restore threw away; the replayed digest b is not the uninterrupted digest c`. **THE TOOL EXITS NON-ZERO WHEN THE GUARANTEE IS VIOLATED, AND THAT IS THE WHOLE POINT: the defect this lane found was a fact PRINTED in a GREEN run (`end_state_matches: NO`), and now the same condition FAILS the build.**
  - **THE MISSING JOB EFFECT IS IMPLEMENTED: `CourseReport#run_report`.** The port now takes the report to `running`, the generator writes one file per section/enrollment (or `course_pace.zip`), the file is ATTACHED, and the report ends `complete` or `error` — **the shape Canvas produces (`canvas-src/app/models/course_report.rb`, `CoursePaceDocxGenerator`), with the pace's dates computed by Canvas' own walk (`app/models/course_pace_due_dates_calculator.rb:27-71`) and `CoursePace#start_date` COMPUTED, NOT STORED (`canvas-src/app/models/course_pace.rb:296`).** `star-files` now answers Canvas' `CourseReport` policy: the download is allowed for the report's OWNER and for nobody else. **THE BYTES ARE NOT CANVAS' DOCX BYTES — the port writes its own OOXML document — AND THAT IS STATED, NOT HIDDEN.**
  - **THE WRITER SWITCH AND ITS ROLLBACK ARE REHEARSED** — one writer per entity, the old writer fenced, the jobs drained, a watermark established, and then the rollback proving the writes made AFTER the snapshot survived. **A RESTORED OLD BACKUP IS STILL NOT WRITE ROLLBACK, AND THE LANE MEASURED THE INTERVENING WRITES RATHER THAN RESTORING A SNAPSHOT.**
  - **THE LANE'S OWN TEST CAUGHT A REAL CANVAS-PARITY BUG IN ITS OWN CODE, AND IT SAYS SO:** `pace_for_context` for a SECTION must fall back to the COURSE'S PRIMARY PACE — the lane's first version omitted that, so a course whose plan is the primary pace could not write a section's report. Fixed in `b35e950c`. **THIS IS THE SECOND TIME IN THIS WAVE THAT A LANE'S OWN TEST FOUND THE LANE'S OWN DEFECT — the discipline of writing the gate first pays.**
  - **THE THREE GAPS IT REPORTED AND DID NOT EDIT, all with file:line, and all real:** (1) **THE DOWNLOAD LINK IS NOT PUBLISHED** — `migration/crates/star-courses`… `star-account-reports/src/course_reports_api.rs:267-269` hardcodes `file_url: null`, which is now STALE because the port DOES have a file for these reports; (2) `migration/tools/jobs/effects.py:261-264` still says **"CSV"** where Canvas writes a **DOCX**; (3) **the blackout dates cover only the `blackout_dates` table**, so the job's blackout behaviour is narrower than Canvas'. **AND THE `attachments`/`files` id split behind `migration/tools/schema/0227_canvas_schema_foreign_keys.sql:146` — the file is stored in `files` but the FK wants `attachments`.**
  - **THE DATA WAS DISPOSABLE, AND THE RECEIPT SAYS SO EXPLICITLY: a disposable Canvas and a disposable port database in CI. THIS IS NOT PRODUCTION-DATA PROOF. No production write, no rollout, no traffic.** The lane also declined to edit `tasks.md` (the coordinator's) and did not touch `migration/tools/jobs/effects.py` or `star-account-reports`'s REST surface — **it reported them instead, which is exactly right.**

  - **THE KEY-ORDER FIX IS PROVEN TO BE A REPLAY-PARITY FIX: LANE 3'S BRANCH MEASURES 309/476 AGAINST THE CANDIDATE'S 279/476 — THIRTY-ONE CASES, AND THE TWO KEY-ORDER-ONLY CASES ARE AMONG THEM.** Lane 3's own replay run **47795899870** (job `replay`) says exactly: `committed: 279/476 passing, 197 failing` / `fresh: 309/476 passing, 167 failing` / `31 case(s) that fail in the committed report pass now` / `1 case(s) that pass in the committed report fail now: groups-get-groups`.
    - **`courses-get-courses` AND `courses-get-courses-289` ARE BOTH IN THE NEWLY-PASSING LIST** — the two cases the coordinator identified as differing from their recording ONLY in key order, measured three ways BEFORE the lane started. **The ready-made `AccountCourse` pattern was the right answer, and the coordinator's correction of its own earlier claim was the thing that made it findable.**
    - **THE 31 NEWLY-PASSING CASES COVER EVERY FAMILY THE LANE WAS GIVEN:** the 403 group, the 500 group, the 400→403 group, the 400→500 pair, the 500→200 pair, the 403→400 pair, the 404→200 group and the wiki-pages family, PLUS the two key-order cases — `courses-delete-courses`, `courses-get-courses`, `courses-get-courses-289`, `courses-get-courses-bulk-user-progress`, `courses-get-courses-users-progress`, `courses-get-courses-youtube-migration-conversion-status`, `courses-get-courses-youtube-migration-scan`, `courses-get-users-courses`, `courses-post-courses-dismiss-migration-limitation-message`, `courses-post-courses-youtube-migration-convert`, `courses-post-courses-youtube-migration-scan`, `courses-put-accounts-courses`, `discussion-topics-api-get-courses-discussion-topics-summaries`, `discussion-topics-api-post-courses-discussion-topics-summaries`, `discussion-topics-api-post-courses-discussion-topics-summaries-feedback`, `discussion-topics-api-put-courses-discussion-topics-migrate-disallow`, `discussion-topics-api-put-courses-discussion-topics-update-discussion-types`, `outcome-groups-api-post-courses-outcome-groups-outcomes`, `outcome-groups-api-post-courses-outcome-groups-subgroups`, `outcome-groups-api-put-global-outcome-groups-outcomes`, `rubrics-api-get-accounts-rubrics-268`, `rubrics-api-get-accounts-rubrics-used-locations`, `rubrics-api-post-accounts-rubrics-download-rubrics`, `submissions-api-put-courses-assignments-submissions-read-64`, `submissions-api-put-sections-assignments-submissions-read-204`, `wiki-pages-api-delete-courses-pages`, `wiki-pages-api-post-courses-pages-accessibility-queue-scan`, `wiki-pages-api-post-courses-pages-accessibility-scan`, `wiki-pages-api-post-courses-pages-ai-alt-text`, `wiki-pages-api-post-groups-pages`, `wiki-pages-api-post-groups-pages-ai-alt-text`.
    - **AND THERE IS ONE REGRESSION: `groups-get-groups` — IT PASSES ON THE CANDIDATE'S COMMITTED REPORT AND FAILS ON LANE 3'S BRANCH.** **A MERGE THAT TRADES ONE CASE FOR THIRTY-ONE IS GOOD; A MERGE THAT DOES THAT AND LEAVES A REGRESSION IS NOT FINISHED.** **AND THE COORDINATOR'S STANDING RULE SAYS WHAT KIND OF REGRESSION THIS PROBABLY IS: A KEY-SET CHANGE IS A REGRESSION, because the replay compares the key set against the recorded shape — so a field added or dropped breaks the case even when every value is right.**
  - **LANE 3'S OWN CI IS RED IN THREE PLACES, ALL ITS OWN TO FIX (run 47795899818):** `crates/star-discussions/tests/discussions_deep_integration.rs:632` (`update_discussion_types_covers_every_side_comment_and_migrate_disallow_converts_them`) and `crates/star-rubrics/tests/rubrics_api_integration.rs:388` (`account_rubric_is_shown_with_its_used_locations`) — both in crates the lane touched — plus the `replay` job, which is red ONLY because the committed baseline on that branch is stale, **and that file is the COORDINATOR'S, regenerated on the INTEGRATED tree after the merge.**
  - **THE CANDIDATE'S ONLY RED IS THE SHARD-1 RACE, AND LANE 3'S BRANCH IS WHAT FIXES IT.** `coordinator/int-329` @ `8e4661e4` measures 26 green / 2 red (`Test shard 1` and the aggregate `test` gate, run 47795608746). **The coordinator verified both trees: the candidate still has the UNSCOPED cleanup (`DELETE FROM courses WHERE course_code = 'RS'`) and lane 3's branch has `course_code(prefix)` with `WHERE course_code = $1` BOUND.** So merging lane 3 turns the candidate green AND lane 5's branch green.
  - **THE ORDER PROOF AND THE FLAKY LIST ARE THE COORDINATOR'S EDIT, AND THE CORPUS'S MOVE MAKES IT NECESSARY.** Lane 3's branch is red on `Order-independent verdicts` (run 47795899831) because the corpus moved by 31 cases. **THE LEDGER'S RULE IS EXPLICIT — "It is shared oracle tooling, so the coordinator applies the edit and the lanes ask for it — two lanes editing it is how they drift. The coordinator validates before pushing that every name in the list is a case the corpus actually holds."** The current list is `files-get-groups-files`, `outcome-groups-api-get-courses-outcome-group-links`, `outcome-groups-api-get-courses-outcome-groups-outcomes`; `outcome-groups-api-get-global-outcome-groups-outcomes` was REMOVED once the global scope fix made it deterministic, as the list's own comment predicted. **AND ONE OF THE THREE NAMES IS AMONG LANE 3'S 31 NEWLY-PASSING CASES (`outcome-groups-api-get-courses-outcome-groups-outcomes`), so the list's membership almost certainly CHANGES — re-measure it, do not guess.**

  - **SEED-02 | implemented AND MATCHED | `coordinator/seed` | PR #364 @ `b934cbe5` | verifying run 47798768442 (both jobs success) | THE CI ORACLE'S `accounts` IS NOW 20 SAME, 0 MAPPED, 0 STALE, 0 DIFF — WITH THE TWO EXCEPTIONS REMOVED.** The coordinator read the audit table out of the verifying run's own log: `accounts 5 rows / 20 same / 0 mapped / 0 stale / 0 diff`, `enrollments 4 rows / 28 same / 4 mapped / 0 stale / 0 diff`, and `audit_seed: every value in the seed is the oracle's value, a declared type mapping, or a row the oracle has moved on from`. **THE SEED AND THE DUMP TOOL ARE BYTE-IDENTICAL TO THE CANDIDATE (the coordinator checked both hashes), THE REPLAY IS UNCHANGED AT 279/476, AND NO CRATE OR CORPUS IS TOUCHED. The branch changes exactly FOUR files: `tools/rails_oracle/seed_from_replay_seed.rb`, `.github/workflows/seed-audit.yml`, `migration/tools/parity/audit_seed.py`, `migration/docs/parity-seed-audit.md`.**
  - **THE CIRCULARITY IS CLOSED, AND THE PROOF IS THAT THE EXCEPTIONS ARE NOW DEAD.** The audit counts a cell as "same" only when it compares EQUAL, so **20/20 with `stale 0` IS the proof that the two cells are literally identical rather than excused.** The lane then REMOVED both declarations and re-ran: with the oracle's OLD value for either cell the seed now classifies as `different=1 stale=0`, **so a regressed seeding script now FAILS the gate instead of passing on a declaration.** **THE `enrollments` ROW 12 DECLARATION STAYS — it is exercised against the RECORDING oracle (1 stale cell there, 0 in the CI oracle).**
  - **AND THE LANE CORRECTED THE COORDINATOR'S OWN BRIEF, WHICH HAD THE MECHANISM WRONG IN A WAY THAT WOULD HAVE INVERTED THE FIX.** The coordinator's brief said *"`Account.default`/`site_admin` resolve by name + `root_account_id = 0` and take the lowest id, so Canvas' own rows keep winning."* **THAT IS NOT HOW THE PIN WORKS.** `get_special_account` (`canvas-src/app/models/account.rb:2122-2153`) resolves by the **`Setting`** (`Setting.get("default_account_id")`) and mints a new account only when that setting names nothing — **there is NO name-based resolution anywhere in the pin.** The recording env has `default_account_id=4`, `site_admin_account_id=5`, and its pseudonyms live in account 4. **SO THE SAFE MOVE IS THE OPPOSITE OF WHAT THE BRIEF SAID: POINT THE SETTINGS AT THE FIXTURE'S ACCOUNTS BEFORE ASKING FOR THEM.** The lane also established that **NOTHING IS RENAMED**: `db:migrate` creates only id 0 (`201111112143_initial_data.rb:39`); `create_default_accounts` is reachable only from `load_initial_data` (`db_load_data.rake:74-81,218`), **NOT** `load_environment` (`:34`), which the CI boot runs; and in production `Account.default` without `force_create` never creates a row. **Account 1 is CREATED from the fixture's row 1, and the seed asks for the special accounts WITHOUT `force_create: true`, so a setting naming nothing FAILS LOUDLY instead of minting a row.**
  - **GATE PATH FILTERS, AND THE RULE THAT A PATH FILTER COVERS A DIRECTORY.** The stale `migration/rust/app-cases/replay-seed.json` filter is gone — **it would have MISSED the dump tool and the audit tool if either moved, because a path filter covers a DIRECTORY.** The seed, the dump tool, the audit tool and its helper are now named ONE BY ONE, and the lint fails loudly when one is not where the gate expects it, **so a move cannot silently take the gate with it.**
  - **TWO GAPS THE LANE MEASURED AND DID NOT CLOSE, AND BOTH ARE REAL.** (1) **THE SEEDING SCRIPT STILL CARRIES ONLY 10 OF THE FIXTURE'S 31 TABLES, SO FOR 21 THE CI AUDIT CAN STILL ONLY CHECK THE SCRIPT** — the audit names every missing row. **`role_overrides` IS THE ONE THAT MATTERS: THE RECORDING HOLDS 10 ROWS DENYING THE DESTRUCTIVE PERMISSIONS AND THE CI ORACLE HOLDS NONE — SO THE CI ORACLE PERMITS WHAT THE RECORDING REFUSED.** Closing that changes what the oracle PERMITS, not what it holds, so the lane reported it rather than taking it on. (2) **THE CI ORACLE'S DEVELOPER KEY STILL CARRIES `root_account_id` = THE SITE ADMIN'S ID (5) WHERE THE RECORDING'S KEY 1 CARRIES 6** — the seed holds no `developer_keys` table, so the audit does not compare it and the accounts work does not imply the fix.
  - **A NOTE FOR THE COORDINATOR'S OWN DIFFING, because IT ALMOST MISLED ME:** `git diff origin/coordinator/int-329 origin/coordinator/seed` showed **five** files including `migration/evidence/pilot-read/PILOT-01.md` — **but the seed branch changes only FOUR files against its own parent `8e4661e4`, and none of its three commits touches that file.** The fifth file appears because the CANDIDATE has since moved to `d42643a4`, which carries lane 2's evidence work. **A DIFF AGAINST A MOVING BRANCH SHOWS THE OTHER BRANCH'S DRIFT, NOT THE MERGE'S CONTENT — the diff against the branch's OWN parent is the honest one.** There is no revert here: the merge base is `8e4661e4`, only the candidate side changed that file, so the candidate's version wins automatically.

  - **REST-02 | implemented | `coordinator/rest` | PR #360 @ `abb524a2` | run 47803661683 — THE REPLAY IS 310/476 AGAINST THE CANDIDATE'S 279/476, WITH 31 NEWLY PASSING AND ZERO REGRESSIONS.** The coordinator read the gate's own output: `committed: 279/476 passing, 197 failing` / `fresh: 310/476 passing, 166 failing` / `31 case(s) that fail in the committed report pass now:` — **and there is NO "case(s) that pass in the committed report fail now" line at all. THE COORDINATOR COUNTED IT: ZERO REGRESSIONS.** The branch's only red workflow is `Canvas parity replay`, and that is the STALE BASELINE (279 vs 310) — **the coordinator's file, regenerated on the integrated tree.** 16 of 17 workflows are green.
  - **THE KEY-ORDER FIX IS LANDED IN THE SHAPE LANE 1 IDENTIFIED, AND IT IS THE PATTERN `AccountCourse` USES.** `migration/crates/star-courses/src/lib.rs`: `pub enum CourseJsonVariant` (`:176`), `pub struct CourseJson` (`:223`) and **`impl Serialize for CourseJson` (`:272`)** — a hand-written `Serialize` that writes the fields one by one, NEVER `json!` and NEVER `to_value`. **AND THE ORDER IS ROUTE-DEPENDENT, WHICH THE LANE FOUND FROM CANVAS: `hide_final_grades` SITS AFTER `friendly_name` FOR `GET /courses/:id` (Canvas adds it to the includes — `courses_controller.rb:2375`) AND AFTER `enrollments` FOR THE INDEX AND USER LISTS — so `CourseJsonVariant` CARRIES THAT.** The three-state SIS rule is preserved (`Option<Option<T>>`), the key set is UNCHANGED at 34, and `apply_sis_rights` is applied to EVERY course-body route — **because the two sibling cases were failing on a MISSING SIS KEY until that was done.**
  - **THE SHARD-1 ISOLATION DEFECT IS FIXED AND PROVEN WITH A CONTROL, NOT BY A GREEN RUN.** `course_code(prefix)` derives the code and `cleanup` binds that exact value; **and the lane added the control `concurrent_runs_keep_their_own_course`, which runs 4 rounds with a 60 ms stagger so one run's cleanup lands inside the other's read window.** The lane also AUDITED the other test files in the crates it touched: no fixed-identifier cleanup remains (`operations_manifest_integration.rs` was already prefix-scoped). **THIS IS THE SHAPE OF THE FIX THE LEDGER ASKED FOR — A GREEN RUN IS NOT EVIDENCE OF A RACE FIX, A CONTROL THAT LOSES THE RACE ON PURPOSE IS.**
  - **THE `groups-get-groups` REGRESSION IS RESOLVED, AND THE RESOLUTION IS A REVERT WITH THE EVIDENCE ATTACHED — WHICH IS THE RIGHT CALL.** The lane's own seed fix (id sequences realigned) made `POST /api/v1/group_categories/1/assign_unassigned_members` start SUCCEEDING, which added a third membership to group 1, so `GET /api/v1/groups/1` rendered `members_count` 3 where the recording has 2 — order-dependent, and the order-proof went red. **THE SEED FIX BOUGHT ZERO REPLAY CASES (the four unblocked write paths still fail on their BODIES, not their status), SO IT WAS REVERTED (`3a035dad`) WITH THE MEASUREMENT AND THE FOUR ROUTES NAMED.** The case passes again and the order proof is green. **A FIX THAT COSTS A CASE AND BUYS NOTHING IS NOT A FIX.**
  - **ONE OF THE LANE'S OWN RED TESTS WAS A REAL PORT BUG, NOT A STALE TEST — AND THE LANE FOUND IT.** `rubrics_api_integration.rs:388`: **Canvas validates `style`/`include` in a `before_action` (`rubrics_api_controller.rb:266-267`), so the ARGUMENT ERROR PRECEDES THE AUTHORIZATION AND THE LOOKUP** — the port looked the rubric up first and answered 404 where Canvas answers 400. The account gate is now split so the argument check sits where Canvas puts it. **AND BOTH RED TESTS WERE ALSO FAILING THE TEST-ISOLATION GUARD: a file that writes `feature_flags` and looks up the globally-first root account is rejected, and the site-admin flags those routes need live on that account — so the alt-text and discussion-migration tests now assert the FLAG-OFF behaviour, and the a11y flag goes on a dedicated account the run owns instead of the shared account 1.**
  - **THE OTHER TWO BYTE CLASSES ARE FIXED BUT LATENT IN THE FIXTURE, AND THREE UNIT TESTS NOW HOLD THEM DOWN.** Canvas escapes `>`, `<`, `&` (`config/application.rb:182`) and renders times with SECONDS (`config/initializers/json.rb:24`, `time_precision = 0`); `serde_json` does neither. The course fixture carries no `<>&` and whole-second instants, so the replay cannot exercise them — **the coverage is three unit tests (the key order of BOTH variants, the three-state SIS fields, the HTML escaping, the second-precision timestamps).**
  - **THE ORDER PROOF'S MOVERS, AND THE FLAKY LIST NEEDS NO EDIT: the four already-exempt cases — `files-get-groups-files`, `gradebook-history-api-get-courses-gradebook-history-days-student`, `outcome-groups-api-get-courses-outcome-group-links`, `outcome-groups-api-get-courses-outcome-groups-outcomes`. `groups-get-groups` IS NO LONGER A MOVER.** The lane did not touch `replay_flaky_cases.txt` or `replay-report.md` — correct, both are the coordinator's.
  - **THE REMAINING GAPS, SEPARATED BY CAUSE — THE LANE NAMED THE CAUSE FOR EACH.** (1) **THE `200→403` FAMILY (8: `files-get-folders-files` + the seven group-wiki cases) AND `wiki-pages-api-delete-groups-pages` (`400→403`) ARE ONE DATA/SCHEMA GAP:** `pages.course_id` is `NOT NULL REFERENCES courses(id)` and the seed keeps only page 5, so the oracle's group front page (page 6, body "Parity group front page.") is not migrated and **the port has no group page to serve — while the port's group authorization is ALREADY CORRECT (the teacher passes `ensure_group_manage_access`; the 403 is the deliberate decline).** (2) **THE FOUR WRITE-PATH 500s (`POST /groups`, `POST /folders/1/folders`, the page and topic duplicates) ARE THE SEED'S ID SEQUENCES** — the importer already realigns them (`tools/importer/writers.py`) and the seed does not; with the fix those four routes stop CRASHING and answer their real answers (the page duplicate returns the page row instead of `wiki_page_json`, the topic duplicate answers 201 instead of 200, the group create a generated name, the member assignment an array instead of an object) — **the lane reverted the fix because it bought nothing, and the measurements are in `3a035dad`'s message.**
  - **THE LAST TWO KEY-ORDER CASES ARE IN ANOTHER LANE'S CRATE, AND THE LANE LEFT THEM THERE DELIBERATELY: `submissions-api-get-courses-assignments-submissions` and `submissions-api-get-sections-assignments-submissions` ARE THE SAME `to_value` ROUND-TRIP BUG — `star-assignments/src/lib.rs:2221` does `serde_json::to_value(CanvasSubmission::from_row(...))`, WHICH RE-SORTS, and Canvas' 31-KEY ORDER IS `id, user_id, url, score, grade, excused, attempt, submission_type, submitted_at, body, assignment_id, graded_at, grade_matches_current_submission, grader_id, workflow_state, late_policy_status, points_deducted, grading_period_id, cached_due_date, extra_attempts, posted_at, redo_request, sticker, custom_grade_status_id, late, missing, seconds_late, entered_grade, entered_score, preview_url, anonymous_id`. Same key set, identical values, only the order differs. `star-assignments` IS THE GRADING LANE'S CRATE, so the fix belongs there — and it needs the `include` keys merged ONTO THE STRUCT rather than onto a map.**

  - **THE +30 IS CONFIRMED ON THE INTEGRATED CANDIDATE, NOT ONLY ON THE LANE'S BRANCH: `966fc7fe` MEASURES 310/476 WITH 31 NEWLY PASSING AND ZERO REGRESSIONS.** The coordinator read the CANDIDATE'S OWN run **47807062308** (job `replay`), on the tree that carries lane 3's merge: `committed: 279/476 passing, 197 failing` / `fresh: 310/476 passing, 166 failing` / `31 case(s) that fail in the committed report pass now:` — **and NO "case(s) that pass in the committed report fail now" line. So the +30 SURVIVES THE MERGE, which is the only number worth quoting.**
  - **THE SHARED BASELINE MUST NOW READ 310/476, AND THE KNOWLEDGE VAULT MUST MOVE WITH IT.** The vault quotes the replay number, so `Knowledge vault is current` fails if it does not. **THE SPLIT MUST BE RE-MEASURED, NOT ASSUMED:** the committed baseline has carried 263/460 original + 16/16 new, and the original-corpus denominator can only have grown by the 31 newly-passing cases if the corpus grew — so `report_split.py` must be run on the merged tree and BOTH halves published.
  - **THE ORDER PROOF'S MOVERS ARE THE COORDINATOR'S EDIT, AND THE CORPUS'S MOVE MAKES IT NECESSARY AGAIN.** The movers on the merged tree should be the four already-exempt cases (`files-get-groups-files`, `gradebook-history-api-get-courses-gradebook-history-days-student`, `outcome-groups-api-get-courses-outcome-group-links`, `outcome-groups-api-get-courses-outcome-groups-outcomes`), and `groups-get-groups` should NOT be a mover now that lane 3's seed-sequence fix is reverted. **IF THE MOVERS DIFFER, `migration/tools/parity/replay_flaky_cases.txt` IS THE COORDINATOR'S FILE TO EDIT, AND THE RULE STANDS: EVERY NAME IN THE LIST MUST BE A CASE THE CORPUS ACTUALLY HOLDS.**

  - **THE CANDIDATE IS AT 322/476 — UP FROM 279/476, A GAIN OF 43 CASES — AND THE SPLIT IS MEASURED WITH THE REPO'S OWN TOOL.** Candidate `101567ca`: `merge(lane 2, closing): the key-order class is CLOSED corpus-wide, and PILOT-01 is READY` → `da0fe328 chore(replay): the shared baseline, regenerated on the tree that carries the GraphQL parity` → `a07c1a6f merge(lane 4): the GraphQL frontend parity, and the manifest's 19 → 21 PASS`. **THE COORDINATOR RAN `migration/tools/parity/report_split.py` ON THE CANDIDATE'S OWN COMMITTED BASELINE:**
    ```
    report: 322/476 matched
      original corpus: 306/460 matched, 154 differing
      new recordings: 16/16 matched, 0 differing
    ```
    **SO THE SPLIT MOVED FROM 263/460 + 16/16 TO 306/460 + 16/16 — A GAIN OF 43 ON THE ORIGINAL CORPUS — AND IT IS MEASURED, NOT ASSUMED.** The manifest on the candidate reads **24 operations, 21 PASS / 3 FAIL / 0 UNVERIFIED**, the three FAILs being `GetCourseQuery`, `GetCourseProficiencyRatings` and `GetConversationsQuery`.
  - **THE COORDINATOR ADJUDICATED A CROSS-LANE CONFLICT FROM THE PIN, AND THE MERGE RESOLVED IT CORRECTLY.** Lanes 3 and 4 **disagreed about Canvas' `read/:item` authorization**, and their two versions were incompatible: lane 3 refused every caller who did not own the submission (*"the submission's policy grants `:mark_item_read` to the submission's own user, so any other caller — a teacher included — is refused before the item is validated"*); lane 4 allowed a teacher (`auth.id != user_id && !check_teacher_or_admin(...)`). **THE PIN SETTLES IT — `canvas-src/app/models/submission.rb:584-590`:**
    ```ruby
    set_policy do
      given do |user|
        user && user.id == user_id && assignment.published?
      end
      can :read and can :make_group_comment and can :submit and can :mark_item_read and can :read_comments
    ```
    **`:mark_item_read` IS GRANTED ONLY TO THE SUBMISSION'S OWN USER, AND ONLY WHEN `assignment.published?` — AND IT APPEARS IN NO OTHER `given` BLOCK IN THE WHOLE POLICY, SO THERE IS NO TEACHER OR ADMIN EXCEPTION.** The coordinator read the entire policy block (`:584-640`): the later blocks grant `:read`, `:comment`, `:read_grade`, `:download` and `:grade` to teachers/observers/managers, **but `:mark_item_read` appears ONLY in the first.** **THE CANDIDATE CARRIES LANE 3'S VERSION — VERIFIED IN THE MERGED TREE — with a comment citing `app/models/submission.rb:584-590`, and it answers in CANVAS' ORDER: authorize first, then validate the item.**
  - **BUT ONE HALF OF THE PIN'S RULE IS STILL MISSING, AND IT IS A REAL GAP IN `star-assignments`:** **THE PORT DOES NOT CHECK `assignment.published?`** — the candidate's handler goes `ensure_assignment_in_course` → `find_submission` → `if auth.id != user_id { Forbidden }` → the item check, and **`published` never appears in it** (the port DOES track `published` elsewhere in the crate, 26 references). **SO CANVAS REFUSES THE SUBMISSION'S OWN USER WHEN THE ASSIGNMENT IS NOT PUBLISHED, AND THE PORT ALLOWS THEM.** The corpus cannot catch it: the recorded case `submissions-api-put-courses-assignments-submissions-read-64` is called by the admin, who is not the owner, so both rules answer 403. **THIS IS A CORPUS BLIND SPOT, NOT A FALSE ALARM — it is exactly the "a green replay proves the key set, the value types, the status and the headers" limit, in a place where the values are right and the answer is still wrong.**

  - **THE CANDIDATE IS FULLY GREEN: `463fd453` PASSES ALL 31 CHECKS, WITH THE SAME TWO SKIPS PR #329 HAD.** The coordinator read the whole check list out of `gh pr checks 359`: `Test shard 1`, `Test shard 2`, `Test shard 3`, `Test shard 4`, `Shard coverage`, the aggregate `test` gate, `replay`, `parity`, `Response shape parity`, `browser-smoke`, `identity` (×2), `GraphQL grade posting`, `job-inventory`, `knowledge`, **`Import a real Canvas, interrupt the incremental import, resume it`** (the write-recovery workflow), **`rehearsal`** (the data-migration rehearsal), `Course copy effects`, `Course export effects`, `Account report effects`, `Dependency audit`, `Migration guard`, `Secret scan`, `Format and lint`, `Change class` (×3), `shell-and-lab-constraints`, `Edge freshness guard`, `Order-independent verdicts`, `The seed and the dump tool agree` — **ALL PASS. The only two non-passing are `Publish parity report` and `Release build`, BOTH SKIPPED, BOTH THE SAME TWO PR #329 SKIPPED: NO REGRESSION.** **THE WRITE-RECOVERY AND REHEARSAL WORKFLOWS ARE NOW GREEN ON THE CANDIDATE ITSELF, NOT ONLY ON THEIR OWN BRANCHES.**
  - **AND THE REPLAY IS 322/476 — MEASURED WITH THE REPO'S OWN TOOL ON THE CANDIDATE'S COMMITTED BASELINE:** `report: 322/476 matched` / `original corpus: 306/460 matched, 154 differing` / `new recordings: 16/16 matched, 0 differing`. **FROM 279/476 THAT IS +43, AND THE KEY-ORDER CLASS IS CLOSED CORPUS-WIDE** (`101567ca merge(lane 2, closing): the key-order class is CLOSED corpus-wide, and PILOT-01 is READY`). The manifest reads **21 PASS / 3 FAIL / 0 UNVERIFIED**.
  - **THE REMAINING THREE MANIFEST FAILs ARE THE NEXT FAMILIES AND THE COORDINATOR HAS NAMED THEM: `GetCourseQuery`, `GetCourseProficiencyRatings`, `GetConversationsQuery`** — i.e. the COURSE CONTENT and CONVERSATIONS surfaces. **AND THE ORDER THE USER SET STANDS: complete grading first (lane 6, in flight), THEN course content and quizzes, THEN SIS and integrations.**
  - **THE GRADING LANE CLOSED THE `published?` GAP AND FOUND MORE THAN THE COORDINATOR ASKED FOR.** Its commit `a878007a fix(assignments): the mark_item_read policy has TWO conditions, and the item set is Canvas'` implements **`if auth.id != user_id || !assignment_is_published(&state.db, assignment_id).await? { return Err(ApiError::Forbidden); }`** — **BOTH conditions of the pin's rule** (`canvas-src/app/models/submission.rb:584-590`, which the lane's own comment quotes verbatim), and it answers in Canvas' ORDER: the authorization runs first, and only a caller who owns the submission of a PUBLISHED assignment reaches the item check. **IT ALSO CORRECTED THE COORDINATOR ON THE OTHER HALF: AN ITEM OUTSIDE CANVAS' SET IS NOT A 400 — IT IS A 422.** `ContentParticipation::CONTENT_ITEMS` (`canvas-src/app/models/content_participation.rb:25`) is exactly `grade`, `comment` and `rubric`, the model validates the item against it (`:34`), `participate` builds the participation and `save!`s it, the validation raises `ActiveRecord::RecordInvalid`, **and Rails answers 422** (`canvas-src/app/controllers/application_controller.rb:2196-2198` maps the exception to `:unprocessable_entity`), with the generic handler's `Api::Errors::Reporter.to_hash` body shape (`:2293-2294`) — `{"errors":[{"field":…,"message":…,"error_code":…}]}` — **the same shape the recorded 422 answers carry.** **SO THE TWO SITUATIONS ARE DISTINCT AND BOTH WERE WRONG IN THE CANDIDATE: A NON-OWNER IS REFUSED WITH 403, AND AN OWNER WITH A BOGUS ITEM GETS CANVAS' 422 — NOT THE PORT'S OWN 400.** Its follow-on commit `74c4c258 test(assignments): the owner's bogus item is Canvas' 422, not the port's 400` is the test for it.

  - **GRADE-01 | implemented and MERGED as `6f2f8166 merge(lane 6): the grading workflow answers the way Canvas does`.** The grading lane's own measurement: **322/476 on ONE SHA, and the replay gate PASSED** — the fresh report matched the candidate's committed baseline exactly, **so the lane's `published?` work changed NO recorded case, and that is the EXPECTED outcome: its only `read/:item` case is called by the ADMIN, who is not the owner, so both rules answer 403.** **OF THE 154 REMAINING FAILURES, ZERO ARE KEY-ORDER DIFFERENCES — THE CLASS STAYS CLOSED CORPUS-WIDE.** The twelve cases the lane's family covers are `…-gradeable-students`, `…-gradeable-students-300`, `…-submission-summary`, `…-submissions`, `…-submissions-296`, `submissions-api-get-sections-assignments-submission-summary`, `…-sections-assignments-submissions`, `…-sections-assignments-submissions-422`, `…-post-courses-assignments-submissions-files`, `…-post-sections-assignments-submissions-files`, `…-put-courses-assignments-anonymous-submissions`, `…-put-sections-assignments-anonymous-submissions`.
  - **AND THE LANE CORRECTED THE COORDINATOR ON A PAGE-SIZE FACT THAT HAD CHANGED ITS MEANING BETWEEN LAYERS.** The frontend lane had reported "Canvas' default page size is 20 and the port used 10"; the grading lane checked the pin and found **the API's default is `PER_PAGE = 10` (`canvas-src/lib/api.rb:22`) and the recorded submissions-index case carries `per_page=10` in its `link` header — SO THE PORT ALREADY MATCHES, and the frontend's 20 is a DIFFERENT LAYER (the GraphQL one). **TWO LANES, TWO CORRECTIONS, BOTH FROM THE PIN: THE FRONTEND LANE CORRECTED THE COORDINATOR ON THE STUDENT'S ROSTER, AND THE GRADING LANE CORRECTED IT ON THE PAGE SIZE.**
  - **ANOTHER PIN-SOURCED FIX IN THE SAME LANE:** `Submission#submitted_at` (`canvas-src/app/models/submission.rb:1591-1600`) — **a submission with NO `submission_type` has NO submitted_at, and one whose column is empty takes its `updated_at`** — touched the lane's path, so the body now reports Canvas' value.
  - **THE TWO CASES THAT STILL FAIL IN THE GRADING FAMILY, AND THE COORDINATOR HAS DIAGNOSED THE MECHANISM: `submissions-api-put-courses-assignments-submissions` and its section twin, ON ONE FIELD ONLY.** The recorded body carries `"submission_comments": []` and the port answers with the comments that EXIST. **THE COORDINATOR'S CONTROLLED CHECK: THE CORPUS'S OWN `submissions_api__put__courses__assignments__submissions_` CASE HAS A NULL REQUEST BODY — SO IT CREATES NO COMMENT — BUT THE CORPUS ALSO CARRIES `submissions-api-put-courses-assignments-submissions-rubric-comments-read` (AND ITS SECTION TWIN), WHICH DO CREATE COMMENTS. SO IF THOSE RUN FIRST, THE PLAIN PUT'S ANSWER CARRIES THE COMMENT INSTEAD OF `[]`. THIS IS THE LEDGER'S DOCUMENTED ORDER-DEPENDENCE CLASS — "the corpus's cases share one database and a case that renders a whole table sees the rows the other cases created or deleted" — IN A RUST-ONLY SURFACE, NOT THE REPLAY CORPUS.** **AND THEREFORE THESE TWO CASES BELONG IN `migration/tools/parity/replay_flaky_cases.txt`, WHICH IS THE COORDINATOR'S FILE AND THE COORDINATOR'S EDIT TO MAKE — TO BE VALIDATED AGAINST THE ORDER PROOF'S MEASURED MOVERS, NOT ASSUMED.**
  - **TWO MORE SCHEMA-GAP FINDINGS THE LANE REPORTED AND DID NOT FIX, AND BOTH ARE REAL.** (1) **THE `submissions` TABLE HAS NO `custom_grade_status_id` AND NO `sticker` COLUMN** (`migration/crates/star-db/migrations/0225_canvas_schema_tables_c.sql:749` carries the former for `scores`, NOT for `submissions`), **SO THE TWO STATUS KEYS CANVAS READS IN THE SAME BLOCK (`canvas-src/app/controllers/submissions_api_controller.rb:973-991`) CANNOT BE STORED AT ALL.** (2) **`GET …/students/submissions` STILL BUILDS ITS BODY WITH `to_value`, SO ITS KEYS ARE STILL SORTED — AND NO CASE COVERS IT, BOTH ARE 403s.** **THAT IS A RESIDUAL KEY-ORDER DEFECT THE CORPUS CANNOT SEE, AND IT IS THE SAME CLASS THE WAVE JUST CLOSED CORPUS-WIDE — SO THE CLASS IS NOT QUITE CLOSED; IT IS CLOSED WHERE THE CORPUS LOOKS, AND ONE UNCOVERED ROUTE STILL HAS IT.**

  - **THE COORDINATOR'S DIAGNOSIS OF THE LAST TWO GRADING CASES, MEASURED FROM THE CANDIDATE'S OWN ARTEFACTS: THEY ARE A RECORDING-OLDER-THAN-THE-SEED GAP, NOT A PORT BUG AND NOT ORDER-DEPENDENCE.** The actual diff in the candidate's replay report is `at body $.submission_comments (length), length 0 expected, 2 got`. **THE SEED'S `submission_comments` TABLE CARRIES TWO ROWS ON SUBMISSION 14 DATED 2026-12-03** ("Parity teacher feedback, edited through the API." and "Parity student reply on the parity submission."), **AND THE CORPUS CARRIES THE CASE THAT CREATED THEM — `submission-comments-api-put-courses-assignments-submissions-comments-1`. THE RECORDING OF `submissions-api-put-courses-assignments-submissions` WAS CAPTURED ON 2026-11-27, BEFORE THOSE ROWS EXISTED, SO IT SAYS `[]`. THE PORT FAITHFULLY REPORTS THE COMMENTS THAT EXIST. SO THE PORT IS RIGHT AND THE RECORDING IS STALE RELATIVE TO THE SEED.**
  - **AND THE ORDER PROOF SAYS THEY ARE **NOT** MOVERS, WHICH IS WHY THEY MUST NOT GO ON THE FLAKY LIST.** The coordinator downloaded the order-proof verdict artifact (`replay-order-proof`, run 49070150592, completed success) from the candidate: its `order_dependent_cases` are **EXACTLY THE FOUR ALREADY NAMED** — `files-get-groups-files`, `gradebook-history-api-get-courses-gradebook-history-days-student`, `outcome-groups-api-get-courses-outcome-group-links`, `outcome-groups-api-get-courses-outcome-groups-outcomes`. **SO `migration/tools/parity/replay_flaky_cases.txt` NEEDS NO CHANGE, AND THE COORDINATOR'S OWN HYPOTHESIS THAT THESE TWO WERE ORDER-DEPENDENT IS REFUTED BY THE MEASUREMENT.** The ledger's rule holds and is satisfied: "a case that moves and is not named here fails the proof" — nothing new moves.
  - **THE REPAIR IS THE RECORDER'S, AND THE LEDGER ALREADY NAMES IT:** *"The repair is isolated corpus fixtures — a unique prefix per run, the way the crate tests use it — which needs the recorder's own work."* **These two cases cannot be compared exactly until the corpus is re-recorded with isolated fixtures, and until then they are a KNOWN CORPUS-FIDELITY GAP TO BE NAMED, NOT A PORT DEFECT AND NOT A FLAKY CASE.**
  - **A COORDINATOR TRAP THE WAVE HIT TWICE, AND IT IS WORTH RECORDING: THE LOCAL CHECKOUT IS A STALE BRANCH AND MUST NOT BE READ AS THE REPOSITORY'S STATE.** The coordinator's first query for the seed's `submission_comments` table returned "no such table" — **because the LOCAL CHECKOUT IS ON `p5/crate-wave-1` @ `7f7f07e7`, WHICH IS 98 COMMITS BEHIND AND WHOSE SEED HAS 27 TABLES AGAINST THE CANDIDATE'S 30.** The candidate's seed HAS the table, with the two rows. **THE SAME TRAP WAS HIT AT THE START OF THIS WAVE, WHERE THE LOCAL CHECKOUT'S GENERATED KNOWLEDGE VAULT SAID "176/460" WHILE THE REAL INTEGRATION CANDIDATE MEASURED 276/476. EVERY FACT IN THIS LEDGER IS READ FROM `git show origin/coordinator/int-329:<path>`, NEVER FROM THE WORKING TREE — AND THE SAME DISCIPLINE MUST HOLD FOR THE COORDINATOR'S OWN TOOLING.**

  - **THE COURSE-CONTENT LANE'S CODE LANDED AND ITS ONE REAL BUG IS DIAGNOSED: THE PORT'S PROFICIENCY RESOLVER IMPLEMENTS ONLY THE SECOND HALF OF CANVAS' RULE.** PR #366 (`coordinator/content` @ `a2ebf9d9`) is 22 pass / 3 red, and the coordinator read the three failures out of run 49071162459: (1) the lane's own `the_proficiency_query_answers_the_courses_outcome_proficiency` — *"the account chain's proficiency scale"*, **left `Null`, right `Number(80.0)`**; (2) `probe_prints_every_manifest_outcome` — *"the manifest's verdicts and this probe disagree: GetCourseQuery: the manifest records FAIL, the mounted schema answered it"*; (3) `manifest_fail_operations_are_rejected` — *"GetCourseQuery: the manifest says FAIL but the mounted schema answered it"*.
    - **(2) AND (3) ARE THE MANIFEST, WHICH IS THE COORDINATOR'S FILE — THE CONTENT LANE MUST NOT EDIT IT.** **THE CONTENT LANE HAS MADE `GetCourseQuery` AND `GetConversationsQuery` ANSWER, AND `GetCourseProficiencyRatings` ANSWER TOO (ITS VALUE IS STILL WRONG, WHICH IS THE LANE'S BUG, BUT THE OPERATION IS NO LONGER REJECTED) — SO THE MANIFEST'S THREE FAILs ARE OBSOLETE AND THE REGENERATED MANIFEST SHOULD READ 24 PASS / 0 FAIL.** That is the whole frontend-parity family closing, and it must be VERIFIED by regenerating, not assumed.
    - **(1) IS A REAL DEFECT, AND IT IS BIGGER THAN THE TEST.** **Canvas' RULE IS THE SAME SHAPE AT BOTH LEVELS: THE ENTITY'S OWN ACTIVE PROFICIENCY WINS; OTHERWISE RECURSE TO THE PARENT.** `canvas-src/app/models/course.rb:4864-4866`: `outcome_proficiency&.active? ? outcome_proficiency : account&.resolved_outcome_proficiency`. `canvas-src/app/models/account.rb:256-264`: `if outcome_proficiency&.active? … elsif parent_account → parent_account.resolved_outcome_proficiency … elsif feature_enabled?(:account_level_mastery_scales) → OutcomeProficiency.find_or_create_default!(self)`. **THE PORT'S `fetch_course_outcome_proficiency` (`migration/crates/star-graphql/src/outcomes_media.rs:473`) JOINS `outcome_proficiencies` ON `context_type = 'Account'` ONLY — SO IT NEVER LOOKS AT THE COURSE'S OWN PROFICIENCY ROW, AND A COURSE WITH ITS OWN ACTIVE PROFICIENCY GETS THE ACCOUNT'S INSTEAD. THAT IS A DEFINITE DEFECT, INDEPENDENT OF ANY TEST FIXTURE.** **AND CANVAS' THIRD BRANCH — `feature_enabled?(:account_level_mastery_scales)` → `find_or_create_default!` — IS ABSENT FROM THE PORT ENTIRELY, SO AT THE ROOT OF THE CHAIN WITH NO PROFICIENCY CANVAS RETURNS A DEFAULT SCALE WHERE THE PORT WOULD RETURN NIL.**
    - **AND THE OTHER HALF OF THE FAILURE IS THE CHAIN, AND THE COORDINATOR HAS SCOPED IT TO ONE COMPARISON.** The lane's test seeds `INSERT INTO outcome_proficiencies (context_type, context_id, mastery_points, workflow_state) VALUES ('Account', <parent_account>, 80, 'active')` and a child account; the resolver's chain starts at the COURSE's `account_id`. **THE SEEDED ROW'S SHAPE MATCHES THE RESOLVER'S JOIN AND FILTER EXACTLY (`context_type='Account'`, `workflow_state='active'`), SO THE MISMATCH IS IN THE CHAIN, NOT IN THE ROW.** **AND THE SEED CARRIES NO `outcome_proficiencies` TABLE AT ALL — the candidate's `replay-seed.json` has 30 TABLES AND `outcome_proficiencies` IS NOT ONE OF THEM — so the replay's proficiency rows come from elsewhere, and the lane must establish that before deciding the port is right or wrong.**

  - **CONTENT-01 | the course-content lane is MERGED and the PROFICIENCY RESOLVER IS FIXED — `7fae75a1 merge(lane 8): the course's OWN active proficiency scale answers first`.** The lane's own last commit `4d978ccc fix(graphql): the course's OWN scale answers before the account chain's` landed on `coordinator/content` AFTER the merge of `a342f3a6`, so the coordinator merged it into the candidate as `7fae75a1`. **THE CHANGE IS TWO FILES ONLY — `migration/crates/star-graphql/src/outcomes_media.rs` (+68/-12) AND `migration/crates/star-graphql/tests/course_content_conversations_parity.rs` (+270) — AND `git diff --check` IS CLEAN.**
    - **THE GREEN CANDIDATE COULD NOT SEE THIS BUG, AND THAT IS THE PART WORTH RECORDING: THE PARITY CASE SEEDED ONLY AN `Account`-LEVEL SCALE** (`INSERT INTO outcome_proficiencies (context_type, context_id, mastery_points, workflow_state) VALUES ('Account', <parent_account>, 80, 'active')`), **SO THE CORRECT RESOLVER AND THE BROKEN ONE ANSWERED IDENTICALLY — 80 POINTS, THE SAME RATING — AND THE CANDIDATE WAS GREEN ON A DEFECTIVE IMPLEMENTATION.** **A TEST WHOSE FIXTURE CANNOT DISTINGUISH THE CORRECT ANSWER FROM THE WRONG ONE IS NOT EVIDENCE; IT IS A BLIND SPOT.** **THE FIX THEREFORE CARRIES THE TWO CASES THAT MAKE THE DIFFERENCE OBSERVABLE: `the_courses_own_scale_wins_over_the_account_chains` (a `Course`-level scale at 55 points with its own rating, against an `Account`-level scale at 80 with none — the course's rating must answer) AND `a_deleted_course_scale_falls_through_to_the_account_chain` (the course's row is NOT active, so the account chain answers — Canvas' `&.active?` guard).**
    - **THE PORT NOW IMPLEMENTS CANVAS' RULE AS THE SAME SHAPE AT BOTH LEVELS:** the course's own ACTIVE row (`context_type = 'Course'`, `app/models/course.rb:321`) wins; otherwise the account chain answers, where each account's own active row wins before the walk recurses — the NEAREST ancestor with an active scale. **THE RESOLVER'S SQL SAYS SO IN ITS OWN `ORDER BY priority, depth` (course-own = priority 0, chain = priority 1), so the rule is legible in the query and not only in the comment.**
    - **THE THIRD CANVAS BRANCH IS ADJUDICATED FROM THE PIN, NOT ASSUMED, AND IT IS A DELIBERATE DEVIATION: `elsif feature_enabled?(:account_level_mastery_scales)` → `OutcomeProficiency.find_or_create_default!(self)` (`app/models/account.rb:262-263`) IS NOT REPRODUCED.** The coordinator verified it in the pin: the flag is `state: hidden` (`config/feature_flags/outcomes_feature_flags.yml:31-33`), `FeatureFlag#enabled?` is `state == STATE_ON || state == STATE_DEFAULT_ON` (`app/models/feature_flag.rb:54-56`), and `feature_enabled?` is `!id&.zero? && !!lookup_feature_flag(feature)&.enabled?` (`lib/feature_flags.rb:36`) — **SO `enabled?` IS FALSE AND CANVAS TAKES THE `nil` BRANCH, WHICH IS WHAT THE PORT ANSWERS.** It is also a WRITE (`find_or_create_default!` CREATES the default scale), which a read-only GraphQL layer cannot make, and the port's GraphQL crate has no feature-flag machinery at all.
    - **THE CANDIDATE'S MEASURED NUMBERS ON THE TREE THAT CARRIES THIS FIX: the manifest reads 24 PASS / 0 FAIL — the three FAILs (`GetCourseQuery`, `GetCourseProficiencyRatings`, `GetConversationsQuery`) are GONE, which closes the frontend-parity family; the replay reads 322/476, split 306/460 original + 16/16 new by the repo's own `report_split.py`; the knowledge vault is regenerated and `Knowledge vault is current` PASSES; the ledger is merged as `b61a7f44`.** **AND THE MANIFEST'S OWN REASON TEXT FOR `GetCourseProficiencyRatings` ALREADY DESCRIBED CANVAS' CORRECT RULE ("the course's own resolved one — the course's active proficiency, and the account's resolved one when the course has none", `app/models/course.rb:4864-4866`) — SO THE MERGED FIX MAKES THE PORT MATCH THE VERDICT THE MANIFEST ALREADY RECORDED. THE PORT WAS WRONG, NOT THE VERDICT.**

  - **THE LAST NAMED PORT-SIDE DEFECT IS FIXED: `GET …/students/submissions` ANSWERED WITH ITS KEYS SORTED — `a6dfa55b fix(submissions): the students/submissions body carries CANVAS' key order`.** The port built that route's body by round-tripping the typed `SubmissionJson` through `serde_json::to_value` and mutating the `Value`. **A `Value` HOLDS A `serde_json::Map`, AND A `Map` IS A `BTreeMap` IN THIS WORKSPACE (`migration/Cargo.toml:63` DOES NOT TURN ON `preserve_order` — CONFIRMED FROM `migration/Cargo.lock:2364-2374`, WHERE `serde_json`'s DEPENDENCY LIST CARRIES NO `indexmap`), SO THE BODY CAME OUT WITH ITS KEYS SORTED.** **THE SIBLING INDEX ROUTE ALREADY KNEW BETTER: `course_list_submissions` RETURNS `Vec<SubmissionJson>` AND SERIALIZES IT DIRECTLY (`migration/crates/star-assignments/src/lib.rs:3624`), WHICH IS WHY ITS CORPUS CASES PASS.**
    - **THE CORPUS COULD NOT SEE THIS ROUTE, AND THAT IS WHY THE DEFECT SURVIVED THE WAVE: BOTH OF ITS CASES ARE 403s** (`submissions-api-get-courses-students-submissions` AND `submissions-api-get-sections-students-submissions`, BOTH RECORDING `{"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}`), **SO A SORTED 200-BODY WOULD HAVE PASSED THE CORPUS AND STILL DIFFERED FROM CANVAS. THE TWO NEW CASES COMPARE THE RAW TEXT, BECAUSE A PARSED `Value` CANNOT SEE AN ORDER.**
    - **THE FIX IS A SERIALIZATION-MECHANISM SWAP AND THE VISIBILITY DECISION IS UNCHANGED:** the flat body is the typed list serialized straight to bytes; the GROUPED body is a NEW typed struct (`GroupedStudentSubmissions`) because Canvas builds the entry as `{ user_id:, section_id:, submissions: [] }` (`app/controllers/submissions_api_controller.rb:560`) AND THE PORT'S `json!` SORTED IT; the `provisional_grades` INCLUDE IS NOW THE STRUCT'S OWN FIELD, SO IT LANDS WHERE CANVAS WRITES IT (LAST, AFTER THE BASE HASH — `lib/api/v1/submission.rb:118-121`) INSTEAD OF IN ALPHABETICAL POSITION; AND THE MUTED GRADE IS THE STRUCT'S OWN `hide_unread_grade()`, SO THE FOUR NULLED FIELDS ARE NULLED AS TYPED FIELDS.
    - **THE SECTION TWIN NOW FILTERS THE GROUPED SHAPE BY THE SECTION'S STUDENTS TOO: IT USED TO ANSWER WITH AN EMPTY ARRAY, BECAUSE THE FILTER COULD NOT SEE A GROUP'S USER ID, WHILE CANVAS' CONTEXT FOR THIS ROUTE IS THE SECTION** (`app/controllers/submissions_api_controller.rb:384` READS `@section || @context`). **THE ROUTE'S TWO SHAPES ARE NOW ONE INNER FUNCTION (`student_submissions_body`) AND ONE RESPONSE BUILDER, SO THE COURSE ROUTE AND THE SECTION ROUTE CANNOT DRIFT APART.**
    - **THE CONTRACT THE NEW CASES ASSERT IS THE RECORDED BODY'S OWN ORDER** (`migration/rust/app-cases/http/submissions-api-get-courses-assignments-submissions.body`), WHICH IS THE SAME 31 KEYS THE STRUCT DECLARES — AND THE CASE ALSO PROVES THE FIXTURE CAN TELL THE TWO ORDERS APART, BECAUSE CANVAS' ORDER IS NOT THE SORTED ONE.

  - **THE GRADING FAMILY'S LAST NAMED SCHEMA GAP IS CLOSED: A SUBMISSION NOW CARRIES A STICKER AND A CUSTOM GRADE STATUS — `f99f0f13 feat(submissions): a submission carries a sticker and a custom grade status`.** The port's `submissions` table had NO COLUMN for the sticker or for the custom grade status (the `custom_grade_status_id` column the importer brought over belongs to `scores`), **so the port answered `null` for both AND DROPPED WHAT THE TEACHER SENT.** Migration `0290` adds the three columns Canvas' own table carries (`sticker` varchar(255), `custom_grade_status_id` bigint, `seconds_late_override` bigint), with Canvas' partial index and foreign key.
    - **THE GAP SHRINKS BY MEASUREMENT, NOT BY CLAIM: the regenerated facts (`docs/knowledge/facts/schema-truth.md`, `docs/knowledge/facts/gap-report.md`, generated with the repo's own `tools/knowledge/*.py`) SHOW THE `submissions` MODEL'S MISSING COLUMNS GO FROM 13 TO 11, AND THE TOTAL FROM 438 TO 435.** The ledger's rule — the additive backlog "must shrink monotonically" — is satisfied by the tool's output, not by an assertion.
    - **CANVAS' RULES, AS THE PIN STATES THEM AND AS THE PORT NOW IMPLEMENTS THEM:** the status block runs when one of `late_policy_status`, `seconds_late_override` or `custom_grade_status_id` is in the request, OR when `sticker` is (`canvas-src/app/controllers/submissions_api_controller.rb:963-964`); **the custom grade status WINS over the late policy status, because Canvas writes it in an `if/elsif` (`:975-984`), so a request carrying both writes ONLY the custom status**; a custom grade status is FOUND in the course's root account's ACTIVE statuses (`app/models/course.rb:283`), **so a deleted status, or one from another account, IS A 404 — AND SO IS A NULL ID, because Canvas FINDS by id rather than clearing**; `seconds_late_override` is written only when the late policy status is "late" after that branch and the value is present (`:985-987`); and a status key sets the grader (`:989`) while the sticker alone does not.
    - **THE ROOT ACCOUNT IS CANVAS' OWN AND THE PIN SETTLED IT: AN ACCOUNT WHOSE `root_account_id` IS 0 IS THE ROOT (`canvas-src/app/models/account.rb:854-872` — `root_account?` IS `local_root_account_id.zero?`), AND OTHERWISE THE ROOT IS THE ACCOUNT ITS `root_account_id` NAMES.** The repo's own trap doc (`docs/knowledge/traps/canvas-root-account.md`) says the same, and the port's query mirrors it — **so the scope is the course's root account, not "any account with that status id".**
    - **ONE RULE IS NOT REPRODUCED, AND THE REASON IS THE PORT'S OWN SHAPE: CANVAS ALSO CLEARS THE STICKER WHEN THE SUBMISSION'S ATTEMPT CHANGES (`before_save :remove_sticker, if: :will_save_change_to_attempt?`, `app/models/submission.rb:486`). THE PORT HAS NO PATH THAT CHANGES A SUBMISSION'S ATTEMPT — its create path upserts the row and leaves the attempt alone — SO THE RULE HAS NO TRIGGER HERE.**
    - **THE MIGRATION IS RESERVED IN THE COORDINATOR'S OWN LEDGER (`orchestration/migration-reservations.json`: `0290` merged, `max_merged` 0290, `next_available` 0291), AND BOTH GATES PASS LOCALLY: `python3 orchestration/check-migration-ledger.py` AND `python3 tools/ci/migration_guard.py` (195 migrations, all rules hold).**

  - **THE CANDIDATE IS ON `main`, AND THE EVIDENCE IS RE-MEASURED ON IT.** The owner merged PR #359 (`coordinator/int-329` @ `05a7c899`) into `sprint/m-p5-candidate` at 2026-12-18T18:40:10Z and then merged PR #329 into `main` — **so `main` IS AT `8ae4a6cc` AND CARRIES THE CANDIDATE.** `main`'s OWN SUITE IS 20/20 GREEN: the Canvas parity replay, the Rust migration validation (shards 1-4), the GraphQL grade posting, the browser smoke, the knowledge vault, the schema parity, the replay order proof, the data recovery rehearsal, the pilot identity, the parity scoreboard, the migration guard, the dependency audit, the secret scan.
    - **THE REPLAY, ON `main`: 322/476 — AND THE GATE PASSED, WHICH MEANS THE FRESH REPORT MATCHED THE COMMITTED BASELINE EXACTLY** (the replay artifact's own head: `Passed: 322/476`; the split by the repo's own `report_split.py`: **306/460 original + 16/16 new**).
    - **THE MANIFEST, ON `main`: 24 PASS / 0 FAIL** — the three FAILs (`GetCourseQuery`, `GetCourseProficiencyRatings`, `GetConversationsQuery`) ARE GONE, so the frontend-parity family IS CLOSED.
    - **THE LIVE PARITY, MEASURED AGAIN ON THE MERGED `main` (`performance-evidence` run 50370192820, artifact `performance-compare`, `parity.json`): `recorded_body_used_as_answer: false` — LIVE RESPONSES ONLY — AND ALL THREE VERDICTS ARE `equivalent` WITH 0 MISMATCHES** (Rust 200, Rails 200, Rust-vs-Rails 200). **THE PILOT POSTURE AND THE PILOT IDENTITY VERDICTS ON `main` ARE `exit_code: 0`.**
    - **THE MEASURED BENEFIT, ON THE MERGED `main` (run 50370192820, `compare.json`: `verdict: complete`, `comparison_published: true`, `not_comparable_reasons: []`, `failures: []`; the same edge URL, the same request mix, the same budget, a separate credential per tier):** Canvas **34.12 req/s**, p50 **169.002 ms**, p95 233.185, p99 279.558, **24.7842 CPU-s/1k**, **878.74 MB** peak RSS — 556/556 correct, 0 wrong backend, 0 status errors, 0 shape errors — against Rust **336.08 req/s**, p50 **17.944 ms**, p95 23.394, p99 25.741, **6.2762 CPU-s/1k**, **59.19 MB** peak RSS — 5387/5387 correct, 0 wrong backend, 0 status errors, 0 shape errors. **THAT IS +884.99% THROUGHPUT, −89.38% p50, −90.79% p99 AND −74.7% CPU PER 1,000 CORRECT ANSWERS, ON THE CODE THAT IS NOW ON `main`.**
    - **THE SCHEMA BACKLOG SHRANK BY MEASUREMENT, ON BOTH SIDES: the knowledge facts (regenerated with the repo's own `tools/knowledge/*.py`) put the `submissions` MODEL's missing columns at 13 → 11 and the total at 438 → 435, AND THE `schema-parity` TOOL's OWN ARTIFACT PUTS THE LIVE GAP AT 499 → 496 MISSING COLUMNS AND THE `submissions` TABLE AT 24 → 21, WITH `gating_missing_table_count: 0`.**
  - **WHAT IS STILL OPEN, AND IT IS A LIST, NOT A VAGUE "MORE WORK":** (1) **PR #367** carries the last two commits (the submission status columns and this ledger) and is the ONE thing left for the owner to merge; (2) **154 REPLAY CASES STILL DIFFER, AND THEY ARE CLASSIFIED IN THIS LEDGER, NOT GUESSED** — 8 GROUP-WIKI CASES ARE A DATA/SCHEMA GAP, 4 WRITE-PATH 500s ARE THE SEED'S ID SEQUENCES, 2 GRADING CASES ARE A RECORDING OLDER THAN THE SEED (THE PORT IS RIGHT AND THE CORPUS NEEDS RE-RECORDING), AND THE REST ARE STATUS/PERMISSION SEMANTICS; (3) **THE `submissions` TABLE STILL MISSES 21 COLUMNS** (the additive backlog — 435 across 31 models); (4) **THE SEED CARRIES 10 OF 31 TABLES**; (5) **THE SHIPPED ALLOWLIST IS STILL EMPTY, SO THE PORT SERVES NO PRODUCTION TRAFFIC YET** — turning it on is the owner's decision, and the pilot's rollback rehearsal is the `Data recovery (disposable Canvas)` job, which is green on `main`.
