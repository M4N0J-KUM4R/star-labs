#!/usr/bin/env python3
"""Read the port's own route and GraphQL surface out of the Rust tree.

The port's routes are Rust source, not a data file: `star-http`'s `main()`
composes an axum `Router` from the domain crates' `router()` functions, and
every registration is a `.route("/path", get(h).post(h))` call in some
`crates/*/src/**.rs`. This module recovers, for every registration:

    verb, the path as the PORT SERVES it, the path as it is REGISTERED,
    the crate, the file and the line, and the mount it answers under.

Two things make that harder than a regex over `.route(`:

1.  **Reachability.** A `.rs` file that no `mod` declaration names is not
    compiled, so its registrations are not routes. The mod tree is walked
    from each crate's `lib.rs`/`main.rs`.

2.  **Mount.** A registration's served path depends on WHERE the router that
    holds it is mounted. `star-http/src/main.rs` nests the API router under
    `/api/v1`, nests GraphQL under `/api/graphql`, and merges the LTI,
    login, SIS and upload families at the top level. The API nest's argument
    is a local binding (`api_router.layer(...)`), not a direct call, so the
    binding has to be followed to the router it was built from.

    The mount is resolved by walking the composition from `main()`:

        .nest(PREFIX, ARG)   -> ARG's router answers under PREFIX
        .merge(ARG)          -> ARG's router answers under the same prefix
        .fallback_service(A) -> ARG's router answers under the same prefix

    `ARG` is either a call (`star_files::root_routes()`) or a local binding
    (`api_router`), in which case the binding's initialiser is followed.

The GraphQL surface is read the same way: the `impl Query {` and
`impl Mutation {` blocks give the root fields, and the async-graphql derives
give the type names. The names are converted to the GraphQL spelling the
schema uses (`async fn root_outcome_group` -> `rootOutcomeGroup`), because
the SDL is what Canvas and the port are compared on.

Every function here reports where it got its answer, and every answer carries
the file and line it came from, so the reconciliation can cite it.
"""

from __future__ import annotations

import collections
import re
from pathlib import Path

# ---------------------------------------------------------------------------
# Rust lexical helpers (offset preserving)
# ---------------------------------------------------------------------------

RUST_CHAR_RE = re.compile(r"'(?:\\u\{[0-9a-fA-F]+\}|\\.|[^\\'])'")


def strip_comments(text: str) -> str:
    """Blank out `//` and `/* */` comments, preserving every offset.

    A comment is not code: a note that mentions `.route(` must not be read as
    a registration. Strings (including byte and raw strings) and char
    literals are stepped over, never blanked; a lifetime ('a) is not a char
    literal.
    """
    out = list(text)
    n = len(text)

    def blank(start: int, stop: int) -> None:
        for k in range(start, stop):
            if out[k] != "\n":
                out[k] = " "

    i = 0
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if ch == "/" and nxt == "/":
            j = i
            while j < n and text[j] != "\n":
                j += 1
            blank(i, j)
            i = j
            continue
        if ch == "/" and nxt == "*":
            depth = 0
            j = i
            while j < n:
                if text.startswith("/*", j):
                    depth += 1
                    j += 2
                elif text.startswith("*/", j):
                    depth -= 1
                    j += 2
                    if depth == 0:
                        break
                else:
                    j += 1
            blank(i, j)
            i = j
            continue
        # string-literal prefixes: b"...", r"...", r#"..."#, br"...", rb"..."
        k = i
        if (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")) \
                and k + 1 < n and text[k] == "b" and text[k + 1] in "r\"":
            k += 1
        if text[k] == "r":
            k += 1
            hashes = 0
            while k < n and text[k] == "#":
                hashes += 1
                k += 1
            if k < n and text[k] == '"':
                term = '"' + "#" * hashes
                j = text.find(term, k + 1)
                i = n if j < 0 else j + len(term)
                continue
            i = k
            continue
        if text[k] == '"':
            j = k + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] == '"':
                    j += 1
                    break
                j += 1
            i = j
            continue
        if RUST_CHAR_RE.match(text, i):
            i = RUST_CHAR_RE.match(text, i).end()
            continue
        i += 1
    return "".join(out)


CFG_TEST_RE = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]")
TEST_ATTR_RE = re.compile(r"#\[\s*(?:tokio::)?(?:test|sqlx::test)\b")
MOD_DECL_RE = re.compile(
    r"^\s*(?:#\[\s*path\s*=\s*\"([^\"]+)\"\s*\]\s*)?"
    r"(?:pub(?:\([^)]*\))?\s+)?(?:self\s+)?mod\s+([a-z_][a-z0-9_]*)\s*;")


def strip_tests(text: str) -> str:
    """Drop `#[cfg(test)]` items and `#[test]` bodies.

    Test scaffolding registers nothing at runtime, and a test that builds a
    sub-router would otherwise appear as a phantom duplicate of the product
    route it exercises.
    """
    for _ in range(500):
        match = CFG_TEST_RE.search(text)
        if not match:
            break
        brace = text.find("{", match.end())
        semicolon = text.find(";", match.end())
        if semicolon >= 0 and (brace < 0 or semicolon < brace):
            text = text[:match.start()] + text[semicolon + 1:]
            continue
        if brace < 0:
            break
        text = text[:match.start()] + text[_skip_balanced(text, brace, "{", "}"):]
    for _ in range(500):
        match = TEST_ATTR_RE.search(text)
        if not match:
            break
        brace = text.find("{", match.end())
        if brace < 0:
            break
        text = text[:match.start()] + text[_skip_balanced(text, brace, "{", "}"):]
    return text


def _skip_balanced(text: str, open_index: int, opener: str = "(",
                   closer: str = ")") -> int:
    """Index just past the closer that balances the opener at open_index."""
    depth = 0
    i = open_index
    in_string = False
    escaped = False
    while i < len(text):
        ch = text[i]
        if in_string:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_string = False
        elif ch == '"':
            in_string = True
        elif ch == opener:
            depth += 1
        elif ch == closer:
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return len(text)


def _extract_route_calls(text: str):
    """Yield (argument text, start offset) of every `.route(...)` call."""
    pos = 0
    while True:
        start = text.find(".route(", pos)
        if start < 0:
            break
        i = start + len(".route(")
        depth = 1
        in_string = False
        escaped = False
        while i < len(text) and depth:
            ch = text[i]
            if in_string:
                if escaped:
                    escaped = False
                elif ch == "\\":
                    escaped = True
                elif ch == '"':
                    in_string = False
            elif ch == '"':
                in_string = True
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
            i += 1
        yield text[start + len(".route("):i - 1], start
        pos = i


# ---------------------------------------------------------------------------
# Verb chains
# ---------------------------------------------------------------------------

METHOD_HEADS = {
    "get": "GET", "post": "POST", "put": "PUT", "delete": "DELETE",
    "patch": "PATCH", "head": "HEAD", "options": "OPTIONS", "any": "ANY",
}

# The chain head may be qualified: `axum::routing::delete(h)` registers
# DELETE. The LAST path segment is the method.
METHOD_CHAIN_RE = re.compile(
    r"\s*((?:[A-Za-z_][A-Za-z0-9_]*::)*[A-Za-z_][A-Za-z0-9_]*)\s*\(")


def star_verbs(tail: str):
    """HTTP verbs of one `.route(path, <tail>)` argument list.

    axum chains method combinators, so only the chain head and its
    dot-prefixed continuations are verbs: `.delete(delete(h))` registers
    DELETE once, and the inner `delete(h)` is the handler's own name.
    """
    verbs = []
    tail = tail.lstrip()
    if tail.startswith(","):
        tail = tail[1:]
    i = 0
    while i < len(tail):
        match = METHOD_CHAIN_RE.match(tail, i)
        if not match:
            break
        name = match.group(1).split("::")[-1]
        if name not in METHOD_HEADS:
            break
        verbs.append(METHOD_HEADS[name])
        i = _skip_balanced(tail, match.end() - 1)
        while i < len(tail) and tail[i] in " \t\r\n":
            i += 1
        if i < len(tail) and tail[i] == ".":
            i += 1
            continue
        break
    return verbs


STR_RE = re.compile(r'"((?:[^"\\]|\\.)*)"')


# ---------------------------------------------------------------------------
# Rust function ranges and the composition walk
# ---------------------------------------------------------------------------

RUST_BODY_FN_RE = re.compile(
    r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^<>()]*>)?\s*\(")
COMPOSITION_HEAD_RE = re.compile(r"\.(merge|nest|fallback_service)\s*\(")
NEST_PREFIX_RE = re.compile(r'^\s*"([^"]*)"')
CALL_PATH_RE = re.compile(
    r"([A-Za-z_][A-Za-z0-9_]*(?:\s*(?:::|\.)\s*[A-Za-z_][A-Za-z0-9_]*)*)\s*\(")
LET_BINDING_RE = re.compile(
    r"\blet\s+(?:mut\s+)?([a-z_][A-Za-z0-9_]*)\s*(?::[^=;]*)?=\s*")
ROOT_CALL_RE = re.compile(
    r"^\s*((?:crate::|self::)?[A-Za-z_][A-Za-z0-9_]*"
    r"(?:::[A-Za-z_][A-Za-z0-9_]*)*)\s*\(")


def _rust_fn_ranges(text: str):
    """(name, body_start, body_end) for every `fn` with a body in text."""
    ranges = []
    for match in RUST_BODY_FN_RE.finditer(text):
        args_close = _skip_balanced(text, match.end() - 1)
        j = args_close
        depth = 0
        while j < len(text):
            ch = text[j]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
            elif depth == 0 and ch == "{":
                break
            elif depth == 0 and ch == ";":
                break
            j += 1
        if j >= len(text) or text[j] == ";":
            continue
        ranges.append((match.group(1), j, _skip_balanced(text, j, "{", "}")))
    return ranges


def _enclosing_fn(ranges, offset):
    """Innermost function body containing offset, or None."""
    best = None
    for name, start, end in ranges:
        if start <= offset < end:
            if best is None or (end - start) < (best[2] - best[1]):
                best = (name, start, end)
    return best[0] if best else None


def _split_top_level_args(text: str):
    """Split a call-argument list on depth-0 commas (string-aware)."""
    parts = []
    depth = 0
    quote = None
    escaped = False
    current = []
    for ch in text:
        if quote:
            current.append(ch)
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == quote:
                quote = None
            continue
        if ch in "\"'":
            quote = ch
            current.append(ch)
            continue
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        if ch == "," and depth == 0:
            parts.append("".join(current))
            current = []
            continue
        current.append(ch)
    parts.append("".join(current))
    return parts


def _root_call(text: str):
    """The leading call path of an expression, or None.

    `build_api_router(inner_origin.clone())` -> `build_api_router`
    `star_files::root_routes()`            -> `star_files::root_routes`
    `api_router.layer(middleware)`         -> `api_router`
    """
    match = ROOT_CALL_RE.match(text)
    if match:
        return match.group(1)
    ident = re.match(r"^\s*([A-Za-z_][A-Za-z0-9_]*)\b", text)
    if ident:
        return ident.group(1)
    return None


class PortSurface:
    """The port's routes and GraphQL surface, read from the Rust tree."""

    def __init__(self, migration_root: Path):
        self.migration = migration_root
        self.crates = migration_root / "crates"
        self.errors: list[str] = []
        self._files: dict[str, tuple[str, list]] = {}
        self._definitions: dict[tuple[str, str], list[tuple[str, int, int]]] = \
            collections.defaultdict(list)
        self._crate_of_file: dict[str, str] = {}
        self._load()
        self._prefixes = self._resolve_mounts()

    # -- loading ----------------------------------------------------------
    def _load(self) -> None:
        for path in sorted(self.crates.glob("*/src/**/*.rs")):
            crate = path.relative_to(self.crates).parts[0]
            raw = path.read_text(encoding="utf-8", errors="replace")
            text = strip_tests(strip_comments(raw))
            ranges = _rust_fn_ranges(text)
            key = str(path)
            self._files[key] = (text, ranges)
            self._crate_of_file[key] = crate
            for name, start, end in ranges:
                self._definitions[(crate, name)].append((key, start, end))

    def reachable_files(self) -> set[str]:
        """`.rs` files under `crates/*/src/` that a crate's `mod` tree pulls in.

        A file no `mod` declaration names is not compiled, so its routes are
        not registrations.
        """
        reachable = set()
        stack = []
        for crate_dir in sorted(self.crates.iterdir()):
            if not crate_dir.is_dir():
                continue
            src = crate_dir / "src"
            if not src.is_dir():
                continue
            for entry in ("lib.rs", "main.rs"):
                path = src / entry
                if path.is_file():
                    stack.append((path, src, entry))
        seen = set()
        while stack:
            path, crate_src, name = stack.pop()
            key = str(path.resolve())
            if key in seen or not path.is_file():
                continue
            seen.add(key)
            reachable.add(key)
            text = strip_tests(path.read_text(encoding="utf-8", errors="replace"))
            for line in text.splitlines():
                match = MOD_DECL_RE.match(line)
                if not match:
                    continue
                explicit, ident = match.group(1), match.group(2)
                if explicit:
                    stack.append((path.parent / explicit, crate_src, name))
                    continue
                if name in ("lib.rs", "main.rs"):
                    bases = [crate_src]
                else:
                    stem_dir = path.parent / path.stem
                    bases = [stem_dir, path.parent] if stem_dir.is_dir() \
                        else [path.parent]
                for base in bases:
                    for cand in (base / f"{ident}.rs", base / ident / "mod.rs"):
                        if cand.is_file():
                            stack.append((cand, crate_src, name))
        return reachable

    # -- mount resolution -------------------------------------------------
    def _resolve(self, chain: str, caller_file: str):
        """Call path text -> (file, fn) definition site, or None."""
        segments = [s for s in chain.split("::") if s]
        if not segments:
            return None
        fn_name = segments[-1]
        caller_crate = self._crate_of_file.get(caller_file)
        if len(segments) == 1:
            crate, modules = caller_crate, []
        elif segments[0] in ("crate", "self"):
            crate = caller_crate
            modules = segments[2:-1]
        elif segments[0].startswith("star_"):
            crate = segments[0].replace("_", "-")
            modules = segments[1:-1]
        else:
            crate = caller_crate
            modules = segments[:-1]
        candidates = self._definitions.get((crate, fn_name), [])
        if not candidates:
            return None
        if len(candidates) == 1:
            return (candidates[0][0], fn_name)
        hit = []
        if modules:
            want = "/".join(["src"] + modules)
            hit = [f for f, _, _ in candidates
                   if f.endswith(want + ".rs") or f.endswith(want + "/mod.rs")]
        if not hit and caller_file in [f for f, _, _ in candidates]:
            hit = [caller_file]
        if not hit and not modules:
            hit = [f for f, _, _ in candidates
                   if Path(f).name in ("lib.rs", "main.rs")]
        if len(hit) == 1:
            return (hit[0], fn_name)
        self.errors.append(
            "mount detection: call %s is ambiguous in crate %s (%d definitions)"
            % (chain, crate, len(candidates)))
        return None

    def _local_bindings(self, body: str) -> dict[str, str]:
        """`let NAME = EXPR;` inside one function body -> NAME -> EXPR."""
        out = {}
        for match in LET_BINDING_RE.finditer(body):
            name = match.group(1)
            expr = body[match.end():]
            end = expr.find(";")
            if end < 0:
                continue
            out.setdefault(name, expr[:end])
        return out

    def _resolve_mounts(self) -> dict[tuple[str, str], str]:
        """(file, fn) -> the URL prefix the router's registrations serve under.

        The composition root is `star-http/src/main.rs::main`. Every
        `.nest(PREFIX, ARG)`, `.merge(ARG)` and `.fallback_service(ARG)` in a
        reachable router is followed; `ARG` may be a local binding, and the
        binding's initialiser is followed in turn.
        """
        main_file = self.crates / "star-http" / "src" / "main.rs"
        if not main_file.is_file():
            self.errors.append(
                "mount detection: star-http main.rs not found under %s"
                % self.crates)
            return {}
        key_main = str(main_file)
        if key_main not in self._files:
            self.errors.append("mount detection: no functions found in %s"
                               % key_main)
            return {}
        prefixes: dict[tuple[str, str], str] = {}
        queue = [(key_main, "main", "")]
        seen = set()
        while queue:
            file, fn, prefix = queue.pop(0)
            node = (file, fn)
            if node in seen:
                continue
            seen.add(node)
            prefixes[node] = prefix
            entry = self._files.get(file)
            if entry is None:
                continue
            text, ranges = entry
            body = next(((s, e) for n, s, e in ranges if n == fn), None)
            if body is None:
                continue
            scope = text[body[0]:body[1]]
            bindings = self._local_bindings(scope)
            for match in COMPOSITION_HEAD_RE.finditer(scope):
                open_index = scope.index("(", match.start())
                args_end = _skip_balanced(scope, open_index)
                args = scope[open_index + 1:args_end - 1]
                kind = match.group(1)
                child_prefix = prefix
                if kind == "nest":
                    parts = _split_top_level_args(args)
                    if not parts:
                        continue
                    pm = NEST_PREFIX_RE.match(parts[0])
                    if not pm:
                        continue
                    child_prefix = (prefix + pm.group(1)).rstrip("/")
                    arg_text = parts[1] if len(parts) > 1 else ""
                else:
                    arg_text = args
                chain = _root_call(arg_text)
                if chain is None:
                    continue
                if chain in bindings:
                    chain = _root_call(bindings[chain]) or chain
                child = self._resolve(chain, file)
                if child is None:
                    continue
                queue.append((child[0], child[1], child_prefix))
        return prefixes

    # -- routes -----------------------------------------------------------
    def routes(self) -> list[dict]:
        """Every registration the port makes, with the path it SERVES."""
        reachable = self.reachable_files()
        out = []
        for path in sorted(self.crates.glob("*/src/**/*.rs")):
            if str(path.resolve()) not in reachable:
                continue
            crate = path.relative_to(self.crates).parts[0]
            raw = path.read_text(encoding="utf-8", errors="replace")
            code = strip_comments(raw)
            text = strip_tests(code)
            entry = self._files.get(str(path))
            fn_ranges = entry[1] if entry else []
            for args, offset in _extract_route_calls(text):
                fn = _enclosing_fn(fn_ranges, offset)
                prefix = self._prefixes.get((str(path), fn)) if fn else None
                if prefix is None:
                    self.errors.append(
                        "mount detection: %s::%s registers a route but the "
                        "composition in star-http never reaches it (line %d)"
                        % (path.relative_to(self.migration), fn,
                           code[:offset].count("\n") + 1))
                    prefix = ""
                sm = STR_RE.search(args)
                if not sm:
                    self.errors.append(
                        "port route with a non-literal path at %s:%d"
                        % (path.relative_to(self.migration),
                           code[:offset].count("\n") + 1))
                    continue
                registered = sm.group(1)
                verbs = star_verbs(args[sm.end():])
                if not verbs:
                    self.errors.append(
                        "port route with no readable verb at %s:%d"
                        % (path.relative_to(self.migration),
                           code[:offset].count("\n") + 1))
                    continue
                served = (prefix + registered) or "/"
                if served != "/" and served.endswith("/"):
                    served = served[:-1]
                line = code[:offset].count("\n") + 1
                for verb in verbs:
                    out.append({
                        "verb": verb,
                        "served_path": served,
                        "registered_path": registered,
                        "prefix": prefix,
                        "crate": crate,
                        "file": str(path.relative_to(self.migration)),
                        "line": line,
                        "router_fn": fn,
                    })
        out.sort(key=lambda r: (r["served_path"], r["verb"], r["file"], r["line"]))
        return out

    # -- GraphQL ----------------------------------------------------------
    def graphql(self) -> dict:
        """The port's GraphQL root fields and type names.

        The root fields come from the `impl Query {` / `impl Mutation {`
        blocks; the type names from the async-graphql derives. Both are
        reported with the file and line they were read from.
        """
        crate = self.crates / "star-graphql" / "src"
        queries: list[dict] = []
        mutations: list[dict] = []
        types: list[dict] = []
        if not crate.is_dir():
            self.errors.append("star-graphql/src not found under %s" % self.crates)
            return {"queries": queries, "mutations": mutations, "types": types}
        derive_re = re.compile(
            r"^\s*#\[\s*derive\(([^)]*)\)\s*\]")
        struct_re = re.compile(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z0-9_]+)")
        enum_re = re.compile(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?enum\s+([A-Za-z0-9_]+)")
        fn_re = re.compile(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([a-z_][a-z0-9_]*)")
        for path in sorted(crate.glob("*.rs")):
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
            in_query = False
            in_mutation = False
            depth = 0
            for idx, line in enumerate(lines, start=1):
                stripped = line.strip()
                if not in_query and not in_mutation:
                    if re.match(r"^(?:pub\s+)?impl Query\s*\{", stripped):
                        in_query = True
                        depth = 1
                        continue
                    if re.match(r"^(?:pub\s+)?impl Mutation\s*\{", stripped):
                        in_mutation = True
                        depth = 1
                        continue
                else:
                    if stripped.startswith("}"):
                        depth -= 1
                        if depth <= 0:
                            in_query = in_mutation = False
                        continue
                    match = fn_re.match(line)
                    if match:
                        entry = {
                            "name": camel(match.group(1)),
                            "rust_name": match.group(1),
                            "file": str(path.relative_to(self.migration)),
                            "line": idx,
                        }
                        if in_query:
                            queries.append(entry)
                        else:
                            mutations.append(entry)
                    continue
                # type declarations
                dm = derive_re.match(line)
                if dm and any(d.strip() in (
                        "SimpleObject", "Interface", "Union", "InputObject",
                        "Enum", "ComplexObject", "MergedObject")
                        for d in dm.group(1).split(",")):
                    continue
                for pattern in (struct_re, enum_re):
                    sm = pattern.match(line)
                    if sm:
                        types.append({
                            "name": sm.group(1),
                            "file": str(path.relative_to(self.migration)),
                            "line": idx,
                        })
                        break
        queries.sort(key=lambda q: q["name"])
        mutations.sort(key=lambda m: m["name"])
        types.sort(key=lambda t: t["name"])
        return {"queries": queries, "mutations": mutations, "types": types}


def camel(name: str) -> str:
    """snake_case Rust fn name -> camelCase GraphQL field name."""
    parts = name.split("_")
    return parts[0] + "".join(p[:1].upper() + p[1:] for p in parts[1:])
