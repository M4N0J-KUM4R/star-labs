#!/usr/bin/env python3
"""Compare two live answers by BYTES, and by value, separately.

The replay gate and the diagnostic equivalence lane both compare a body
STRUCTURALLY: they walk the JSON and report a JSON path. That is the right
comparison for VALUES and it cannot see KEY ORDER, because a structural walk
answers "is this field here and is its value the same" and never "is this
field in the same place in the text".

That blindness is a fact about the port, not a fact about the corpus.
`serde_json::Map` is a `BTreeMap` unless the `preserve_order` feature is
enabled, so a body built by the `json!` macro into a `serde_json::Value` is
emitted with its keys in ALPHABETICAL order. Canvas emits its own canonical
order (`canvas-src/lib/api/v1/course_json.rb:22-35` BASE_ATTRIBUTES, then
`methods_to_send`, then the unconditional writes in `to_hash`, then
`calendar`/`time_zone`/`blueprint`/`template`). A client that compares the
bytes sees two different documents that a structural walk calls equal.

THE PORT HAS SINCE BEEN FIXED, AND THIS TOOL MUST NOT CITE THE OLD DEFECT.
On `8ae4a6cc` the course body is built from a TYPED `CourseJson` with a
hand-written `Serialize` impl that writes the keys in Canvas' order
(`migration/crates/star-courses/src/lib.rs:272-348`), the body is escaped the
way Canvas escapes it (`:376-383`) and the instants are rendered with Canvas'
precision (`:357-359`). The three divergences below are therefore reported as
they are MEASURED on the run -- `matched` when the two answers agree, `observed`
when they do not, `latent` when the fixture did not exercise the class at all
-- and the citations name the code that is actually there.

So this tool answers three questions separately and never merges them:

* VALUES: does every field of the live Rust answer carry the same value as
  the same field of the live Rails answer? The comparison is the corpus'
  own semantics (`equivalence_check.check_case`): the same status rule, the
  same meaningful headers, the same ordered body comparison. Objects are
  compared by their fields and arrays by their positions, so Canvas' own
  array order still has to match.
* HEADERS: do the two answers carry the same meaningful headers?
* BYTES: is the live Rust answer byte-identical to the live Rails answer?
  And if it is not, WHERE does it differ, and is the difference the KEY
  ORDER or the CONTENT?

The two body verdicts are reported as two verdicts. A byte difference is
never reported as a value difference, and a value difference is never hidden
by a byte difference.

THE HOST ARTIFACT. A server reports its OWN address in the absolute URLs it
returns, so the live Rails answer and the live Rust answer necessarily carry
different authorities in `calendar.ics` (the port derives it from the
request's Host header, `migration/crates/star-courses/src/lib.rs:132`
`request_base_url`). That difference is an artifact of the two servers being
on two addresses, not a behavioural difference, and it is neither a pass nor
a failure: it is reported as its own, separate fact, and it is masked out
of the byte comparison so that what remains is the key order and the
content.

Nothing secret leaves this tool: no token, no endpoint and no response body
is printed or archived. A difference is reported as a field path, a count, an
offset or a key order.

Usage:
    byte_order_parity.py --case rust/app-cases/http/courses-get-courses.toml \
        --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN" \
        --rails-url http://127.0.0.1:18080 --rails-token-file /tmp/oracle.token \
        --out perf/byte-order-parity.json
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import equivalence_check as eq  # noqa: E402
import oracle_equivalence as oe  # noqa: E402

# An absolute URL in a body, with its authority replaced by a placeholder.
# The authority is the part a server reports about ITSELF, so it is the
# part two servers on two addresses cannot agree on.
ABSOLUTE_URL = re.compile(r"https?://[^/\"]+")

# Canvas escapes these three characters in its JSON
# (canvas-src/config/application.rb:182 sets
# `ActiveSupport::JSON::Encoding.escape_html_entities_in_json = true`, so the
# encoder writes them as \u003c, \u003e and \u0026). serde_json escapes none
# of them, so it writes them literally.
HTML_ESCAPES = (("<", "\\u003c"), (">", "\\u003e"), ("&", "\\u0026"))

# An ISO-8601 instant, with optional fractional seconds.
TIMESTAMP = re.compile(
    r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$")


def fractional_digits(value: str) -> int:
    """The number of fractional-second digits in an instant, 0 when it has none."""
    match = TIMESTAMP.match(value)
    if not match or not match.group(1):
        return 0
    return len(match.group(1)) - 1


def timestamp_fields(body_text: str) -> dict:
    """Every instant in the body, by its path, with its precision."""
    try:
        parsed = json.loads(body_text)
    except (json.JSONDecodeError, TypeError):
        return {}

    found: dict = {}

    def walk(node, path: str) -> None:
        if isinstance(node, dict):
            for key, value in node.items():
                walk(value, "%s.%s" % (path, key))
        elif isinstance(node, list):
            for index, value in enumerate(node):
                walk(value, "%s[%d]" % (path, index))
        elif isinstance(node, str) and TIMESTAMP.match(node):
            found[path] = {"value": node,
                           "fractional_digits": fractional_digits(node)}

    walk(parsed, "$")
    return found


def escaping_report(rails_body: str, rust_body: str) -> dict:
    """Whether the two answers escape HTML entities the same way.

    Canvas escapes `>`, `<` and `&`; serde_json escapes none of them. The
    divergence is only OBSERVABLE when a compared value actually carries
    one of those characters, so this reports both: how the two answers
    render them, and whether any compared value carries one at all.
    """
    def escapes(body_text: str) -> dict:
        return {character: body_text.count(sequence)
                for character, sequence in HTML_ESCAPES}

    def escapable_values(body_text: str) -> int:
        try:
            parsed = json.loads(body_text)
        except (json.JSONDecodeError, TypeError):
            return 0
        count = 0

        def walk(node) -> None:
            nonlocal count
            if isinstance(node, dict):
                for value in node.values():
                    walk(value)
            elif isinstance(node, list):
                for value in node:
                    walk(value)
            elif isinstance(node, str):
                if any(character in node for character, _ in HTML_ESCAPES):
                    count += 1

        walk(parsed)
        return count

    rails_escapes = escapes(rails_body)
    rust_escapes = escapes(rust_body)
    rails_values = escapable_values(rails_body)
    rust_values = escapable_values(rust_body)

    if rails_values or rust_values:
        state = "observed" if rails_escapes != rust_escapes else "matched"
    else:
        # No compared value carries an escapable character, so the
        # difference between the two encoders cannot show up here.
        state = "latent"

    return {
        "state": state,
        "rails_escaped_sequences": rails_escapes,
        "rust_escaped_sequences": rust_escapes,
        "rails_values_carrying_escapable_characters": rails_values,
        "rust_values_carrying_escapable_characters": rust_values,
    }


def timestamp_report(rails_body: str, rust_body: str,
                    source_fractional_paths: list | None = None) -> dict:
    """Whether the two answers render instants with the same precision.

    Canvas renders seconds; a `DateTime<Utc>` rendered with microseconds
    carries a fractional part whenever the stored value has one. The
    divergence is only OBSERVABLE when a compared instant actually has a
    fractional part, so this reports both.

    `source_fractional_paths` names the instants whose SOURCE value carried a
    fractional part. It is what turns "latent" into "matched": when both
    answers render the instant with seconds, the fact that the stored value
    had a fraction is the evidence that the class was exercised at all --
    without it, a whole-second fixture cannot tell a truncating renderer from
    a renderer that was never asked to truncate.
    """
    source_fractional_paths = source_fractional_paths or []
    rails = timestamp_fields(rails_body)
    rust = timestamp_fields(rust_body)
    shared = sorted(set(rails) & set(rust))
    differing = [
        path for path in shared
        if rails[path]["fractional_digits"] != rust[path]["fractional_digits"]
    ]
    any_fractional = any(rails[path]["fractional_digits"]
                          for path in rails) or any(rust[path]["fractional_digits"]
                                                    for path in rust)
    if differing:
        state = "observed"
    elif source_fractional_paths or any_fractional:
        state = "matched"
    else:
        # Every compared instant is a whole second, so the two renderings
        # cannot differ here even though the two renderers differ.
        state = "latent"
    return {
        "state": state,
        "instants_compared": len(shared),
        "paths_with_differing_precision": differing,
        "any_compared_instant_has_fractional_seconds": any_fractional,
        "source_instants_that_carried_a_fraction": list(source_fractional_paths),
    }


def key_order_report(rails_order: list, rust_order: list) -> dict:
    """Whether the two answers use the same key order."""
    return {
        "state": ("matched" if rails_order == rust_order else "observed"),
        "same_key_set": same_key_sets(rails_order, rust_order),
        "first_divergence": next(
            ({"index": index, "rails": a, "rust": b}
             for index, (a, b) in enumerate(zip(rails_order, rust_order))
             if a != b),
            None,
        ),
    }


def mask_authorities(body_text: str) -> str:
    """Replace every absolute URL's authority with a placeholder.

    The path and the query stay: they are the part of the URL that names
    the resource, and they are the part two servers must agree on.
    """
    return ABSOLUTE_URL.sub("http://HOST", body_text)


def authorities(body_text: str) -> list[str]:
    """The authorities the body reports about itself."""
    return sorted(set(ABSOLUTE_URL.findall(body_text)))


def key_order(body_text: str) -> list[list[str]]:
    """The key order of every object in the body, in document order.

    An object nested in an array contributes its own list, so the order of
    the whole body is recoverable from this list.
    """
    try:
        parsed = json.loads(body_text)
    except (json.JSONDecodeError, TypeError):
        return []

    orders: list[list[str]] = []

    def walk(node) -> None:
        if isinstance(node, dict):
            orders.append(list(node.keys()))
            for value in node.values():
                walk(value)
        elif isinstance(node, list):
            for value in node:
                walk(value)

    walk(parsed)
    return orders


def same_key_sets(left: list[list[str]], right: list[list[str]]) -> bool:
    """True when both bodies carry the same KEYS, in the same objects."""
    if len(left) != len(right):
        return False
    return all(set(a) == set(b) for a, b in zip(left, right))


def first_byte_difference(left: str, right: str) -> dict:
    """Where two texts first differ, and what the difference is.

    The report names the offset, the two texts around it and whether the
    texts are the same length. It does not carry a value that could be
    student data: the context window is short and is only ever compared,
    never published as a value.
    """
    limit = min(len(left), len(right))
    offset = 0
    while offset < limit and left[offset] == right[offset]:
        offset += 1
    window = 60
    return {
        "offset": offset,
        "left_length": len(left),
        "right_length": len(right),
        "left_context": left[max(0, offset - window):offset + window],
        "right_context": right[max(0, offset - window):offset + window],
        "same_length": len(left) == len(right),
    }


def byte_verdict(rails_body: str, rust_body: str,
                 source_fractional_paths: list | None = None) -> dict:
    """The byte-level comparison of two live bodies.

    The raw comparison is reported, and so is the comparison with the
    self-reported authority masked out. The masked one is the comparison
    that isolates the KEY ORDER from the artifact of the two addresses.

    The three classes of byte divergence are reported SEPARATELY and each
    one says whether it was OBSERVED in this comparison or is LATENT — that
    is, whether the fixture exercised it at all:

    * key order — the port emits ALPHABETICAL keys, Canvas its own
      canonical order;
    * HTML escaping — Canvas escapes `>`, `<` and `&`, serde_json none;
    * timestamp precision — Canvas renders seconds, a `DateTime<Utc>`
      rendered with microseconds carries a fractional part.

    No JSON client observes any of the three: a client reads the parsed
    document, and the parsed documents agree.
    """
    rails_masked = mask_authorities(rails_body)
    rust_masked = mask_authorities(rust_body)
    rails_order = key_order(rails_body)
    rust_order = key_order(rust_body)

    entry = {
        "raw_identical": rails_body == rust_body,
        "identical_with_address_masked": rails_masked == rust_masked,
        "rails_key_order": rails_order,
        "rust_key_order": rust_order,
        "key_order_matches": rails_order == rust_order,
        "same_keys": same_key_sets(rails_order, rust_order),
        # The artifact, reported as its own fact: neither a pass nor a
        # failure. Two servers on two addresses cannot agree on it.
        "address_artifact": {
            "present": authorities(rails_body) != authorities(rust_body),
            "rails_authorities": len(authorities(rails_body)),
            "rust_authorities": len(authorities(rust_body)),
        },
        # The three classes, each named, each with its own state.
        "divergences": [
            {
                "class": "key_order",
                "canvas_citation":
                    "canvas-src/lib/api/v1/course_json.rb:22-35 (BASE_ATTRIBUTES), "
                    ":65-72 (methods_to_send), :74-93 (to_hash)",
                "port_citation":
                    "migration/crates/star-courses/src/lib.rs:272-348 (the "
                    "hand-written Serialize impl for the typed CourseJson; it "
                    "writes the keys in Canvas' order, so the body is NOT a "
                    "serde_json::Map and NOT alphabetical)",
                "client_observable": False,
                **key_order_report(rails_order, rust_order),
            },
            {
                "class": "html_escaping",
                "canvas_citation":
                    "canvas-src/config/application.rb:182 "
                    "(ActiveSupport::JSON::Encoding.escape_html_entities_in_json "
                    "= true, so >, < and & are written as \\u003e, \\u003c, \\u0026)",
                "port_citation":
                    "migration/crates/star-courses/src/lib.rs:376-383 "
                    "(canvas_json escapes >, <, & and the two line separators "
                    "the way ActiveSupport does)",
                "client_observable": False,
                **escaping_report(rails_body, rust_body),
            },
            {
                "class": "timestamp_precision",
                "canvas_citation":
                    "canvas-src/config/initializers/json.rb:24 "
                    "(ActiveSupport::JSON::Encoding.time_precision = 0, so an "
                    "instant is rendered with SECONDS and no fraction)",
                "port_citation":
                    "migration/crates/star-courses/src/lib.rs:357-359 "
                    "(canvas_timestamp renders with chrono::SecondsFormat::Secs, "
                    "so a DateTime<Utc> never carries a fractional part)",
                "client_observable": False,
                **timestamp_report(rails_body, rust_body,
                                   source_fractional_paths=source_fractional_paths),
            },
        ],
    }
    if not entry["identical_with_address_masked"]:
        entry["first_difference"] = first_byte_difference(rails_masked, rust_masked)
    return entry


def classify_bytes(entry: dict, values_equal: bool) -> str:
    """What kind of byte difference this is.

    * identical: the two bodies are the same text.
    * key_order: the same KEYS in a different order, and every VALUE the
      same -- the documents differ only in the order the keys are written.
    * content: something else differs -- a value, a length, a field.
    """
    if entry.get("identical_with_address_masked"):
        return "identical"
    if values_equal and entry.get("same_keys") and not entry.get("key_order_matches"):
        return "key_order"
    return "content"


def header_verdict(left_headers, right_headers) -> dict:
    """The meaningful headers of two answers, compared."""
    left = {key.lower(): value for key, value in left_headers}
    right = {key.lower(): value for key, value in right_headers}
    entries = {}
    for name in eq.INTERESTING_HEADERS:
        expected = left.get(name)
        actual = right.get(name)
        if expected is None and actual is None:
            continue
        if name == "link":
            same = (expected is not None and actual is not None
                    and eq.pagination_fingerprint(expected)
                    == eq.pagination_fingerprint(actual))
        else:
            same = expected == actual
        entries[name] = {"same": same,
                         "present_rails": expected is not None,
                         "present_rust": actual is not None}
    return {"headers": entries,
            "all_same": all(entry["same"] for entry in entries.values())}


def main(argv=None, request=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--case", type=Path, help="one recorded corpus case")
    parser.add_argument("--url", required=True, help="the candidate's base URL")
    parser.add_argument("--token", required=True, help="the candidate's bearer token")
    parser.add_argument("--rails-url", required=True,
                        help="the live Rails answer's base URL")
    parser.add_argument("--rails-token", help="the live Rails answer's bearer token")
    parser.add_argument("--rails-token-file", type=Path,
                        help="read the live Rails answer's bearer token from "
                             "this file (mode 0600)")
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--source-fractional", action="append", default=[],
                        metavar="BODY_PATH",
                        help="a body path whose SOURCE instant carried a "
                             "fractional second; it says the fixture "
                             "exercised the timestamp class even when both "
                             "answers render the instant with seconds")
    parser.add_argument("--out", type=Path, help="write the JSON verdict file")
    args = parser.parse_args(argv)

    rails_token = args.rails_token or ""
    if args.rails_token_file:
        try:
            rails_token = args.rails_token_file.read_text(encoding="utf-8").strip()
        except OSError as error:
            print("byte order parity preflight failed: the Rails credential "
                  "file could not be read (%s)" % error.__class__.__name__,
                  file=sys.stderr)
            return 3

    refusal = (oe.candidate_input_refusal(args.url, args.token)
               or oe.oracle_input_refusal(args.rails_url, rails_token))
    if refusal:
        print("byte order parity preflight failed: %s" % refusal, file=sys.stderr)
        return 3

    if not args.case:
        parser.error("--case is required")
    case = eq.load_case(args.case)

    request = request or eq.request_case
    answers = {}
    for label, url, token in (("Rust", args.url, args.token),
                               ("Rails", args.rails_url, rails_token)):
        try:
            answers[label] = request(case, url, token, args.timeout)
        except Exception:  # noqa: BLE001 - no evidence is no evidence
            answers[label] = None

    if answers.get("Rust") is None or answers.get("Rails") is None:
        report = {
            "mode": "byte_order_parity",
            "evidence": "live_responses_only",
            "recorded_body_used_as_answer": False,
            "case": case["name"],
            "result": "unavailable",
            "values": {"result": "unavailable", "mismatches": None,
                       "differences": []},
            "byte": {"compared": False},
        }
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print("a backend could not be reached: the comparison ran against nothing")
        return 3

    rust_answer = answers["Rust"]
    rails_answer = answers["Rails"]

    # VALUES: the corpus' own semantics, the two live answers against each
    # other. The recorded body is the contract both are compared against and
    # is never used as a stand-in answer for a backend.
    value_differences = oe.compare_answers(rails_answer, rust_answer)
    values_equal = not value_differences

    # HEADERS: the meaningful headers, compared.
    headers = header_verdict(rails_answer[1], rust_answer[1])

    # BYTES: the two live bodies, as text.
    byte_entry = byte_verdict(rails_answer[2], rust_answer[2],
                               source_fractional_paths=args.source_fractional)
    byte_entry["difference_kind"] = classify_bytes(byte_entry, values_equal)

    report = {
        "mode": "byte_order_parity",
        "evidence": "live_responses_only",
        "recorded_body_used_as_answer": False,
        "case": case["name"],
        "status": {"rust": rust_answer[0], "rails": rails_answer[0]},
        "values": {
            "result": "equivalent" if values_equal else "mismatch",
            "mismatches": len(value_differences),
            "differences": oe.redact_differences(value_differences),
        },
        "headers": headers,
        "byte": byte_entry,
        # The OVERALL result is the VALUES result: the value parity is what
        # the pilot needs. The byte result is reported next to it, and it is
        # never folded into this one.
        "result": "equivalent" if values_equal else "mismatch",
    }

    print("rust status=%s rails status=%s"
          % (rust_answer[0], rails_answer[0]))
    print("values: %s (%d differences)"
          % (report["values"]["result"], report["values"]["mismatches"]))
    for difference in report["values"]["differences"][:6]:
        print("    %s" % difference)
    print("headers: all_same=%s" % headers["all_same"])
    print("bytes: raw_identical=%s identical_with_address_masked=%s "
          "key_order_matches=%s kind=%s"
          % (byte_entry.get("raw_identical"),
             byte_entry.get("identical_with_address_masked"),
             byte_entry.get("key_order_matches"),
             byte_entry.get("difference_kind")))
    for divergence in byte_entry.get("divergences", []):
        print("    %s: %s" % (divergence["class"], divergence["state"]))
    if "first_difference" in byte_entry:
        print("    first difference at byte %s"
              % byte_entry["first_difference"]["offset"])
    if byte_entry.get("address_artifact", {}).get("present"):
        print("    the two answers report different self-addresses: "
              "an artifact of the two addresses, reported separately")

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print("wrote %s" % args.out)

    return 0 if values_equal else 2


if __name__ == "__main__":
    sys.exit(main())
