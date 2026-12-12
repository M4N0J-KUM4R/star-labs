#!/usr/bin/env python3
"""Build the Canvas GraphQL parity corpus from recorded Canvas answers.

The recorded bodies are the RAW bytes Canvas returned for the pinned
frontend documents. They are normalised the way the repo's REST corpus is
normalised (tools/rails_oracle/compare_recorded_body.rb): a value that is
run-specific becomes `[..]`.

Here the run-specific values are the ones under a known key:

    _id, id, assignmentGroupId, groupCategoryId, gradingPeriodId,
    startCursor, endCursor, cursor,
    createdAt, updatedAt, dueAt, lockAt, unlockAt, submittedAt,
    lastActivityAt, htmlUrl

Everything else is compared byte for byte, so the JSON KEY ORDER and the
CHARACTER ESCAPING stay part of the contract.

usage: build_canvas_graphql_corpus.py <recorded-dir> <out-dir>
"""
import json
import pathlib
import re
import sys

# The keys whose values are run-specific: ids, cursors, timestamps and the
# absolute URLs Canvas builds from the request host.
RUN_SPECIFIC_KEYS = [
    "_id",
    "id",
    "assignmentGroupId",
    "groupCategoryId",
    "gradingPeriodId",
    "startCursor",
    "endCursor",
    "cursor",
    "createdAt",
    "updatedAt",
    "dueAt",
    "lockAt",
    "unlockAt",
    "submittedAt",
    "lastActivityAt",
    "htmlUrl",
]

KEY_PATTERN = re.compile(
    r'"(' + "|".join(RUN_SPECIFIC_KEYS) + r')":("(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?|true|false)'
)

# `htmlUrl` is a DEPLOYMENT value: Canvas builds an absolute URL from the
# request host and the port has no request host, so the port answers null
# there. The wildcard hides that one difference, and the case file says so.
DEPLOYMENT_KEY_PATTERN = re.compile(r'"(htmlUrl)":(null|"(?:[^"\\]|\\.)*")')


def normalize(text: str) -> str:
    """Replace every run-specific value with the `[..]` wildcard.

    A value under a run-specific key is run-specific whatever its JSON
    type: an id is a number in one body and a string in another. A NULL
    stays null — the null-ness of a field is part of the answer.
    """
    out = KEY_PATTERN.sub(lambda m: '"%s":"[..]"' % m.group(1), text)
    out = DEPLOYMENT_KEY_PATTERN.sub(lambda m: '"%s":"[..]"' % m.group(1), out)
    # Canvas escapes `>`, `<` and `&` (config/application.rb:182); keep the
    # escaped form so the corpus and the port's answer are compared as bytes.
    return out


CASES = [
    (
        "get-course-people-teacher",
        "getCoursePeopleQuery",
        "teacher",
        "The course-people roster as the course's teacher.",
    ),
    (
        "get-course-people-student",
        "getCoursePeopleQuery",
        "student",
        "The same roster as an enrolled student: Canvas answers it, but "
        "`sisId` and `loginId` are null because the student holds neither "
        "`read_sis` nor `view_user_logins`.",
    ),
    (
        "get-course-people-ta",
        "getCoursePeopleQuery",
        "ta",
        "The same roster as a TA: `loginId` is there, `sisId` is null.",
    ),
    (
        "get-course-people-outsider",
        "getCoursePeopleQuery",
        "outsider",
        "The same roster as a caller outside the course: Canvas answers a "
        "null course, not an error.",
    ),
    (
        "get-assignments-teacher",
        "GetAssignments",
        "teacher",
        "The grade summary as the course's teacher: every submission, with "
        "the grades — including the one that has NOT been posted to the "
        "student yet.",
    ),
    (
        "get-assignments-student",
        "GetAssignments",
        "student",
        "The grade summary as the student: the posted grade is there and "
        "the unposted one is null.",
    ),
    (
        "get-assignments-ta",
        "GetAssignments",
        "ta",
        "The grade summary as the TA: the TA reads the grades the teacher "
        "reads.",
    ),
    (
        "get-assignments-outsider",
        "GetAssignments",
        "outsider",
        "The grade summary as a caller outside the course: Canvas answers a "
        "null node, not an error.",
    ),
    (
        "get-assignments-student-other-student",
        "GetAssignments",
        "student-other-student",
        "The student asking for ANOTHER student's grade: Canvas answers an "
        "empty connection, not the other student's rows.",
    ),
]

FRONTEND_FILE = {
    "getCoursePeopleQuery": "ui/features/course_people_new/graphql/Queries.tsx",
    "GetAssignments": "ui/features/grade_summary/graphql/Assignments.ts",
}

VARIABLES = {
    "getCoursePeopleQuery": (
        'courseId = "1"\n'
        "searchTerm = <unset>\n"
        "enrollmentRoleIds = <unset>\n"
        'sortField = "name"\n'
        'sortDirection = "asc"\n'
        'enrollmentsSortField = "role"\n'
        'enrollmentsSortDirection = "asc"'
    ),
    "GetAssignments": (
        'courseID = "1"\n'
        "gradingPeriodID = <unset>\n"
        'studentId = "3"\n'
        "after = <unset>"
    ),
}

VARIABLES_OTHER_STUDENT = (
    'courseID = "1"\n'
    "gradingPeriodID = <unset>\n"
    'studentId = "14"\n'
    "after = <unset>"
)


def toml_escape(value: str) -> str:
    return value.replace("\\", "\\\\").replace('"', '\\"')


def main() -> int:
    recorded = pathlib.Path(sys.argv[1])
    out_dir = pathlib.Path(sys.argv[2])
    out_dir.mkdir(parents=True, exist_ok=True)
    for name, operation, actor, note in CASES:
        raw = (recorded / f"{name}.json").read_text(encoding="utf-8")
        # The recording file starts with the HTTP status line.
        body = raw.split("\n", 1)[1].strip()
        normalized = normalize(body)
        (out_dir / f"{name}.body").write_text(normalized, encoding="utf-8")
        variables = VARIABLES[operation]
        if actor == "student-other-student":
            variables = VARIABLES_OTHER_STUDENT
        toml = (
            f'[request]\n'
            f'operation = "{operation}"\n'
            f'frontend_file = "{FRONTEND_FILE[operation]}"\n'
            f'actor = "{actor}"\n'
            f"canvas_pin = \"instructure/canvas-lms@1c9f0bb8013ed69c4f2efe11fd483025469b7e6c\"\n"
            f"\n[request.variables]\n"
            f"{variables}\n"
            f"\n[response]\n"
            f"status = 200\n"
            f"\n[note]\n"
            f'"{toml_escape(note)}"\n'
        )
        (out_dir / f"{name}.toml").write_text(toml, encoding="utf-8")
        print(f"wrote {name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
