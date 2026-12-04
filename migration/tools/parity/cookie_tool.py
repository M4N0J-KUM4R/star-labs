#!/usr/bin/env python3
"""Compare Canvas' `set-cookie` header by what it means, not by its bytes.

The problem
-----------
The recorded `set-cookie` carries Rails' masked CSRF token:

    set-cookie = "_csrf_token=[..]%[..]%[..]%[..]_[..].[..]; path=/; httponly"

The recorder wildcarded the token's *shape*: the literal characters of the
token (`%`, `=`, `_`, `-`, `.`) are kept and the variable runs between them
are replaced with `[..]`. That is a sample of a random shape, not a
contract:

* Rails' masked token is 32 random bytes, base64 encoded, and the base64
  alphabet puts `+` and `/` in it -- which the URL escaping turns into
  `%2B` and `%2F`. How many of those a token carries is a property of the
  random bytes, so two tokens of the same length have different shapes.
* The port writes a fresh random token on every response
  (`star-canvas-response`, `session_cookies`), so its token is another
  sample of the same random distribution.

A shape is matched against a shape, so the verdict is a coin flip: a case
whose *only* difference from the recording is this header passes or fails
depending on the bytes the token happened to be made of. That is why the
two cases the parity gate used to exempt "flipped between runs on the same
binary and the same corpus" -- they were not order-dependent at all.

The first fix
-------------
The same treatment the `x-canvas-meta` header already gets
(`tools/parity/meta_tool.py`): the recorded value moves out of the compared
headers into a side file and the header is left as the whole-value
wildcard `[..]`, which the differ does honour. The recorded corpus on disk
keeps Canvas' answer; only the copy the replay reads is wildcarded, and
`restore` puts it back.

    python3 tools/parity/cookie_tool.py normalize rust/app-cases/http
    python3 tools/parity/cookie_tool.py restore  rust/app-cases/http

Why that was still too coarse
-----------------------------
The whole-value wildcard forgives everything the header says. A port that
answered with an *extra* cookie, dropped a cookie, moved a cookie's `Path`
or turned `Secure` off would still match the recording, because the header
was compared as one opaque blob. Only the cookie *set* and the *stable
attributes* are a contract; only the *value* of a rotating cookie is not.

The fine-grained comparison
---------------------------
So the comparison is done here, by meaning, and not by the string differ:

* the **cookie set** -- which cookies are set, and how many of each name;
* the **names**;
* the **multiplicity** -- the same name twice is not the same name once;
* the **stable attributes** -- `path`, `domain`, the expiry semantics,
  `secure`, `httponly`, `samesite`;
* and only the **value** of a rotating cookie is allowed to differ.

"Rotating" is decided from the pinned Canvas source, not guessed:

* `_csrf_token` -- Rails' masked CSRF token. Canvas' `masked_token` xors
  the token with a fresh `SecureRandom.random_bytes(32)` one-time pad on
  every call, so the literal bytes differ on every response
  (`gems/canvas_breach_mitigation/lib/canvas_breach_mitigation/masking_secrets.rb`,
  `masked_token`).
* `log_session_id` -- the Rails session id
  (`gems/request_context/lib/request_context/session.rb`). The recording's
  session and the replay's session are different sessions.
* `_normandy_session` -- the session cookie itself
  (`config/initializers/session_store.rb`). It carries the session id.

A cookie whose *recorded* value was redacted to the wildcard by the
recorder is rotating as well: the recording holds no value to compare.

Order does not matter
---------------------
`Set-Cookie` is not an ordered header: every cookie in it is independent,
so a header that lists the same cookies in another order says the same
thing. The comparison therefore pairs the cookies by their identity --
`(name, domain, path)`, the key a browser stores them under -- and never by
position. That is also what makes a path-scoped rule work out: two cookies
with the same name but different `Path`s are two different cookies, and
the value that belongs to `/a` belongs to `/a` and not to `/b`.

Expiry semantics
----------------
`expires` names an absolute instant, which is the recording's clock, so
only its presence is compared. `max-age` names a lifetime, which is a
property of the response and is compared exactly.

Usage:
    python3 tools/parity/cookie_tool.py normalize rust/app-cases/http
    python3 tools/parity/cookie_tool.py check    rust/app-cases/http --url http://127.0.0.1:8099
    python3 tools/parity/cookie_tool.py restore  rust/app-cases/http
"""

from __future__ import annotations

import argparse
import re
import sys
import urllib.error
import urllib.request
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

WILDCARD = "[..]"
HEADER = "set-cookie"
# The side file the recorded value moves into while the replay runs.
SIDE_SUFFIX = ".cookie"

# The recorded header is one TOML string on one line.
RECORDED = re.compile(rf'^{HEADER} = "([^"]*)"$', re.M)
WILDCARDED = re.compile(rf'^{HEADER} = "{re.escape(WILDCARD)}"$', re.M)

# The cookies whose value rotates and therefore cannot be compared.
ROTATING = frozenset({"_csrf_token", "log_session_id", "_normandy_session"})

# The attributes that are flags: they are either there or they are not.
FLAGS = frozenset({"secure", "httponly"})

# A comma separates two cookies only when a `name=` follows it. The comma
# inside an `Expires=Wed, 09 Jun 2021 10:18:14 GMT` date is followed by a
# day and a month, never by a `name=`, so it is not a separator.
COOKIE_START = re.compile(r"^[^\s;,=]+=")

# A token: the characters RFC 6265 allows in a cookie name.
TOKEN = re.compile(r"^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$")


def case_files(case_dir: Path) -> list[Path]:
    """The recorded cases."""
    return sorted(case_dir.glob("*.toml"))


# ---------------------------------------------------------------------------
# The cookie model
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Cookie:
    """One cookie of a `set-cookie` header."""

    name: str
    value: str
    attributes: tuple[tuple[str, str | None], ...] = ()

    def attribute(self, name: str) -> str | None:
        """The value of one attribute, or None when it is not set."""
        for key, value in self.attributes:
            if key == name:
                return value if value is not None else ""
        return None

    def has(self, name: str) -> bool:
        """Whether the attribute is set at all."""
        return any(key == name for key, _ in self.attributes)

    @property
    def path(self) -> str:
        """The cookie's path. A cookie without one defaults to the root."""
        return self.attribute("path") or "/"

    @property
    def domain(self) -> str:
        """The cookie's domain, lowercased: a domain is case-insensitive."""
        return (self.attribute("domain") or "").lower()

    def identity(self) -> tuple[str, str, str]:
        """The key a browser stores the cookie under: name, domain, path."""
        return (self.name, self.domain, self.path)

    def attribute_key(self) -> tuple[tuple[str, str], ...]:
        """The attributes, reduced to what is a contract.

        * `expires` names an absolute instant -- the recording's clock -- so
          only its presence is a contract.
        * the flags are either set or not.
        * `domain` and `samesite` are compared case-insensitively.
        * everything else, `path` and `max-age` included, is compared
          exactly.
        """
        out: list[tuple[str, str]] = []
        for key, value in self.attributes:
            if key == "expires" or key in FLAGS:
                out.append((key, ""))
            elif key in ("domain", "samesite"):
                out.append((key, (value or "").lower()))
            else:
                out.append((key, value or ""))
        return tuple(sorted(out))

    def rotating(self) -> bool:
        """Whether the cookie's value is one no process reproduces."""
        return self.name in ROTATING or WILDCARD in self.value


def split_cookies(value: str) -> list[str]:
    """The header's value split into its cookies."""
    if not value.strip():
        return []
    parts: list[str] = []
    buf: list[str] = []
    index = 0
    length = len(value)
    while index < length:
        char = value[index]
        if char == ",":
            rest = value[index + 1:].lstrip()
            if COOKIE_START.match(rest):
                parts.append("".join(buf).strip())
                buf = []
                index += 1
                continue
        buf.append(char)
        index += 1
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return [part for part in parts if part]


def parse_cookie(text: str) -> Cookie | None:
    """One cookie string: `name=value; attr; attr=value`."""
    segments = [segment.strip() for segment in text.split(";")]
    head = segments[0] if segments else ""
    if "=" not in head:
        return None
    name, _, value = head.partition("=")
    name = name.strip()
    if not name or not TOKEN.match(name):
        return None
    attributes: list[tuple[str, str | None]] = []
    for segment in segments[1:]:
        if not segment:
            continue
        key, sep, attr_value = segment.partition("=")
        key = key.strip().lower()
        if not key:
            continue
        attributes.append((key, attr_value.strip() if sep else None))
    return Cookie(name=name, value=value.strip(), attributes=tuple(attributes))


def parse_set_cookie(value: str) -> list[Cookie]:
    """The header's value as the list of cookies it sets."""
    cookies = []
    for text in split_cookies(value):
        cookie = parse_cookie(text)
        if cookie is not None:
            cookies.append(cookie)
    return cookies


def matches_path(cookie: Cookie, request_path: str) -> bool:
    """Whether a path-scoped rule would send this cookie to that path.

    RFC 6265: the cookie's path is a prefix of the request's path, and the
    character after the prefix is `/` or the path ends there.
    """
    path = request_path or "/"
    cookie_path = cookie.path
    if path == cookie_path:
        return True
    if not path.startswith(cookie_path):
        return False
    if cookie_path.endswith("/"):
        return True
    return path[len(cookie_path)] == "/"


# ---------------------------------------------------------------------------
# The comparison
# ---------------------------------------------------------------------------


def _group(cookies: list[Cookie]) -> dict[tuple[str, str, str], list[Cookie]]:
    """The cookies grouped by the key a browser stores them under."""
    out: dict[tuple[str, str, str], list[Cookie]] = {}
    for cookie in cookies:
        out.setdefault(cookie.identity(), []).append(cookie)
    return out


def compare_cookies(recorded: str, actual: str) -> list[str]:
    """The differences between the recorded and the actual cookie set.

    The comparison is by meaning: the cookie set, the names, the
    multiplicity and the stable attributes are a contract, and only the
    value of a rotating cookie may differ. The order the cookies are
    listed in is not a contract and never makes a difference.
    """
    want = parse_set_cookie(recorded)
    have = parse_set_cookie(actual)
    differences: list[str] = []

    want_by_id = _group(want)
    have_by_id = _group(have)

    for identity in sorted(set(want_by_id) | set(have_by_id)):
        name, domain, path = identity
        where = f"{name} (domain={domain or '-'}, path={path})"
        mine = want_by_id.get(identity, [])
        yours = have_by_id.get(identity, [])
        if mine and not yours:
            differences.append(f"missing cookie {where}")
            continue
        if yours and not mine:
            differences.append(f"extra cookie {where}")
            continue
        want_attrs = sorted(cookie.attribute_key() for cookie in mine)
        have_attrs = sorted(cookie.attribute_key() for cookie in yours)
        if want_attrs != have_attrs:
            differences.append(
                f"cookie {where} attributes {want_attrs} recorded, {have_attrs} actual"
            )
        want_values = sorted(cookie.value for cookie in mine)
        have_values = sorted(cookie.value for cookie in yours)
        if len(want_values) == len(have_values) and want_values != have_values:
            # Only a cookie whose value no process reproduces may differ.
            # The recorded side decides: the recorder redacted a value it
            # could not hold, and a rotating cookie's value is a fresh
            # random sample on every response.
            rotating = any(cookie.rotating() for cookie in mine)
            if not rotating:
                differences.append(
                    f"cookie {where} value {want_values[0]!r} recorded, "
                    f"{have_values[0]!r} actual"
                )

    # The multiplicity: the same name twice is not the same name once. A
    # name that is on one side only is already reported as a missing or an
    # extra cookie, so it is not counted twice here.
    want_names = Counter(cookie.name for cookie in want)
    have_names = Counter(cookie.name for cookie in have)
    for name in sorted(set(want_names) | set(have_names)):
        if not want_names[name] or not have_names[name]:
            continue
        if want_names[name] != have_names[name]:
            differences.append(
                f"cookie {name} appears {want_names[name]} time(s) recorded, "
                f"{have_names[name]} time(s) actual"
            )

    return differences


# ---------------------------------------------------------------------------
# The mechanism: move the recorded value out, put it back
# ---------------------------------------------------------------------------


def normalise(case_dir: Path) -> int:
    """Move the recorded cookie out of the compared headers.

    The recorded value is kept in a side file next to the case, so
    `restore` can put it back; the header the replay compares is left as
    the whole-value wildcard.

    The replay's differ compares headers as strings, so the fine-grained
    comparison cannot live there: it needs both sides, and only the live
    response has the other one. `check` is that comparison.
    """
    changed = 0
    for toml in case_files(case_dir):
        text = toml.read_text(encoding="utf-8")
        match = RECORDED.search(text)
        if not match:
            continue
        recorded = match.group(1)
        if recorded == WILDCARD:
            # Already a wildcard: the recorder wildcarded it itself, so the
            # recording holds no cookie contract for this case.
            continue
        side = toml.with_suffix(SIDE_SUFFIX)
        if not side.exists():
            side.write_text(recorded + "\n", encoding="utf-8")
        text = text[: match.start()] + f'{HEADER} = "{WILDCARD}"' + text[match.end():]
        toml.write_text(text, encoding="utf-8")
        changed += 1
    return changed


def restore(case_dir: Path) -> int:
    """Put the recorded cookie back."""
    changed = 0
    for toml in case_files(case_dir):
        side = toml.with_suffix(SIDE_SUFFIX)
        if not side.is_file():
            continue
        recorded = side.read_text(encoding="utf-8").strip()
        text = toml.read_text(encoding="utf-8")
        match = WILDCARDED.search(text)
        if not match:
            continue
        text = text[: match.start()] + f'{HEADER} = "{recorded}"' + text[match.end():]
        toml.write_text(text, encoding="utf-8")
        side.unlink()
        changed += 1
    return changed


# ---------------------------------------------------------------------------
# The check: the recorded cookie contract against the live port
# ---------------------------------------------------------------------------


def read_cases(case_dir: Path) -> list[dict]:
    """The recorded cases and the cookie contract each one holds."""
    cases = []
    for toml in case_files(case_dir):
        text = toml.read_text(encoding="utf-8")
        method = re.search(r'^method = "([^"]*)"$', text, re.M)
        path = re.search(r'^path = "([^"]*)"$', text, re.M)
        header = re.search(r'^Authorization = "([^"]*)"$', text, re.M)
        side = toml.with_suffix(SIDE_SUFFIX)
        recorded = side.read_text(encoding="utf-8").strip() if side.is_file() else ""
        if not (method and path):
            continue
        cases.append({
            "name": toml.stem,
            "method": method.group(1),
            "path": method and path.group(1),
            "authorization": header.group(1) if header else None,
            "cookie": recorded,
        })
    return cases


def actual_cookies(headers) -> str:
    """The live response's cookies as one header value.

    A server may send the cookies as several `Set-Cookie` headers; the
    recording stores them as one value, so they are joined the same way.
    """
    values = headers.get_all(HEADER) if headers else None
    if not values:
        return ""
    return ", ".join(value.strip() for value in values)


def check(case_dir: Path, base_url: str, timeout: float, show: int = 20) -> int:
    """Compare the recorded cookie contract with the live port's cookies.

    The cases whose recording holds no cookie contract -- the recorder
    wildcarded the whole header -- cannot be compared and are counted
    separately, so the coverage gap is visible rather than silent.
    """
    cases = read_cases(case_dir)
    compared = 0
    without_contract = 0
    failures: list[tuple[str, list[str]]] = []
    for case in cases:
        recorded = case["cookie"]
        if not recorded or recorded == WILDCARD:
            without_contract += 1
            continue
        if not case["authorization"]:
            continue
        compared += 1
        request = urllib.request.Request(
            base_url.rstrip("/") + case["path"],
            method=case["method"],
            headers={"Authorization": case["authorization"]},
        )
        try:
            with urllib.request.urlopen(request, timeout=timeout) as response:
                headers = response.headers
        except urllib.error.HTTPError as error:
            headers = error.headers
        except Exception as error:  # noqa: BLE001 - the reason is reported
            failures.append((case["name"], [f"request failed: {error}"]))
            continue
        differences = compare_cookies(recorded, actual_cookies(headers))
        if differences:
            failures.append((case["name"], differences))

    print(
        f"compared {compared} case(s) with a recorded cookie contract; "
        f"{len(failures)} differ"
    )
    print(
        f"  {without_contract} case(s) hold no recorded cookie contract "
        "(the recorder wildcarded the whole header)"
    )
    for name, differences in failures[:show]:
        print(f"  {name}:")
        for difference in differences:
            print(f"    {difference}")
    if len(failures) > show:
        print(f"  ... and {len(failures) - show} more case(s)")
    return 1 if failures else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Normalize the recorded set-cookie header.")
    parser.add_argument("action", choices=["normalize", "restore", "check"])
    parser.add_argument("case_dir", type=Path)
    parser.add_argument("--url", default="http://127.0.0.1:8099")
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--show", type=int, default=20)
    args = parser.parse_args(argv)
    if not args.case_dir.is_dir():
        print(f"cookie_tool: no corpus at {args.case_dir}", file=sys.stderr)
        return 2
    if args.action == "normalize":
        changed = normalise(args.case_dir)
    elif args.action == "restore":
        changed = restore(args.case_dir)
    else:
        return check(args.case_dir, args.url, args.timeout, args.show)
    print(f"cookie_tool: {args.action}d {changed} case(s) in {args.case_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
