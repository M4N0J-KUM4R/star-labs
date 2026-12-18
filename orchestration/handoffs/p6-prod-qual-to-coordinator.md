# Handoff: Lane 6 (production qualification) → the coordinator

**From:** Lane 6 — production qualification and recovery, `sprint/p6-prod-qual`
**Date:** 2026-12-19
**Subject:** one real Canvas-parity defect, measured live on `8ae4a6cc`, in a
crate this lane does not own

## The finding

**A bearer token whose `access_tokens` row is GONE gets a different answer
from the port than from Canvas.**

| | Canvas (the pinned app, live) | the port |
|---|---|---|
| status | 401 | 401 |
| body | `{"errors":[{"message":"Invalid access token."}]}` | `{"errors":[{"message":"user authorization required"}]}` |
| `WWW-Authenticate` | `Bearer realm="canvas-lms"` | `Bearer realm="canvas-lms"` |

Both send the same `WWW-Authenticate`, so the difference is the MESSAGE: the
client reads two different strings for the same refusal.

**Canvas's own source.** `canvas-src/lib/authentication_methods.rb:157`:
`raise AccessTokenError unless @access_token&.usable?`. With no row, `@access_token`
is nil, so `usable?` is false and Canvas raises `AccessTokenError`, whose
envelope is `{"errors":[{"message":"Invalid access token."}]}`
(`canvas-src/app/controllers/application_controller.rb:2303-2305`). Canvas'
own spec says the same (`canvas-src/spec/apis/auth_spec.rb:766-780`).

**The port's source.** `migration/crates/star-auth/src/access_token.rs`: the
row lookup returns `Ok(None)` when no row names the bearer, and the caller
then treats the request as unauthenticated — which is Canvas' answer for a
request with no credential at all, not for a request that carried one. The
message Canvas uses for a row that EXISTS but is unusable is already there
(`TokenCredential::Unusable` → `"Invalid access token."`, `access_token.rs:211-220`);
the gap is only the "no row at all" case.

**The measurement.** Run
[50380214817](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50380214817),
`oracle-equivalence` job, on `46955425` (base `8ae4a6cc`). The artifact
`oracle-equivalence-54/stale-authz.json` carries the four states with both
sides' answers side by side:

| state | Rails | Rust | result |
|---|---|---|---|
| `stale_but_valid` (an old row, still active) | 200 | 200 | matches_canvas |
| `expired` (`permanent_expires_at` in the past) | 401 `Expired access token.` + `expired_at` | the same | matches_canvas |
| `revoked` (`workflow_state = 'deleted'`) | 401 `Revoked access token.` | the same | matches_canvas |
| `missing` (no row) | 401 `Invalid access token.` | 401 `user authorization required` | **differs** |

**Why the coordinator has to act.** `star-auth` is not in any wave-2 lane's
"owns" column, so this lane cannot fix it. The fix is one branch in
`access_token.rs`: a bearer that names no row is not "no caller", it is a
caller whose credential is invalid — the same `TokenCredential::Unusable`
the unusable-row case already produces. The gate that measures it is
`migration/tools/parity/stale_authz.py` (this lane's), and it FAILS while
the divergence stands, on purpose.

## Two things in the lane's own files that the coordinator may want to know

1. **`docs/performance-comparison.md` is stale.** Its "What is still
   unverified" section still says "**No live comparison has been made**".
   One has: run
   [50370192820](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50370192820)
   on `8ae4a6cc`, the protected `compare` job, verdict `complete`. The
   numbers are written up in `migration/docs/performance-evidence.md` (this
   lane's file); `docs/performance-comparison.md` is not this lane's, so it
   was left alone.

2. **The carried-forward explanation for the missing root-scoped
   `sis_import_id` does not hold on this SHA, and it never did.**
   The wave-2 ledger says the replay workaround "places account 6 under
   account 5". It does not any more, and it was never about `sis_import_id`.

   * **What it was for.** Commit `77506773` added the opt-in
     `root-account-sis` profile, and the dump rewrote account 6's
     `parent_account_id` to 5 **so the port's account-scoped user removal —
     then a root-accounts-only route that hard-deleted the user — could not
     take the parity student with it.** It was a workaround for a PORT bug
     in `users_controller`'s `destroy` action.
   * **Why it is gone.** Commit `f1c77097` ("fix(parity): the expired
     credential's moment, and the parity account's parent", 2026-12-05):
     "The port follows Canvas' rule now: the user is looked up globally and
     the right is checked on the domain root account
     (`app/controllers/users_controller.rb`, the `destroy` action), so the
     parity teacher is refused with 403 and the student survives without the
     rewrite. The `CASE` is out of the dump, the profile's overlay is out of
     the seed, and the accounts rows are re-dumped: the seeded parity
     account hangs under no parent, the oracle's value and the recording's
     value." That is **before** this wave's base `8ae4a6cc`.
   * **What is left.** The `root-account-sis` NAME survives only because CI
     asks for the profile by name; the profile is now the shared seed, and
     `seed_replay_db.py`'s own comment says it ("it no longer rewrites a
     row"). `replay-seed.json` carries account 6 ("Parity Account") with
     `parent_account_id: null` — it is its own root.
   * **And the listing is fine.** The account-scoped listing is value- AND
     byte-equivalent on the live oracle (run
     [50373278192](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50373278192),
     `accounts-get-accounts-courses`, 0 mismatches on all three verdicts).
     The recorded body has `sis_import_id: null` for every course and both
     live sides agree on it.

   So the "leading explanation" in the ledger should be struck: the
   workaround was about a destroy route that has since been fixed, and the
   missing `sis_import_id` is not a seed artifact on this SHA.

## What this lane did NOT do

* It did not relax `manage_sis` anywhere, and it did not remove the
  `root-account-sis` profile from the mutation corpus — the profile is what
  CI asks for by name and the seed it selects is now the shared seed.
* It did not merge, deploy, approve the protected environment, or touch
  production traffic or production writes.
