# Verification receipt — lane 6, production qualification and recovery, on `8ae4a6cc`

- **Receipt id:** `p6-prod-qual-verify-001`
- **Date:** 2026-12-19
- **Lane:** 6 — production qualification and recovery
- **Branch / PR:** `sprint/p6-prod-qual` · [#372](https://github.com/M4N0J-KUM4R/star-labs/pull/372)
- **Base:** `main` @ `8ae4a6ccc29b920ae8574de9c986add205d1a994` (the merge of PR #329)
- **Full write-up:** `migration/evidence/pilot-read/PILOT-02-production-qualification.md`
- **Verdict:** the read-only pilot's **listing workflow has live parity on this
  SHA**, and the pilot's **performance comparison exists and is published**.
  **One real Canvas-parity defect was found**, in a crate no wave-2 lane owns
  (`star-auth`), and the gate that measures it is red until it is fixed. **The
  owner's live staging instance is unreachable**, so the lane that compares the
  exact candidate against that instance is BLOCKED.

## What was measured, and where the evidence is

| claim | measured on | evidence |
|---|---|---|
| `GET /api/v1/courses` is VALUE-equivalent to live Canvas | `8ae4a6cc` | run [50373263989](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50373263989), artifact `oracle-equivalence-52/oracle-equivalence.json`: Rust 0, Rails 0, Rust-vs-Rails 0 mismatches, `recorded_body_used_as_answer: false` |
| the same listing is BYTE-equivalent, with the self-reported address masked out | `8ae4a6cc` | artifact `oracle-equivalence-52/byte-order-parity.json`: `identical_with_address_masked: true`, `key_order_matches: true`, `same_keys: true`, `difference_kind: identical`; `raw_identical: false` is the address artifact and is reported as its own fact |
| the three byte-level classes, each measured separately | `8ae4a6cc` | artifact `oracle-equivalence-54/byte-classes.json`: key order **matched**; HTML escaping **matched** (one value carries `&`, `<`, `>`; both sides write exactly one of each); timestamp precision **matched** (the source instant carried a fraction, and no path differs) |
| the stale-authorization fallback | `8ae4a6cc` | artifact `oracle-equivalence-54/stale-authz.json` — three of the four states match Canvas exactly; the fourth does not (below) |
| the performance comparison, with equivalence FIRST | `8ae4a6cc` | run [50370192820](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50370192820), artifacts `performance-compare/parity.json` and `compare.json`; verdict `complete`, published, no failures |
| the rollback at the edge, with Rust OFFLINE | `8ae4a6cc` | the `canvas-replay` job (`star_edge_check.py`, `pilot_posture_check.py`, `front_door_check.py`); the shipped `infra/star-edge/star-edge-rollback.sh` is run as staged |
| the data-recovery rehearsal | `8ae4a6cc` | run [50365539967](https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50365539967), conclusion `success` |
| all seven rebased CI branches | their own heads | no failure, nothing in progress, on any of them |

## The defect this lane found

**A bearer token whose `access_tokens` row is GONE is refused with a
different message than Canvas uses.**

| | Canvas (live, pinned) | the port |
|---|---|---|
| status | 401 | 401 |
| body | `{"errors":[{"message":"Invalid access token."}]}` | `{"errors":[{"message":"user authorization required"}]}` |

Canvas raises `AccessTokenError` when the row does not name the bearer
(`canvas-src/lib/authentication_methods.rb:157`) and renders `Invalid access
token.` (`canvas-src/app/controllers/application_controller.rb:2303-2305`).
The port's `migration/crates/star-auth/src/access_token.rs` returns `Ok(None)`
for a token that names no row, so the request looks like one that carried no
credential at all. The message for a row that EXISTS but is unusable is
already right in the port; only the "no row at all" case is missing it.

`star-auth` is in no wave-2 lane's "owns" column. The proof, the envelopes and
the one-branch fix are in `orchestration/handoffs/p6-prod-qual-to-coordinator.md`.

## What this lane did NOT do

* It did not relax `manage_sis`, and it did not remove the `root-account-sis`
  profile from the mutation corpus. The profile's name survives because CI
  asks for it by name; it no longer rewrites a row, and the seed now carries
  account 6 as its own root — the reason the workaround existed (a port bug in
  `users_controller`'s `destroy`) was fixed in `f1c77097`, before this wave's
  base.
* It did not merge, deploy, approve the protected environment, or touch
  production traffic or production writes.
* It did not edit `migration/crates/**` (no crate is its own), `migration/ui/**`,
  `browser-smoke/**`, `migration/tools/jobs/**` or `tasks.md`.
* It did not edit `orchestration/migration-reservations.json`: it adds no
  `NNNN_*.sql` file, and the ledger's own checker refuses a `merged`
  reservation with no file and refuses `max_merged` that is not the highest
  file number (`orchestration/check-migration-ledger.py`, acceptance 1b and the
  `max_merged` sanity rule). The number `0297` therefore stays unrecorded
  until a migration file exists to record it against — the same state `0282`
  records.
* It did not run a build, a test or a clippy locally. The Rust validation is
  GitHub Actions' job, and the Python tools' own suites run in CI.
