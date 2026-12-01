# Production cutover

For the verified candidate state and the data, worker, GraphQL, and UI
backlog, see the [migration completion handoff](migration-completion-handoff.md).

The port replaces Canvas' API one route at a time. The service is deployed
next to the running Canvas instance, answers the routes it owns, and sends
the rest to Canvas through the front door
(`crates/star-proxy`). Nothing a user sees changes on the first day; every
route that the recorded corpus proves moves onto the port, one pair at a
time.

## What the service is

One binary: `star-http`. It owns the API, the GraphQL API, the server-rendered
UI shell and the front door.

| the request | who answers it |
|---|---|
| a route the port owns | the port |
| a route the port does not own | Canvas, through the front door |
| a path the port does not own and no origin is set | 404 |

That table is the **rust-first** posture (`STAR_EDGE_MODE` unset): the port
answers what it owns and delegates the rest. CI and the corpus replay measure
this posture, and it stays the default.

## The pilot edge: Rails by default

A pilot deployment runs the opposite posture, because a pilot must prove that
traffic can be handed to Rust one pair at a time while Rails keeps answering
everything else — including paths the port already handles, so an unproven
route can never answer live traffic by accident.

| the request | who answers it |
|---|---|
| an explicitly enabled `METHOD /path` pair, and `/health` | the port |
| everything else | Canvas, through the edge |

The policy lives in front of the router, not behind it: the decision is made
**before** request handling, and it is final. A request decided for the port
is answered by the port — a 404 included — and is never retried on Canvas; a
request decided for Canvas never reaches the port. In the pilot modes the
inner front door carries no origin, so a pair enabled by mistake cannot be
silently answered by Canvas.

The allowlist starts empty. Enable a pair with `STAR_EDGE_RUST_ROUTES` —
`GET /api/v1/courses/{id}`, where `{seg}` matches exactly one path segment
and entries are separated by commas or newlines — and restart. Remove the
entry and restart to hand that pair back.

| `STAR_EDGE_MODE` | the posture |
|---|---|
| unset / `rust-first` | the historical posture above; no edge is installed at all |
| `rails-default` | the pilot: Canvas answers everything except the enabled pairs |
| `rails-all` | the one switch that sends **all** traffic back to Canvas, enabled pairs included |

**Unsetting `STAR_CANVAS_ORIGIN` is not a rollback.** In the pilot modes it
turns off forwarding itself: every request the policy decided for Canvas then
fails 503 — naming `STAR_CANVAS_ORIGIN` — until the origin is set again.
Enabled pairs and `/health` keep answering, because they need no upstream.
The rollback for a pilot is `STAR_EDGE_MODE=rails-all` **with** the origin
set: one variable and a restart, not a redeploy.

`/health` is the edge's own liveness probe and is never delegated, in any
mode: a deployment's health check must not depend on the upstream it is being
cut over from.

## The staging configuration (star-http as the edge)

This is the single-binary staging posture: star-http itself is the edge,
and `rails_default_edge_check.py` (CI) proves it. The pilot deployment
with the switch that survives star-http being down is the front edge in
the next section — the two are alternatives, not layers: run one or the
other, never both, or two deciders decide.

The single-binary pilot sets:

```sh
STAR_EDGE_MODE=rails-default
STAR_CANVAS_ORIGIN=http://canvas.internal:3000   # the running Rails instance
STAR_EDGE_RUST_ROUTES=""                        # empty: nothing is enabled yet
```

`DATABASE_URL`, `STAR_JWT_SECRET`, `STAR_PORT` and `STAR_CANVAS_DOMAIN` are
as below. Enable a pair by adding it to `STAR_EDGE_RUST_ROUTES` and
restarting; roll it back by removing it and restarting.

**How to tell which backend answered.** In a pilot mode every answer carries
the `x-star-edge-backend` header: `rust` when the port answered, `canvas`
when the Rails instance behind `STAR_CANVAS_ORIGIN` answered:

    curl -sD - -o /dev/null "$EDGE_URL/api/v1/courses" | grep -i x-star-edge-backend

## The staging front edge: the switch outside star-http

The single-binary pilot above routes correctly while star-http is up —
but its switch lives inside the binary. If star-http cannot start, or its
PostgreSQL is unavailable, there is no process left to route anything
anywhere: the site is dark, and the rollback cannot be served.

The front edge (`infra/star-edge/`) moves the decision in front of the
binary. nginx answers every request with Rails unless the pair is enabled
in the allowlist file, and the rollback is a file plus a reload — nothing
star-http owns, so it works exactly when star-http cannot be restarted.
This is the staging pilot configuration.

| the request | who answers it |
|---|---|
| explicitly enabled pairs in `enabled.map` (none on install) | star-http |
| everything else, `/health` aside | Rails |

star-http behind the front edge runs in its historical posture: no
`STAR_EDGE_MODE`, no `STAR_CANVAS_ORIGIN` — none of the variables above.
The front edge is the only decider, and a pair enabled on the edge by
mistake answers star-http's own 404, visibly, never silently from Rails.
A request routed to star-http is never retried on Rails: if star-http
cannot answer, the edge answers its own 502 — and a write never reaches
star-http at all, because the method is part of the pair.

### The files

staging: `/etc/star-edge/`, the unit is `star-edge.service`, the edge
listens on 8081, Rails stays on 3000 and star-http on 8080 behind it.

| file | what it is |
|---|---|
| `nginx.conf` | the routing: Rails by default, the enabled pairs to star-http, `/health` the edge's own |
| `enabled.map` | the allowlist the edge reloads from; one entry per pair; ships with no enabled entries, so **Rails answers everything** |
| `star-edge-rollback.sh` | the tested switch (below) |
| `star-edge.service` | the systemd unit: the edge runs as the `nginx` user, needs neither star-http nor its database |

Install: `dnf install nginx`, copy the four files, `systemctl enable
--now star-edge`. Install with the shipped empty allowlist. After the
exact candidate passes parity and the staging rehearsal, add
`"~^GET /api/v1/courses$" star_edge_rust;` to `enabled.map` and run
`systemctl reload star-edge`. Keep write pairs on Rails.

### The tested switch

```sh
sudo /etc/star-edge/star-edge-rollback.sh
```

One command, run while star-http is down — that is what it is for. It
empties `enabled.map` and reloads the edge (the unit's `ExecReload` is
the same nginx reload the script runs without systemd). An empty
allowlist is the default posture, so after the switch Rails answers
everything, the enabled pair included, without star-http being up at
all. Re-enable a pair by restoring its line in `enabled.map` and
reloading. `star_edge_check.py` (CI, "Canvas parity replay") drives this
script as shipped and proves the sequence: the enabled GET reaches
star-http; star-http stops, and a restart whose PostgreSQL is
unavailable never comes up; the switch sends the same URL to Rails
**while star-http is still down**; and a write on the same path never
reaches star-http.

### How to tell which backend answered

Every routed answer carries the `x-star-edge-backend` header — the same
header the single-binary pilot uses: `rust` when star-http answered,
`canvas` when Rails did. It is stamped with `always`, so Canvas' 401 and
404 answers carry it too. Two answers carry no stamp because nothing was
routed: the edge's own `/health`, and the edge's own 502 — whose stamp
names the backend the edge *chose* while the status says it never
answered.

    curl -sD - -o /dev/null http://staging:8081/api/v1/courses | grep -i x-star-edge-backend

## The environment

| variable | what it is |
|---|---|
| `DATABASE_URL` | the Canvas PostgreSQL database |
| `STAR_JWT_SECRET` | the secret the port keys the access-token hash with; the same value the deployment uses everywhere |
| `STAR_PORT` / `PORT` | the port the service listens on (8099 by default) |
| `STAR_CANVAS_ORIGIN` | the Canvas instance the front door and the edge delegate to; **unset means no delegation — in a pilot mode that disables forwarding, it does not roll back** |
| `STAR_CANVAS_DOMAIN` | the domain Canvas names in its `content-security-policy` header; the recorded answers carry it |
| `STAR_EDGE_MODE` | the routing posture: unset/`rust-first` (the default), `rails-default` (the pilot), `rails-all` (the one-switch rollback) |
| `STAR_EDGE_RUST_ROUTES` | the pilot allowlist: the `METHOD /path` pairs the port answers; unset or empty is an empty allowlist |

The port applies its own migrations on start. Do not point the pilot at
the live Rails database. Boot the exact release artifact against a
disposable target, verify schema and data reconciliation, and prepare a
separate data cutover and rollback plan before moving any writes.

## The steps

1. **Deploy the pilot edge on.** In staging, the front edge: install the
   `infra/star-edge/` files behind the running Canvas, with the allowlist
   shipping with no enabled entries, so all application traffic stays on Rails. The
   single-binary posture is the alternative for a deployment that cannot
   put a process in front: `STAR_EDGE_MODE=rails-default`,
   `STAR_CANVAS_ORIGIN` pointed at the running Canvas, the allowlist
   empty. Either way Canvas answers every request and no traffic moved —
   but only the front edge's switch answers while star-http is down.
2. **Watch the corpus.** `migration/rust/app-cases/` holds Canvas' recorded
   answers (status, headers, body) for 460 cases. The replay in CI
   (`rust-anything app replay`) diffs the port's answers against them and
   fails when a case that passed regresses.
3. **Enable a pair.** Opt in only after the exact artifact passes parity
   for that route, a comparable live-Rails benchmark shows the intended
   gain, and the staging rollback rehearsal succeeds. On the front edge: add the `METHOD /path` entry to `enabled.map`
   and reload the edge. Single-binary: add the pair to
   `STAR_EDGE_RUST_ROUTES` and restart. Remove the entry (and reload or
   restart) to hand the pair back. The scoreboard
   (`tools/parity/parity.py report`) says how many of Canvas'
   routes the port owns.
4. **Roll back** one pair by removing its entry, or everything at once. On
   the front edge: `star-edge-rollback.sh` — it needs nothing from
   star-http, which is the point. Single-binary: `STAR_EDGE_MODE=rails-all`
   with the origin set — a switch that needs star-http restarted. Unsetting
   `STAR_CANVAS_ORIGIN` does **not** roll back in either posture — see the
   pilot edge above.

## What the corpus does not cover

The corpus is 460 cases; Canvas mounts 1292 API routes. A route with no
recorded answer is *mounted*, not *proven*. The scoreboard separates the
two: "mounted" is the route table, "proven" is the replay.

The UI is the other gap: the port ships a server-rendered shell, not
Canvas' React frontend (5,459 TSX files). The edge delegates the browser's
requests to Canvas until that surface is ported, so the UI is never the
reason a cutover stalls.

## The oracle

`canvas-boot/` runs a real Canvas (Rails 8, Ruby 3.4, PostgreSQL 16) with
the schema and the seed the corpus was recorded against. It is how a
disagreement is settled: the recorded answer wins, and when the port and
the tests disagree with it, the oracle is asked directly.

## Measuring the cutover

Run the equivalence checker for the exact pilot route before benchmarking.
A recorded match alone is not a live Rails comparison. For release evidence,
run the candidate and live Rails on equivalent non-production data, check
authentication and pagination, and use the actual nginx front edge. Record
the artifact SHA, repeat the measurement, and include the total Rails + Rust
CPU and memory if both have to run. Diagnostic timings against a synthetic
replay DB do not authorize enabling a route.
