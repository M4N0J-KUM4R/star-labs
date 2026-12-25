#!/usr/bin/env python3
"""Add the operations the pinned frontend uses that the manifest did not cover.

The verdicts come from the probe run (`tests/manifest_verdict_probe.rs`),
which RUNS every operation against the mounted schema; this script only
carries the prose. The Canvas citations are the pin's own sources:
`canvas-src/schema.graphql` and the Canvas type files under `app/graphql`.
"""

import json
from pathlib import Path

MANIFEST = Path(__file__).resolve().parent.parent / "operations.manifest.json"

# operation -> (kind, journey, verdict, reason, canvas_reference)
NEW = {
    "GetModulesQuery": (
        "query",
        "module/teacher-module-list",
        "FAIL",
        "The frontend's teacher module list asks for the module's own progress "
        "shape, and the port's Module type carries only the name, the position "
        "and the items.",
        "Canvas answers the six missing fields on `type Module` "
        "(canvas-src/schema.graphql:6684): `unlockAt` "
        "(app/graphql/types/module_type.rb:123), `requireSequentialProgress` "
        "(:130), `completionRequirements` (:132), `requirementCount` (:139), "
        "`progression` (:188) and `hasActiveOverrides` (:200).",
    ),
    "GetModulesStudentQuery": (
        "query",
        "module/student-module-list",
        "FAIL",
        "The frontend's student module list asks for the same progress shape as "
        "the teacher's and for the student's own submission statistics, and the "
        "port's Module type carries neither.",
        "Canvas answers the six missing fields on `type Module` "
        "(canvas-src/schema.graphql:6684): `unlockAt` "
        "(app/graphql/types/module_type.rb:123), `requireSequentialProgress` "
        "(:130), `completionRequirements` (:132), `requirementCount` (:139), "
        "`progression` (:188) and `submissionStatistics` (:167).",
    ),
    "GetModuleItemsQuery": (
        "query",
        "module/teacher-module-items",
        "FAIL",
        "The frontend's teacher module-item list spreads one fragment over "
        "every kind of content a module item can point at, and the port's "
        "`ModuleItemInterface` union has ONE member where Canvas has TEN, so "
        "the document cannot be answered at all.",
        "Canvas declares ten implementers of `ModuleItemInterface` "
        "(canvas-src/schema.graphql:659 Assignment, :4072 Discussion, :4863 "
        "ExternalTool, :5003 ExternalUrl, :5032 File, :6801 ModuleExternalTool, "
        ":8144 Page, :8315 PeerReviewSubAssignment, :9496 Quiz, :10483 "
        "SubHeader); the port's union is `union ModuleItemInterface = "
        "Assignment` (migration/crates/star-graphql/tools/mounted_schema.graphql). "
        "The ModuleItem fields the frontend also selects are Canvas' "
        "`url` (app/graphql/types/module_item_type.rb:61), `moduleItemUrl` "
        "(:161), `newTab` (:73), `masteryPaths` (:175), `next` (:84) and "
        "`previous` (:115).",
    ),
    "GetModuleItemsStudentQuery": (
        "query",
        "module/student-module-items",
        "FAIL",
        "The frontend's student module-item list spreads the same fragments "
        "over every kind of content, and the port's `ModuleItemInterface` union "
        "has one member where Canvas has ten.",
        "Canvas declares ten implementers of `ModuleItemInterface` "
        "(canvas-src/schema.graphql:659 Assignment, :4072 Discussion, :4863 "
        "ExternalTool, :5003 ExternalUrl, :5032 File, :6801 ModuleExternalTool, "
        ":8144 Page, :8315 PeerReviewSubAssignment, :9496 Quiz, :10483 "
        "SubHeader); the port's union is `union ModuleItemInterface = "
        "Assignment`. The ModuleItem fields the frontend also selects are "
        "Canvas' `url` (app/graphql/types/module_item_type.rb:61), `newTab` "
        "(:73), `masteryPaths` (:175).",
    ),
    "GetModuleItemTitlesQuery": (
        "query",
        "module/module-item-titles",
        "FAIL",
        "The frontend's module-item title list selects the assignment's "
        "new-quiz flag, and the port's Assignment type does not carry it.",
        "Canvas declares `isNewQuiz` on the Assignment "
        "(app/graphql/types/assignment_type.rb:974, `field :is_new_quiz, "
        "Boolean, null: false`).",
    ),
    "GetCourseStudentQuery": (
        "query",
        "module/student-course-view",
        "FAIL",
        "The frontend's student course view asks for the course's own "
        "submission statistics, and the port's Course type does not carry them.",
        "Canvas declares `submissionStatistics` on the Course "
        "(app/graphql/types/course_type.rb:628, `field :submission_statistics, "
        "SubmissionStatisticsType, ... null: true`).",
    ),
    "GetCourseTeacherQuery": (
        "query",
        "module/teacher-course-view",
        "PASS",
        "Run against the mounted schema and answered. The port answers it "
        "verbatim: `legacyNode(_id:, type: Course)` resolves the course for an "
        "enrolled actor, and `... on Course` answers `name` and `settings` with "
        "the course's two module-visibility settings, `showStudentOnlyModuleId` "
        "and `showTeacherOnlyModuleId`. The walker's independent check of the "
        "mounted schema's own SDL finds no gap in this document, and the "
        "operation returns data for the actor it was run as.",
        "Canvas declares the two settings on `CourseSettings` "
        "(app/graphql/types/course_settings_type.rb:176 `show_teacher_only_"
        "module_id` and :181 `show_student_only_module_id`) and `name` on the "
        "Course (app/graphql/types/course_type.rb).",
    ),
    "GetModuleSequence": (
        "query",
        "module/sequence-footer",
        "FAIL",
        "The frontend's module sequence footer asks for the item's previous and "
        "next module items, and the port's ModuleItem type carries neither.",
        "Canvas declares `next` (app/graphql/types/module_item_type.rb:84) and "
        "`previous` (:115) on the ModuleItem.",
    ),
    "GetCourseModulesForPeerReviews": (
        "query",
        "module/peer-reviews",
        "FAIL",
        "The frontend's peer-review view asks for the assignment's peer-review "
        "shape, and the port's Assignment type carries none of it.",
        "Canvas declares `peerReviews` "
        "(app/graphql/types/assignment_type.rb:408), "
        "`assessmentRequestsForCurrentUser` (:413) and `peerReviewSubAssignment` "
        "on the Assignment.",
    ),
    "ReorderModuleItems": (
        "mutation",
        "module/reorder-items",
        "FAIL",
        "The frontend's drag-and-drop reorder sends the target position and "
        "reads back the module it moved into, and the port's input type has no "
        "`targetPosition` and its payload has no `module`, `oldModule` or "
        "`errors`.",
        "Canvas declares `targetPosition` on `input ReorderModuleItemsInput` "
        "(canvas-src/schema.graphql:9786) and `errors`, `module` and "
        "`oldModule` on `type ReorderModuleItemsPayload` (:9797); the Ruby is "
        "app/graphql/mutations/reorder_module_items.rb:28 (`argument :"
        "target_position, Integer, required: false`) and :30-33.",
    ),
    "GetExternalToolsQuery": (
        "query",
        "course-content/external-tools",
        "FAIL",
        "The frontend's external-tools list filters the connection and reads "
        "the per-placement menu entries, and the port's connection takes no "
        "filter and its placements type carries a list instead of the menu "
        "keys.",
        "Canvas declares the `filter` argument on the external-tools connection "
        "and the per-placement keys on `type Placements` "
        "(canvas-src/schema.graphql:8851: `assignmentSelection`, "
        "`courseAssignmentsMenu`, `editorButton`, `linkSelection`, "
        "`moduleIndexMenuModal`, `moduleMenuModal`, `resourceSelection`); the "
        "port's `ExternalToolPlacements` is a container of a `placements` list.",
    ),
    "GradebookAssignmentsQuery": (
        "query",
        "grading/individual-gradebook-assignments",
        "FAIL",
        "The frontend's individual gradebook asks for the assignment's grading "
        "policy fields, and the port's Assignment type carries none of them.",
        "Canvas declares them on the Assignment "
        "(app/graphql/types/assignment_type.rb:494 `anonymize_students`, :711 "
        "`post_manually`, :887 `checkpoints`, and `anonymous_grading`, "
        "`moderated_grading_enabled`, `in_closed_grading_period` and "
        "`peer_review_sub_assignment`).",
    ),
    "GradebookAssignmentGroupsQuery": (
        "query",
        "grading/individual-gradebook-assignment-groups",
        "PASS",
        "Run against the mounted schema and answered. The port answers it "
        "verbatim: `course(id:)` resolves the course, "
        "`assignmentGroupsConnection(after:, first:)` returns the groups with "
        "`_id`, `name`, `groupWeight`, `rules { dropHighest dropLowest }`, "
        "`sisId`, `state` and `position`, and the relay `pageInfo` carries "
        "`hasNextPage` and `endCursor`. The walker's independent check of the "
        "mounted schema's own SDL finds no gap in this document.",
        "Canvas declares `groupWeight` and `rules` on the AssignmentGroup "
        "(app/graphql/types/assignment_group_type.rb:48 and :51) and "
        "`dropLowest`/`dropHighest` on `AssignmentGroupRules` "
        "(app/graphql/types/assignment_group_rules_type.rb:26 and :31).",
    ),
    "GradebookEnrollmentsQuery": (
        "query",
        "grading/individual-gradebook-enrollments",
        "FAIL",
        "The frontend's individual gradebook filters the enrollment connection "
        "and reads the enrollment's user and section, and the port's connection "
        "takes no filter and its Enrollment type carries neither field.",
        "Canvas declares the `filter` argument on the enrollment connection and "
        "`user` and `courseSectionId` on the Enrollment "
        "(canvas-src/schema.graphql:4722).",
    ),
    "GradebookSectionsQuery": (
        "query",
        "grading/individual-gradebook-sections",
        "PASS",
        "Run against the mounted schema and answered. The port answers it "
        "verbatim: `course(id:)` resolves the course, "
        "`sectionsConnection(first:, after:)` returns the sections with `_id` "
        "and `name`, and the relay `pageInfo` carries `hasNextPage` and "
        "`endCursor`. The walker's independent check of the mounted schema's "
        "own SDL finds no gap in this document.",
        "Canvas declares `sections_connection` on the Course "
        "(app/graphql/types/course_type.rb:246, `field :sections_connection, "
        "SectionType.connection_type, null: false`).",
    ),
    "GradebookSubmissionsQuery": (
        "query",
        "grading/individual-gradebook-submissions",
        "FAIL",
        "The frontend's individual gradebook reads the course's submissions "
        "through a filtered connection, and the port's Course type has no "
        "`submissionsConnection` at all.",
        "Canvas declares the submission connection on the Course "
        "(canvas-src/schema.graphql) and the filtered submission fields "
        "(`grade`, `score`, `assignmentId`, `redoRequest`, `submittedAt`, "
        "`userId`, `state`, `gradingPeriodId`, `excused`) on the Submission "
        "(canvas-src/schema.graphql:10503).",
    ),
    "Gradebook__GetAssignments": (
        "query",
        "grading/default-gradebook-assignments",
        "FAIL",
        "The frontend's default gradebook reads the assignment group's "
        "assignments through a filtered connection and selects the full "
        "assignment shape, including the peer-review sub-assignment, and the "
        "port carries neither the filter nor most of the fields.",
        "Canvas declares the `filter` argument on the assignment-group "
        "connection and the assignment fields on the Assignment "
        "(app/graphql/types/assignment_type.rb:494 `anonymize_students`, :711 "
        "`post_manually`, :887 `checkpoints`); `PeerReviewSubAssignment` is a "
        "type of its own (canvas-src/schema.graphql:8314).",
    ),
    "Gradebook__GetAssignmentGroups": (
        "query",
        "grading/default-gradebook-assignment-groups",
        "FAIL",
        "The frontend's default gradebook reads the assignment group's rules "
        "and selects `neverDrop` as an object, but the port declares "
        "`neverDrop` as a scalar id, so the document is invalid.",
        "Canvas declares `neverDrop` on `AssignmentGroupRules` as "
        "`[Assignment!]` (canvas-src/schema.graphql:1376), so the frontend's "
        "`neverDrop { _id }` is a selection on the item type.",
    ),
    "Gradebook__GetEnrollments": (
        "query",
        "grading/default-gradebook-enrollments",
        "FAIL",
        "The frontend's default gradebook filters the enrollment connection "
        "and selects `role` as an object with `_id` and `name`, but the port "
        "declares `role` as a scalar string, so the document is invalid.",
        "Canvas declares `role` as the `EnrollmentRole` object "
        "(app/graphql/types/enrollment_type.rb:153, `field :role, "
        "EnrollmentRoleType, null: true`; canvas-src/schema.graphql:4804 "
        "`type EnrollmentRole { _id: ID name: String }`).",
    ),
    "Gradebook__GetUsers": (
        "query",
        "grading/default-gradebook-users",
        "FAIL",
        "The frontend's default gradebook reads the users' names, their "
        "integration ids and their group memberships, and the port's User type "
        "carries none of the four.",
        "Canvas declares `firstName`, `lastName`, `integrationId` and "
        "`groupMemberships` on the User (canvas-src/schema.graphql:12503).",
    ),
    "GetAssignmentRubricAssessments": (
        "query",
        "grading/rubric-assessments",
        "FAIL",
        "The frontend's rubric panel reads the assignment's rubric assessment, "
        "and the port's Assignment type carries only the self-assessment flag.",
        "Canvas declares `rubricAssessment` on the Assignment "
        "(app/graphql/types/assignment_type.rb:452, `field :rubric_assessment, "
        "AssignmentRubricAssessmentType, null: true`).",
    ),
}

# The quiz journey has no GraphQL at the pin. The manifest says so
# explicitly rather than leaving the gap to be read as an omission.
NEGATIVE_FINDINGS = [
    {
        "area": "quiz",
        "finding": "The pinned Canvas frontend uses NO GraphQL for the quiz "
        "journey, so there is no quiz operation to record. The quiz feature "
        "directories contain no GraphQL query, mutation or fragment — the quiz "
        "journey is REST and server-rendered UI.",
        "evidence": "canvas-src/ui/features/quiz*, canvas-src/ui/features/"
        "new_quizzes and canvas-src/ui/features/quizzes* contain no GraphQL "
        "client call; the only GraphQL the frontend sends for quizzes is "
        "GetQuizzesQuery (ui/features/context_modules_v2/react/hooks/queries/"
        "useModuleItemContent.ts:321), which lists quizzes as MODULE ITEMS and "
        "is recorded above — it is not the quiz-taking journey.",
        "consequence": "The quiz journey is a UI/REST parity question and "
        "belongs to the browser journeys, not to this manifest. Recording a "
        "quiz operation here would have invented a surface the pin does not "
        "have.",
    }
]


def main() -> None:
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    existing = {e["operation"] for e in manifest["operations"]}
    added = 0
    for name, (kind, journey, verdict, reason, canvas_ref) in NEW.items():
        if name in existing:
            print(f"skip {name}: already in the manifest")
            continue
        manifest["operations"].append(
            {
                "operation": name,
                "kind": kind,
                "frontend_file": FRONTEND_FILES[name],
                "journey": journey,
                "backend": "star-graphql",
                "verdict": verdict,
                # The prose the rewriter composes the reason from. `reason`
                # for a FAIL entry is written by tools/rewrite_manifest.py out
                # of the probe's own schema errors, so the gap list can never
                # drift away from the measurement.
                "port_note": reason,
                "canvas_reference": canvas_ref,
                "reason": reason if verdict == "PASS" else "",
            }
        )
        added += 1
    manifest["negative_findings"] = NEGATIVE_FINDINGS
    counts = {"PASS": 0, "FAIL": 0, "UNVERIFIED": 0}
    for e in manifest["operations"]:
        counts[e["verdict"]] = counts.get(e["verdict"], 0) + 1
    manifest["summary"] = {
        "total": len(manifest["operations"]),
        "PASS": counts["PASS"],
        "FAIL": counts["FAIL"],
        "UNVERIFIED": counts["UNVERIFIED"],
        "note": "Every entry was run against the mounted schema at /api/graphql "
        "by tests/manifest_verdict_probe.rs and its verdict is re-checked "
        "there on every run. The PASS entries name, in their own reason, what "
        "the port carries and where Canvas answers it; the FAIL entries name "
        "the exact field, argument or type the frontend asks for that the "
        "mounted schema still does not have, and their canvas_reference names "
        "the pinned Canvas source that does have it. The summary is derived "
        "from the entries by tools/rewrite_manifest.py so it cannot drift away "
        "from them.",
    }
    MANIFEST.write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    print(f"added {added} operation(s); the manifest now holds {len(manifest['operations'])}")


# The frontend file each operation comes from, as the resolver recorded it.
FRONTEND_FILES = {
    name: entry["frontend_file"]
    for name, entry in (
        (o["operation"], o) for o in json.loads(
            (Path(__file__).resolve().parent / "frontend_operations.spec.json")
            .read_text(encoding="utf-8")
        )
    )
}

if __name__ == "__main__":
    main()
