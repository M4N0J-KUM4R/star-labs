---
tags: [trap, parity, replay, corpus, cookies]
---
# Trap: the recorded corpus keeps Canvas' answer — the harness wildcards the cookie for you

A lane in wave 2 ran `python3 tools/parity/cookie_tool.py normalize
rust/app-cases/http` to make its own replay run quiet, and left the
result in the working tree: **37 recorded `.toml` files with their
`set-cookie` header rewritten to the whole-value wildcard `"[..]"`, plus
37 new `.cookie` sidecars.** Those 37 files were shared corpus surface
that five other lanes were also working in. It was caught and reverted
before any commit.

**The harness already does this, around every run.** The replay is
prepared and restored by `compare_replay.py`:

```python
VOLATILE_KINDS = {"header set-cookie"}
...
def restore_volatile_cookie(corpus: Path) -> None:
    """Put the recorded cookie back when the run is over.
    The replay's preparation wildcarded the volatile cookie header"""
```

`compare_replay.py` calls `cookie_tool.normalize` before the replay and
`cookie_tool.restore` after it. So the string differ **already ignores**
the `set-cookie` header for every case, whether or not the committed
`.toml` is wildcarded. Normalizing the corpus by hand buys **no gate
strength at all** — it only moves the churn from runtime into git.

**The cookie contract is enforced somewhere else, and it needs no
sidecar.** `cookie_tool check` does the fine-grained comparison — the
cookie *set*, the names, the multiplicity, and the stable attributes
(`path`, `domain`, expiry semantics, `secure`, `httponly`, `samesite`),
allowing only the VALUE of a rotating cookie (`_csrf_token`,
`log_session_id`, `_normandy_session`) to differ. CI runs it as its own
step:

```yaml
# .github/workflows/canvas-replay.yml
python3 tools/parity/cookie_tool.py check rust/app-cases/http
```

`check` reads the recorded cookie straight out of a concrete `.toml`
header when no sidecar exists, so a committed sidecar is not what makes
the contract enforceable.

**Why the two populations differ, and why both are correct.** 432 of the
469 cases on `main` carry `set-cookie = "[..]"` and no sidecar: their
RECORDER wildcarded the whole header at record time. That is the TRUST-01
finding — "425 hold none (the recorder wildcarded the whole header), so
the gate cannot score this yet". The other 37 carry the real recorded
cookie: those are the recorded contract, and the runtime sidecar is what
carries it past the string differ. `cookie_tool`'s own docstring states
the convention: *"The recorded corpus on disk keeps Canvas' answer; only
the copy the replay reads is wildcarded, and `restore` puts it back."*

**The rule.** Never edit an existing file under `migration/rust/app-cases/http/`.
A lane may ADD new cases (the runner globs that directory, so there is no
shared index to edit — see [[replay-order-dependent-verdicts]]), but the
recorded answer of an existing case is the oracle and is not the lane's
to change. If you normalize locally, put the corpus back before you
commit:

```sh
git checkout -- migration/rust/app-cases/http/
git clean -f migration/rust/app-cases/http/
```

**Why it matters beyond tidiness.** The recorded body is the oracle: the
replay compares bodies as TEXT, so a hand-edited body can turn a real
port defect into a green run. The cookie header is the one header the
harness treats as volatile, which is exactly why the temptation exists —
it looks like a legitimate edit. It is not. See
[[recording-compared-only-with-itself]] and [[replay-gate-reads-git]].
