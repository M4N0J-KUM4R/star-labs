# Canvas Rails to Rust migration

Preserve Canvas behavior while reducing runtime cost. The production milestone
is one verified read-only Rust route behind the Rails-default edge; that is not
full migration completion. Use the pinned Canvas source and recorded responses.

## Start here

- Read `docs/knowledge/index.md` for code and Rails ownership.
- Read `docs/migration-completion-handoff.md` for workstream acceptance criteria.
  Recheck the current candidate and Actions runs; dated counts are checkpoints.
- Read `docs/production-cutover.md` before changing routing or deployment.

## How to work

- Work on a small slice of a real workflow. Prefer fixing denial, tenant
  isolation, data integrity, or the selected pilot path to adding routes.
- Use isolated fixtures and dedicated test accounts. Follow the existing test
  isolation guard in `migration/crates/star-db/tests/test_isolation_guard.rs`.
- Use GitHub Actions for Rust build, test, clippy and runtime validation.
  `cargo fmt` is allowed locally. Preserve migration checksums and update the
  reservation ledger when adding a migration.
- Never treat route registration, a skipped job, a Rails fallback or a green
  known-failure replay baseline as proof of Rust parity. Keep Rails expectations
  intact and regenerate derived reports from fresh evidence.
- Keep unverified traffic and production writes on Rails. Do not enable a route
  until the exact candidate has live parity, fresh authorization data, measured
  benefit, and a tested rollback. Production rollout requires owner approval.

Historical fleet prompts and dispatch plans are not active instructions.
