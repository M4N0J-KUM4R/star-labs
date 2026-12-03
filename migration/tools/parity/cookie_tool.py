#!/usr/bin/env python3
"""Handle Canvas' `set-cookie` header, whose content cannot be compared byte-for-byte.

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

The fix
-------
The same treatment the `x-canvas-meta` header already gets
(`tools/parity/meta_tool.py`): the recorded value moves out of the compared
headers into a side file and the header is left as the whole-value
wildcard `[..]`, which the differ does honour. The recorded corpus on disk
keeps Canvas' answer; only the copy the replay reads is wildcarded, and
`restore` puts it back.

    python3 tools/parity/cookie_tool.py normalize rust/app-cases/http
    python3 tools/parity/cookie_tool.py restore  rust/app-cases/http
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

WILDCARD = "[..]"
HEADER = "set-cookie"
# The side file the recorded value moves into while the replay runs.
SIDE_SUFFIX = ".cookie"

# The recorded header is one TOML string on one line.
RECORDED = re.compile(rf'^{HEADER} = "([^"]*)"$', re.M)
WILDCARDED = re.compile(rf'^{HEADER} = "{re.escape(WILDCARD)}"$', re.M)


def case_files(case_dir: Path) -> list[Path]:
    """The recorded cases."""
    return sorted(case_dir.glob("*.toml"))


def normalise(case_dir: Path) -> int:
    """Move the recorded cookie out of the compared headers.

    The recorded value is kept in a side file next to the case, so
    `restore` can put it back; the header the replay compares is left as
    the whole-value wildcard.
    """
    changed = 0
    for toml in case_files(case_dir):
        text = toml.read_text(encoding="utf-8")
        match = RECORDED.search(text)
        if not match:
            continue
        recorded = match.group(1)
        if recorded == WILDCARD:
            # Already a wildcard: the recorder wildcarded it itself.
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


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Normalize the recorded set-cookie header.")
    parser.add_argument("action", choices=["normalize", "restore"])
    parser.add_argument("case_dir", type=Path)
    args = parser.parse_args(argv)
    if not args.case_dir.is_dir():
        print(f"cookie_tool: no corpus at {args.case_dir}", file=sys.stderr)
        return 2
    if args.action == "normalize":
        changed = normalise(args.case_dir)
    else:
        changed = restore(args.case_dir)
    print(f"cookie_tool: {args.action}d {changed} case(s) in {args.case_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
