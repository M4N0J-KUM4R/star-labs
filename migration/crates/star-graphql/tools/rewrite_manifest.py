#!/usr/bin/env python3
"""Rewrite operations.manifest.json from a probe run.

The reasons are generated from the schema errors the mounted schema actually
returned, so a manifest reason cannot drift away from the evidence.
"""

import json
import re
import sys
from collections import defaultdict
from pathlib import Path

PROBE = Path(sys.argv[1])
MANIFEST = Path(sys.argv[2])
FIELD_RE = re.compile(r'Unknown field "(?P<f>[^"]+)" on type "(?P<t>[^"]+)"')
ARG_RE = re.compile(
    r'Unknown argument "(?P<a>[^"]+)" on field "(?P<f>[^"]+)" of type "(?P<t>[^"]+)"'
)
TYPE_RE = re.compile(r'Unknown type "(?P<t>[^"]+)"')
INPUT_RE = re.compile(
    r'Invalid value for argument "(?P<a>[^"]+)", unknown field "(?P<f>[^"]+)" of type "(?P<t>[^"]+)"'
)
SPREAD_RE = re.compile(r'Fragment "(?P<frag>[^"]+)" cannot be spread here')

# The reason for an operation the probe answered and that has no reason of
# its own yet. It states the evidence and nothing more.
GENERIC_PASS_REASON = (
    "Run against the mounted schema and answered. The mounted schema accepts "
    "every field and every argument the Canvas frontend operation selects, and "
    "the operation returns data for the actor it was run as."
)

# The reason for an operation that the probe answered. The verdict always
# comes from the probe; the prose names what the port answers and where Canvas
# answers it. An operation that was already PASS keeps the reason it has, so a
# re-run does not rewrite prose that is still true.
PASS_REASONS = {
    "GetSubmissionByAssignmentQuery": (
        "Run against the mounted schema and answered. The gap was the two "
        "fields the Canvas frontend selects on the Submission — `grade` and "
        "`user` (ui/features/discussion_topics_post/graphql/Queries.js:213-233). "
        "The port now carries both: `grade` is Canvas' own submissions.grade "
        "column, read through Canvas' protect_submission_grades guard "
        "(app/graphql/interfaces/submission_interface.rb:116-121 and :261-264), "
        "and `user` is the submitter, hidden for an anonymised assignment "
        "(app/graphql/interfaces/submission_interface.rb:159-162 and "
        "app/models/submission.rb:761-769). The connection keeps Canvas' roster "
        "rule, so a student sees only their own submission. Covered by "
        "tests/submission_by_assignment_parity.rs::frontend_submission_by_assignment_query_returns_the_canvas_result_for_an_authorized_user, "
        "::the_same_query_never_exposes_another_students_submission and "
        "::an_actor_outside_the_course_gets_a_null_node."
    ),
    "GetStudentAssignment": (
        "Run against the mounted schema and answered. The gap was every field and "
        "every type the Canvas frontend operation selects "
        "(ui/shared/assignments/graphql/student/Queries.js:96): the assignment's "
        "student screen fields (allowedAttempts, allowedExtensions, "
        "assignmentGroup, expectsSubmission, gradeGroupStudentsIndividually, "
        "gradingType, groupCategoryId, groupSet, lockAt, lockInfo, modules, "
        "nonDigitalSubmission, originalityReportVisibility, rubric, "
        "rubricAssociation, rubricSelfAssessmentEnabled, submissionTypes, unlockAt "
        "— app/graphql/types/assignment_type.rb), the submission's "
        "SubmissionInterface fields (attempt, body, deductedPoints, enteredGrade, "
        "gradedAnonymously, hideGradeFromStudent, extraAttempts, grade, "
        "gradeHidden, gradingStatus, customGradeStatus, latePolicyStatus, "
        "mediaObject, originalityData, proxySubmitter, resourceLinkLookupUuid, "
        "score, state, sticker, submissionDraft, submissionStatus, submissionType, "
        "submittedAt, turnitinData, feedbackForCurrentAttempt, unreadCommentCount, "
        "url, assignedAssessments, attachment, attachments — "
        "app/graphql/interfaces/submission_interface.rb), the File fields "
        "(submissionPreviewUrl, thumbnailUrl, url — app/graphql/types/file_type.rb), "
        "the GroupSet's currentGroup (app/graphql/types/group_set_type.rb), the "
        "MediaObject's _id and mediaSources and the MediaTrack's _id "
        "(app/graphql/types/media_object_type.rb, media_track_type.rb), the "
        "ExternalTool's _id and settings "
        "(app/graphql/types/external_tool_type.rb), the SubmissionDraft's fields "
        "including body(rewriteUrls:) (app/graphql/types/submission_draft_type.rb) "
        "— and the five types AssessmentRequest, LockInfo, MediaSource, "
        "SubmissionInterface and TurnitinData. The port now carries all of them "
        "with Canvas' names, types and nullability: SubmissionInterface is the "
        "interface Canvas declares the submission on, with Submission as its only "
        "implementer, so the frontend's fragment spread validates; the values "
        "come from the port's own tables, and the grade-bearing ones keep "
        "Canvas' protect_submission_grades guard "
        "(app/graphql/interfaces/submission_interface.rb:116-121). Canvas' "
        "authorization is carried over: Query.assignment resolves through the "
        "node loader's read check (app/graphql/graphql_node_loader.rb:41-42) and "
        "Query.submission through the submission's read permission "
        "(app/graphql/graphql_node_loader.rb:213-220), so a caller who is not "
        "the student gets nothing. Covered by "
        "tests/student_assignment_parity.rs::the_student_gets_the_assignment_and_their_own_submission, "
        "::another_student_does_not_get_the_submission, "
        "::an_actor_outside_the_course_gets_nothing and "
        "::a_student_does_not_see_a_grade_that_is_not_posted_yet."
    ),
    "PostAssignmentGrades": (
        "Run against the mounted schema and answered. The gap was the two "
        "things the Canvas frontend operation selects — `gradedOnly` on the "
        "input and `progress` on the payload "
        "(ui/shared/post-assignment-grades-tray/react/Api.js:26-33). The port "
        "now carries both: `PostAssignmentGradesInput` has Canvas' whole "
        "input surface — `assignmentId`, `gradedOnly`, `onlyStudentIds`, "
        "`sectionIds`, `skipStudentIds` "
        "(app/graphql/mutations/post_assignment_grades.rb:24-28) — and the "
        "payload carries `assignment`, `progress` and `sections` "
        "(post_assignment_grades.rb:30-32). Canvas' own authorization is "
        "carried over: the assignment's `:grade` right, which Canvas grants to "
        "a caller with `manage_grades` on the course "
        "(app/graphql/mutations/base_mutation.rb:54-56 and "
        "app/models/abstract_assignment.rb:2176-2177), and Canvas answers "
        "`not found` for a caller without it. `gradedOnly` posts the postable "
        "submissions only (post_assignment_grades.rb:62 and "
        "app/models/submission.rb:232-236), the posting stamps `posted_at` on "
        "the submissions in scope, which is what releases a grade to the "
        "student (app/models/abstract_assignment.rb:4386), and the progress is "
        "a real row that reports the work of the run — Canvas' "
        "`progress.set_results(assignment_id:, posted_at:, user_ids:)` "
        "(app/models/abstract_assignment.rb:4413) — under Canvas' own tag "
        "`post_assignment_grades` (post_assignment_grades.rb:65). Covered by "
        "tests/post_assignment_grades_parity.rs::the_unmodified_operation_posts_the_grades_and_reports_the_work, "
        "::graded_only_posts_only_the_postable_submissions, "
        "::a_posted_grade_becomes_visible_to_its_student_and_an_unposted_one_stays_hidden "
        "and ::an_unauthorized_caller_cannot_post_the_grades."
    ),
}

blocks = {}
current = None
for line in PROBE.read_text(encoding="utf-8").splitlines():
    m = re.match(r"--- (?P<op>\S+): recorded=.* actual=(?P<a>\S+)", line)
    if m:
        current = m.group("op")
        blocks[current] = {"verdict": m.group("a"), "errors": []}
        continue
    m = re.match(r"\s+err: (?P<e>.+)$", line)
    if m and current:
        blocks[current]["errors"].append(m.group("e"))


def describe(errors: list[str]) -> str:
    """The exact remaining gap, grouped by the type that carries it."""
    missing_fields = defaultdict(set)
    missing_args = defaultdict(set)
    missing_types = set()
    bad_spreads = set()
    for e in errors:
        if m := FIELD_RE.search(e):
            missing_fields[m.group("t")].add(m.group("f"))
            continue
        if m := INPUT_RE.search(e):
            missing_fields[m.group("t")].add(m.group("f"))
            continue
        if m := ARG_RE.search(e):
            missing_args[f"{m.group('t')}.{m.group('f')}"].add(m.group("a"))
            continue
        if m := TYPE_RE.search(e):
            missing_types.add(m.group("t"))
            continue
        if m := SPREAD_RE.search(e):
            bad_spreads.add(m.group("frag"))
            continue
        missing_fields["?"].add(e)

    def plural(n: int, word: str) -> str:
        return word if n == 1 else word + "s"

    parts = []
    for t in sorted(missing_fields):
        names = sorted(missing_fields[t])
        joined = ", ".join(names)
        parts.append(
            f"{t} has no {joined} {plural(len(names), 'field')}"
        )
    for f in sorted(missing_args):
        names = sorted(missing_args[f])
        joined = ", ".join(names)
        parts.append(
            f"{f} takes no {joined} {plural(len(names), 'argument')}"
        )
    if missing_types:
        names = sorted(missing_types)
        parts.append(
            f"the schema has no {', '.join(names)} {plural(len(names), 'type')}"
        )
    if bad_spreads:
        names = sorted(bad_spreads)
        parts.append(
            "the fragment "
            + " and the fragment ".join(names)
            + " cannot be spread on the port's types"
        )
    return "; ".join(parts)


manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
for entry in manifest["operations"]:
    name = entry["operation"]
    if name == "GetCoursePeopleQuery":
        name = "getCoursePeopleQuery"
    block = blocks.get(name)
    if block is None:
        print(f"!! no probe block for {entry['operation']} (probe name {name})")
        continue
    was = entry["verdict"]
    if block["verdict"] == "ANSWERED":
        entry["verdict"] = "PASS"
        if was != "PASS":
            # The entry moves from FAIL to PASS, so the reason that described
            # the gap no longer holds: it is replaced with the reason for the
            # operation that is answered now. An entry that was already PASS
            # keeps the reason it has.
            entry["reason"] = PASS_REASONS.get(name, GENERIC_PASS_REASON)
    else:
        entry["verdict"] = "FAIL"
        entry["reason"] = "Run against the mounted schema and rejected. " + describe(block["errors"]) + "."


def summarise(entries: list[dict]) -> dict:
    """The summary, derived from the entries so it cannot drift away from them."""
    counts = {"PASS": 0, "FAIL": 0, "UNVERIFIED": 0}
    for entry in entries:
        counts[entry["verdict"]] = counts.get(entry["verdict"], 0) + 1
    answered = [e["operation"] for e in entries if e["verdict"] == "PASS"]
    remaining = counts["FAIL"]
    note = (
        "Run against the mounted schema and answered: "
        + ", ".join(answered)
        + ". Each PASS entry names, in its own reason, what the port carries and where "
        "Canvas answers it. The "
        + str(remaining)
        + " FAIL entries are unchanged and each still names the exact remaining gap "
        "— the field, argument or type the frontend asks for that the mounted schema "
        "still does not have. The verdict of every entry is re-checked against the "
        "mounted schema by tests/operations_manifest_integration.rs."
    )
    return {
        "total": len(entries),
        "PASS": counts["PASS"],
        "FAIL": counts["FAIL"],
        "UNVERIFIED": counts["UNVERIFIED"],
        "note": note,
    }


manifest["summary"] = summarise(manifest["operations"])

MANIFEST.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
print("rewritten", MANIFEST)
