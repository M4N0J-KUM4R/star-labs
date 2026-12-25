#!/usr/bin/env python3
"""A small GraphQL reader: one tokenizer, two grammars.

The document grammar and the type-system grammar share a tokenizer, because
both are GraphQL: `query Foo($id: ID!) { ... }` and `type Foo implements Bar {
id: ID! }` use the same names, numbers, strings, punctuation and comments.

The reader exists because the operation walker MUST understand the document
before it can check it. A regex walker cannot:

* it cannot tell a field name from a type name,
* it cannot see that `... on Course` narrows the selection set to `Course`
  instead of the parent type, and
* it cannot see that a selection set ends where its braces end.

The first two produced FALSE GAPS — the walker reported a missing field for
an operation the mounted schema answers. A false gap is worse than no gap:
it sends a lane to implement something that already works.

The parser is deliberately small. It understands the subset of GraphQL the
Canvas frontend sends and the subset async-graphql prints: operations with
variables, fields with aliases and arguments, directives, inline fragments,
fragment definitions and spreads, and the type system blocks of an SDL.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field

__all__ = [
    "Document",
    "Operation",
    "Field",
    "InlineFragment",
    "FragmentSpread",
    "FragmentDefinition",
    "Schema",
    "FieldDef",
    "parse_document",
    "parse_sdl",
]


# ---------------------------------------------------------------------------
# Tokenizer
# ---------------------------------------------------------------------------

PUNCT = set("{}()[]:!=@$&|")

NAME_RE = re.compile(r"[_A-Za-z][_0-9A-Za-z]*")
NUMBER_RE = re.compile(r"-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?")


@dataclass
class Token:
    kind: str  # name | number | string | punct | eof
    value: str
    pos: int

    def __repr__(self) -> str:  # pragma: no cover - debugging aid
        return f"Token({self.kind!r}, {self.value!r})"


class GraphQLSyntaxError(Exception):
    """The text is not GraphQL this reader understands."""


def tokenize(text: str) -> list[Token]:
    """Split GraphQL text into tokens, dropping comments and whitespace."""
    tokens: list[Token] = []
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch in " \t\r\n,﻿":
            i += 1
            continue
        if ch == "#":
            while i < n and text[i] != "\n":
                i += 1
            continue
        if text.startswith("...", i):
            tokens.append(Token("punct", "...", i))
            i += 3
            continue
        if ch == '"':
            if text.startswith('"""', i):
                end = text.find('"""', i + 3)
                if end < 0:
                    raise GraphQLSyntaxError("an unterminated block string")
                tokens.append(Token("string", text[i + 3 : end], i))
                i = end + 3
                continue
            out, i = _read_quoted(text, i)
            tokens.append(Token("string", out, i))
            continue
        if ch in PUNCT:
            tokens.append(Token("punct", ch, i))
            i += 1
            continue
        m = NAME_RE.match(text, i)
        if m:
            tokens.append(Token("name", m.group(0), i))
            i = m.end()
            continue
        m = NUMBER_RE.match(text, i)
        if m:
            tokens.append(Token("number", m.group(0), i))
            i = m.end()
            continue
        raise GraphQLSyntaxError(f"unexpected character {ch!r} at {i}")
    tokens.append(Token("eof", "", n))
    return tokens


def _read_quoted(text: str, i: int) -> tuple[str, int]:
    """Read a normal quoted string, returning its value and the new offset."""
    out = []
    j = i + 1
    n = len(text)
    while j < n:
        c = text[j]
        if c == "\\":
            if j + 1 >= n:
                raise GraphQLSyntaxError("an unterminated escape")
            out.append(text[j + 1])
            j += 2
            continue
        if c == '"':
            return "".join(out), j + 1
        out.append(c)
        j += 1
    raise GraphQLSyntaxError("an unterminated string")


# ---------------------------------------------------------------------------
# Executable documents
# ---------------------------------------------------------------------------


@dataclass
class Field:
    """One field selection."""

    alias: str | None
    name: str
    args: dict[str, str] = field(default_factory=dict)
    arg_types: dict[str, str] = field(default_factory=dict)
    directives: list[str] = field(default_factory=list)
    selections: list = field(default_factory=list)

    @property
    def response_key(self) -> str:
        return self.alias or self.name


@dataclass
class InlineFragment:
    """`... on Type { ... }` or `... { ... }`."""

    type_condition: str | None
    directives: list[str] = field(default_factory=list)
    selections: list = field(default_factory=list)


@dataclass
class FragmentSpread:
    """`...FragmentName`."""

    name: str
    directives: list[str] = field(default_factory=list)


@dataclass
class VariableDefinition:
    name: str
    type_text: str


@dataclass
class Operation:
    kind: str  # query | mutation | subscription
    name: str | None
    variables: list[VariableDefinition] = field(default_factory=list)
    selections: list = field(default_factory=list)


@dataclass
class FragmentDefinition:
    name: str
    type_condition: str
    selections: list = field(default_factory=list)


@dataclass
class Document:
    operations: list[Operation] = field(default_factory=list)
    fragments: dict[str, FragmentDefinition] = field(default_factory=dict)

    def operation(self, name: str) -> Operation | None:
        for op in self.operations:
            if op.name == name:
                return op
        return None


class _Parser:
    def __init__(self, text: str):
        self.tokens = tokenize(text)
        self.i = 0

    # -- token helpers ---------------------------------------------------
    @property
    def cur(self) -> Token:
        return self.tokens[self.i]

    def peek(self, ahead: int = 0) -> Token:
        j = min(self.i + ahead, len(self.tokens) - 1)
        return self.tokens[j]

    def at(self, value: str) -> bool:
        return self.cur.value == value and self.cur.kind in ("punct", "name")

    def take(self) -> Token:
        tok = self.tokens[self.i]
        self.i += 1
        return tok

    def expect(self, value: str) -> Token:
        if not self.at(value):
            raise GraphQLSyntaxError(
                f"expected {value!r} but found {self.cur.value!r} at {self.cur.pos}"
            )
        return self.take()

    def expect_name(self) -> str:
        if self.cur.kind != "name":
            raise GraphQLSyntaxError(
                f"expected a name but found {self.cur.value!r} at {self.cur.pos}"
            )
        return self.take().value

    # -- documents -------------------------------------------------------
    def parse_document(self) -> Document:
        doc = Document()
        while self.cur.kind != "eof":
            if self.at("fragment"):
                frag = self.parse_fragment()
                doc.fragments[frag.name] = frag
            elif self.cur.kind == "name" and self.cur.value in (
                "query",
                "mutation",
                "subscription",
            ):
                doc.operations.append(self.parse_operation())
            elif self.at("{"):
                op = Operation(kind="query", name=None)
                op.selections = self.parse_selection_set()
                doc.operations.append(op)
            else:
                raise GraphQLSyntaxError(
                    f"unexpected {self.cur.value!r} at {self.cur.pos}"
                )
        return doc

    def parse_fragment(self) -> FragmentDefinition:
        self.expect("fragment")
        name = self.expect_name()
        self.expect("on")
        cond = self.expect_name()
        self.parse_directives()
        return FragmentDefinition(name=name, type_condition=cond, selections=self.parse_selection_set())

    def parse_operation(self) -> Operation:
        kind = self.take().value
        name = None
        if self.cur.kind == "name":
            name = self.take().value
        variables = []
        if self.at("("):
            variables = self.parse_variable_definitions()
        self.parse_directives()
        return Operation(
            kind=kind,
            name=name,
            variables=variables,
            selections=self.parse_selection_set(),
        )

    def parse_variable_definitions(self) -> list[VariableDefinition]:
        self.expect("(")
        out = []
        while not self.at(")"):
            self.expect("$")
            vname = self.expect_name()
            self.expect(":")
            type_text = self.parse_type()
            # A default value and directives are read and dropped: the walker
            # checks the TYPE, which is what the schema has to accept.
            if self.at("="):
                self.skip_value()
            self.parse_directives()
            out.append(VariableDefinition(name=vname, type_text=type_text))
        self.expect(")")
        return out

    def parse_type(self) -> str:
        if self.at("["):
            self.take()
            inner = self.parse_type()
            self.expect("]")
            text = f"[{inner}]"
        else:
            text = self.expect_name()
        if self.at("!"):
            self.take()
            text += "!"
        return text

    def parse_directives(self) -> list[str]:
        out = []
        while self.at("@"):
            self.take()
            out.append(self.expect_name())
            if self.at("("):
                self.skip_value()
        return out

    def skip_value(self) -> None:
        """Skip a value of any shape, without recording it."""
        if self.at("="):
            # A default value: the `=` belongs to the default, not to the
            # value itself.
            self.take()
        if self.at(":"):
            # A named value, as an argument inside a directive's list.
            self.take()
            self.skip_value()
            return
        if self.at("$"):
            self.take()
            self.expect_name()
            return
        if self.at("["):
            self.take()
            while not self.at("]"):
                self.skip_value()
            self.expect("]")
            return
        if self.at("("):
            # A parenthesised argument list, as a directive carries.
            self.take()
            while not self.at(")") and self.cur.kind != "eof":
                self.skip_value()
            self.expect(")")
            return
        if self.at("{"):
            self.take()
            while not self.at("}") and self.cur.kind != "eof":
                self.skip_value()
            self.expect("}")
            return
        if self.cur.kind in ("number", "string"):
            self.take()
            return
        if self.cur.kind == "name":
            self.take()
            return
        if self.at("!") or self.at("]") or self.at("["):
            # A type marker: `Boolean!`, `[String!]`.
            self.take()
            return
        raise GraphQLSyntaxError(f"unexpected {self.cur.value!r} at {self.cur.pos}")

    def parse_selection_set(self) -> list:
        self.expect("{")
        out = []
        while not self.at("}"):
            out.append(self.parse_selection())
        self.expect("}")
        return out

    def parse_selection(self):
        if self.at("..."):
            self.take()
            if self.at("on"):
                self.take()
                cond = self.expect_name()
                directives = self.parse_directives()
                return InlineFragment(
                    type_condition=cond,
                    directives=directives,
                    selections=self.parse_selection_set(),
                )
            if self.cur.kind == "name" and self.cur.value not in ("on",):
                name = self.take().value
                directives = self.parse_directives()
                return FragmentSpread(name=name, directives=directives)
            # `... { ... }` — an inline fragment with no type condition.
            directives = self.parse_directives()
            return InlineFragment(
                type_condition=None,
                directives=directives,
                selections=self.parse_selection_set(),
            )
        return self.parse_field()

    def parse_field(self) -> Field:
        first = self.expect_name()
        alias = None
        name = first
        if self.at(":"):
            self.take()
            alias = first
            name = self.expect_name()
        args: dict[str, str] = {}
        arg_types: dict[str, str] = {}
        if self.at("("):
            args, arg_types = self.parse_arguments()
        directives = self.parse_directives()
        selections = []
        if self.at("{"):
            selections = self.parse_selection_set()
        return Field(
            alias=alias,
            name=name,
            args=args,
            arg_types=arg_types,
            directives=directives,
            selections=selections,
        )

    def parse_arguments(self) -> tuple[dict[str, str], dict[str, str]]:
        self.expect("(")
        args: dict[str, str] = {}
        types: dict[str, str] = {}
        while not self.at(")"):
            aname = self.expect_name()
            self.expect(":")
            value, value_type = self.parse_value()
            args[aname] = value
            types[aname] = value_type
        self.expect(")")
        return args, types

    def parse_value(self) -> tuple[str, str]:
        """Read an argument value.

        Returns the literal text and the NAME of the type it looks like, so a
        caller can tell an enum literal from a string: an enum literal is
        checked against the enum's members, a string is not.
        """
        if self.at("$"):
            self.take()
            vname = self.expect_name()
            return f"${vname}", ""
        if self.at("["):
            self.take()
            parts = []
            while not self.at("]"):
                value, _ = self.parse_value()
                parts.append(value)
            self.expect("]")
            return "[" + ", ".join(parts) + "]", ""
        if self.at("{"):
            self.take()
            parts = []
            while not self.at("}"):
                key = self.expect_name()
                self.expect(":")
                value, _ = self.parse_value()
                parts.append(f"{key}: {value}")
            self.expect("}")
            return "{" + ", ".join(parts) + "}", ""
        if self.cur.kind == "number":
            return self.take().value, ""
        if self.cur.kind == "string":
            return json_string(self.take().value), ""
        if self.cur.kind == "name":
            name = self.take().value
            return name, name
        raise GraphQLSyntaxError(f"unexpected {self.cur.value!r} at {self.cur.pos}")


def json_string(value: str) -> str:
    """Render a string value the way it appears in the source."""
    return '"' + value.replace('"', '\\"') + '"'


def parse_document(text: str) -> Document:
    return _Parser(text).parse_document()


# ---------------------------------------------------------------------------
# Type system (SDL)
# ---------------------------------------------------------------------------


@dataclass
class FieldDef:
    """One field of an object, an interface or an input."""

    name: str
    type_text: str
    args: dict[str, str] = field(default_factory=dict)


# The scalars GraphQL defines itself. A schema may not redeclare them and a
# schema dump may not repeat them, but a document may always use them.
BUILTIN_SCALARS = frozenset({"Int", "Float", "String", "Boolean", "ID"})


@dataclass
class Schema:
    """The types of a schema, as the walker needs them."""

    types: dict[str, dict[str, FieldDef]] = field(default_factory=dict)
    interfaces: dict[str, dict[str, FieldDef]] = field(default_factory=dict)
    unions: dict[str, list[str]] = field(default_factory=dict)
    enums: dict[str, list[str]] = field(default_factory=dict)
    inputs: dict[str, dict[str, FieldDef]] = field(default_factory=dict)
    scalars: set[str] = field(default_factory=set)
    # Whether the schema carries the field TYPES. A summary built without
    # them cannot prove that a selection set is well shaped, so a reader over
    # one must not report a gap it cannot support.
    reliable: bool = True

    # -- lookups ---------------------------------------------------------
    def known_type(self, name: str) -> bool:
        return (
            name in self.types
            or name in self.interfaces
            or name in self.unions
            or name in self.enums
            or name in self.inputs
            or name in self.scalars
            or name in BUILTIN_SCALARS
        )

    def is_scalar(self, name: str) -> bool:
        return name in self.scalars or name in BUILTIN_SCALARS

    def is_composite(self, name: str) -> bool:
        """A composite type needs a selection set."""
        return name in self.types or name in self.interfaces or name in self.unions

    def fields_of(self, type_name: str) -> dict[str, FieldDef] | None:
        if type_name in self.types:
            return self.types[type_name]
        if type_name in self.interfaces:
            return self.interfaces[type_name]
        return None

    def field(self, type_name: str, field_name: str) -> FieldDef | None:
        fields = self.fields_of(type_name)
        if fields is None:
            return None
        return fields.get(field_name)


# The name inside a type reference: `Course`, `ID`, `AssignmentConnection`.
_TYPE_NAME_RE = re.compile(r"[_A-Za-z][_0-9A-Za-z]*")


def base_type(type_text: str) -> str:
    """The named type behind a type reference: `[Foo!]!` -> `Foo`.

    A type reference wraps one name in `[]` and `!`, in any order, so the
    name is picked out rather than stripped from the ends: stripping the
    ends of `[Assignment!]!` leaves `Assignment!`, which is not a type.
    """
    m = _TYPE_NAME_RE.search(type_text)
    return m.group(0) if m else ""


def parse_sdl(text: str) -> Schema:
    """Read a schema from SDL text."""
    parser = _Parser(_strip_descriptions(text))
    schema = Schema()
    while parser.cur.kind != "eof":
        if parser.cur.kind == "string":
            # A description that survived the strip; read and drop it.
            parser.take()
            continue
        if parser.cur.kind != "name":
            raise GraphQLSyntaxError(
                f"unexpected {parser.cur.value!r} at {parser.cur.pos}"
            )
        keyword = parser.take().value
        if keyword in ("type", "interface"):
            name = parser.expect_name()
            if parser.at("implements"):
                parser.take()
                while parser.cur.kind == "name" or parser.at("&"):
                    if parser.at("&"):
                        parser.take()
                        continue
                    parser.take()
            parser.parse_directives()
            fields = _parse_fields(parser)
            if keyword == "type":
                schema.types[name] = fields
            else:
                schema.interfaces[name] = fields
        elif keyword == "union":
            name = parser.expect_name()
            parser.parse_directives()
            members = []
            if parser.at("="):
                parser.take()
                while True:
                    if parser.cur.kind != "name":
                        break
                    members.append(parser.take().value)
                    # The member list ends at the last name: the next token is
                    # a name only when another member follows a `|`.
                    if not parser.at("|"):
                        break
                    parser.take()
            schema.unions[name] = members
        elif keyword == "enum":
            name = parser.expect_name()
            parser.parse_directives()
            members = []
            if parser.at("{"):
                parser.take()
                while not parser.at("}"):
                    if parser.cur.kind == "name":
                        members.append(parser.take().value)
                    else:
                        parser.take()
                parser.expect("}")
            schema.enums[name] = members
        elif keyword == "input":
            name = parser.expect_name()
            parser.parse_directives()
            schema.inputs[name] = _parse_fields(parser, input_type=True)
        elif keyword == "scalar":
            name = parser.expect_name()
            parser.parse_directives()
            schema.scalars.add(name)
        elif keyword == "schema":
            # `schema { query: Query mutation: Mutation }` — the root map.
            # The name is optional.
            if parser.cur.kind == "name":
                parser.take()
            parser.parse_directives()
            _skip_braced(parser)
        elif keyword == "directive":
            # `directive @name(args) on A | B` — the walker needs none of it,
            # but it must be READ so the next definition starts in the right
            # place.
            if parser.at("@"):
                parser.take()
            parser.expect_name()
            if parser.at("("):
                parser.skip_value()
            if parser.cur.kind == "name" and parser.cur.value == "on":
                parser.take()
                while True:
                    if parser.cur.kind != "name":
                        break
                    parser.take()
                    # The list ends at the last name: a name follows only
                    # when another member comes after a `|`.
                    if not parser.at("|"):
                        break
                    parser.take()
        elif keyword == "extend":
            # An extension adds fields to a type the walker already has.
            if parser.cur.kind == "name":
                parser.take()
            if parser.cur.kind == "name":
                parser.take()
            parser.parse_directives()
            _skip_braced(parser)
        else:
            raise GraphQLSyntaxError(f"unknown SDL keyword {keyword!r}")
    return schema


def _strip_descriptions(text: str) -> str:
    """Remove the block-string description blocks from an SDL.

    async-graphql prints the port's own doc comments as SDL descriptions.
    They carry no type information, and their text can hold anything — a
    brace, a quote — so they are removed before the SDL is read. The
    newlines are kept so the line structure survives.
    """
    fence = '"' * 3
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        if text.startswith(fence, i):
            end = text.find(fence, i + 3)
            if end < 0:
                break
            out.append("\n" * text.count("\n", i, end + 3))
            i = end + 3
            continue
        out.append(text[i])
        i += 1
    return "".join(out)


def _skip_braced(parser: _Parser) -> None:
    if not parser.at("{"):
        return
    depth = 0
    while parser.cur.kind != "eof":
        if parser.at("{"):
            depth += 1
        elif parser.at("}"):
            depth -= 1
            if depth == 0:
                parser.take()
                return
        parser.take()


def _parse_fields(parser: _Parser, input_type: bool = False) -> dict[str, FieldDef]:
    """Read a `{ ... }` block of field or input-field definitions."""
    out: dict[str, FieldDef] = {}
    if not parser.at("{"):
        return out
    parser.expect("{")
    while not parser.at("}"):
        if parser.cur.kind == "string":
            # A description on the next field; read and drop it.
            parser.take()
            continue
        if parser.cur.kind != "name":
            parser.take()
            continue
        name = parser.take().value
        args: dict[str, str] = {}
        if parser.at("("):
            args = _parse_arg_definitions(parser)
        if not parser.at(":"):
            # A field without a type is not something this reader understands.
            parser.take()
            continue
        parser.take()
        type_text = parser.parse_type()
        if parser.at("="):
            parser.take()
            parser.skip_value()
        parser.parse_directives()
        out[name] = FieldDef(name=name, type_text=type_text, args=args)
    parser.expect("}")
    return out


def _parse_arg_definitions(parser: _Parser) -> dict[str, str]:
    out: dict[str, str] = {}
    parser.expect("(")
    while not parser.at(")"):
        if parser.cur.kind == "name" and parser.peek().kind == "string":
            parser.take()
        name = parser.expect_name()
        parser.expect(":")
        type_text = parser.parse_type()
        if parser.at("="):
            parser.take()
            parser.skip_value()
        parser.parse_directives()
        out[name] = type_text
    parser.expect(")")
    return out
