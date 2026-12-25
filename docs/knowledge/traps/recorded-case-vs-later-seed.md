---
tags: [trap, parity, replay, corpus, seed]
---
# Trap: a recording can contradict a seed that changed AFTER it was made

Two replay cases failed with exactly one difference — `$.submission_comments`,
the recording holding `[]` and the port answering two comments. The instinct
is to "fix" the port. The port was right, and the recording had gone stale.

**What the history says.** The corpus was recorded on 2026-11-27
(`95d5f7a6`, "the recorded Canvas corpus"), when submission 14 had no
comments. The seed then gained three `submission_comments` rows on
2026-12-04 (`c6718feb`, "the seed now carries the `submission_comments` rows
(ids 1, 2 and 3 on submission 14), so the three recorded comment cases stop
answering 404"). **With those rows present, Canvas answers two comments** —
the port was reproducing Canvas exactly.

The rule is `Submission#comments_excluding_drafts_for`
(`canvas-src/app/models/submission.rb:3007-3014`), and the caller of the
recorded case is user 1, a teacher, so the comments are visible to it.

**The general shape.** A recorded case is a snapshot of one database state
at one moment. The seed is a moving target: every row it gains, drops or
retypes changes what the SAME request would answer. When the seed moves
after the recording, the recording and the seed disagree — and **the port,
which follows the seed, is the one that looks wrong.**

**How to tell a stale recording from a port defect**, before you change the
port:

1. **Read the case's `Arguments` and ask what state it assumes.** A body
   that lists rows the port also has is a disagreement about *which rows*,
   not about *how to shape them*.
2. **Check the seed's history against the recording's history.** `git log`
   on `migration/tools/parity/seed_replay_db.py` and on the corpus directory
   tells you whether the seed moved after the recording was taken. A seed
   commit dated LATER than the recording is the tell.
3. **Ask what Canvas would answer with the CURRENT seed.** The oracle is
   Canvas' behaviour, not the recorded body. Re-run the case against the
   disposable Rails oracle with the current seed. If Canvas answers two
   comments and the recording says none, the recording is stale — **re-record
   the case** and do NOT change the port.

**The repair is the fixture, not the handler.** This is the same rule as
[[replay-fixture-rules]] and [[recorded-corpus-keeps-canvas-answer]]: the
recorded answer is the oracle and a lane does not get to edit it — but when
the ORACLE ITSELF is out of date, the correct fix is to re-record against
the current seed and to record the new case honestly, including the seed
commit it was recorded at.

**Never "fix" this by making the port match the old body.** That trades a
correct port for a stale fixture, and it moves the divergence onto every
other case that reads the same rows. See also [[recording-compared-only-with-itself]]
for the general rule that a recording proves only what it was recorded from.
