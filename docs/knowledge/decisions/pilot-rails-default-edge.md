---
tags: [decision, cutover, pilot]
---
# Decision: a pilot runs the edge Rails-by-default, not Rust-by-default (2026-11-30)

**Decision.** A pilot deployment inverts the front door: the Rails instance
answers every request unless its `METHOD /path` pair is explicitly enabled
for Rust (`STAR_EDGE_RUST_ROUTES`, empty to start), the decision is made by
the outermost layer **before** request handling, and it is final. 
`STAR_EDGE_MODE` picks the posture: `rust-first` (the default, and what CI
and the corpus replay measure), `rails-default` (the pilot), `rails-all`
(the one switch that sends every pair back to Rails, enabled pairs
included).

**Why.** The rust-first front door lets the port answer anything it happens
to own. That is right while the corpus is the measure, and wrong for a
pilot: a pilot must hand traffic to Rust one proven pair at a time, with
Rails answering everything else — including paths the port already handles
— or an unproven route answers live traffic by accident, and nobody can
tell which backend answered a request.

**What it needs.**
- The decision made before request handling, and final: no retry on Rails
  after a Rust handler has run (a mis-enabled pair answers the port's own
  404, visibly), and no Rust at all for anything not enabled.
- An allowlist that starts empty, so a pilot starts 100% Rails.
- One switch that is a real rollback: `rails-all`, with the origin set.

**How it is built (2026-11-30).** `crates/star-proxy/src/edge.rs` is the
policy: `EdgePolicy` reads `STAR_EDGE_MODE` and `STAR_EDGE_RUST_ROUTES`,
`decide` is the decision, and `middleware` is the layer. `star-http`
installs it outermost — after every other layer — only when the policy is
active, and in a pilot mode the inner front door carries no origin, so a
request handed to Rust is answered by Rust alone. Every answer in a pilot
mode carries `x-star-edge-backend` (`rust` or `canvas`) naming the backend
that answered; in `rust-first` nothing is installed and not one response
header changes, or the corpus replay stops measuring only the port.

Unsetting `STAR_CANVAS_ORIGIN` is **not** a rollback in a pilot mode: it
disables forwarding, and every request the policy decided for Rails fails
503 naming the variable until the origin is set again. The runbook
(`docs/production-cutover.md`) carries the staging configuration.

**What moved outside (2026-11-30).** A switch inside the binary cannot be
served when the binary cannot start — if star-http's PostgreSQL is
unavailable there is no process left to route anything anywhere. The
staging front edge (`infra/star-edge/`) moves the same decision in front
of the binary: nginx answers with Rails by default, the enabled pairs go
to star-http, and the rollback is `star-edge-rollback.sh` — empty the
allowlist file, reload the edge — which touches nothing star-http owns,
so it works exactly while star-http is down. `star-http` behind the front
edge runs in its historical posture (no edge env): the front edge is the
only decider, and a mis-enabled pair answers the port's own 404, visibly.
`tools/parity/star_edge_check.py` proves the five claims, including the
one the layer exists for: after the shipped switch runs, the same URL
reaches Rails **while star-http is still down**. The identification
header is the same on both edges; see
[[traps/nginx-add-header-success-codes]] and
[[traps/nginx-compiled-temp-paths]] for what the front edge's
configuration had to get right.

**Related.** [[decisions/cutover-front-door]],
[[traps/front-door-delegation]], [[traps/front-door-original-path]].
