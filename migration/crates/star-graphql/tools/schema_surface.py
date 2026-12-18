#!/usr/bin/env python3
"""Extract the port's GraphQL schema surface from the Rust sources.

This is a PLANNING aid, not a verdict. It answers "which of these Canvas
frontend operations does the port's schema even have the shape for", so a
lane can implement the gap before it spends a CI cycle on it. The verdict
still comes from the probe (`tests/manifest_verdict_probe.rs`), which runs the
operation against the mounted schema; nothing here is evidence of parity.

Usage:

    python3 tools/schema_surface.py            # write schema_surface.json
    python3 tools/schema_surface.py --check    # is the checked-in copy current?

The output is a JSON document:

    {
      "types": {
        "Course": {
          "kind": "object",
          "fields": {
            "sectionsConnection": {"args": ["first", "after"], "type": "CourseSectionConnection"}
          }
        }
      },
      "inputs":  {"PostAssignmentGradesInput": {"fields": ["assignmentId"]}},
      "enums":   {"EnrollmentState": {"values": ["active"]}}
    }

Field names are the GraphQL names (async-graphql camelCases the Rust names);
a `#[graphql(name = "...")]` attribute wins, as it does at runtime.
"""

import json
import re
import sys
from pathlib import Path

SRC = Path(__file__).resolve().parent.parent / "src"
OUT = Path(__file__).resolve().parent.parent / "tools" / "schema_surface.json"

# `#[derive(...)]` on the line(s) above an item.
DERIVE_RE = re.compile(r"#\[derive\((?P<args>[^)]*)\)\]", re.DOTALL)
# `#[graphql(name = "x")]` on the item or on a field.
GRAPHQL_NAME_RE = re.compile(r'#\[graphql\((?P<args>[^)]*)\)\]', re.DOTALL)
NAME_ARG_RE = re.compile(r'name\s*=\s*"(?P<n>[^"]+)"')
# `#[Object]` / `#[ComplexObject]` markers.
OBJECT_MARKER_RE = re.compile(r"#\[(?:Object|ComplexObject)\]")
# `impl <Type> {` after an `#[Object]` marker.
IMPL_RE = re.compile(r"^impl\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\{", re.MULTILINE)
# `pub struct Name {` / `pub enum Name {`.
STRUCT_RE = re.compile(r"^pub\s+struct\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)", re.MULTILINE)
ENUM_RE = re.compile(r"^pub\s+enum\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)", re.MULTILINE)
# A resolver: `async fn name(...)` or `fn name(...)`.
FN_RE = re.compile(
    r"^\s*(?:async\s+)?fn\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\((?P<args>[^)]*)\)"
    r"(?:\s*->\s*(?P<ret>[^{;]+))?",
    re.MULTILINE,
)
# A struct field: `pub name: Type,`
FIELD_RE = re.compile(r"^\s*pub(?:\s+\([^)]*\))?\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*:", re.MULTILINE)
# An enum variant: `Name,` / `Name { .. }` / `Name(Type),`
VARIANT_RE = re.compile(r"^\s{4}(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*(?:[({,])", re.MULTILINE)


def snake_to_camel(name: str) -> str:
    parts = name.split("_")
    return parts[0] + "".join(p[:1].upper() + p[1:] for p in parts[1:])


def strip_generics(text: str) -> str:
    """Remove `<...>` from a Rust type, keeping the outer name."""
    out = []
    depth = 0
    for ch in text:
        if ch == "<":
            depth += 1
            continue
        if ch == ">":
            depth = max(0, depth - 1)
            continue
        if depth == 0:
            out.append(ch)
    return "".join(out)


def rust_type_to_gql(rust: str) -> str:
    """The GraphQL type name a Rust return type maps to."""
    rust = strip_generics(rust).strip()
    rust = rust.rstrip(",")
    rust = re.sub(r"^Option\s*<", "", rust).rstrip(">").strip()
    rust = re.sub(r"^(?:Vec|Option|Result)\s*<", "", rust)
    base = re.split(r"[\s,>]", rust.strip())[0]
    base = base.split("::")[-1]
    # `Result<T, E>` — the Ok arm is the payload.
    if base == "Result":
        return "?"
    if base in ("Vec", "Option"):
        return "?"
    return base


def graphql_name(overrides: list[str], rust_name: str) -> str:
    for attrs in overrides:
        for m in NAME_ARG_RE.finditer(attrs):
            return m.group("n")
    return snake_to_camel(rust_name)


def find_block(text: str, open_brace: int) -> str:
    """The text between the braces that start at `open_brace`."""
    depth = 0
    for i in range(open_brace, len(text)):
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
            if depth == 0:
                return text[open_brace + 1 : i]
    return text[open_brace + 1 :]


def attr_above(text: str, pos: int) -> tuple[list[str], str]:
    """The derive/graphql attributes immediately above a position."""
    head = text[:pos]
    lines = head.splitlines()
    derives: list[str] = []
    graphql: list[str] = []
    for line in reversed(lines[-6:]):
        stripped = line.strip()
        if stripped.startswith("#[derive("):
            derives.append(stripped)
        elif stripped.startswith("#[graphql("):
            graphql.append(stripped)
        elif stripped.startswith("#["):
            continue
        elif stripped == "":
            continue
        else:
            break
    return derives, graphql


def parse_args(args: str) -> list[str]:
    """The GraphQL argument names of a resolver signature."""
    names = []
    depth = 0
    current = ""
    for ch in args:
        if ch in "<([{":
            depth += 1
        elif ch in ">)]}":
            depth -= 1
        if ch == "," and depth == 0:
            names.append(current)
            current = ""
        else:
            current += ch
    names.append(current)
    out = []
    for raw in names:
        piece = raw.strip()
        if not piece or piece.startswith("&") and "&self" in piece:
            continue
        if piece in ("&self", "self"):
            continue
        m = re.match(r"^(?P<n>[A-Za-z_][A-Za-z0-9_]*)\s*:", piece)
        if m:
            out.append(snake_to_camel(m.group("n")))
    return out


def parse() -> dict:
    types: dict[str, dict] = {}
    inputs: dict[str, list[str]] = {}
    enums: dict[str, list[str]] = {}
    unions: dict[str, list[str]] = {}
    interfaces: dict[str, list[str]] = {}

    for path in sorted(SRC.rglob("*.rs")):
        text = path.read_text(encoding="utf-8", errors="replace")

        # --- structs (SimpleObject) and enums -----------------------------
        for m in re.finditer(r"^pub\s+(struct|enum)\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)", text, re.MULTILINE):
            name = m.group("name")
            derives, gattrs = attr_above(text, m.start())
            dtext = " ".join(derives)
            kind = None
            if "InputObject" in dtext:
                kind = "input"
            elif "Union" in dtext:
                kind = "union"
            elif "Enum" in dtext:
                kind = "enum"
            elif "Interface" in dtext:
                kind = "interface"
            elif "SimpleObject" in dtext:
                kind = "object"
            if kind is None:
                continue
            open_brace = text.find("{", m.end())
            if open_brace < 0:
                continue
            body = find_block(text, open_brace)
            if kind == "input":
                fields = []
                for fm in FIELD_RE.finditer(body):
                    # The attribute above a field may rename it.
                    fpos = open_brace + 1 + fm.start()
                    _, fg = attr_above(text, fpos)
                    fields.append(graphql_name(fg, fm.group("name")))
                inputs[name] = sorted(set(fields))
            elif kind == "enum":
                values = []
                for vm in VARIANT_RE.finditer(body):
                    vpos = open_brace + 1 + vm.start()
                    _, vg = attr_above(text, vpos)
                    values.append(graphql_name(vg, vm.group("name")))
                enums[name] = sorted(set(values))
            elif kind == "union":
                members = []
                for vm in VARIANT_RE.finditer(body):
                    vpos = open_brace + 1 + vm.start()
                    _, vg = attr_above(text, vpos)
                    members.append(graphql_name(vg, vm.group("name")))
                unions[name] = sorted(set(members))
            elif kind == "interface":
                interfaces[name] = []
            else:
                types.setdefault(name, {"kind": "object", "fields": {}})
                types[name]["kind"] = "object"

        # --- `#[Object] impl Type { ... }` --------------------------------
        for m in OBJECT_MARKER_RE.finditer(text):
            # The impl block is the next `impl X {` after the marker.
            im = IMPL_RE.search(text, m.end())
            if not im:
                continue
            name = im.group("name")
            open_brace = text.find("{", im.end() - 1)
            if open_brace < 0:
                continue
            body = find_block(text, open_brace)
            entry = types.setdefault(name, {"kind": "object", "fields": {}})
            for fm in FN_RE.finditer(body):
                fname = fm.group("name")
                if fname.startswith("__") or fname in ("schema", "type_name"):
                    continue
                fpos = open_brace + 1 + fm.start()
                _, fg = attr_above(text, fpos)
                gname = graphql_name(fg, fname)
                entry["fields"].setdefault(
                    gname,
                    {
                        "args": parse_args(fm.group("args") or ""),
                        "type": rust_type_to_gql(fm.group("ret") or ""),
                    },
                )

    # An interface's fields are the fields of the objects that implement it.
    for path in sorted(SRC.rglob("*.rs")):
        text = path.read_text(encoding="utf-8", errors="replace")
        for m in re.finditer(
            r"^impl\s+(?P<iface>[A-Za-z_][A-Za-z0-9_]*)\s+for\s+(?P<obj>[A-Za-z_][A-Za-z0-9_]*)",
            text,
            re.MULTILINE,
        ):
            iface = m.group("iface")
            if iface not in interfaces:
                continue
            obj = types.get(m.group("obj"))
            if not obj:
                continue
            interfaces[iface] = sorted(set(interfaces[iface]) | set(obj["fields"].keys()))

    for entry in types.values():
        entry["fields"] = dict(sorted(entry["fields"].items()))

    # The root mutation container is called `RootMutations` in the sources but
    # it IS the schema's `Mutation` root, so the surface names it `Mutation`.
    if "RootMutations" in types:
        types["Mutation"] = types.pop("RootMutations")

    return {
        "types": dict(sorted(types.items())),
        "inputs": {k: sorted(v) for k, v in sorted(inputs.items())},
        "enums": {k: sorted(v) for k, v in sorted(enums.items())},
        "unions": {k: sorted(v) for k, v in sorted(unions.items())},
        "interfaces": {k: sorted(v) for k, v in sorted(interfaces.items())},
    }


def main() -> None:
    surface = parse()
    if len(sys.argv) > 1 and sys.argv[1] == "--check":
        if not OUT.exists():
            print(f"missing {OUT}")
            sys.exit(1)
        current = json.loads(OUT.read_text(encoding="utf-8"))
        if current != surface:
            print("schema_surface.json is stale; regenerate it")
            sys.exit(1)
        print("schema_surface.json is current")
        return
    OUT.write_text(json.dumps(surface, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(
        f"wrote {OUT}: {len(surface['types'])} types, "
        f"{len(surface['inputs'])} inputs, {len(surface['enums'])} enums"
    )


if __name__ == "__main__":
    main()
