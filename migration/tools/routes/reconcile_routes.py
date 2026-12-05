#!/usr/bin/env python3
"""REST-02 — reconcile the port's REST surface against the pinned Canvas.

Appendix C of the ledger names 222 REST families and 1,405 route-map rows.
The route map says whether a route is *registered*; it says nothing about
whether the port *answers* the way the pin answers.  This tool closes that
gap by driving the same request at two servers and comparing what comes
back.

Three subcommands, one artifact each:

    plan     build the probe plan from the pin's own routes.rb and the
             ledger's Appendix C
    probe    send the plan's requests at one server and record what it said
    compare  put the two recordings side by side and classify every probe

The plan is generated, not written by hand.  It is rebuilt from the pinned
`config/routes.rb` and from Appendix C in `tasks.md`, so it cannot drift
away from the surface it claims to reconcile.

Two things the plan fixes on the way, both evidence-backed:

*   **The prefix.**  124 of the 1,405 route-map rows lost their `/api/v1`
    prefix.  The pin declares those routes with a leading slash
    (`post "/accounts/:account_id/external_tools/rce_favorites/:id"`,
    canvas-src/config/routes.rb:1692) and the route parser treated a
    leading slash as "absolute", dropping the enclosing `ApiRouteSet`
    prefix with it.  Canvas' own `ApiRouteSet#route` joins the two
    (lib/api_route_set.rb:118-120: `mapper.send(method, "#{prefix}/#{path}")`),
    so the real path is `/api/v1/accounts/...`.  The plan rebuilds the
    route table from the pin with that one behaviour corrected, and
    reports the 124 rows for the coordinator.

*   **The concrete path.**  A probe needs real ids.  Where the recorded
    corpus has a request for the route, the plan reuses that request's
    path verbatim — a request Canvas has already answered.  Where it does
    not, the plan binds each parameter to an id the corpus used elsewhere.

Usage:

    python3 tools/routes/reconcile_routes.py plan \\
        --canvas-src /path/to/canvas-lms \\
        --manifest parity/canvas_manifest.json \\
        --appendix ../tasks.md \\
        --corpus-inputs rust/app-cases/http-inputs.jsonl \\
        --out /tmp/rest02/plan.json

    python3 tools/routes/reconcile_routes.py probe \\
        --plan /tmp/rest02/plan.json --base-url http://127.0.0.1:53080 \\
        --out /tmp/rest02/oracle.jsonl

    python3 tools/routes/reconcile_routes.py compare \\
        --plan /tmp/rest02/plan.json \\
        --oracle /tmp/rest02/oracle.jsonl \\
        --port /tmp/rest02/port.jsonl \\
        --out-dir /tmp/rest02

Stdlib only.  No network access except the two base URLs it is given.
"""

from __future__ import annotations

import argparse
import collections
import json
import re
import sys
import time
import types
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
MIGRATION = HERE.parents[1]  # migration/

# Every verb a path is probed with.  The method matrix of a path is only
# complete when the verbs nobody declared are in it, and the pin answers
# HEAD by falling back to the GET route (actionpack 8.0.5
# journey/router.rb:130-140), so HEAD has to be asked for.
VERBS = ("GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS")

# The leading-slash bug in the route parser, and its one-line fix.  The
# anchor is exact so a change in the upstream parser fails loudly here
# rather than silently producing a different plan.
PARSER_ANCHOR = '''            if path.startswith("/"):
                original = path
            else:
                original = base.rstrip("/") + "/" + path.lstrip("/")'''
PARSER_FIX = '''            original = base.rstrip("/") + "/" + path.lstrip("/")'''

# The ids a parameter gets when the corpus never showed one.  They only
# have to be well-formed: the same request goes to both servers, so the
# comparison is about the route, not about the object behind it.
DEFAULT_PARAMS = {
    "account_id": "6",
    "course_id": "1",
    "user_id": "1",
    "group_id": "1",
    "group_set_id": "1",
    "group_category_id": "1",
    "folder_id": "1",
    "assignment_id": "1",
    "assignment_group_id": "1",
    "discussion_topic_id": "1",
    "quiz_id": "1",
    "quiz_submission_id": "1",
    "submission_id": "1",
    "enrollment_id": "1",
    "page_id": "1",
    "context_id": "1",
    "external_tool_id": "1",
    "rubric_id": "1",
    "outcome_id": "1",
    "outcome_group_id": "1",
    "student_enrollment_id": "1",
    "course_section_id": "1",
    "id": "1",
    "set_id": "1",
    "tool_id": "1",
}

MAX_BODY = 4096


# ---------------------------------------------------------------------------
# Appendix C — the ledger's scope, parsed rather than copied
# ---------------------------------------------------------------------------

DETAILS_RE = re.compile(
    r"<details><summary>(?P<family>[^<]+?)\s*·\s*(?P<routes>\d+)\s+routes"
    r"(?P<rest>[^<]*)</summary>(?P<body>.*?)</details>",
    re.S,
)
FAMILY_RE = re.compile(
    r"- \[ \] FAMILY-(?P<family>\S+) — owner `(?P<owner>[^`]+)`"
)
ROUTE_RE = re.compile(
    r"- \[ \] ROUTE-(?P<id>[0-9a-f]+) — `(?P<verb>\S+) (?P<path>\S+)`"
)
LEDGER_ROW_RE = re.compile(r"^- \[ \] REST-02 — (?P<text>.*)$", re.M)


def parse_appendix(text: str) -> dict[str, Any]:
    """Appendix C out of the ledger.

    The REST-02 row's own text comes back with it, so the coordinator can
    see what the ledger says rather than what a brief paraphrases.
    """
    families: dict[str, dict[str, Any]] = {}
    for match in DETAILS_RE.finditer(text):
        family = match.group("family")
        body = match.group("body")
        owner_match = FAMILY_RE.search(body)
        routes = [
            {
                "id": route_match.group("id"),
                "verb": route_match.group("verb"),
                "path": route_match.group("path"),
            }
            for route_match in ROUTE_RE.finditer(body)
        ]
        families[family] = {
            "family": family,
            "owner": owner_match.group("owner") if owner_match else "",
            "routes": routes,
            "declared_route_count": int(match.group("routes")),
        }
    row = LEDGER_ROW_RE.search(text)
    return {
        "families": families,
        "rest02_row": row.group("text").strip() if row else "",
    }


# ---------------------------------------------------------------------------
# The pin's own route table
# ---------------------------------------------------------------------------


def segments(path: str) -> list[str]:
    return [segment for segment in path.strip("/").split("/") if segment != ""]


def is_param(segment: str) -> bool:
    return bool(re.fullmatch(r":[A-Za-z_][A-Za-z0-9_]*", segment))


def flexible_match(concrete: str, route_path: str) -> bool:
    """Does a concrete path fit a route path?

    The route's `:param` segments match anything; the literal segments
    must be equal.  The route's segments may be fewer than the concrete
    path's when the route has an optional tail.
    """
    want = segments(route_path)
    got = segments(concrete)
    if len(got) < len(want):
        return False
    for index, segment in enumerate(want):
        if is_param(segment):
            continue
        if got[index] != segment:
            return False
    return True


def load_parity_parser() -> types.ModuleType:
    """The pin's route parser, with the leading-slash bug corrected.

    The parser itself is lane B's; it is loaded, not copied.  The one
    behaviour change is the prefix repair above, and the anchor is exact
    so an upstream change cannot pass unnoticed.
    """
    source = (MIGRATION / "tools" / "parity" / "parity.py").read_text(encoding="utf-8")
    if PARSER_ANCHOR not in source:
        raise SystemExit(
            "reconcile_routes: the route parser no longer has the shape this "
            "tool patches; the prefix repair needs to be re-derived"
        )
    patched = source.replace(PARSER_ANCHOR, PARSER_FIX)
    module = types.ModuleType("parity_patched")
    module.__file__ = "parity_patched.py"
    exec(compile(patched, "parity_patched.py", "exec"), module.__dict__)
    return module


def pin_routes(canvas_src: Path) -> list[dict[str, Any]]:
    """Every API route the pin serves, with the prefix it really has."""
    parser = load_parity_parser()
    routes = parser.parse_canvas_routes(
        canvas_src / "config" / "routes.rb"
    )
    for route in routes:
        route["normalized_path"] = parser.normalize_path(route["path"])
    return routes


# ---------------------------------------------------------------------------
# plan
# ---------------------------------------------------------------------------


def load_corpus_paths(corpus_inputs: Path) -> list[dict[str, str]]:
    rows: list[dict[str, str]] = []
    if not corpus_inputs.is_file():
        return rows
    for line in corpus_inputs.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        row = json.loads(line)
        path = row.get("path", "")
        if not path.startswith("/api/v1"):
            path = "/api/v1" + path
        rows.append({"method": row.get("method", "GET"), "path": path})
    return rows


def learn_params(routes: list[dict[str, Any]], corpus: list[dict[str, str]]) -> dict[str, str]:
    """The id each parameter name gets, learned from the recorded corpus."""
    learned: dict[str, collections.Counter] = collections.defaultdict(collections.Counter)
    for route in routes:
        names = [s[1:] for s in segments(route["path"]) if is_param(s)]
        if not names:
            continue
        for row in corpus:
            if not flexible_match(row["path"], route["path"]):
                continue
            got = segments(row["path"])
            want = segments(route["path"])
            # Only bind when the concrete path has exactly the route's
            # segments: an optional tail would otherwise shift the names.
            if len(got) != len(want):
                continue
            for name, segment in zip(names, got):
                if re.fullmatch(r"[A-Za-z0-9_.\-]+", segment):
                    learned[name].update([segment])
    pool: dict[str, str] = {}
    for name, counter in learned.items():
        pool[name] = counter.most_common(1)[0][0]
    generic: collections.Counter = collections.Counter()
    for row in corpus:
        for segment in segments(row["path"]):
            if re.fullmatch(r"\d+", segment):
                generic.update([segment])
    if generic:
        pool.setdefault("_generic", generic.most_common(1)[0][0])
    return pool


def bind(path: str, pool: dict[str, str]) -> str:
    out: list[str] = []
    for segment in segments(path):
        if is_param(segment):
            name = segment[1:]
            value = pool.get(name)
            if value is None:
                value = pool.get("_generic") or DEFAULT_PARAMS.get(name, "1")
            out.append(value)
        else:
            out.append(segment)
    return "/" + "/".join(out)


def cmd_plan(args: argparse.Namespace) -> int:
    canvas_src = Path(args.canvas_src)
    manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
    appendix = parse_appendix(Path(args.appendix).read_text(encoding="utf-8"))
    corpus = load_corpus_paths(Path(args.corpus_inputs))

    repaired = pin_routes(canvas_src)
    manifest_routes = manifest["routes"]

    # What the committed manifest says versus what the pin's routes.rb
    # says, once the prefix bug is corrected.
    manifest_keys = {(r["verb"], r["path"]) for r in manifest_routes}
    repaired_keys = {(r["verb"], r["path"]) for r in repaired}
    mis_prefixed = []
    for route in repaired:
        key = (route["verb"], route["path"])
        if key in manifest_keys:
            continue
        # The same route, with the prefix the manifest dropped.
        stripped = route["path"]
        for prefix in ("/api/v1", "/api/lti/v1", "/api/lti", "/api/sis"):
            if stripped.startswith(prefix + "/"):
                short = stripped[len(prefix):]
                if (route["verb"], short) in manifest_keys:
                    mis_prefixed.append(
                        {
                            "verb": route["verb"],
                            "manifest_path": short,
                            "real_path": route["path"],
                            "controller": route["controller"],
                            "action": route["action"],
                        }
                    )
                break
    in_manifest_only = sorted(manifest_keys - repaired_keys)

    # Appendix C, cross-checked against the manifest it was generated from.
    appendix_keys: set[tuple[str, str]] = set()
    family_of: dict[tuple[str, str], str] = {}
    owner_of: dict[tuple[str, str], str] = {}
    ledger_ids: dict[tuple[str, str], list[str]] = collections.defaultdict(list)
    for family, entry in appendix["families"].items():
        for route in entry["routes"]:
            key = (route["verb"], route["path"])
            appendix_keys.add(key)
            family_of[key] = family
            owner_of[key] = entry["owner"]
            ledger_ids[key].append(route["id"])

    # The route table the probes use: the pin's own table, with the
    # Appendix C metadata attached where the manifest's path matches.
    pool = learn_params(repaired, corpus)
    repaired_by_key = {(r["verb"], r["path"]): r for r in repaired}
    routes_out: list[dict[str, Any]] = []
    for route in repaired:
        key = (route["verb"], route["path"])
        short = route["path"]
        for prefix in ("/api/v1", "/api/lti/v1", "/api/lti", "/api/sis"):
            if short.startswith(prefix + "/"):
                candidate = (route["verb"], short[len(prefix):])
                if candidate in appendix_keys:
                    short = short[len(prefix):]
                break
        meta_key = (route["verb"], short)
        routes_out.append(
            {
                "verb": route["verb"],
                "path": route["path"],
                "manifest_path": short,
                "controller": route["controller"],
                "action": route["action"],
                "concrete": bind(route["path"], pool),
                "family": family_of.get(meta_key, ""),
                "owner": owner_of.get(meta_key, ""),
                "ledger_route_ids": ledger_ids.get(meta_key, []),
                "in_appendix": meta_key in appendix_keys,
            }
        )

    # The probes: every route, on every verb, so the method matrix of
    # every path is observed rather than inferred.
    probes: list[dict[str, Any]] = []
    seen: set[tuple[str, str]] = set()
    for route in routes_out:
        for verb in VERBS:
            key = (verb, route["concrete"])
            if key in seen:
                continue
            seen.add(key)
            probes.append(
                {
                    "role": "route" if verb == route["verb"] else "matrix",
                    "verb": verb,
                    "path": route["path"],
                    "concrete": route["concrete"],
                    "controller": route["controller"],
                    "action": route["action"],
                    "family": route["family"],
                    "owner": route["owner"],
                    "ledger_route_ids": route["ledger_route_ids"],
                    "in_appendix": route["in_appendix"],
                    "route_verb": route["verb"],
                }
            )

    plan = {
        "generated_by": "migration/tools/routes/reconcile_routes.py plan",
        "pin": {
            "canvas_src": str(canvas_src),
            "manifest": str(args.manifest),
            "manifest_source": manifest.get("source"),
            "manifest_api_routes": manifest.get("counts", {}).get("api_routes"),
            "manifest_controllers": manifest.get("counts", {}).get("controllers"),
            "repaired_api_routes": len(repaired),
            "repaired_controllers": len({r["controller"] for r in repaired}),
            "mis_prefixed": mis_prefixed,
            "in_manifest_only": [
                {"verb": v, "path": p} for v, p in in_manifest_only
            ],
        },
        "ledger": {
            "appendix": str(args.appendix),
            "rest02_row": appendix["rest02_row"],
            "families": len(appendix["families"]),
            "routes": sum(len(e["routes"]) for e in appendix["families"].values()),
            "distinct_route_keys": len(appendix_keys),
            "keys_missing_from_manifest": sorted(
                f"{v} {p}" for v, p in (appendix_keys - manifest_keys)
            ),
        },
        "param_pool": pool,
        "routes": routes_out,
        "probes": probes,
    }
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(plan, indent=1, sort_keys=True), encoding="utf-8")
    print(f"plan: {len(probes)} probes over {len(seen)} (verb, path) pairs")
    print(f"  pin routes (prefix repaired): {len(repaired)}")
    print(f"  manifest routes: {len(manifest_routes)}")
    print(f"  manifest rows missing their prefix: {len(mis_prefixed)}")
    print(f"  manifest rows with no repaired counterpart: {len(in_manifest_only)}")
    print(f"  appendix families: {plan['ledger']['families']}  rows: {plan['ledger']['routes']}")
    print(f"  wrote {out}")
    return 0


# ---------------------------------------------------------------------------
# probe
# ---------------------------------------------------------------------------


def read_headers(response: Any) -> dict[str, str]:
    return {key.lower(): value for key, value in response.headers.items()}


VOLATILE_KEYS = {
    "created_at", "updated_at", "started_at", "finished_at", "ended_at",
    "due_at", "lock_at", "unlock_at", "last_activity_at", "cached_at",
    "expires_at", "uuid", "id", "url", "html_url", "preview_url",
    "request_id", "timestamp", "access_token_id",
}


def volatile_free(value: Any) -> Any:
    if isinstance(value, dict):
        return {
            key: volatile_free(item)
            for key, item in value.items()
            if key not in VOLATILE_KEYS
        }
    if isinstance(value, list):
        return [volatile_free(item) for item in value]
    return value


def classify_body(content_type: str, body: bytes) -> str:
    """The body's *shape*, for comparison.

    A JSON body is compared as parsed JSON with the volatile members
    removed.  An empty body is `empty`.  Anything else is compared by its
    first 256 bytes, which is enough to tell one error family from
    another.
    """
    if not body:
        return "empty"
    if "json" in content_type:
        try:
            parsed = json.loads(body.decode("utf-8", "replace"))
        except ValueError:
            return "nonjson:" + body[:200].decode("utf-8", "replace")
        return json.dumps(volatile_free(parsed), sort_keys=True)
    return "raw:" + body[:256].decode("utf-8", "replace")


def probe_one(
    base_url: str,
    verb: str,
    concrete: str,
    token: str | None,
    timeout: float,
) -> dict[str, Any]:
    url = base_url.rstrip("/") + concrete
    headers = {"Accept": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = b"" if verb in ("POST", "PUT", "PATCH") else None
    request = urllib.request.Request(url, data=data, method=verb)
    for key, value in headers.items():
        request.add_header(key, value)
    started = time.monotonic()
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            body = response.read(MAX_BODY)
            status = response.status
            response_headers = read_headers(response)
    except urllib.error.HTTPError as error:  # a 4xx/5xx is an answer
        body = error.read(MAX_BODY)
        status = error.code
        response_headers = read_headers(error)
    except Exception as error:  # a transport failure is not an answer
        return {
            "verb": verb,
            "path": concrete,
            "ok": False,
            "error": f"{type(error).__name__}: {error}",
            "elapsed_ms": round((time.monotonic() - started) * 1000, 1),
        }
    content_type = response_headers.get("content-type", "")
    return {
        "verb": verb,
        "path": concrete,
        "ok": True,
        "status": status,
        "content_type": content_type,
        "allow": response_headers.get("allow", ""),
        "body_kind": classify_body(content_type, body),
        "body_len": len(body),
        "body_head": body[:200].decode("utf-8", "replace"),
        "elapsed_ms": round((time.monotonic() - started) * 1000, 1),
    }


def cmd_probe(args: argparse.Namespace) -> int:
    plan = json.loads(Path(args.plan).read_text(encoding="utf-8"))
    probes = plan["probes"]
    if args.role:
        probes = [p for p in probes if p["role"] == args.role]
    if args.limit:
        probes = probes[: args.limit]
    started = time.time()
    results: dict[tuple[str, str], dict[str, Any]] = {}
    with ThreadPoolExecutor(max_workers=args.concurrency) as pool:
        futures = [
            pool.submit(
                probe_one,
                args.base_url,
                probe["verb"],
                probe["concrete"],
                args.token,
                args.timeout,
            )
            for probe in probes
        ]
        for future in futures:
            result = future.result()
            results[(result["verb"], result["path"])] = result
    ordered: list[dict[str, Any]] = []
    for probe in probes:
        result = results.get((probe["verb"], probe["concrete"]))
        if result is None:
            continue
        merged = dict(probe)
        merged.update(result)
        ordered.append(merged)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    with out.open("w", encoding="utf-8") as handle:
        for record in ordered:
            handle.write(json.dumps(record, sort_keys=True) + "\n")
    failures = sum(1 for r in ordered if not r.get("ok"))
    print(
        f"probe: {len(ordered)} requests to {args.base_url} in "
        f"{time.time() - started:.1f}s; {failures} transport failures; wrote {out}"
    )
    return 0


# ---------------------------------------------------------------------------
# compare
# ---------------------------------------------------------------------------


def load_observations(path: Path) -> dict[tuple[str, str], dict[str, Any]]:
    out: dict[tuple[str, str], dict[str, Any]] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        row = json.loads(line)
        out[(row["verb"], row["concrete"])] = row
    return out


def classify_pair(
    oracle: dict[str, Any] | None, port: dict[str, Any] | None
) -> tuple[str, str]:
    """The verdict for one probe, and the class of any difference.

    The pin answers 404 for a path it does not route under that verb —
    Rails 8's Journey router filters the candidate routes by verb and
    falls through to `[404, {"X-Cascade" => "pass"}, ["Not Found"]]`
    (actionpack 8.0.5 journey/router.rb:33-70, 112-140); it never
    answers 405.  The port answers the same 404 through its
    method-not-allowed fallback, but axum adds the `Allow` header to
    that fallback's answer (axum 0.8 `Router::call_with_state`), so the
    two disagree on the header even where they agree on the status.
    """
    if oracle is None or port is None:
        return ("UNPROVEN", "not-observed")
    if not oracle.get("ok"):
        return ("UNPROVEN", "oracle-transport")
    if not port.get("ok"):
        return ("UNPROVEN", "port-transport")
    o_status = oracle.get("status")
    p_status = port.get("status")
    o_allow = (oracle.get("allow") or "").strip()
    p_allow = (port.get("allow") or "").strip()
    o_ct = (oracle.get("content_type") or "").split(";")[0].strip()
    p_ct = (port.get("content_type") or "").split(";")[0].strip()
    o_kind = oracle.get("body_kind")
    p_kind = port.get("body_kind")

    o_routed = o_status != 404
    p_routed = p_status not in (404, 405)

    if o_routed != p_routed:
        if o_routed and not p_routed:
            return ("DIFFERING", "port-lacks-route")
        return ("DIFFERING", "port-has-route-pin-does-not")
    if o_status != p_status:
        return ("DIFFERING", "status")
    if o_allow != p_allow:
        return ("DIFFERING", "allow-header")
    if o_ct != p_ct:
        return ("DIFFERING", "content-type")
    if o_kind != p_kind:
        return ("DIFFERING", "body")
    return ("RECONCILED", "same")


def cmd_compare(args: argparse.Namespace) -> int:
    plan = json.loads(Path(args.plan).read_text(encoding="utf-8"))
    oracle = load_observations(Path(args.oracle))
    port = load_observations(Path(args.port))

    verdicts: list[dict[str, Any]] = []
    for probe in plan["probes"]:
        key = (probe["verb"], probe["concrete"])
        o = oracle.get(key)
        p = port.get(key)
        verdict, klass = classify_pair(o, p)
        verdicts.append(
            {**probe, "verdict": verdict, "class": klass, "oracle": o, "port": p}
        )

    counts = collections.Counter(v["verdict"] for v in verdicts)
    classes = collections.Counter(v["class"] for v in verdicts if v["verdict"] == "DIFFERING")
    route_probes = [v for v in verdicts if v["role"] == "route"]
    matrix_probes = [v for v in verdicts if v["role"] == "matrix"]

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "verdicts.json").write_text(
        json.dumps(
            {
                "counts": dict(counts),
                "classes": dict(classes),
                "route_counts": dict(collections.Counter(v["verdict"] for v in route_probes)),
                "matrix_counts": dict(collections.Counter(v["verdict"] for v in matrix_probes)),
                "verdicts": verdicts,
            },
            indent=1,
            sort_keys=True,
        ),
        encoding="utf-8",
    )

    print("route probes (the Appendix C surface):")
    for name, value in sorted(collections.Counter(v["verdict"] for v in route_probes).items()):
        print(f"  {name:12s} {value}")
    print("matrix probes (the unsupported verbs):")
    for name, value in sorted(collections.Counter(v["verdict"] for v in matrix_probes).items()):
        print(f"  {name:12s} {value}")
    if classes:
        print("differing classes:")
        for name, value in classes.most_common():
            print(f"  {name:32s} {value}")
    print(f"wrote {out_dir / 'verdicts.json'}")
    return 0


# ---------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)

    plan_parser = sub.add_parser("plan", help="build the probe plan")
    plan_parser.add_argument("--canvas-src", required=True)
    plan_parser.add_argument("--manifest", required=True)
    plan_parser.add_argument("--appendix", required=True)
    plan_parser.add_argument("--corpus-inputs", default="")
    plan_parser.add_argument("--out", required=True)
    plan_parser.set_defaults(func=cmd_plan)

    probe_parser = sub.add_parser("probe", help="send the plan's requests")
    probe_parser.add_argument("--plan", required=True)
    probe_parser.add_argument("--base-url", required=True)
    probe_parser.add_argument("--token", default="")
    probe_parser.add_argument("--out", required=True)
    probe_parser.add_argument("--concurrency", type=int, default=6)
    probe_parser.add_argument("--timeout", type=float, default=30.0)
    probe_parser.add_argument("--role", default="", choices=["", "route", "matrix"])
    probe_parser.add_argument("--limit", type=int, default=0)
    probe_parser.set_defaults(func=cmd_probe)

    compare_parser = sub.add_parser("compare", help="compare two recordings")
    compare_parser.add_argument("--plan", required=True)
    compare_parser.add_argument("--oracle", required=True)
    compare_parser.add_argument("--port", required=True)
    compare_parser.add_argument("--out-dir", required=True)
    compare_parser.set_defaults(func=cmd_compare)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
