# Production cutover

For the verified candidate state and the data, worker, GraphQL, and UI
backlog, see the [migration completion handoff](migration-completion-handoff.md).

The port replaces Canvas' API one route at a time. The service is deployed
next to the running Canvas instance, answers the routes it owns, and sends
the rest to Canvas through the front door
(`crates/star-proxy`). Nothing a user sees changes on the first day; every
route that the recorded corpus proves moves onto the port, one pair at a
time.

**The pilot deployment is one shape, and it is the shape this runbook
describes:** the shipped nginx edge (`infra/star-edge/`) in front of the
release binary running in the **pilot posture** (`infra/star-lms-pilot.service`).
The edge decides which upstream owns a request; the port decides whether
the copy it would answer from can be vouched for. Both are needed, and the
two are not two deciders for the same question:

| the question | who decides | how |
|---|---|---|
| does this request shape belong to the port at all? | the **edge** | the method, the path and the query string, from `/etc/star-edge/enabled.map` |
| may the port answer it from its own copy? | the **port** | the freshness verdict for the scope's generation row (`docs/edge-freshness.md`) |

Enabling the edge's allowlist alone gives **no** freshness protection: the
edge cannot read a database, so it cannot know that the port's copy is
stale. The pilot unit is what carries the second half, and it refuses to
start without it.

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

The **pilot posture** is the opposite one, and it is what the pilot
deployment runs: `STAR_EDGE_MODE=rails-default` with one enabled pair, so
the port answers that pair and hands everything else to Canvas — and, in
this deployment, hands the enabled pair to Canvas too whenever its copy of
the covered rows cannot be vouched for.

| the request | who answers it |
|---|---|
| an enabled `METHOD /path` pair, and `/health` | the port, when its copy is fresh; Canvas otherwise |
| everything else | Canvas |

## The pilot edge: Rails by default

A pilot deployment runs the opposite posture, because a pilot must prove that
traffic can be handed to Rust one pair at a time while Rails keeps answering
everything else — including paths the port already handles, so an unproven
route can never answer live traffic by accident.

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

**The freshness gate.** In `rails-default` the port installs the freshness
probe, and it answers from its own copy only while that copy is fresh. A
stale or missing generation is decided for Canvas before the port touches
its read model — a new rule, not a retry. The contract is
[`docs/edge-freshness.md`](edge-freshness.md); the two variables are
`STAR_EDGE_FRESHNESS_SCOPE` and `STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS`.

**The caller's bearer.** The port forwards a delegated request **as it came
in**: the method, the path, the query string, the headers and the body. The
`Authorization` header therefore reaches Canvas unchanged, and the caller's
bearer must be a credential that **both** accept: a Canvas access token
that the port's own `access_tokens` table also knows (the port looks it up
by the hash the refresh mirrors). A bearer the port does not know is
answered by the port with a 401 — and a port whose copy holds no token row
for the caller cannot answer the listing at all.

**How to tell which backend answered.** In a pilot mode every answer carries
the `x-star-edge-backend` header: `rust` when the port answered, `canvas`
when the Rails instance behind `STAR_CANVAS_ORIGIN` answered. Behind the
shipped edge the header names the upstream **the edge chose**, so a request
the port delegated still reads `rust`; the port's own verdict is the
`x-star-edge-freshness` header next to it:

    curl -sD - -o /dev/null "$EDGE_URL/api/v1/courses" \
      | grep -i 'x-star-edge-\(backend\|freshness\)'

```
x-star-edge-backend: rust
x-star-edge-freshness: stale
```

`stale` means the edge sent the request to the port and the port handed it
on to Rails.

## The staging configuration: the pilot unit behind the edge

The staging deployment of the pilot is the **pilot unit**
(`infra/star-lms-pilot.service`) behind the **front edge**
(`infra/star-edge/`). The single-binary posture — star-http as the edge, no
process in front of it — is still measured (`rails_default_edge_check.py`),
but it is not the deployment: its switch lives inside the binary, so it
cannot be used while the binary is down.

The pilot unit states the posture, and the proof
(`migration/tools/parity/pilot_posture_check.py`) reads the posture out of
that file and starts the real binary with it, so the deployment and the
proof cannot drift apart:

```ini
Environment=STAR_EDGE_MODE=rails-default
Environment="STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"
Environment=STAR_CANVAS_ORIGIN=http://canvas.internal:3000
Environment=STAR_EDGE_FRESHNESS_SCOPE=default
Environment=STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=30
```

**The route value is quoted, and the quotes are part of the value.** systemd splits an
unquoted `Environment=` assignment at whitespace, so `STAR_EDGE_RUST_ROUTES=GET
/api/v1/courses` would reach the service as two words: the pair would arrive as `GET`, and
`/api/v1/courses` would be refused as an invalid environment assignment and ignored —
the port would then answer none of the pairs the unit states. Inside the quotes the value
is one assignment, and the service receives `GET /api/v1/courses` whole.

* `STAR_EDGE_MODE=rails-default` installs the edge middleware **and** the
  freshness probe. Without it the mode is `rust-first`, no middleware is
  installed, and the port answers every request from its own copy: **the
  protection is off, not "on by default"**.
* `STAR_EDGE_RUST_ROUTES` is the one pair the port answers itself. It
  matches the method and the path only — the query string is not part of
  it — so the **edge** is what keeps a paginated or filtered request off
  the port (see the rule below).
* `STAR_CANVAS_ORIGIN` **must** be the same Rails instance the edge's
  `star_edge_rails` upstream names. The port delegates a stale or missing
  generation to exactly that instance; a port that delegated to a different
  one would answer half the traffic from one Rails and fall back to
  another. The proof asserts that the unit and the shipped edge name the
  same instance.
* `STAR_EDGE_FRESHNESS_SCOPE` and `STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS`
  are the guard. The binary falls back to its built-in scope and bound when
  they are absent, so the unit refuses to start without them: a missing
  variable is a bound nobody chose, and a port that answers from a copy
  nobody vouched for is the failure this deployment exists to prevent.

`DATABASE_URL` and `STAR_JWT_SECRET` are **not** in the unit. They come
from the protected `EnvironmentFile` (`/etc/star-lms/star-lms.env`), which
`scripts/lab-deploy.sh` provisions with mode 0640 and which never appears
in the repository. `STAR_JWT_SECRET` is the secret the port keys the access
token hash with; the refresh mirrors the access-token state, so the port's
copy knows which Canvas credentials it accepts.

`STAR_EDGE_PILOT_DEVELOPER_KEY_ID` comes from that file too. It is the id of
the **dedicated developer key the pilot credential is issued under**, in the
port's own `developer_keys` table. The id is not a secret, but it is
provisioned with the key itself, so it is deployment-specific.

It is the gate that says **who** may be answered from the port's copy. The
edge's rule says which request *shape* may reach the port and says nothing
about who is asking, so without this gate an ordinary caller with a valid
Canvas token reaches the Rust tier exactly as the pilot actor does. With it,
the port answers only the caller whose credential resolves to that key, and
hands every other caller to Rails **with the caller's own bearer** — so
Canvas decides what they see. The unit refuses to start when the variable is
missing or is not a number.

The unit binds `STAR_PORT=8080`, the port the shipped edge's Rust upstream
names. Only one star-lms unit may hold it: stop `star-lms.service` before
starting `star-lms-pilot.service`.

## The staging front edge: the switch outside star-http

The front edge (`infra/star-edge/`) moves the decision in front of the
binary. nginx answers every request with Rails unless the request's shape is
enabled in the allowlist file, and the rollback is a file plus a reload —
nothing star-http owns, so it works exactly when star-http cannot be
restarted.

| the request | who answers it |
|---|---|
| an enabled pair in `enabled.map` (none on install) | star-http, which then decides fresh-or-Rails |
| everything else, `/health` aside | Rails |

A request routed to star-http is never retried on Rails: if star-http
cannot answer, the edge answers its own 502 — and a write never reaches
star-http at all, because the method is part of the pair.

### The rule

The edge's key is **the method, the path and the query string**
(`map "$request_method $uri$is_args$args"`). An enabled entry admits ONE
request shape:

| request | admitted to the port? | why |
|---|---|---|
| `GET /api/v1/courses` (no query string) | yes | the pair the parity was measured for |
| `GET /api/v1/courses?per_page=2` | no | a different pair: pagination is not proved |
| `GET /api/v1/courses?state=available` | no | a different pair: filters are not proved |
| `POST /api/v1/courses` | no | a write; writes stay on Rails |
| `GET /api/v1/accounts/6/courses` | no | a different path, and the account-scoped listing is not proved |
| every other path | no | not enabled |

**Every traffic that is not the exact pair stays on Rails**, at the edge,
before the port is asked. That is deliberate: the port's pagination, its
filters and its account-scoped listing are not proved against Canvas, and
the port's own allowlist matches the method and the path only — the edge is
the only place the query string can be kept off the port.

### The files

staging: `/etc/star-edge/`, the unit is `star-edge.service`, the edge
listens on 8081, Rails stays on 3000 and star-http on 8080 behind it.

| file | what it is |
|---|---|
| `nginx.conf` | the routing: Rails by default, the enabled shapes to star-http, `/health` the edge's own |
| `enabled.map` | the allowlist the edge reloads from; one entry per shape; ships with no enabled entries, so **Rails answers everything** |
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
reaches star-http. `pilot_posture_check.py` (CI) proves the same switch
in the deployment that is actually shipped: the edge in front of the real
port in the pilot posture.

### How to tell which backend answered

Every routed answer carries the `x-star-edge-backend` header — the same
header the single-binary pilot uses: `rust` when star-http was chosen,
`canvas` when Rails was. It is stamped with `always`, so Canvas' 401 and
404 answers carry it too. Two answers carry no stamp because nothing was
routed: the edge's own `/health`, and the edge's own 502 — whose stamp
names the backend the edge *chose* while the status says it never
answered.

    curl -sD - -o /dev/null http://staging:8081/api/v1/courses | grep -i x-star-edge-backend

## The environment

| variable | what it is |
|---|---|
| `DATABASE_URL` | the Canvas PostgreSQL database — the port's **own copy**, not the live Rails database |
| `STAR_JWT_SECRET` | the secret the port keys the access-token hash with; the same value the deployment uses everywhere |
| `STAR_PORT` / `PORT` | the port the service listens on (8080 in the pilot deployment; the edge's Rust upstream names it) |
| `STAR_CANVAS_ORIGIN` | the Canvas instance the front door and the edge delegate to; **unset means no delegation — in a pilot mode that disables forwarding, it does not roll back** |
| `STAR_CANVAS_DOMAIN` | the domain Canvas names in its `content-security-policy` header; the recorded answers carry it |
| `STAR_EDGE_MODE` | the routing posture: unset/`rust-first` (the default), `rails-default` (the pilot), `rails-all` (the one-switch rollback) |
| `STAR_EDGE_RUST_ROUTES` | the pilot allowlist: the `METHOD /path` pairs the port answers; unset or empty is an empty allowlist |
| `STAR_EDGE_FRESHNESS_SCOPE` | the scope the freshness gate reads; `default` |
| `STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS` | how old that scope's copy may be before the port stops answering from it; `30` |
| `STAR_EDGE_PILOT_DEVELOPER_KEY_ID` | the id of the developer key the pilot credential is issued under; the gate that decides **who** the port may answer from its own copy. Unset means no gate is installed and every caller is answered from the port's copy — the unit refuses to start without it |

The port applies its own migrations on start. Do not point the pilot at
the live Rails database. Boot the exact release artifact against a
disposable target, verify schema and data reconciliation, and prepare a
separate data cutover and rollback plan before moving any writes.

## The steps

The order matters: each step is only safe because the one before it has
happened. The proof is the last step, and it is the step that makes the
deployment a fact rather than a plan.

1. **Install the pinned release artifact.** The pin is the candidate
   **commit**: the artifact `star-lms-release-<sha>` (or
   `star-lms-release-musl-<sha>`) that the `production-build` workflow
   built from that commit. It is built with
   `cargo build --release --locked --manifest-path migration/Cargo.toml
   --bin star-http --bin star-worker`, it carries `BUILD_INFO`
   (`commit=<sha>`, `target=`, `binaries=`) and `SHA256SUMS`, and the
   staging verifies the checksum before installing the binary at
   `/usr/local/bin/star-lms`. **Only the green runs of that exact SHA
   count**: the corpus replay, `rails_default_edge_check.py`,
   `star_edge_check.py`, `star_edge_freshness_check.py` and
   `pilot_posture_check.py`. A run on another SHA proves another binary.
   *What it proves:* the artifact in place is the one that was measured.
2. **Write the pilot env file.** `/etc/star-lms/star-lms.env`, mode 0640,
   root-owned, holding `DATABASE_URL` (the port's own copy),
   `STAR_JWT_SECRET` and `STAR_EDGE_PILOT_DEVELOPER_KEY_ID` (the id of the
   dedicated developer key the pilot credential is issued under). Nothing
   else, and nothing in the repository. The posture is not here: it is in
   the unit.
   *What it proves:* the port can read its copy, can resolve the caller's
   bearer, and knows which one caller it may answer from its own copy.
3. **Start the pilot unit.** `sudo systemctl stop star-lms` (it holds the
   same port) and `sudo systemctl start star-lms-pilot`. The unit refuses
   to start when the posture is incomplete **or when the identity gate is
   not configured**, and the port's own migrations run on start.
   *What it proves:* the port is up in the pilot posture, with the
   freshness probe and the identity gate installed.
4. **Enable the pair in the deployed allowlist.** In
   `/etc/star-edge/enabled.map`:

   ```
   "~^GET /api/v1/courses$" star_edge_rust;
   ```

   One line, one shape: the method, the path and **no** query string. The
   repository's own `enabled.map` ships empty and stays empty; enabling a
   pair is a deployment step, never a commit.
   *What it proves:* nothing yet — the edge admits the shape, and the
   port still decides whether it may answer.
5. **Reload the edge.** `sudo systemctl reload star-edge`. The reload is
   asynchronous; wait until a request carries the new routing.
   *What it proves:* the shape is admitted to the port.
6. **Run the proof.** In CI, `pilot_posture_check.py` stands the whole
   deployment up — the shipped `nginx.conf`, the real binary, the posture
   read out of the unit — and proves, run by run: a fresh generation is
   served by the port and the upstream is consulted 0 times; a stale
   generation and a missing generation are served by Rails, the upstream
   consulted exactly once each; a write on the admitted path reaches
   Rails; a GET with a query string reaches Rails; with the port stopped
   the edge's own 502 answers, visibly; and the shipped rollback script,
   run while the port is stopped, sends the same URL to Rails. On the
   deployed host, the same properties are visible in the headers:

   ```sh
   curl -sD - -o /dev/null "$EDGE_URL/api/v1/courses" \
     -H "Authorization: Bearer $CANVAS_TOKEN" \
     | grep -i 'x-star-edge-\(backend\|freshness\)'
   ```

   `x-star-edge-freshness: fresh` means the port answered from its own
   copy; `stale` or `missing` means the port handed the request to Rails.
   *What it proves:* the deployment does what this runbook says.
7. **Keep every write on Rails.** The pilot reads. No write pair is
   enabled, and the port's own allowlist names none.

**The rollback is the shipped script**, and it is the same one command in
every state:

```sh
sudo /etc/star-edge/star-edge-rollback.sh
```

It empties `/etc/star-edge/enabled.map` and reloads the edge. It needs
nothing from star-http — not the process, not its database — so it works
when the port cannot be started at all, which is the state it exists for.
After it, Rails answers everything again, the enabled pair included.

Unsetting `STAR_CANVAS_ORIGIN` is **not** a rollback: in a pilot mode it
turns forwarding off, and every request the policy decided for Rails fails
503. The in-binary rollback (`STAR_EDGE_MODE=rails-all` with the origin
set) needs the port restarted, so it is the fallback for a port that is up
and mis-configured — not the rollback for a port that is down.

## What the corpus does not cover

The corpus is 460 cases; Canvas mounts 1292 API routes. A route with no
recorded answer is *mounted*, not *proven*. The scoreboard separates the
two: "mounted" is the route table, "proven" is the replay.

The admitted pair is proven for one actor and one shape. The corpus holds
ONE recorded answer for `GET /api/v1/courses` — the account
administrator/teacher of the pilot tenant, with no query string — and the
live oracle lane compares that one case. The port's own listing is
enrollment-backed for every caller, so a student, an observer, a TA, a
designer and a site administrator all get an answer from it, and **none of
those answers has been compared against Canvas**. The port's listing also
implements no filters — Canvas' `state`, `enrollment_state`,
`enrollment_role`, `enrollment_type`, `account_id`, `include` and
`exclude_blueprint_courses` are all absent from it — which is why the
edge's rule keeps every query string on Rails.

So the pilot's traffic must be constrained to the actors that were
compared: the pilot tenant's administrator/teacher, with the exact
pair. Every other actor's traffic stays on Rails until a recording and a
live oracle comparison exist for it.

The UI is the other gap: the port ships a server-rendered shell, not
Canvas' React frontend (5,459 TSX files). The edge delegates the browser's
requests to Canvas until that surface is ported, so the UI is never the
reason a cutover stalls.

## The oracle

`canvas-boot/` runs a real Canvas (Rails 8, Ruby 3.4, PostgreSQL 16) with
the schema and the seed the corpus was recorded against. It is how a
disagreement is settled: the recorded answer wins, and when the port and
the tests disagree with it, the oracle is asked directly.

The oracle lane compares ONE case per dispatch (`inputs.case`), with the
actor's own token, and it is manual: it is run for the candidate, not in
the pull request.

## Measuring the cutover

Run the equivalence checker for the exact pilot route before benchmarking.
A recorded match alone is not a live Rails comparison. For release evidence,
run the candidate and live Rails on equivalent non-production data, check
authentication and pagination, and use the actual nginx front edge. Record
the artifact SHA, repeat the measurement, and include the total Rails + Rust
CPU and memory if both have to run. Diagnostic timings against a synthetic
replay DB do not authorize enabling a route.

The measured number for the pilot's freshness guard is in
[`docs/edge-freshness.md`](edge-freshness.md): the exposure is
`min(B, N + D)` — the bound, the refresh interval and the measured refresh
duration — and the bound only caps it.
