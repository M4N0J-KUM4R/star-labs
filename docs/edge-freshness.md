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
scope=default generation=42 rows=1180 source_id=canvas-live
```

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
| `failed-refresh-goes-to-rails` | the generation is marked failed | the listing reaches Rails, with the verdict `refresh_failed` |
| `rollback-with-rust-stopped-goes-to-rails` | the staging front edge (nginx) with the pilot pair enabled, star-http stopped, and the shipped rollback script run as shipped | the same URL reaches Rails while star-http is still down |

The third one is the centre of the check. It is the only proof that
starts from the state the requirement describes — a permission revoked
at the source, a copy that has not caught up — and it shows both halves
of it: the copy is wrong (the port's own database still holds the
revoked enrollment, counted in the check's report) and the guard held
(the request went to Rails).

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
  proves the routing on the rows the fixture holds. A row the refresh
  does not cover is a row the port will keep over-granting, and no
  verdict in the table above notices.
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
therefore still be honoured for up to **`N + B` seconds**.

With the shipped bound of `B = 30` seconds, a refresh every `N`
seconds leaves a window of `N + 30` seconds in which the port may
answer from a copy that does not have the revocation yet. Shortening the
bound shortens the window; it cannot shorten it to nothing, because the
mirror itself takes time.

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

The window is therefore `N + B` with `N` the refresh interval and `B` the
bound -- and `N` is now the real constraint, because the reconciliation
makes the copy converge instead of drifting.

**The number is now measured, not estimated.** The check revokes an
enrollment at the source, runs the refresh, and reads the clock: the
delay it reports is the wall-clock time from the revocation to the
moment the port's copy no longer holds the revoked grant. The refresh's
summary carries `removed=`, so the report says how many rows the
reconciliation removed as well as how long it took.

The measured delay is the time until the next refresh finds the
revocation, plus the refresh itself. It is a property of the refresh
INTERVAL, not of the bound: the bound `B` is how long a copy may be
stale before the edge stops trusting it, and the delay is how long the
copy actually stays stale. The release decision turns on the measured
number, and the refresh interval is what an operator sets.

## The two postures are alternatives

The nginx front edge (`infra/star-edge/`) **cannot enforce freshness**.
It routes on the `METHOD` and path alone, from a file, and it has no
database to read: it cannot know whether the copy the port would answer
from is fresh, and it cannot ask. A pair enabled on the front edge is
answered by star-http whatever the state of the copy.

The two edges are therefore alternatives, never both — one or the other,
or two deciders decide:

| the posture | routes on | can enforce freshness | survives star-http being down |
|---|---|---|---|
| the in-binary edge (`STAR_EDGE_MODE=rails-default`) | the mode, the allowlist **and the freshness verdict** | yes | no: the switch lives inside the binary |
| the nginx front edge (`infra/star-edge/`) | the `METHOD` and path, from `enabled.map` | no | yes: the switch is a file and a reload |

The pilot's freshness posture is the **in-binary edge**. It is the only
one that can read the generation row, and it is the only one that can
send a request to Rails because the copy is stale. The price is the
price the rollback section of
[production-cutover.md](production-cutover.md) already names: the
one-switch rollback of the in-binary edge needs star-http restarted,
and it is not the rollback that works while star-http is down.

That is why the two are never run together, and why a deployment that
needs the freshness guard and the rollback that survives a dead binary
at the same time has to solve them separately rather than stack them.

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
