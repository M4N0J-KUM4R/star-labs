---
tags: [trap, parity, checks]
---
# Trap: a recording compared only with a stand-in that REPLAYS it proves nothing

**Status: FIXED.** `tools/parity/pilot_identity_check.py` now compares the
recorded Canvas cases with the **port's own copy** as well as with the
delegated answer, and the check has a third posture for it: the port in the
historical posture, with no gate.

**Why it mattered.** The pilot's identities are recorded — what a live Canvas
answers `GET /api/v1/courses` for the pilot, the student and the observer. The
identity check compared the **delegated** answer with the recording. That
comparison was tautological: the stand-in Rails answers each bearer with the
recorded body *verbatim*:

```python
RecordingRails.BODIES = {
    args.pilot_token: recording.get("pilot"),
    args.student_token: recording.get("student"),
    args.observer_token: recording.get("observer"),
}
```

So the delegated answer matched the recording by construction, and **the port's
own copy was never compared with anything**. A copy that had drifted from
Canvas would have passed every proof in the file and would still have been
served to the pilot actor. The recording's purpose — *record their live Canvas
cases before widening access* — needs the port in the comparison.

**Reading the copy.** The gate hides the copy from an ordinary caller, which is
what it is for. So the copy is read from a port in the posture it had **before**
the gate existed — no `STAR_EDGE_MODE`, no origin, no freshness rule, no gate —
where it answers what it owns, for every caller, from its own database:

```python
env.pop(name, None)   # for every STAR_EDGE_* and STAR_CANVAS_ORIGIN
```

**The rule.** A recording must be compared with the thing it was recorded to
check. When the comparison runs against a stand-in, ask what the stand-in
replays: if it replays the recording, the comparison proves that the stand-in
answered, not that the copy is faithful.

**Related.** [[canvas-enrollment-role-record]], [[replay-fixture-rules]],
[[corpus-token-placeholder]].
