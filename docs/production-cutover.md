# Production cutover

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

## The staging configuration

The pilot staging deployment sets:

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

The port applies its own migrations on start. Every migration is additive
(`ALTER TABLE ... ADD COLUMN`), so the port can run against a Canvas database
that already has the data: nothing is dropped, renumbered or rewritten.

## The steps

1. **Deploy the pilot edge on.** `STAR_EDGE_MODE=rails-default`,
   `STAR_CANVAS_ORIGIN` pointed at the running Canvas, the allowlist empty.
   Canvas answers every request; the port answers nothing but `/health`; the
   port is now the edge, and no traffic moved.
2. **Watch the corpus.** `migration/rust/app-cases/` holds Canvas' recorded
   answers (status, headers, body) for 460 cases. The replay in CI
   (`rust-anything app replay`) diffs the port's answers against them and
   fails when a case that passed regresses.
3. **Enable a pair.** A route moves onto the port when its family passes the
   corpus: add its `METHOD /path` pair to `STAR_EDGE_RUST_ROUTES` and
   restart. Remove the entry and restart to hand the pair back. The
   scoreboard (`tools/parity/parity.py report`) says how many of Canvas'
   routes the port owns.
4. **Roll back** one pair by removing its entry, or everything at once with
   `STAR_EDGE_MODE=rails-all`. No redeploy, no data change. Unsetting
   `STAR_CANVAS_ORIGIN` does **not** roll back — see the pilot edge above.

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
