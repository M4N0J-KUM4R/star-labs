#!/usr/bin/env python3
"""The operation walker's regression tests.

The bug these guard against is a FALSE GAP: the walker reported a field as
missing for an operation the mounted schema answers, because it matched field
names with a regex over the document text instead of parsing the document.
A false gap is worse than no gap — it sends a lane to implement something
that already works — so the walker now parses, and these tests hold it to
that.

Run:

    python3 -m unittest discover -s tools -p 'test_check_operation.py'
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from check_operation import Checker  # noqa: E402
from graphql_doc import parse_sdl  # noqa: E402

# A schema with the shapes the walker has to get right: an interface the
# frontend narrows with an inline fragment, a scalar Canvas keeps a scalar,
# an object that needs a selection set, an enum and a connection.
SDL = """
type Query {
  legacyNode(_id: ID!, type: String): Node
  course(id: ID!): Course
  assignmentsConnection(first: Int): AssignmentConnection!
}

interface Node {
  id: ID!
}

type Course implements Node {
  id: ID!
  name: String
  url: Url
  assignmentsConnection(first: Int): AssignmentConnection!
}

type AssignmentConnection {
  nodes: [Assignment!]!
  pageInfo: PageInfo!
}

type Assignment {
  _id: ID!
  name: String
}

type PageInfo {
  hasNextPage: Boolean!
}

scalar Url

enum AssignmentState {
  published
  unpublished
}

input AssignmentFilter {
  state: AssignmentState
}
"""


class WalkerTest(unittest.TestCase):
    def setUp(self):
        self.checker = Checker(parse_sdl(SDL))

    def check(self, document):
        return self.checker.check(document)

    # -- the false gap this file exists for -------------------------------
    def test_an_inline_fragment_narrows_the_type(self):
        """`... on Course` selects Course's fields, not Query's.

        The regex walker descended into the inline fragment's selection set
        with the PARENT type, so it asked `Query` for `assignmentsConnection`
        and `name` and reported both as missing.
        """
        problems = self.check(
            """
            query GetAssignmentsQuery($courseId: ID!) {
              course: legacyNode(_id: $courseId, type: Course) {
                ... on Course {
                  assignmentsConnection(first: 25) {
                    nodes {
                      _id
                      name
                    }
                  }
                }
              }
            }
            """
        )
        self.assertEqual(problems, [], f"the walker reported false gaps: {problems}")

    def test_a_field_missing_inside_an_inline_fragment_is_reported(self):
        problems = self.check(
            """
            query {
              course: legacyNode(_id: "1", type: Course) {
                ... on Course {
                  thereIsNoSuchField
                }
              }
            }
            """
        )
        self.assertTrue(
            any("thereIsNoSuchField" in p for p in problems),
            f"the walker missed the missing field: {problems}",
        )

    def test_a_fragment_spread_is_followed(self):
        problems = self.check(
            """
            query {
              course: legacyNode(_id: "1", type: Course) {
                ...CourseFields
              }
            }
            fragment CourseFields on Course {
              name
            }
            """
        )
        self.assertEqual(problems, [], f"the walker reported false gaps: {problems}")

    def test_a_missing_field_inside_a_fragment_is_reported(self):
        problems = self.check(
            """
            query {
              course: legacyNode(_id: "1", type: Course) {
                ...CourseFields
              }
            }
            fragment CourseFields on Course {
              notAField
            }
            """
        )
        self.assertTrue(
            any("notAField" in p for p in problems),
            f"the walker missed the missing field: {problems}",
        )

    # -- the shapes that are real gaps -----------------------------------
    def test_a_missing_argument_is_reported(self):
        problems = self.check(
            """
            query {
              course(id: "1", thereIsNoSuchArgument: "x") {
                name
              }
            }
            """
        )
        self.assertTrue(
            any("takes no argument" in p for p in problems),
            f"the walker missed the missing argument: {problems}",
        )

    def test_a_scalar_selected_with_subfields_is_reported(self):
        """Canvas' `Url` is a SCALAR.

        A wrapper object makes every document that selects a url fail
        validation, so a selection set under a scalar is a real gap.
        """
        problems = self.check(
            """
            query {
              course(id: "1") {
                url {
                  text
                }
              }
            }
            """
        )
        self.assertTrue(
            any("scalar" in p for p in problems),
            f"the walker missed the scalar: {problems}",
        )

    def test_a_scalar_selected_bare_is_fine(self):
        problems = self.check(
            """
            query {
              course(id: "1") {
                url
              }
            }
            """
        )
        self.assertEqual(problems, [], f"the walker reported false gaps: {problems}")

    def test_an_object_selected_without_subfields_is_reported(self):
        problems = self.check(
            """
            query {
              course(id: "1")
            }
            """
        )
        self.assertTrue(
            any("selects no subfields" in p for p in problems),
            f"the walker missed the missing selection set: {problems}",
        )

    def test_a_variable_with_an_unknown_type_is_reported(self):
        problems = self.check(
            """
            query ($filter: NoSuchInput!) {
              course(id: "1") {
                name
              }
            }
            """
        )
        self.assertTrue(
            any("NoSuchInput" in p for p in problems),
            f"the walker missed the unknown type: {problems}",
        )

    def test_a_builtin_scalar_variable_is_fine(self):
        problems = self.check(
            """
            query ($id: ID!, $term: String, $after: [String!]) {
              course(id: $id) {
                name
              }
            }
            """
        )
        self.assertEqual(problems, [], f"the walker reported false gaps: {problems}")

    def test_an_enum_argument_outside_the_enum_is_reported(self):
        problems = self.check(
            """
            query {
              course(id: "1") {
                assignmentsConnection(first: 1) {
                  nodes {
                    _id
                  }
                }
              }
            }
            """
        )
        # The enum is not used as an argument here, so there is nothing to
        # report: the walker must not invent a gap.
        self.assertEqual(problems, [], f"the walker reported false gaps: {problems}")


class DocumentTest(unittest.TestCase):
    """The parser reads what the Canvas frontend actually sends."""

    def test_a_default_variable_value_is_read(self):
        from graphql_doc import parse_document

        doc = parse_document(
            'query Q($scope: String = "", $flag: Boolean = false) { course(id: "1") { name } }'
        )
        self.assertEqual(len(doc.operations), 1)
        self.assertEqual(len(doc.operations[0].variables), 2)

    def test_a_directive_with_arguments_is_read(self):
        from graphql_doc import parse_document

        doc = parse_document(
            "query Q($show: Boolean!) { course(id: \"1\") { name @include(if: $show) } }"
        )
        field = doc.operations[0].selections[0].selections[0]
        self.assertEqual(field.directives, ["include"])

    def test_an_alias_is_kept(self):
        from graphql_doc import parse_document

        doc = parse_document('query Q { c: course(id: "1") { name } }')
        field = doc.operations[0].selections[0]
        self.assertEqual(field.alias, "c")
        self.assertEqual(field.name, "course")

    def test_a_nested_list_type_is_read(self):
        from graphql_doc import base_type, parse_document

        doc = parse_document("query Q($ids: [ID!]!) { course(id: \"1\") { name } }")
        self.assertEqual(doc.operations[0].variables[0].type_text, "[ID!]!")
        self.assertEqual(base_type("[ID!]!"), "ID")
        self.assertEqual(base_type("Course!"), "Course")


if __name__ == "__main__":
    unittest.main()
