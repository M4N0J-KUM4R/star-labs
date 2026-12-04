#!/usr/bin/env python3
"""The recovery check's own claims, and the controls that prove they can fail.

The lane proves the recovery against a real Canvas, a real database and a
real kill. What lives here is the part that decides what a run means, and
the part that keeps a check that cannot fail from passing by accident:
every claim is exercised with a case that holds and with a case that must
be found.

Nothing here opens a socket, starts a process or touches a database.
"""

from __future__ import annotations

import pathlib
import sys
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import recovery_check as check  # noqa: E402


class TheLostWriteClaim(unittest.TestCase):
    """A row the source holds is in the port, with the same facts."""

    def test_a_matching_state_is_no_finding(self) -> None:
        want = {"submissions": [(7, ("91", "91"))]}
        got = {"submissions": [(7, ("91", "91"))]}
        self.assertEqual(check.no_lost_writes(want, got), [])

    def test_a_missing_row_is_found(self) -> None:
        want = {"submissions": [(7, ("91", "91"))]}
        got = {"submissions": []}
        problems = check.no_lost_writes(want, got)
        self.assertEqual(len(problems), 1)
        self.assertIn("was not persisted", problems[0])

    def test_a_changed_row_is_found_even_when_the_count_is_the_same(self) -> None:
        want = {"submissions": [(7, ("91", "91"))]}
        got = {"submissions": [(7, ("80", "80"))]}
        problems = check.no_lost_writes(want, got)
        self.assertEqual(len(problems), 1)
        self.assertIn("holds", problems[0])

    def test_a_seeded_row_is_neither_missing_nor_extra(self) -> None:
        want = {"roles": []}
        got = {"roles": [(1, ("StudentEnrollment",))]}
        ignore = {"roles": {1}}
        self.assertEqual(check.no_lost_writes(want, got, ignore), [])
        self.assertEqual(check.no_duplicated_writes(got, want, ignore), [])


class TheDuplicatedWriteClaim(unittest.TestCase):
    """The port holds no row the source does not describe."""

    def test_a_matching_state_is_no_finding(self) -> None:
        want = {"users": [(1, ("A",))]}
        got = {"users": [(1, ("A",))]}
        self.assertEqual(check.no_duplicated_writes(got, want), [])

    def test_an_extra_row_is_found(self) -> None:
        want = {"users": [(1, ("A",))]}
        got = {"users": [(1, ("A",)), (2, ("B",))]}
        problems = check.no_duplicated_writes(got, want)
        self.assertEqual(len(problems), 1)
        self.assertIn("users 2", problems[0])

    def test_a_seeded_row_is_not_a_duplicate(self) -> None:
        want = {"users": [(1, ("A",))]}
        got = {"users": [(1, ("A",)), (99, ("root",))]}
        self.assertEqual(check.no_duplicated_writes(got, want, {"users": {99}}), [])


class TheAppliedExactlyOnceClaim(unittest.TestCase):
    """Every version of every family was applied once."""

    def test_one_application_per_family_is_no_finding(self) -> None:
        applications = [{"family": "users", "fingerprint": "a"},
                        {"family": "courses", "fingerprint": "b"}]
        self.assertEqual(
            check.applied_exactly_once(applications, ["users", "courses"]), [])

    def test_the_same_version_applied_twice_is_found(self) -> None:
        applications = [{"family": "users", "fingerprint": "a"},
                        {"family": "users", "fingerprint": "a"}]
        problems = check.applied_exactly_once(applications, ["users"])
        self.assertEqual(len(problems), 1)
        self.assertIn("applied 2 times", problems[0])

    def test_a_family_that_was_never_applied_is_found(self) -> None:
        problems = check.applied_exactly_once(
            [{"family": "users", "fingerprint": "a"}], ["users", "courses"])
        self.assertEqual(len(problems), 1)
        self.assertIn("never applied", problems[0])

    def test_two_versions_of_one_family_are_not_a_duplicate(self) -> None:
        # The source changed, so the family was applied once per version.
        applications = [{"family": "users", "fingerprint": "a"},
                        {"family": "users", "fingerprint": "b"}]
        self.assertEqual(check.applied_exactly_once(applications, ["users"]), [])


class TheRevokedGrantClaim(unittest.TestCase):
    """A revoked enrollment is not an active grant in the port."""

    def revoked(self, kind: str) -> dict:
        return {"enrollment_id": 5, "user_id": 11, "course_id": 22,
                "kind": kind, "expected_workflow_state":
                "inactive" if kind == "deactivated" else None,
                "expected_present": kind == "deactivated"}

    def test_a_deactivated_grant_that_holds_its_state_is_no_finding(self) -> None:
        enrollments = {5: {"id": 5, "user_id": 11, "course_id": 22,
                           "workflow_state": "inactive"}}
        self.assertEqual(
            check.revoked_grants_stay_revoked(enrollments, [self.revoked("deactivated")]),
            [])

    def test_a_deactivated_grant_that_is_still_active_is_found(self) -> None:
        enrollments = {5: {"id": 5, "user_id": 11, "course_id": 22,
                           "workflow_state": "active"}}
        problems = check.revoked_grants_stay_revoked(
            enrollments, [self.revoked("deactivated")])
        self.assertTrue(problems)
        self.assertTrue(any("still an active grant" in problem for problem in problems))

    def test_a_destroyed_grant_that_is_still_in_the_port_is_found(self) -> None:
        enrollments = {5: {"id": 5, "user_id": 11, "course_id": 22,
                           "workflow_state": "active"}}
        problems = check.revoked_grants_stay_revoked(
            enrollments, [self.revoked("deleted")])
        self.assertTrue(problems)
        self.assertTrue(any("still in the port" in problem for problem in problems))

    def test_a_destroyed_grant_that_is_gone_is_no_finding(self) -> None:
        self.assertEqual(
            check.revoked_grants_stay_revoked({}, [self.revoked("deleted")]), [])

    def test_another_active_grant_for_the_revoked_pair_is_found(self) -> None:
        # The row Canvas deactivated is right, but a second grant for the
        # same pair is still active: the pair still has a grant.
        enrollments = {
            5: {"id": 5, "user_id": 11, "course_id": 22,
                "workflow_state": "inactive"},
            6: {"id": 6, "user_id": 11, "course_id": 22,
                "workflow_state": "active"},
        }
        problems = check.revoked_grants_stay_revoked(
            enrollments, [self.revoked("deactivated")])
        self.assertTrue(any("active grant for the revoked pair" in problem
                            for problem in problems))

    def test_a_missing_deactivated_grant_is_found(self) -> None:
        problems = check.revoked_grants_stay_revoked({}, [self.revoked("deactivated")])
        self.assertTrue(any("gone from the port" in problem for problem in problems))


class TheGradeClaim(unittest.TestCase):
    """The grade the port holds is the grade Canvas holds."""

    def test_the_same_grade_is_no_finding(self) -> None:
        submissions = {7: {"id": 7, "grade": "91", "score": 91.0}}
        entry = {"submission_id": 7, "expected_grade": "91",
                 "expected_score": 91.0}
        self.assertEqual(check.grades_match(submissions, [entry]), [])

    def test_a_changed_grade_is_found(self) -> None:
        submissions = {7: {"id": 7, "grade": "80", "score": 80.0}}
        entry = {"submission_id": 7, "expected_grade": "91",
                 "expected_score": 91.0}
        problems = check.grades_match(submissions, [entry])
        self.assertEqual(len(problems), 2)
        self.assertTrue(any("holds the grade" in problem for problem in problems))
        self.assertTrue(any("holds the score" in problem for problem in problems))

    def test_a_null_grade_is_not_an_explicit_zero(self) -> None:
        submissions = {7: {"id": 7, "grade": None, "score": None}}
        entry = {"submission_id": 7, "expected_grade": "0",
                 "expected_score": 0.0}
        problems = check.grades_match(submissions, [entry])
        self.assertTrue(problems)

    def test_a_missing_submission_is_found(self) -> None:
        entry = {"submission_id": 7, "expected_grade": "91",
                 "expected_score": 91.0}
        problems = check.grades_match({}, [entry])
        self.assertTrue(any("not in the port" in problem for problem in problems))

    def test_the_score_is_compared_as_a_number(self) -> None:
        submissions = {7: {"id": 7, "grade": "91", "score": 91.00}}
        entry = {"submission_id": 7, "expected_grade": "91",
                 "expected_score": 91.0}
        self.assertEqual(check.grades_match(submissions, [entry]), [])


class TheUploadClaim(unittest.TestCase):
    """The uploaded attachment is in the port, with the size it has."""

    def test_the_same_size_is_no_finding(self) -> None:
        attachments = {9: {"id": 9, "size": 42}}
        entry = {"attachment_id": 9, "content_size": 42}
        self.assertEqual(check.uploads_arrived(attachments, [entry]), [])

    def test_a_wrong_size_is_found(self) -> None:
        attachments = {9: {"id": 9, "size": 41}}
        entry = {"attachment_id": 9, "content_size": 42}
        problems = check.uploads_arrived(attachments, [entry])
        self.assertTrue(any("holds the size" in problem for problem in problems))

    def test_a_missing_attachment_is_found(self) -> None:
        entry = {"attachment_id": 9, "content_size": 42}
        problems = check.uploads_arrived({}, [entry])
        self.assertTrue(any("not in the port" in problem for problem in problems))


class TheDigestClaim(unittest.TestCase):
    """The bytes in the port hash to the bytes Canvas stored."""

    def objects(self, digest: str, size: int = 42) -> dict:
        return {"obj-1": {"digest": digest, "size": size, "tenant": "t",
                          "context": "submission:1"}}

    def test_the_same_digest_is_no_finding(self) -> None:
        digest = "a" * 64
        self.assertEqual(
            check.digests_match(self.objects(digest), self.objects(digest), []), [])

    def test_a_digest_that_differs_at_the_same_size_is_found(self) -> None:
        problems = check.digests_match(self.objects("a" * 64),
                                        self.objects("b" * 64), [])
        self.assertTrue(any("hashes to" in problem for problem in problems))

    def test_a_missing_object_is_found(self) -> None:
        problems = check.digests_match(self.objects("a" * 64), {}, [])
        self.assertTrue(any("was not imported" in problem for problem in problems))

    def test_the_uploaded_digest_is_the_one_that_was_uploaded(self) -> None:
        digest = "a" * 64
        uploads = [{"object_uuid": "obj-1", "content_sha256": digest}]
        self.assertEqual(
            check.digests_match(self.objects(digest), self.objects(digest), uploads),
            [])
        problems = check.digests_match(self.objects(digest),
                                        self.objects(digest),
                                        [{"object_uuid": "obj-1",
                                          "content_sha256": "c" * 64}])
        self.assertTrue(any("that was uploaded" in problem for problem in problems))


class TheReplayClaim(unittest.TestCase):
    """A replay changes nothing."""

    def state(self) -> dict:
        return {"state": {"users": [[1, ["A"]]]},
                "applications": [{"family": "users", "fingerprint": "a"}],
                "objects": {"obj-1": {"digest": "a" * 64, "size": 42}}}

    def test_an_unchanged_port_is_no_finding(self) -> None:
        self.assertEqual(check.replay_changed_nothing(self.state(), self.state()), [])

    def test_a_changed_row_is_found(self) -> None:
        after = self.state()
        after["state"]["users"] = [[1, ["B"]]]
        problems = check.replay_changed_nothing(self.state(), after)
        self.assertTrue(any("changed the state" in problem for problem in problems))

    def test_a_new_application_is_found(self) -> None:
        after = self.state()
        after["applications"].append({"family": "users", "fingerprint": "b"})
        problems = check.replay_changed_nothing(self.state(), after)
        self.assertTrue(any("changed the applications" in problem
                            for problem in problems))

    def test_a_changed_byte_is_found(self) -> None:
        after = self.state()
        after["objects"]["obj-1"]["digest"] = "b" * 64
        problems = check.replay_changed_nothing(self.state(), after)
        self.assertTrue(any("changed the objects" in problem for problem in problems))


class TheResumeClaim(unittest.TestCase):
    """The resumed port is the port a clean run produces."""

    def state(self) -> dict:
        return {"state": {"submissions": [[7, ["91", "91"]]]},
                "applications": [{"family": "submissions", "fingerprint": "a"}],
                "objects": {"obj-1": {"digest": "a" * 64, "size": 42}}}

    def test_the_same_state_is_no_finding(self) -> None:
        self.assertEqual(
            check.resume_matches_a_clean_run(self.state(), self.state()), [])

    def test_a_lost_row_is_found(self) -> None:
        clean = self.state()
        clean["state"]["submissions"] = []
        problems = check.resume_matches_a_clean_run(self.state(), clean)
        self.assertTrue(any("differs from a clean run" in problem
                            for problem in problems))

    def test_a_duplicated_application_is_found(self) -> None:
        clean = self.state()
        clean["applications"].append({"family": "submissions",
                                      "fingerprint": "a"})
        problems = check.resume_matches_a_clean_run(self.state(), clean)
        self.assertTrue(any("different set of family versions" in problem
                            for problem in problems))


class TheGuards(unittest.TestCase):
    """The check touches the disposable database and nothing else."""

    def test_a_database_that_is_not_the_replay_database_is_refused(self) -> None:
        with self.assertRaises(Exception):
            check.incremental_import.rehearsal.refuse_unless_ci_disposable(
                "postgres://canvas:canvas@localhost:5432/production",
                {"MIG16_IMPORT_DISPOSABLE": "1"})

    def test_a_database_without_the_acknowledgement_is_refused(self) -> None:
        with self.assertRaises(Exception):
            check.incremental_import.rehearsal.refuse_unless_ci_disposable(
                "postgres://canvas:canvas@localhost:5432/canvas_replay", {})

    def test_the_digest_of_the_bytes_is_the_reconcilers_own(self) -> None:
        # The check does not own a second notion of a byte digest: it uses
        # the reconciler's own function, the same one the gate uses.
        reconciler = sys.modules["attachments"]
        self.assertIs(check.object_bytes.attachments, reconciler)
        self.assertIs(check.object_bytes.attachments.sha256_and_size,
                      reconciler.sha256_and_size)


if __name__ == "__main__":
    unittest.main()
