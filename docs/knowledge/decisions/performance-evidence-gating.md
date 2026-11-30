---
tags: [decision, performance, evidence]
---
# Decision: performance evidence is equivalence-gated before it is timed (2026-11-30)

**Decision.** No performance number for this migration is measured before
the answer it is about has been proven equivalent to what Canvas sends:
`tools/parity/equivalence_check.py` compares the port's answer against the
recorded corpus case for the same request — status, the meaningful headers
(content-type, the `link` pagination contract, `x-canvas-user-id`), the
ordered result array (element order *and* per-element key order — see
[[traps/serde-json-sorts-keys]]) and pagination — and only then does
`tools/parity/perf_bench.py bench` time it. The benchmark counts only
correct responses, buckets every failure mode on its own, and reports
p95/p99 latency, correct throughput, CPU-seconds per 1,000 correct
responses, peak memory and PostgreSQL load over identical warm-up, request
mix, concurrency and duration for every configuration, with per-request
raw JSONL published next to the summary.

**Why.** Two numbers with the same name and different meanings are worse
than no number. A latency measured on responses that silently fell back
to Rails, on a body whose key order already differs from Canvas', or on a
run whose database snapshot differs from the one the corpus was recorded
against, would look like evidence and prove nothing. The corpus is the
[[decisions/oracle-first]] contract, so the gate is the same one the
replay uses, applied before timing instead of after.

**Status of the evidence (2026-11-30).** The listing case
`courses-get-courses` is in the committed replay report's failing set, so
the equivalence gate honestly reports DIFFERS on it; the CI job
(`performance-evidence.yml`) treats that verdict as evidence — the replay
gate owns the failure — while the checker negative controls gate the checker itself. The default workflow
labels timing as diagnostic only. An explicit `workflow_dispatch` strict-release
run requires Rails staging URL/token secrets and checks the exact recorded
`GET /api/v1/courses` answer against both Rails and Rust; missing evidence or
either mismatch fails before timing. The benchmark's measurement core is
gated the same way (`test_perf_bench.py`, 17 tests, plus a stub-upstream
self-test of 23 checks covering correct-only counting, percentile math,
backend attribution through `x-star-edge-backend` and every error
bucket).

**What is deliberately unverified.** No reachable Canvas staging exists
in CI, so no Rails/Rust comparison is claimed; the numbers the job
publishes describe the Rust port serving the seeded replay database, and
the summary records `rails_comparison: unverified` rather than letting the
gap pass silently. No edge-overhead or Rails/Rust latency comparison is currently measured. Earlier runs used separate branch/binary builds and produced inconsistent directions while equivalence failed; those figures are not speed evidence. The only current timing is a Rust-only diagnostic on the seeded replay database.
