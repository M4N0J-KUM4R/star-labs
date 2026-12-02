---
tags: [rails-oracle, diagnostics, manual-dispatch]
---
# Rails oracle bootstrap (manual, disposable)

`.github/workflows/rails-oracle-bootstrap.yml` boots the **official public**
Canvas Rails source at one verified commit inside disposable containers,
seeds it from the same committed fixture the Rust port is seeded from, probes
two API reads, and then compares the port's live answer with the oracle's
live answer against the recorded corpus case.

It is a **disposable diagnostic**. It is not a deployment, not parity
evidence, and not a release gate.

## It is not the strict release lane

The owner's protected `performance-staging` lane in
`.github/workflows/performance-evidence.yml` is unchanged and is still the
release gate. That lane needs `RAILS_BASE_URL`, `RAILS_TOKEN` and
`RAILS_STAGING_HOST` from the protected environment, refuses anything that is
not HTTPS on the one host the owner approved, and compares the live staging
instance with the candidate.

This workflow uses none of those. It reads no repository secret, no
environment and no variable; it mints its own credential inside a container
it disposes of; and its endpoint is HTTP on a docker network that exists
only for the length of the job. Nothing here can release anything, and
nothing here is evidence about the owner's staging instance or about
production.

## What it is

- **Manual only.** The only trigger is `workflow_dispatch`. It never runs on
  push, pull request or schedule.
- **One constant pin.** `CANVAS_SHA` is
  `1c9f0bb8013ed69c4f2efe11fd483025469b7e6c` — a constant, not an input.
  The fingerprints in `tools/rails_oracle/pin.sha256` were taken at exactly
  that commit, so any other pin would fail them and an input would only
  invite a run that cannot pass. `git rev-parse HEAD` must equal the
  constant and `git cat-file -t HEAD` must be `commit`; `Dockerfile.puma`,
  `Gemfile.lock` and `app/controllers/accounts_controller.rb` are checked
  against the recorded fingerprints.
- **Disposable.** PostgreSQL and Redis run as throwaway containers on a
  private Docker network with **no published ports**. The Canvas container
  mounts the checkout from the runner and is deleted with the job.
- **No live credentials.** The access tokens are minted inside the container
  (`tools/rails_oracle/seed_from_replay_seed.rb`), written to files with
  mode `0600`, and read only by the probe inside the same container. The
  lane reads the oracle's token out of the container into a `0600` file and
  passes the file, not the token, so no token ever reaches a command line
  the runner echoes into its log. `SECRET_KEY_BASE` is generated per run
  inside the container.
- **No deployment, no admin rights.** `permissions: contents: read` only; no
  `id-token`, no `packages`, no environment, no production network call.
  The only outbound traffic is to GitHub, Docker Hub, rubygems.org and the
  git sources pinned in `Gemfile.lock`.

## The fixture: one seed, two backends

The oracle is only an oracle if it answers the recorded request the way the
recording says it did. `tools/rails_oracle/seed_from_replay_seed.rb` reads
`migration/tools/parity/replay-seed.json` — the fixture
`migration/tools/parity/seed_replay_db.py` seeds the Rust port's replay
database with — and rebuilds the same rows in a fresh Canvas database.

What the seed creates:

| what | why the recording pins it |
| --- | --- |
| the accounts (Canvas Root, Default, Site Admin, Parity Account) | the parity account is its own root account, so the course's `root_account_id` is 6 and the account's AccountAdmin role carries the `:manage_sis` right the recorded body shows |
| the users and their pseudonyms in the default account | a bearer token only authenticates when its user owns a pseudonym in the domain root account; without one every request answers 401 |
| the enrollment term (id 6) | the recorded body carries `enrollment_term_id: 6` |
| the courses (1 to 5) with the recorded `created_at` and `uuid` | the recorded body pins the course's own fields |
| the course sections (1 to 3) | the recorded enrollment points at section 3 |
| the enrollments (9 to 12) | the listing route is enrollment-backed on both sides: the answer is the courses the caller has an enrollment in |
| the built-in roles of the parity root, pinned to 43 and 44 | the recorded body carries the teacher's `role_id: 44` |
| the account membership | without it the AccountAdmin role never reaches the actor and the listing answers a body without the SIS fields |
| the developer key (id 1), its account binding and the access token (id 7) | the recorded `x-canvas-meta` carries `dk=10000000000001` and `at=10000000000007`; a global id is the shard id followed by the row id |

The seed is idempotent (every row is found and updated), it writes the
tokens only to `0600` files, and it prints a machine-readable summary with
the ids it created and a **skipped** list naming every fixture table it did
not create, with the reason. Nothing is dropped silently.

Two account ids cannot be reproduced in a fresh database and are recorded as
deviations in that summary: Canvas creates the default account and the site
admin account itself, and it does not give them the ids the recording
environment had. The recorded body carries neither id, so nothing the pilot
route depends on moves.

## The files

| file | what it is |
| --- | --- |
| `tools/rails_oracle/seed_from_replay_seed.rb` | the seed: replays the committed fixture into a fresh Canvas database and mints the two tokens |
| `tools/rails_oracle/boot.sh` | the container's PID 1: prepare, bundle, migrate, load the environment, seed, serve, wait |
| `tools/rails_oracle/probe.sh` | the API probes and the evidence file |
| `tools/rails_oracle/compare_recorded_body.rb` | the body comparison: paths and kinds, never values |
| `tools/rails_oracle/gen_rails_config.py` | the runner-only Rails config, derived from the pinned examples |
| `tools/rails_oracle/pin.sha256` | the fingerprints of the three pinned upstream files |
| `migration/tools/parity/oracle_equivalence.py` | the live two-backend lane |
| `migration/tools/parity/test_oracle_equivalence.py` | the lane's negative controls |

## Container lifecycle

`tools/rails_oracle/boot.sh` is PID 1 inside the container. It starts Rails
in the background and then **waits on the process it owns** (`wait
"$RAILS_PID"`), so the container stays up for as long as the app serves
requests. A `TERM`/`INT` trap terminates Rails and exits cleanly. The
workflow fails if the container stops after boot, if the Rails pid file is
missing, or if Rails dies during the readiness window. Every step appends
`step=<name> status=<state>` to `/tmp/oracle/steps.log`, which the workflow
archives.

## The two jobs

### `rails-oracle`

Boots the oracle, seeds it and probes it. The probe
(`tools/rails_oracle/probe.sh`) asserts:

- an anonymous `GET /api/v1/courses` is refused (`401`);
- the actor's `GET /api/v1/courses` is `200` and its body matches the
  recorded case — the same keys, the same values, the same order, with the
  corpus' own `[..]` wildcard for volatile values;
- the actor's listing contains the seeded course;
- **a denied read on the listing route**: a second actor with no enrollment
  in that course does not see it. The listing route is enrollment-backed on
  both sides, so this is the denial that matters for the pilot route;
- the same denied actor does not get the course on the show route either
  (recorded and reported; the listing denial is the required one).

The body comparison reports the **paths** that differ, never the values:
a course name, an actor id or a timestamp in an artifact is application
data.

### `oracle-equivalence`

Builds the candidate (`star-http`), seeds its replay database with
`seed_replay_db.py --profile root-account-sis`, boots its own oracle (a
GitHub job cannot reach another job's container) and runs
`migration/tools/parity/oracle_equivalence.py`.

That lane makes three comparisons, all of them live:

1. the candidate's answer against the recorded case;
2. the oracle's answer against the recorded case;
3. the two live answers against each other.

It reuses `migration/tools/parity/equivalence_check.py`'s comparison
semantics — the same status rule, the same meaningful headers, the same
ordered body comparison — rather than inventing a second notion of
equivalence. It fails closed: a skipped, unrun, empty or fallback answer is
never a pass, a backend that cannot be reached is reported as unavailable,
and the lane exits non-zero. The recording is the contract the answers are
compared against, never a stand-in answer.

Its preflight is deliberately narrower than `--strict-release`, and it is
worth being explicit about why. The strict release lane demands an HTTPS
endpoint on the one host the owner approved and a credential from the
protected environment; a throwaway Canvas booted inside one job answers HTTP
on a docker network and mints its own token in the container, so it can
satisfy neither requirement, and pointing the strict lane at it would put
seeded rows on the owner's staging instance. The oracle lane checks offline
that the endpoint is loopback or docker-local, that it is not a known
production host, that the URL carries no credential and no query, and that a
credential was supplied at all. It cannot prove what the instance behind
that endpoint runs — and it does not have to: the oracle is booted by the
same job, from the pinned source, and seeded from the same committed
fixture.

## The first time it ran

The workflow had never been dispatched. The first dispatch found nine real defects — a missing
`config/security.yml`; an email channel built for a value that is not an address; a course's
`end_at` where Canvas' column is `conclude_at`; a positional `find_by`; a developer key holding the
id the recording pins; Canvas' lazily created "User-Generated" key taking that id from the
sequence; a frozen summary hash; a readiness check that passed on a server that was never up
(`curl ... || echo 000` appends a second `000` to the one curl already printed); a port-less oracle
URL; and a server on the default port, which makes Rails leave the port out of every absolute URL
it returns.

With those fixed, the run is green:

```
Rust         courses-get-courses status=200 mismatches=0 result=equivalent
Rails        courses-get-courses status=200 mismatches=0 result=equivalent
Rust-vs-Rails courses-get-courses status=200 mismatches=0 result=equivalent
```

The live candidate, the live pinned Canvas oracle and the recorded case all agree.

## What it proves — and what it does not

Proves: the pinned Canvas boots from scratch, migrates, and answers the
recorded listing request from the committed fixture exactly as the
recording says; the port answers the same request the same way; and a
second actor without an enrollment does not see the course on the listing
route.

Does **not** prove:

- that the recording still describes a production Canvas. The oracle is a
  disposable instance of the pinned source, seeded from the recorded
  fixture. It says nothing about production.
- that the port is safe to release. That is the owner's strict release lane,
  with the owner's own staging instance and the owner's own approval.
- anything about the routes the corpus does not cover. One recorded case is
  one workflow.
- anything about data, writes, jobs, GraphQL or the UI. The corpus case is
  a read.

**The first boot is unverified.** No part of this workflow has run yet: it
has only been checked statically (YAML parse, `bash -n`, `ruby -c`,
`python3 -m py_compile`, and the lane's own unit tests). The first GitHub
Actions dispatch is the first execution, and it may well surface failures —
the ones most likely first are the heavy `bundle install`,
`db:load_environment`, and the seed's own Canvas model semantics (the
built-in role ids and the enrollment term id are the parts most likely to
land on a different id in a fresh database than they had in the recording
environment).

## Fail conditions

The job fails, with the reason in the log and in `artifacts/steps.log`:

| Step | Fails when |
| --- | --- |
| pin | the checkout SHA differs from the constant, the ref is not a commit, or a pinned file fingerprint does not match `pin.sha256` |
| config | a pinned example is missing, the example has no `production:` block or a needed key, or the generated config does not carry the container's host, database, username and redis url |
| base image | the built image's base layer is not the layer of the pinned `instructure/ruby:3.4-jammy` digest |
| postgres | `pg_isready` does not succeed within 120 s |
| bundle | `bundle install` or the `bundler-multilock` plugin install fails |
| db-migrate | `db:migrate` fails, or `db:abort_if_pending_migrations` still reports pending migrations |
| db-load-environment | `rake db:load_environment` fails |
| seed | the seed script fails, or it wrote no actor token, no denied actor token or no fixture ids |
| rails-server / rails-ready | the Rails process exits during boot, or Rails does not answer on loopback within 600 s |
| container | the container stops after boot, or no Rails pid was recorded |
| probe | the anonymous read is not `401`; the actor read is not `200`; the actor's body does not match the recorded case; the actor's list does not contain the seeded course; the denied actor's listing contains the course |
| equivalence | either backend is unavailable, or either answer differs from the recording, or the two answers differ from each other |

## Evidence

The artifact `rails-oracle-bootstrap-<run number>` holds only
`evidence.json` (status codes, counts, booleans, the synthetic fixture ids
and the paths that differ), `steps.log` (one `step=<name> status=<state>`
line per step) and the seed summary (the ids it created and the skip
reasons). No response bodies, no application logs, no tokens, no student
data.

The artifact `oracle-equivalence-<run number>` holds the lane's verdict:
the backend, the case, the status, the number of differences, the
categorical result and the field paths that differ. No token, no endpoint,
no response body.

## Floating dependencies, stated honestly

- `Dockerfile.puma` says `FROM instructure/ruby:$RUBY-jammy`. The workflow
  re-points that tag at a digest resolved on 2026-12-02 and then asserts the
  built image has that base; a tag that moves between the pull and the build
  fails the run instead of silently booting something else.
- The digest is still a point-in-time claim: it was verified on 2026-12-02,
  not at every run.
- `bundle install` resolves the gems pinned by the upstream `Gemfile.lock`,
  but the gem server serves those bytes; the lock is the pin, not the server.
- `postgres:16` and `redis:alpine` are pinned by digest as well, and both
  are minor-version tags upstream, so a future bump needs a new digest.
- The seed's ids depend on how many accounts created a built-in role set
  before the parity account. The seed pins the two ids the recording needs
  (43 and 44) by rewriting that account's role set, and it refuses to run
  rather than reuse ids another account already holds. The account ids
  Canvas creates for itself are reported as deviations.
