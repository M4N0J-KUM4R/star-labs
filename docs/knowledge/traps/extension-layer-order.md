---
tags: [trap, axum, middleware, cutover]
---
# Trap: an Extension read by a middleware must be layered outside it

**Status: FIXED.** `crates/star-http` wires the pilot edge with the
Extension **after** the middleware:

```rust
.layer(axum::middleware::from_fn(star_proxy::edge::middleware))
.layer(Extension(std::sync::Arc::new(edge_policy)))
```

**What went wrong.** The edge middleware extracts
`Extension<Arc<EdgePolicy>>` to decide which backend answers, and the
decision must run before request handling — so the middleware was layered
last, outermost. But axum layers compose outside-in: the **last layer added
is the outermost**, and it runs **first** on the request path. A middleware
added after the Extension layer therefore runs *before* the Extension layer
has inserted the value, and every request — `/health` included — dies with

```
500 Missing request extension: Extension of type `Arc<EdgePolicy>` was not found
```

**The rule.** `Extension` is data, not handling: the layer that inserts it
must run before the middleware that reads it, so the Extension goes after
the middleware in `.layer()` order (outermost), and *that* position does
not break a "decides before handling" contract — inserting data is not
handling. Any other layer that *handles* the request still sits inside the
middleware.

**Why CI caught it and nothing else could.** The unit tests never assemble
the app (see [[ci-never-assembled-the-router]]); the wiring only exists in
`star-http`'s `main`. The binary-level check
(`tools/parity/rails_default_edge_check.py`) is what saw it: every answer
came back 500 with `backend None`, naming the missing extension type in the
body. A middleware wired without its Extension passes `cargo test -p` and
fails only against the assembled binary.

**Related.** [[decisions/pilot-rails-default-edge]],
[[traps/front-door-delegation]], [[traps/ci-never-assembled-the-router]].
