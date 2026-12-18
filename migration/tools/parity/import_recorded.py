#!/usr/bin/env python3
"""Grow the recorded corpus without destroying it.

`rust-anything app record` is destructive: it removes the cases the previous
recording wrote that the new one did not, and it rewrites the `recorded`
array with only the new names. Recording into the live corpus therefore
destroys it. This tool is the way around that:

    record into a scratch directory  ->  import by stable id  ->  corpus grows

The rules the import holds to:

* **It never writes into the live corpus except for the cases it imports.**
  A recording run must never write into the corpus directory at all; the
  scratch directory is the only place a recording may land, and the import
  refuses to run when the scratch and the corpus are the same directory.
* **It never deletes.** A case the recording did not produce is kept, even
  when the recording's own `recorded` list no longer names it. The corpus is
  the contract; a re-record must not quietly shrink it.
* **It refuses collisions.** A case's identity is its stable id (the name in
  the recording inputs). If the corpus already holds that id with a
  *different request*, the id means something else now and the import stops.
  If the corpus holds the id with the same request but a different recorded
  answer, that is a re-record of a recorded answer: it is refused unless the
  operator asks for it explicitly.
* **It preserves the bytes of the cases it did not record.** The tool hashes
  every file in the corpus before and after the import and reports any file
  whose bytes changed.
* **It redacts before version control.** The live token is replaced with the
  placeholder, and the import refuses to write a file that still carries a
  concrete bearer token.
* **It never counts a new case as passing.** A case that was just recorded
  has no verdict until the replay measures it. The committed report is not
  touched, and the denominators are reported separately: the corpus the
  baseline covers, and the cases this import added.

Usage:
    import_recorded.py plan   --scratch <dir> --corpus <dir> --inputs <file>
    import_recorded.py import --scratch <dir> --corpus <dir> --inputs <file>
    import_recorded.py verify --corpus <dir> --base <git sha>
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import actor_tool  # noqa: E402

PLACEHOLDER = actor_tool.PLACEHOLDER

# The corpus's import history, next to the corpus itself.
IMPORTS_MANIFEST = "http-imports.json"
IMPORTS_SCHEMA = "star-labs/http-imports@1"
PLACEHOLDER_VALUE = PLACEHOLDER.split(" ", 1)[1]
# The `Authorization` header of a case file. `www-authenticate` carries a
# realm, not a token, and must not be touched.
AUTH_LINE = re.compile(r'^(\s*Authorization\s*=\s*")([^"]*)(".*)$', re.M)


def swap_authorization(text: str) -> str:
    """The `Authorization` header's value, whatever it holds."""
    return AUTH_LINE.sub(lambda m: m.group(1) + PLACEHOLDER + m.group(3), text)


def given_slug(text: str, max_len: int = 96) -> str:
    """`rust-anything`'s `app::given_slug`, byte for byte.

    Every character that is not an ASCII alphanumeric becomes a dash, runs of
    dashes collapse, and the name is truncated to 96 characters.
    """
    out: list[str] = []
    for char in text:
        if char.isascii() and char.isalnum():
            out.append(char.lower())
        elif out and out[-1] != "-":
            out.append("-")
    return "".join(out)[:max_len].rstrip("-")


def read_inputs(path: Path) -> list[dict]:
    """The recording inputs: one JSON object per line."""
    out = []
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line:
            out.append(json.loads(line))
    return out


def inputs_by_slug(inputs: list[dict]) -> dict[str, dict]:
    """The recording inputs, keyed by the file name they record to."""
    out: dict[str, dict] = {}
    for entry in inputs:
        name = entry.get("name")
        if not name:
            continue
        out[given_slug(name)] = entry
    return out


def case_files(case_dir: Path) -> list[Path]:
    return sorted(Path(case_dir).glob("*.toml"))


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def corpus_hashes(case_dir: Path) -> dict[str, str]:
    """The hash of every file in the corpus directory."""
    out = {}
    for path in sorted(Path(case_dir).iterdir()):
        if path.is_file():
            out[path.name] = sha256(path.read_bytes())
    return out


def redact(text: str, secrets: set[str]) -> str:
    """Replace every live token with the placeholder."""
    out = text
    for secret in secrets:
        if secret:
            out = out.replace(secret, PLACEHOLDER_VALUE)
    return swap_authorization(out)


def concrete_tokens(text: str, secrets: set[str]) -> list[str]:
    """The live tokens a text still carries."""
    return sorted(secret for secret in secrets if secret and secret in text)


def request_of(text: str) -> dict:
    """The request part of a case file, as a comparable structure.

    The `Authorization` header's value is the credential, not the request's
    identity: the same request recorded with two different tokens is the same
    request. It is normalized away so a re-record is not mistaken for a
    collision.
    """
    import tomllib

    data = tomllib.loads(text)
    request = dict(data.get("request", {}))
    headers = dict(request.get("headers", {}))
    for key in list(headers):
        if key.lower() == "authorization":
            headers[key] = PLACEHOLDER
    request["headers"] = headers
    return request


def response_of(text: str) -> dict:
    import tomllib

    data = tomllib.loads(text)
    return data.get("response", {})


def prepare(scratch: Path, corpus: Path, inputs_path: Path) -> tuple[list[dict], set[str]]:
    """The cases the scratch holds, redacted and stamped.

    Returns the prepared cases and the set of live tokens that must not end
    up in the repository.
    """
    inputs = read_inputs(inputs_path)
    by_slug = inputs_by_slug(inputs)
    secrets: set[str] = set()
    for entry in inputs:
        for value in (entry.get("headers") or {}).values():
            if isinstance(value, str) and value.startswith("Bearer "):
                secrets.add(value.split(" ", 1)[1].strip())

    prepared = []
    for toml in case_files(scratch):
        slug = toml.stem
        entry = by_slug.get(slug)
        if entry is None:
            raise SystemExit(
                f"import_recorded: the scratch case {slug!r} has no entry in "
                f"{inputs_path}; the stable id is what the import matches on"
            )
        alias = entry.get("actor") or actor_tool.default_actor()
        actor_tool.resolve(alias)  # refuses an alias the definition does not carry
        text = toml.read_text(encoding="utf-8")
        text = redact(text, secrets)
        text = actor_tool.stamp_actor(text, alias)
        body_file = toml.with_suffix(".body")
        body = body_file.read_text(encoding="utf-8") if body_file.is_file() else None
        if body is not None:
            body = redact(body, secrets)
        prepared.append(
            {
                "slug": slug,
                "alias": alias,
                "toml": text,
                "body": body,
                "stable_id": entry.get("name", slug),
            }
        )
    return prepared, secrets


def classify(corpus_dir: Path, case: dict) -> str:
    """How a prepared case relates to the corpus."""
    toml_path = corpus_dir / f"{case['slug']}.toml"
    body_path = corpus_dir / f"{case['slug']}.body"
    if not toml_path.is_file():
        return "add"
    current = toml_path.read_text(encoding="utf-8")
    current_body = body_path.read_text(encoding="utf-8") if body_path.is_file() else None
    if current == case["toml"] and current_body == case["body"]:
        return "same"
    # The request is the identity of the case. A different request under the
    # same name is a collision: the name means something else now.
    try:
        if request_of(current) != request_of(case["toml"]):
            return "collision"
    except Exception:  # noqa: BLE001 - an unreadable case is a collision too
        return "collision"
    return "changed"


def run(cmd: list[str], cwd: Path | None = None) -> tuple[int, str]:
    result = subprocess.run(cmd, capture_output=True, text=True, cwd=cwd)
    return result.returncode, (result.stdout or "") + (result.stderr or "")


def git_files_at(base: str, path: str, cwd: Path) -> list[str]:
    """The file names a git commit holds under a path."""
    code, out = run(
        ["git", "ls-tree", "-r", "--name-only", base, "--", path], cwd=cwd
    )
    if code != 0:
        raise SystemExit(f"import_recorded: git ls-tree failed: {out.strip()}")
    return [line for line in out.splitlines() if line.strip()]


def git_blob(base: str, path: str, cwd: Path) -> bytes | None:
    code, out = run(["git", "show", f"{base}:{path}"], cwd=cwd)
    if code != 0:
        return None
    return out.encode("utf-8")


def action_plan(args) -> int:
    corpus = args.corpus.resolve()
    scratch = args.scratch.resolve()
    if scratch == corpus:
        print(
            "import_recorded: the scratch directory is the corpus directory; "
            "a recording run would destroy the corpus. Record into a scratch "
            "directory instead.",
            file=sys.stderr,
        )
        return 2
    prepared, secrets = prepare(scratch, corpus, args.inputs)
    buckets: dict[str, list[dict]] = {"add": [], "same": [], "collision": [], "changed": []}
    for case in prepared:
        buckets[classify(corpus, case)].append(case)

    for kind in ("add", "same", "collision", "changed"):
        print(f"{kind}: {len(buckets[kind])}")
        for case in buckets[kind]:
            print(f"  {case['slug']}  actor={case['alias']}  id={case['stable_id']}")

    refusals = buckets["collision"] + buckets["changed"]
    if buckets["collision"]:
        print(
            f"\n{len(buckets['collision'])} collision(s): the corpus already holds "
            "that stable id with a different request. The import refuses to "
            "overwrite it.",
            file=sys.stderr,
        )
    if buckets["changed"] and not args.allow_response_change:
        print(
            f"\n{len(buckets['changed'])} re-recorded answer(s): the corpus holds "
            "that stable id with the same request but a different recorded "
            "answer. A recorded Canvas answer is the contract; re-recording it "
            "has to be asked for explicitly (--allow-response-change).",
            file=sys.stderr,
        )
    print(f"\nsecrets that must not be committed: {len(secrets)}")
    print(f"corpus cases: {len(case_files(corpus))} (before the import)")
    return 1 if refusals else 0


def write_import_manifest(corpus: Path, added: list[str], corpus_before: int) -> None:
    """The corpus's import history.

    The knowledge facts are derived from the corpus and the committed replay
    report. A corpus that grew after the report was committed has cases the
    report says nothing about, and a fact that counts them as passing would
    be wrong - that is the provisional green this tooling exists to avoid.

    The manifest says which cases an import added and how many the corpus
    held before it, so the facts can tell what the committed report has
    measured and what it has not.
    """
    path = corpus.parent / IMPORTS_MANIFEST
    manifest = {"schema": IMPORTS_SCHEMA, "imports": []}
    if path.is_file():
        try:
            manifest = json.loads(path.read_text(encoding="utf-8"))
        except ValueError:
            manifest = {"schema": IMPORTS_SCHEMA, "imports": []}
    manifest.setdefault("imports", [])
    manifest["imports"].append({
        "batch": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "corpus_before": corpus_before,
        "cases": sorted(added),
    })
    path.write_text(json.dumps(manifest, indent=1, sort_keys=True) + "\n", encoding="utf-8")


def update_registry(corpus: Path, cases: list[dict]) -> int:
    """The recording inputs registry: the corpus's stable ids.

    `http-inputs.jsonl` is the registry of every recorded case - its stable
    id, the request it stands for, and the actor it acts as. The imported
    cases join it, with the placeholder and never a live token.
    """
    path = corpus.parent / "http-inputs.jsonl"
    lines = []
    if path.is_file():
        lines = [l for l in path.read_text(encoding="utf-8").splitlines() if l.strip()]
    known = {}
    for line in lines:
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        known[entry.get("name")] = entry
    added = 0
    for case in cases:
        name = case["stable_id"]
        if name in known:
            continue
        request = request_of(case["toml"])
        entry = {
            "actor": case["alias"],
            "method": request.get("method", "GET"),
            "name": name,
            "path": request.get("path", ""),
        }
        headers = {
            key: value for key, value in (request.get("headers") or {}).items()
            if key.lower() != "authorization"
        }
        headers["Authorization"] = PLACEHOLDER
        entry["headers"] = headers
        if request.get("body") is not None:
            entry["body"] = request["body"]
        lines.append(json.dumps(entry, sort_keys=True))
        added += 1
    if added:
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return added


def action_import(args) -> int:
    corpus = args.corpus.resolve()
    scratch = args.scratch.resolve()
    if scratch == corpus:
        print(
            "import_recorded: refusing to import the corpus into itself",
            file=sys.stderr,
        )
        return 2
    prepared, secrets = prepare(scratch, corpus, args.inputs)
    buckets: dict[str, list[dict]] = {"add": [], "same": [], "collision": [], "changed": []}
    for case in prepared:
        buckets[classify(corpus, case)].append(case)

    if buckets["collision"]:
        print(
            f"import_recorded: refusing {len(buckets['collision'])} collision(s): "
            + ", ".join(c["slug"] for c in buckets["collision"]),
            file=sys.stderr,
        )
        return 1
    if buckets["changed"] and not args.allow_response_change:
        print(
            f"import_recorded: refusing {len(buckets['changed'])} re-recorded "
            "answer(s): "
            + ", ".join(c["slug"] for c in buckets["changed"])
            + ". Pass --allow-response-change to replace them deliberately.",
            file=sys.stderr,
        )
        return 1

    # Everything is checked before anything is written: a case that still
    # carries a live token stops the whole import, not half of it.
    for case in buckets["add"] + buckets["changed"]:
        leaked = concrete_tokens(case["toml"], secrets)
        if case["body"] is not None:
            leaked += concrete_tokens(case["body"], secrets)
        if leaked:
            print(
                f"import_recorded: refusing {case['slug']}: it still carries a "
                "live token",
                file=sys.stderr,
            )
            return 1

    before = corpus_hashes(corpus)
    corpus_before = len(case_files(corpus))
    written = []
    for case in buckets["add"] + buckets["changed"]:
        toml_text = case["toml"]
        (corpus / f"{case['slug']}.toml").write_text(toml_text, encoding="utf-8")
        if case["body"] is not None:
            (corpus / f"{case['slug']}.body").write_text(case["body"], encoding="utf-8")
        written.append(case)

    after = corpus_hashes(corpus)
    touched = {name for name in after if before.get(name) != after[name]}
    unexpected = sorted(
        name for name in touched
        if name not in {f"{c['slug']}.toml" for c in written}
        and name not in {f"{c['slug']}.body" for c in written}
    )
    if unexpected:
        print(
            "import_recorded: the import changed files it did not import: "
            + ", ".join(unexpected),
            file=sys.stderr,
        )
        return 1

    # The `recorded` array names every case the corpus holds. It is the
    # union, never the last recording's names: a re-record must not shrink it.
    # Only that array is rewritten; the rest of the file keeps its bytes.
    config_path = corpus.parent / "rust-anything.json"
    if config_path.is_file():
        text = config_path.read_text(encoding="utf-8")
        match = re.search(r'(?m)^(?P<indent>[ ]*)"recorded": \[\n(?P<body>.*?)\n(?P=indent)\]',
                          text, re.S)
        if match:
            indent = match.group("indent")
            names = re.findall(r'"([^"]+)"', match.group("body"))
            for case in prepared:
                names.append(case["slug"])
            body = ",\n".join(f'{indent}  "{name}"' for name in sorted(set(names)))
            replacement = f'{indent}"recorded": [\n{body}\n{indent}]'
            text = text[: match.start()] + replacement + text[match.end():]
            config_path.write_text(text, encoding="utf-8")

    if buckets["add"]:
        write_import_manifest(
            corpus, [case["slug"] for case in buckets["add"]], corpus_before
        )
        registered = update_registry(corpus, buckets["add"])
        if registered:
            print(f"registered {registered} case(s) in http-inputs.jsonl")

    print(f"imported {len(buckets['add'])} new case(s), "
          f"{len(buckets['changed'])} re-recorded answer(s), "
          f"{len(buckets['same'])} unchanged")
    print(f"corpus cases: {len(case_files(corpus))}")
    print(
        "a newly imported case has no verdict yet: the replay measures it, "
        "and until the fresh report is committed it counts as neither "
        "passing nor failing"
    )
    return 0


def action_verify(args) -> int:
    corpus = args.corpus.resolve()
    base = args.base
    repo = args.repo.resolve()
    base_path = args.base_path
    names = git_files_at(base, base_path, repo)
    base_cases = sorted(n for n in names if n.endswith(".toml"))
    retained = 0
    changed = []
    missing = []
    for name in base_cases:
        current = corpus / Path(name).name
        blob = git_blob(base, f"{base_path}/{Path(name).name}", repo)
        if not current.is_file() or blob is None:
            missing.append(Path(name).name)
            continue
        if current.read_bytes() == blob:
            retained += 1
        else:
            changed.append(Path(name).name)
    now = sorted(p.name for p in case_files(corpus))
    added = sorted(set(now) - {Path(n).name for n in base_cases})
    print(f"base corpus ({base[:12]}): {len(base_cases)} case(s)")
    print(f"retained byte for byte: {retained}")
    print(f"modified: {len(changed)}")
    print(f"missing: {len(missing)}")
    print(f"added since the base: {len(added)}")
    for name in changed:
        print(f"  modified {name}")
    for name in missing:
        print(f"  missing  {name}")
    for name in added:
        print(f"  added    {name}")
    print()
    print(f"denominator, original corpus: {len(base_cases)}")
    print(f"denominator, new cases: {len(added)}")
    print(f"corpus size now: {len(now)}")
    return 0 if not missing and not changed else 1


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["plan", "import", "verify"])
    parser.add_argument("--scratch", type=Path, default=None,
                        help="the directory a recording wrote into")
    parser.add_argument("--corpus", type=Path,
                        default=Path("rust/app-cases/http"),
                        help="the committed corpus directory")
    parser.add_argument("--inputs", type=Path, default=None,
                        help="the recording inputs (the stable ids and the actor)")
    parser.add_argument("--allow-response-change", action="store_true",
                        help="replace a recorded answer that a re-record changed")
    parser.add_argument("--base", default=None,
                        help="the git commit the retention check compares against")
    parser.add_argument("--base-path", default="migration/rust/app-cases/http",
                        help="the corpus path inside the git commit")
    parser.add_argument("--repo", type=Path, default=Path("."),
                        help="the repository the retention check runs in")
    args = parser.parse_args(argv)

    if args.action in ("plan", "import"):
        if args.scratch is None or args.inputs is None:
            parser.error("--scratch and --inputs are required")
        return action_plan(args) if args.action == "plan" else action_import(args)

    if args.base is None:
        parser.error("--base is required for the retention check")
    return action_verify(args)


if __name__ == "__main__":
    raise SystemExit(main())
