# Edge freshness

The port's PostgreSQL is a separate copy of the Rails database. There is
no replication and no watermark: the copy is refreshed when somebody
refreshes it, and until then it is what the port believes. A permission
the source revoked is still a permission in the copy, and the read-only
listing still hands out the course the source of truth took away. The
port's copy over-grants, and the copy is the only thing the port reads.

This is the rule that keeps that over-grant from reaching a user: the
edge decides on the freshness of the copy before it dispatches, and every
answer that is not fresh is decided for Rails.

## The rule

The port's own database carries one row per scope:

| column | what it is |
|---|---|
| `scope` | the name of the scope the generation covers |
| `generation` | how many times the scope has been refreshed |
| `applied_at` | when the last refresh committed |
| `state` | `ok`, or anything else when the refresh failed |
| `source_id` | which source the rows were mirrored from |

The producer is a one-shot mode of the same binary:

```sh
star-http refresh --source-database-url <url> [--scope <name>] [--source-id <id>]
```

It mirrors the covered rows from the source into the port database and
advances the generation row in the same transaction as the final commit
of those rows. A refresh that fails advances nothing and exits non-zero.
It prints one summary line:

```
scope=default generation=42 rows=1180 removed=3 skipped=0 source_id=canvas-live
```

`removed` is how many rows the reconciliation took away because the source
no longer has them, and `skipped` is how many rows of the source the port
could not hold (a row the port has no entity for is a row the port does not
have, so it carries no grant).

The consumer is the edge middleware. Before it dispatches, it reads the
scope's row and decides:

| the row | the verdict | the answer |
|---|---|---|
| absent | `missing` | Rails |
| `state` is not `ok` | `refresh_failed` | Rails |
| `now() - applied_at` is greater than the bound | `stale` | Rails |
| unreadable | `unverifiable` | Rails |
| otherwise | `fresh` | the normal routing |

The decision is a **new rule, not a retry**. A request decided for Rails
never reaches the port's read model, and a request that was decided for
Rails is not handed to the port afterwards. The port's answer, when the
copy is fresh, is still the port's own.

The rule is configured by two variables:

| variable | what it is |
|---|---|
| `STAR_EDGE_FRESHNESS_SCOPE` | the scope the edge reads; `default` |
| `STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS` | the bound in seconds; `30`. A value that is not a number, or is negative, is a startup configuration error — a pilot must not start on a bound it cannot state. |

In the pilot postures every answer carries the verdict in
`x-star-edge-freshness`, next to the existing `x-star-edge-backend`:

    curl -sD - -o /dev/null "$EDGE_URL/api/v1/courses" \
      | grep -i 'x-star-edge-\(backend\|freshness\)'

```
x-star-edge-backend: canvas
x-star-edge-freshness: stale
```

## What the check proves

`migration/tools/parity/star_edge_freshness_check.py` starts the real
binary against two real PostgreSQL databases — the port's own copy and
the source it mirrors — and drives real requests. It proves, run by
run:

| the proof | the setup | what it asserts |
|---|---|---|
| `missing-generation-goes-to-rails` | the scope has no generation row | the listing reaches Rails, and the port's read model was not consulted |
| `fresh-generation-goes-to-rust` | the refresh ran and advanced the generation | the listing reaches Rust and the port serves it from its read model, and Rails was not consulted |
| `stale-read-model-goes-to-rails` | the permission is revoked **at the source**, the refresh is deliberately not run, and the bound lapses | the listing reaches Rails, with the verdict `stale` — while the port's copy still holds the revoked enrollment |
| `a-refresh-reconciles-the-revocation-and-the-delay-is-measured` | the permission was revoked at the source, and the refresh is run again | the port's copy no longer holds the revoked grant, together with the distribution of the refresh duration. The time since the revocation is **not** reported as a bound: it carries the check's own deliberate wait |
| `the-revocation-delay-is-measured-against-the-schedule` | the producer runs on the real interval in the background, and the revocation is placed **immediately after** a scheduled refresh — the worst case for that schedule | the wall-clock delay from the source dropping the grant to the copy stopping to honour it, **measured with a clock**, resolved to the poll interval, and reported as the interval plus the refresh that followed |
| `failed-refresh-goes-to-rails` | the generation is marked failed | the listing reaches Rails, with the verdict `refresh_failed` |
| `rollback-with-rust-stopped-goes-to-rails` | the staging front edge (nginx) with the pilot pair enabled, star-http stopped, and the shipped rollback script run as shipped | the same URL reaches Rails while star-http is still down |
| `one-topology-proves-the-fallback-and-the-rollback` | the **shipped** front edge (the staging `nginx.conf`, rendered the way the check renders it, refusing to run on drift) in front of the **real** binary in the pilot posture | in ONE deployment, both properties: a request whose copy cannot be vouched for reaches Rails **through the edge** — both with a missing and with an **expired** generation — and with star-http stopped the shipped rollback answers through the same edge. Each observation names the backend that **actually served** the request, not the upstream nginx chose |
| `the-check-restores-what-it-mutated` | the check has revoked a permission at the source and marked a generation failed | both databases are put back the way the check found them |

## The deployment check

The check above proves the rule. `migration/tools/parity/pilot_posture_check.py`
proves the **deployment**: the shipped `nginx.conf` in front of the real
binary in the pilot posture the shipped unit states.

| the proof | what it asserts |
|---|---|
| `the-deployment-is-the-shipped-posture` | the unit states the pilot posture, carries no secret, and names the same Rails instance the edge's own upstream names |
| `a-fresh-generation-is-served-by-rust` | 200, the edge stamped `rust`, the port's verdict was `fresh`, the upstream was consulted **0** times, and the port answered with its own listing — which also proves the caller's bearer is a credential the port's own `access_tokens` table accepts |
| `a-stale-generation-is-served-by-rails` | 200, the port's verdict was `stale`, and the upstream was consulted exactly **once** |
| `a-missing-generation-is-served-by-rails` | 200, the port's verdict was `missing`, and the upstream was consulted exactly **once** |
| `a-write-on-the-admitted-path-reaches-rails` | a POST on the admitted path reaches the upstream, which was consulted exactly once: writes stay on Rails |
| `a-query-string-stays-on-rails` | `GET /api/v1/courses?per_page=2` is a different pair: it reaches the upstream, query string and all, and the port is never asked |
| `the-stopped-candidate-fails-with-the-edge-502` | with the port down, the edge's own 502 — never a silent answer from Rails |
| `the-rollback-answers-while-the-candidate-is-stopped` | the **shipped** rollback script, run while the port is down, sends the same URL to Rails |
| `the-running-process-received-the-exact-route-value` | the check starts the **shipped unit through systemd** (Linux CI), and reads the **running** process's own environment under `/proc/<MainPID>/environ`: exactly one `STAR_EDGE_RUST_ROUTES` entry, byte-for-byte `GET /api/v1/courses`, and no stray `/api/v1/courses` assignment. An unquoted `Environment=` would reach the service split at the space — systemd refuses the second word as an invalid assignment and ignores it — so the proof reads the process, never a re-parse of the file |

The check runs the same nine proofs twice: once against the binary it starts
itself, and once (`--systemd`) against the **shipped unit started by systemd**,
which is the shape the deployment actually has.

The posture the check runs is read out of `infra/star-lms-pilot.service`,
so the deployment, the unit and the proof cannot drift apart; a unit test
(`test_pilot_posture_check.py`) asserts that the documentation, the unit
and the check agree.

The third one is the centre of the check. It is the only proof that
starts from the state the requirement describes — a permission revoked
at the source, a copy that has not caught up — and it shows both halves
of it: the copy is wrong (the port's own database still holds the
revoked enrollment, counted in the check's report) and the guard held
(the request went to Rails).

The seventh is the one that answers the objection that the proofs
describe two deployments. The six older proofs each stood up their own
topology; the one-topology proof stands up the topology the pilot will
actually run — the shipped nginx in front of the real binary — and
proves the freshness fallback and the rollback **in that one
deployment**. It runs last because it stops the pilot.

Every proof ends in PASS, FAIL or BLOCKED, and the run exits non-zero
unless every proof passed. **A blocked proof is never a pass.** BLOCKED
means the interface could not express the proof at all: the pilot
posture carried no freshness stamp, the refresh did not run, the
database has no generation table, nginx is not installed. Such a run
fails the CI job exactly like a run that disproved the guard, because a
run that could not prove the guard must never be mistaken for a run that
did.

The check runs in CI as the `edge-freshness` job of
`.github/workflows/canvas-replay.yml`: it builds the release binary,
prepares the port's database and a template copy of it as the source,
runs the checker, and archives the verdict and the two databases' state.

## What the check does not prove

* **That the refresh covers every table the port reads.** The check
  proves the routing on the rows the fixture holds. The refresh now
  covers every table the pilot listing's authorization consults --
  enrollments, account memberships, role overrides, the user's
  `last_logged_out`, the access-token state and the developer-key state
  -- and the mirror set is asserted against that list in a unit test
  (`the_mirrored_set_covers_the_authorization_of_the_pilot_listing` in
  `migration/crates/star-http/src/refresh.rs`). But a table the port
  gains a dependency on later is a table the port will keep
  over-granting until the mirror is extended, and no verdict in the
  table above notices.
* **That the port's answers match Canvas.** The corpus replay proves
  that. The freshness check only asks which backend answered.
* **That the exposure window is zero.** It is not, and it cannot be:
  see below.
* **That a startup configuration error is refused.** The contract says a
  bound that is not a number, or is negative, stops the binary from
  starting. The check does not prove that.
* **That the front edge enforces freshness.** It cannot; see below.

## The exposure window

The guard bounds the exposure; it does not remove it.

The port trusts its copy while the generation is fresh, and the
generation stops being fresh `B` seconds after the refresh that last
advanced it. A permission revoked at the source is not in the copy
until the next refresh picks it up, and the next refresh is at most `N`
seconds away.

So a revocation that lands just after a refresh finds a copy that was
last refreshed up to `N` seconds ago, and the port keeps trusting that
copy for `B` more seconds. A permission revoked at the source can
therefore still be honoured for up to **`min(B, N + D)` seconds**, where
`D` is how long the refresh itself takes.

With the shipped bound of `B = 30` seconds, a refresh every `N` seconds
leaves a window of `min(30, N + D)` seconds in which the port may answer
from a copy that does not have the revocation yet. The bound CAPS the
window; it does not add to it. Shortening the bound shortens the window;
it cannot shorten it to nothing, because the mirror itself takes time.

The window closes only if the refresh RECONCILES the revoked rows, and it
now does.

A copy is not a mirror. The refresh used to upsert the rows it saw, so a
row deleted at the source stayed in the port's copy forever -- and the
refresh still published the generation as fresh. A revoked enrollment
stayed an enrollment in the port, and the port kept honouring it.

So the refresh now removes what the source no longer has:

* the source is read inside ONE transaction at REPEATABLE READ, so the
  whole refresh sees a single snapshot of it;
* the rows the source no longer has are REMOVED from the port, in the
  same transaction as the mirrored rows and before the generation is
  advanced;
* the removal is SCOPED: a port row is only considered when it belongs to
  the source's own cluster -- its accounts, its users, its courses. A row
  that cannot be attributed to the source is somebody else's row and is
  never touched;
* the developer's KEY STATE is mirrored too, and a key the source revoked
  stops working here;
* a refresh that cannot complete does NOT advance the generation, so the
  port keeps answering from Rails rather than from a copy it cannot
  vouch for.

### Removed, or marked revoked

Canvas deletes most of these rows **softly**: the row is still there and
its state says it is not live. The port's copy has to end up in the same
state, and how it gets there depends on what the port's own authorization
reads.

| table | Canvas deletes it | the port's copy |
|---|---|---|
| `enrollments` | softly -- `Enrollment#destroy`, `app/models/enrollment.rb:957-959` | **marked**: the port's permission layer reads `enrollments.workflow_state` (`star-permissions/src/check.rs:189`) and a marked enrollment is inactive, which grants nothing (`star-permissions/src/rules.rs:311`) |
| `account_users` | softly -- `AccountUser#destroy`, `app/models/account_user.rb:72-76`, live scope `AccountUser.active`, `app/models/account_user.rb:51` | **removed**: the port's permission layer reads `account_users` without a state column (`star-permissions/src/check.rs:133-141`), so a row the port keeps is a row the port still honours |
| `role_overrides` | **hardly** -- no `destroy` override in `app/models/role_override.rb`, and the table has no `workflow_state` column at all (`db/migrate/20101210192618_init_canvas_db.rb:4537-4549`) | **removed**: there is no state to mark |
| `users` | softly -- `User#destroy`, `app/models/user.rb:1248-1254` | the row stays (the port's users are the port's own) and the revocation marker `last_logged_out` moves -- Canvas stamps it in `User#stamp_logout_time!`, `app/models/user.rb:3856-3858` |
| `access_tokens` | softly -- `AccessToken#destroy`, `app/models/access_token.rb:144-149` | **marked**, never removed: the row is the PORT's own credential, and the port's auth reads the token's state (`star-auth/src/access_token.rs:148`) |
| `developer_keys` | softly -- `DeveloperKey#destroy`, `app/models/developer_key.rb:141-147` | **marked**, never removed: the key is the port's own, and the port's auth reads its state (`star-auth/src/access_token.rs:158`) |

The rule behind the table: **a row the port's authorization can see a
marker on is marked, and a row it cannot is removed.** Removing is never
wrong for a grant -- a row the port does not hold grants nothing -- and
marking is never wrong for a row whose marker the port reads.

A token and a key are never removed, because they are the port's OWN
credential: the port mints its token and owns its keys, and the source's
rows are Canvas' own. A refresh that removed them would take the port's
credential with it. Their revocation is the state the mirror copies.

A key carries a second piece of state the port's authentication reads:
`auto_expire_tokens`. A token whose key auto-expires is refused once its
`expires_at` has passed (`star-auth/src/access_token.rs:161-166`), and
Canvas refuses it the same way (`AccessToken#expired?`,
`app/models/access_token.rb:304-310`). The flag is copied as it stands,
because Canvas wants the flag being switched off to be respected at once
(`app/models/access_token.rb:306-308`) -- a sticky copy would be a
behaviour the source does not have. A key that auto-expires at the
source and does not in the port is a token the source refuses and the
port still honours, so the flag is part of the key's state and is
mirrored with it.

### `ok` means the scope was covered

The generation advances in the SAME transaction as the rows, so `ok` and
the rows it describes are committed together or not at all. A refresh that
fails -- a source that cannot be read, a row the port cannot take, a
constraint the port refuses -- rolls the whole thing back, advances
nothing, and leaves `state = 'failed'` in the ledger, which the edge
answers with `refresh_failed`. A refresh that is killed mid-flight leaves
the previous generation exactly where it was.

The rows the port cannot hold are counted (`skipped=`) and published, and
they are rows the port has no entity for: a row the port does not have
carries no grant, so skipping it cannot over-grant. Every row the port
CAN hold was written, which is what "the scope was covered" means here.

### The measured number

**What the estimate was.** The exposure used to be written down as
`N + 30` seconds: the refresh interval plus the bound. It was an
estimate, and it was not a guarantee, for three reasons.

* It was arithmetic on two numbers, and neither of them was a
  measurement. `N` is what the operator schedules; `30` was the bound,
  a configuration value. Nothing in it said how long a refresh takes --
  and the refresh is the part that actually moves a revocation into the
  copy.
* It added the bound to the interval. The bound does not add: once the
  copy is older than the bound the edge stops trusting it and answers
  for Rails, so the bound **caps** the window instead of extending it.
  `N + 30` therefore over-stated the window whenever `N` was below the
  bound, and under-stated it whenever the refresh was slower than the
  estimate assumed.
* It said nothing about whether the refresh removed the revoked grant at
  all. Before the reconciliation, a refresh could complete, publish the
  generation as fresh, and leave the revoked grant sitting in the copy
  -- so no bound on the window was a guarantee while the copy still held
  the grant.

**What it is now.** The window is `min(B, N + D)`:

* `B` is the bound: how old the copy may be before the edge stops
  trusting it and sends the request to Rails. The pilot ships `B = 30`.
* `N` is the refresh interval the operator sets. **The pilot assumes
  `N = 30` seconds** -- the refresh runs at least as often as the bound
  lapses. That is an assumption about a schedule, not a measurement, and
  it is the one number in this table nobody measured.
* `D` is how long the refresh itself takes. **This is the measured
  part.**

A revocation that lands at the source stops being honoured either when
the next refresh reconciles it (at most `N + D` later) or when the copy
ages past the bound (at most `B` later), whichever comes first. The
bound does not ADD to the interval; it CAPS it.

**How `D` is measured.** The check times the refresh with a clock on
every run: the proof `a-refresh-reconciles-the-revocation-and-the-delay-is-measured`
runs the refresh twelve times and publishes what the clock read, and the
numbers are archived next to the verdict (`freshness-verdict.json` and
`freshness-state.json`, under `measurements`). The run below is the
local one, against the pilot's own copy (39 covered rows) on PostgreSQL
16:

```sh
python3 migration/tools/parity/star_edge_freshness_check.py \
  --binary migration/target/release/star-http \
  --port-database-url <port> --source-database-url <source> \
  --nginx /opt/homebrew/bin/nginx \
  --verdict-file freshness-verdict.json --state-file freshness-state.json
```

The numbers are a property of the machine as much as of the code, so the
check measures them again on every run rather than trusting this table;
what this table carries is the order of magnitude to expect.

| measurement | value |
|---|---|
| the refresh duration `D`, 12 runs | min **38 ms**, median **40 ms**, max **48 ms**, mean **41 ms** |
| the reconciling refresh (the one that took the revoked grant out of the copy) | **113 ms** |
| the first refresh against the freshly prepared copy | **77 ms** |
| the revocation to the copy no longer holding the grant, as the earlier check measured it | **30.2 s** -- of which 30.1 s is the check deliberately waiting out the bound before it runs the refresh, and 113 ms is the refresh itself. **This is not a revocation bound**: it measures how long the CHECK waited |
| the revocation delay, measured against the schedule (`the-revocation-delay-is-measured-against-the-schedule`) | the producer runs on the real interval and the revocation lands **immediately after** a scheduled refresh, so the copy could go on honouring it for a whole interval. The measured delay is the interval plus the refresh that followed, resolved to the 50 ms poll |

**What a release bound has to be.** The measured revocation delay is one
sample of the worst case for one schedule on one fixture. The bound the
release decision uses has to be at least the interval the operator
schedules **plus the slowest measured refresh**, because a revocation that
lands just after a refresh is the one that waits a whole interval. The
check measures both numbers and publishes them next to the verdict; the
owner chooses the bound.

With the assumed `N = 30` and the measured `D`:

| `N` | exposure (`min(B, N + D)`) | what binds |
|---|---|---|
| 15 s | 15.05 s (15.05 s with the slowest measured refresh) | the reconciliation |
| 30 s (the pilot's assumption) | 30 s | the bound |
| 60 s | 30 s | the bound, and the port is off the Rust path for half of every minute |

**The release decision turns on `N`, not on the bound.** The reconciliation
makes the copy converge instead of drifting, so a revocation is gone from
the copy within `D` of the refresh that follows it; the bound is what
stops the port from answering at all while the copy is stale.

### When the refresh is slow, or fails

| what the refresh does | what the port does | the exposure |
|---|---|---|
| succeeds | the copy is correct again within `D` | `min(B, N + D)` |
| is slower than the bound | the copy ages past `B` WHILE the refresh is still running, so the edge stops trusting it and sends the request to Rails; when the refresh commits, the copy is both fresh and correct | `B` |
| fails | nothing is committed, the generation does not advance, the ledger says `failed`, the edge answers `refresh_failed` and sends the request to Rails. The copy stays stale until a refresh succeeds | `B` |
| never runs | the copy ages out after `B` and the guard holds -- but the copy is still wrong, so the reconciliation still has to happen | `B` |

A slow or failed refresh is therefore not a longer exposure: it is the
guard doing its job. The copy is the problem, and only a successful
refresh fixes it.


## The front edge cannot enforce freshness — the port can

The nginx front edge (`infra/star-edge/`) **cannot enforce freshness**.
It routes on the `METHOD`, the path and the query string, from a file, and
it has no database to read: it cannot know whether the copy the port would
answer from is fresh, and it cannot ask. A pair enabled on the front edge
alone gives no freshness protection at all.

| the posture | routes on | can enforce freshness | survives star-http being down |
|---|---|---|---|
| the in-binary edge (`STAR_EDGE_MODE=rails-default`) | the mode, the allowlist **and the freshness verdict** | yes | no: the switch lives inside the binary |
| the nginx front edge (`infra/star-edge/`) | the `METHOD`, the path and the query string, from `enabled.map` | no | yes: the switch is a file and a reload |

**The pilot deployment runs both, and they are not two deciders for the
same question.** The edge decides which upstream owns a request shape; the
port — in the pilot posture, behind the edge — decides whether the copy it
would answer from can be vouched for. The port's copy is what the freshness
rule is about, and only the port can read the generation row, so the port
is where the rule runs:

| the request | the edge | the port |
|---|---|---|
| `GET /api/v1/courses`, copy fresh | the port | the port answers, from its copy |
| `GET /api/v1/courses`, copy stale or missing | the port | the port hands it to `STAR_CANVAS_ORIGIN` |
| anything else | Rails | — |

The price is the price the rollback section of
[production-cutover.md](production-cutover.md) already names: the in-binary
switch (`STAR_EDGE_MODE=rails-all`) needs star-http restarted, and it is
not the rollback that works while star-http is down. The deployment
therefore rolls back with the FRONT edge's switch — the shipped script,
which empties the allowlist and reloads the edge — because that one needs
nothing star-http owns.

The posture is not optional, and it is not assembled from parts: the unit
that carries it (`infra/star-lms-pilot.service`) states all five variables
and refuses to start without them, because the binary falls back to its
built-in scope and bound when the two freshness variables are absent —
the protection is off, not "on by default". The deployment, the unit and
the proof are kept from drifting apart by
`migration/tools/parity/pilot_posture_check.py`, which reads the posture
out of the unit and stands the shipped edge up in front of the real binary.

## The rollback

The rollback the check rehearses is the shipped one:
`infra/star-edge/star-edge-rollback.sh` empties the allowlist and
reloads the edge — a file and a reload, nothing star-http owns. It is
driven as shipped in the `rollback-with-rust-stopped-goes-to-rails`
proof, with star-http stopped, and the same URL then reaches Rails.

For the in-binary edge the rollback is `STAR_EDGE_MODE=rails-all` with
the origin set: one variable and a restart. Unsetting
`STAR_CANVAS_ORIGIN` is not a rollback — it disables forwarding, and
every request decided for Rails then fails 503.
