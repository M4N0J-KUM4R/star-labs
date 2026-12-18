---
tags: [trap, parity, harness]
---
# Trap: a replay verdict can move with the order the corpus ran in

**Symptom.** The same commit answers differently depending on how the
harness walked the corpus. The parity count changes between two runs that
differ only in the order, and a case that passed starts failing — with no
change to the code in between.

**Cause.** The corpus's cases share one database, so a case whose answer
depends on the rows the other cases wrote moves with the order. Two
mechanisms produce it:

- a case that renders a whole table (the CSV exports, a group's files);
- a case that resolves a row **by id alone**, where the row it finds is
  one another case creates or deletes.

**How it is found.** `migration/tools/parity/replay_order_proof.py` runs the
corpus from the same seeded baseline in several orders (default, reverse,
shuffle) and reports every case whose verdict moved, with the diff that names
the mechanism. `.github/workflows/replay-order-proof.yml` runs it on every PR:
a case that moves and is not named in
`migration/tools/parity/replay_flaky_cases.txt` fails the proof.

**The boundary.** The exemption list is not a licence. An entry is a claim
that the case's answer depends on the session, with the cause named; a case
that does not move does not belong there.

**The trap inside the trap.** A case whose only difference is the CSRF
cookie is **not** order-dependent: the cookie is random per response, so the
verdict is a coin flip. See [[canvas-meta-volatile-fields]] for the
volatile-field treatment, and [[replay-fixture-rules]] for the state the
replay database has to hold.

**Worked example.** `GET /api/v1/global/outcome_groups/2/outcomes` (the
recorded answer is 404). The port resolved the outcome group by id alone, so
it reached course 1's outcome group, which is id 2 as well; Canvas resolves
the group inside the global scope (`context_outcome_groups.find(params[:id])`,
`app/controllers/outcome_groups_api_controller.rb:346`) and answers 404. The
row was gone by the time the case ran only when the corpus's
`DELETE /api/v1/courses/1/outcome_groups/2` case had run first — and that case
sorts earlier in the corpus's file name order. So the case passed in the
corpus's own order and failed in the reversed and shuffled ones.

**Related.** [[replay-gate-reads-git]], [[oracle-first]].
