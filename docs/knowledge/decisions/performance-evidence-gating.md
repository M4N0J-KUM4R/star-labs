---
tags: [decision, performance, evidence]
---
# Decision: performance evidence is equivalence-gated before it is timed (2026-11-30)

**Decision.** Timing is release evidence only after the exact pilot
response has been proven equivalent to Rails. The equivalence checker
compares status, meaningful headers (content type, user ID and pagination
links), and the JSON results. Array order, object fields and values must
match; object member order and harmless JSON formatting are not part of
this endpoint's contract. The diagnostic job may collect timing on an
unverified route, but labels it non-comparative. For a comparable run,
hold the database snapshot, actor, hardware budget, warm-up, load and
duration fixed, and publish raw samples with the summary.

**Why.** Two numbers with the same name and different meanings are worse
than no number. A latency measured on responses that silently fell back
to Rails, on a body whose fields or values differ from Canvas', or on a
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
