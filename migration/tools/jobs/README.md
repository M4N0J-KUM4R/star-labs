# The job inventory

The job inventory is the discovery half of the jobs lane (JOB-01): the list of
the background jobs the **pinned** Canvas can run, where each one is defined,
what enqueues it, what its options are and whether the port has it.

Canvas keeps its background work in many places — `handle_asynchronously` on a
model, a class method delayed job runs through a `Delayed::PerformableMethod`,
a `delay` call on a model or a service object, a `Progress#process_job` call, a
worker object that is enqueued on its own, a batch of jobs, a periodic entry in
`config/initializers/periodic_jobs.rb`, and the jobs a plugin adds. The
inventory is the one list that holds all of them.

## The tag

The tag of a job is the name delayed job writes into the queue row: the class
of the object the job runs on and the method it runs (`Class#method` for an
instance, `Class.method` for a class), or the class of the worker object
itself. The target of a `process_job` call is often a local variable
(`progress.process_job(report, :run_report, ...)`), so the class is found by
the method the job runs: the class that defines it is the class the job runs
on. A target that no class in the tree can be resolved is recorded as
`Class#<dynamic>` and says so in its effect.

## The files

- `job_inventory.py` — the extractor and the checker.
- `effects.py` — the curated effect of every job: what the work *produces*
  that a user or a client can observe, and the pinned source line that
  produces it.
- `job-inventory.json` — the machine facts: the jobs, their options, their
  enqueue sites, their effect, the periodic schedule and the port's status per
  job.
- `job-inventory.md` — the same list as a table.

## The effect

A queued row in `delayed_jobs` is **not** an effect: it is the record that the
work is pending. The effect is what the work leaves behind — a file written, a
grade persisted, a notification sent, a row deleted.

Every entry in the inventory names that effect and the pinned source line that
produces it, and `check` fails when an entry has none: a discovery that was
not finished must not look like a finished one.

Jobs whose method is only known at run time (`delay(...).__send__(method)`)
carry the tag `Class#<dynamic>` and say so in their effect.

## Re-running the extraction

The Canvas side needs the pinned tree:

```sh
git clone --no-checkout https://github.com/instructure/canvas-lms
cd canvas-lms && git checkout 1c9f0bb8013ed69c4f2efe11fd483025469b7e6c
python3 migration/tools/jobs/job_inventory.py extract --canvas ../canvas-lms
```

The extraction is deterministic: the same tree produces the same file. Ruby
comments are stripped before the tree is matched — Canvas documents the job
shapes in comments ("Rather than `obj.delay.long_method`, use
`progress.process_job(...)`"), and a comment is not a job.

## Checking the port side

The port side needs only this repository:

```sh
python3 migration/tools/jobs/job_inventory.py check
```

The check re-derives the port's job surface from the Rust sources — the
handler registry (`migration/crates/star-worker/src/handlers.rs`) and the tags
the port writes into a queue row — and fails when the committed inventory and
the code disagree. CI runs it (`.github/workflows/job-inventory.yml`).

## The statuses

| status | meaning |
|---|---|
| `implemented` | the port's worker has a handler for the tag and runs the work |
| `not_implemented` | the port knows the tag and reports the gap honestly (the job fails with `not implemented: …`) |
| `queued_only` | the port queues the job but has no handler for it |
| `absent` | the port does not have the job at all |

A `port_only_tags` entry is a tag the port has that the pinned Canvas does not
name: either the port invented the tag, or Canvas renamed it. Those are
findings, not failures — but a **new** one fails the check, so the list has to
be updated when the job surface changes.
