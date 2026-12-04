#!/usr/bin/env python3
"""Dump the Canvas oracle's seeded rows as the replay seed.

The recorded corpus was captured against the seeded Canvas in
`canvas-boot/seed.rb`. The replay needs the same rows in the port's schema:
without them the port answers 404 where Canvas answered 200, and the replay
measures the seed instead of the port.

This script asks the oracle for the rows and writes them to
`tools/parity/replay-seed.json`, which `seed_replay_db.py` inserts. The
JSON is committed, so CI seeds the same rows without a Canvas instance.

Usage:
    dump_oracle_seed.py            # writes tools/parity/replay-seed.json
"""
from __future__ import annotations

import json
import pathlib
import subprocess
import sys
from datetime import datetime, timezone

HERE = pathlib.Path(__file__).resolve().parent
OUT = HERE / "replay-seed.json"

# The oracle's compose file, looked up so a worktree checkout finds the same
# oracle as the main one.
COMPOSE = None

# table -> (the columns the port's schema has, the Canvas columns behind
# them, the extra constant columns the port needs)
TABLES: dict[str, dict] = {
    "accounts": {
        # Canvas keeps the account settings in a YAML column; the port keeps
        # them as JSON. The recorded cases do not depend on them, and a
        # leftover from an earlier run would.
        #
        # The parent is the oracle's own value. It used to be rewritten here
        # (the parity account was re-parented under the site admin account) so
        # the port's account-scoped user removal - then a root-accounts-only
        # route that hard-deleted the user - could not take the parity
        # student with it. The port now follows Canvas' rule: the user is
        # looked up globally and the right is checked on the domain root
        # account (`app/controllers/users_controller.rb`, the `destroy`
        # action), so the parity teacher is refused with 403 and the student
        # survives. A dump that rewrites a value to work around a port
        # defect is worse than a stale dump: it looks right.
        "columns": ["id", "name", "parent_account_id", "workflow_state", "settings"],
        "canvas": "id, name, parent_account_id, workflow_state",
        "from": "accounts",
        "extra": {"settings": "{}"},
    },
    "users": {
        # Canvas keeps the email in the pseudonyms table; the port's schema
        # has it on the user row.
        "columns": ["id", "name", "sortable_name", "email", "password_hash", "role"],
        "canvas": "u.id, u.name, u.sortable_name, "
                  "coalesce((SELECT p.unique_id FROM pseudonyms p "
                  "WHERE p.user_id = u.id AND p.workflow_state <> 'deleted' "
                  "ORDER BY p.id LIMIT 1), 'user' || u.id || '@example.com') AS email",
        "from": "users u",
        "extra": {"password_hash": "not-a-real-hash", "role": "teacher"},
    },
    "courses": {
        "columns": ["id", "name", "course_code", "account_id", "created_at", "start_at",
                    "end_at", "default_view", "enrollment_term_id", "is_public", "root_account_id",
                    "uuid", "public_syllabus", "public_syllabus_to_auth", "is_public_to_auth_users",
                    "time_zone", "storage_quota", "workflow_state"],
        "canvas": "id, name, course_code, account_id, created_at, start_at, end_at, default_view, "
                  "enrollment_term_id, is_public, root_account_id, uuid, public_syllabus, "
                  "public_syllabus_to_auth, is_public_to_auth_users, time_zone, storage_quota",
        "from": "courses",
        "extra": {"course_code": "PARITY"},
    },
    "course_sections": {
        "columns": ["id", "course_id", "name", "workflow_state"],
        "canvas": "id, course_id, name, workflow_state",
        "from": "course_sections",
    },
    "enrollments": {
        # Canvas names the enrollment type; the port keeps the role. A preview
        # enrollment (StudentViewEnrollment) is not a student for Canvas's
        # submission summary, so it is not one in the port either.
        "columns": ["id", "user_id", "course_id", "role", "workflow_state", "type",
                    "course_section_id", "root_account_id", "role_id"],
        # The port keeps the role in its own column (`enrollments.role`), and
        # Canvas keeps it in the enrollment's type, so the role is the type
        # under the port's names.
        "canvas": "id, user_id, course_id, type, workflow_state, "
                  "CASE type WHEN 'TeacherEnrollment' THEN 'teacher' "
                  "WHEN 'TaEnrollment' THEN 'ta' WHEN 'DesignerEnrollment' THEN 'designer' "
                  "WHEN 'StudentViewEnrollment' THEN 'observer' ELSE 'student' END AS role, "
                  "course_section_id, root_account_id, role_id",
        "from": "enrollments",
        "role_from_type": True,
    },
    "account_users": {
        # The parity user administers the parity account, which is what the
        # account-scoped routes answer with.
        "columns": ["id", "account_id", "user_id", "role", "workflow_state"],
        "canvas": "id, account_id, user_id, "
                  "(SELECT r.name FROM roles r WHERE r.id = role_id) AS role, "
                  "workflow_state",
        "from": "account_users",
    },
    "role_overrides": {
        # The oracle denied the destructive permissions to the account admin
        # role and to the teacher role, so that the corpus' own DELETE routes
        # could not take a seeded resource (and every read route that points
        # at it) with it. Enrollment role IDs are copied from Canvas, so
        # keep those override IDs in the same ID space. Account membership
        # carries only a role name; the permission layer uses built-in 6
        # for AccountAdmin and therefore needs that one translation.
        "columns": ["id", "permission", "enabled", "locked", "context_type",
                    "context_id", "role_id"],
        "canvas": "id, permission, enabled, locked, context_type, context_id, "
                  "CASE role_id "
                  "WHEN (SELECT r.id FROM roles r WHERE r.name = 'AccountAdmin' "
                  "ORDER BY r.id LIMIT 1) THEN 6 "
                  "ELSE role_id END AS role_id",
        "from": "role_overrides",
    },
    "group_categories": {
        "columns": ["id", "course_id", "account_id", "name", "role", "context_type",
                    "context_id", "workflow_state", "created_at"],
        "canvas": "id, "
                  "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                  "(SELECT a.root_account_id FROM accounts a "
                  "WHERE a.id = group_categories.context_id) AS account_id, "
                  "name, role, context_type, context_id, workflow_state, created_at",
        "from": "group_categories",
    },
    "groups": {
        "columns": ["id", "course_id", "name", "group_category_id", "description",
                    "workflow_state", "join_level", "is_public", "max_membership",
                    "members_count", "storage_quota_mb", "context_type",
                    "context_name", "role", "created_at"],
        "canvas": "id, "
                  "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                  "name, group_category_id, description, workflow_state, join_level, "
                  "is_public, max_membership, "
                  "(SELECT count(*) FROM group_memberships gm "
                  "WHERE gm.group_id = groups.id AND gm.workflow_state <> 'deleted') "
                  "AS members_count, "
                  "coalesce(storage_quota / 1048576, 0) AS storage_quota_mb, "
                  "context_type, "
                  "(SELECT c.name FROM courses c WHERE c.id = groups.context_id) "
                  "AS context_name, "
                  "(SELECT gc.role FROM group_categories gc "
                  "WHERE gc.id = groups.group_category_id) AS role, created_at",
        "from": "groups",
    },
    "group_memberships": {
        "columns": ["id", "group_id", "user_id", "workflow_state", "moderator",
                    "created_at"],
        "canvas": "id, group_id, user_id, workflow_state, moderator, created_at",
        "from": "group_memberships",
    },
    "folders": {
        "columns": ["id", "name", "full_name", "context_type", "context_id",
                    "parent_folder_id", "workflow_state", "position", "created_at"],
        "canvas": "id, name, full_name, context_type, context_id, parent_folder_id, "
                  "workflow_state, coalesce(position, 1) AS position, created_at",
        "from": "folders",
    },
    "assignments": {
        # Canvas keeps the course in the assignment's context.
        "columns": ["id", "course_id", "title", "points_possible", "workflow_state"],
        "canvas": "id, context_id AS course_id, title, points_possible, workflow_state",
        "from": "assignments",
    },
    "submissions": {
        "columns": ["id", "assignment_id", "user_id", "body", "score", "submitted_at",
                    "submission_type", "attempt", "workflow_state", "excused", "late",
                    "anonymous_id", "created_at", "updated_at"],
        # `excused` is dumped raw, not coalesced: Canvas' column is nullable
        # (`db/migrate/*_create_submissions.rb`) and the API answers the raw
        # value (`lib/api/v1/submission.rb:222`), so a submission that was
        # never excused reads null. Coalescing it to false hid that state.
        "canvas": "id, assignment_id, user_id, body, score, submitted_at, "
                  "submission_type, attempt, workflow_state, "
                  "excused, "
                  # Canvas computes `late` from the late policy and no
                  # longer stores the column; the port keeps it, and the
                  # parity submissions are on time.
                  "false AS late, "
                  "anonymous_id, created_at, updated_at",
        "from": "submissions",
    },
    "submission_comments": {
        # The recorded comment cases ask for comments 1, 2 and 3 of the
        # parity submission. Without the rows the port answers 404 where
        # Canvas answered 200/403/200: the seed carried no submission_comments
        # at all, so the port measured the seed instead of the port.
        "columns": ["id", "submission_id", "author_id", "comment", "workflow_state",
                    "created_at", "updated_at", "edited_at"],
        "canvas": "id, submission_id, author_id, comment, workflow_state, "
                  "created_at, updated_at, edited_at",
        "from": "submission_comments",
    },
    "discussion_topics": {
        "columns": ["id", "course_id", "title", "message", "workflow_state",
                    "discussion_type", "user_id", "pinned", "locked", "created_at",
                    "updated_at"],
        "canvas": "id, context_id AS course_id, title, message, workflow_state, "
                  "discussion_type, user_id, coalesce(pinned, false) AS pinned, "
                  "coalesce(locked, false) AS locked, created_at, updated_at",
        "from": "discussion_topics",
    },
    "discussion_entries": {
        "columns": ["id", "topic_id", "parent_id", "user_id", "message",
                    "workflow_state", "created_at", "updated_at"],
        "canvas": "id, discussion_topic_id AS topic_id, parent_id, user_id, message, "
                  "workflow_state, created_at, updated_at",
        "from": "discussion_entries",
    },
    "discussion_topic_summaries": {
        "columns": ["id", "discussion_topic_id", "user_id", "llm_config_version",
                    "dynamic_content_hash", "summary", "parent_id", "locale",
                    "created_at", "updated_at"],
        "canvas": "id, discussion_topic_id, user_id, llm_config_version, "
                  "dynamic_content_hash, summary, parent_id, locale, "
                  "created_at, updated_at",
        "from": "discussion_topic_summaries",
    },
    "calendar_events": {
        "columns": ["id", "course_id", "user_id", "title", "description", "start_at",
                    "end_at", "workflow_state", "location_name", "created_at",
                    "updated_at"],
        "canvas": "id, "
                  "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                  "user_id, title, description, start_at, end_at, workflow_state, "
                  "location_name, created_at, updated_at",
        "from": "calendar_events",
    },
    "external_tools": {
        "columns": ["id", "name", "description", "url", "domain", "consumer_key",
                    "privacy_level", "workflow_state", "course_id", "account_id",
                    "context_type", "context_id", "tool_type", "lti_version",
                    "enabled", "visible", "created_at", "updated_at"],
        "canvas": "id, name, description, url, domain, consumer_key, privacy_level, "
                  "workflow_state, "
                  "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                  "(SELECT a.root_account_id FROM accounts a "
                  "WHERE a.id = external_tools.context_id) AS account_id, "
                  "context_type, context_id, tool_type, lti_version, "
                  "coalesce(enabled, true) AS enabled, "
                  "coalesce(visible, true) AS visible, created_at, updated_at",
        "from": "external_tools",
    },
    "files": {
        # Canvas calls them attachments and keeps the course in the folder the
        # attachment hangs in. context_type/context_id are Canvas' own
        # polymorphic context (`attachments.context_type`); they decide the
        # delete policy (`app/models/attachment.rb:1501-1506` asks the
        # *context* for manage_files_delete, and a Folder context never
        # grants it — `app/models/folder.rb:596-635`), so the seed must carry
        # them or the port cannot reproduce a Canvas denial. modified_at is
        # what `attachment_json` reports (`attachment.modified_at ||
        # attachment.updated_at`, lib/api/v1/attachment.rb:136) and Canvas
        # sets it at creation (lib/api/v1/attachment.rb:445), so the seed
        # carries it or the show's body drifts.
        "columns": ["id", "course_id", "uploader_id", "filename", "display_name",
                    "content_type", "size", "folder", "folder_id", "uuid",
                    "workflow_state", "created_at", "updated_at", "modified_at",
                    "context_type", "context_id"],
        "canvas": "id, "
                  "(SELECT f.context_id FROM folders f WHERE f.id = attachments.context_id) "
                  "AS course_id, user_id AS uploader_id, filename, display_name, "
                  "content_type, size, NULL AS folder, folder_id, uuid, "
                  "workflow_state, created_at, updated_at, modified_at, "
                  "context_type, context_id",
        "from": "attachments",
        "extra": {"folder": "course files"},
    },
    "learning_outcomes": {
        "columns": ["id", "title", "short_description", "description", "display_name",
                    "workflow_state", "context_id", "context_type", "created_at",
                    "updated_at"],
        "canvas": "id, title, short_description, description, display_name, "
                  "workflow_state, context_id, context_type, created_at, updated_at",
        "from": "learning_outcomes",
    },
    "versions": {
        # Canvas stores the snapshot as Ruby's YAML; the port stores the same
        # state as JSON (`migration/crates/star-db/migrations/0281_*`: the
        # writer stores `to_jsonb(NEW)::text`, and the route reads the
        # snapshot back with serde_json). The dump converts the YAML to the
        # port's JSON so the seed holds the snapshot the port reads.
        "columns": ["id", "versionable_id", "versionable_type", "number",
                    "yaml", "created_at"],
        "canvas": "id, versionable_id, versionable_type, number, yaml, created_at",
        "from": "versions",
        "convert": {"yaml": "snapshot_to_json"},
    },
    "submission_versions": {
        # The index the gradebook history's `feed` reads: one row per version
        # of a submission in a context.
        "columns": ["id", "context_id", "context_type", "version_id", "user_id",
                    "assignment_id", "root_account_id", "created_at", "updated_at"],
        "canvas": "id, context_id, context_type, version_id, user_id, "
                  "assignment_id, root_account_id, created_at, updated_at",
        "from": "submission_versions",
    },
    "outcome_groups": {
        "columns": ["id", "course_id", "context_type", "context_id",
                    "parent_outcome_group_id", "title", "description",
                    "workflow_state", "created_at", "updated_at"],
        # Canvas' root outcome group has no context at all; the port names
        # that scope `Global` with context id 0, which is what its global
        # routes look for (`WHERE context_type = 'Global' AND context_id = 0`).
        "canvas": "id, "
                  "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                  "CASE WHEN context_type IS NULL THEN 'Global' ELSE context_type END AS context_type, "
                  "CASE WHEN context_type IS NULL THEN 0 ELSE context_id END AS context_id, "
                  "learning_outcome_group_id AS parent_outcome_group_id, "
                  "title, description, workflow_state, created_at, updated_at",
        "from": "learning_outcome_groups",
    },
    "outcome_links": {
        # Canvas keeps an outcome's link to a group in `content_tags`
        # (`app/models/learning_outcome_group.rb:82-95`: the link's
        # `associated_asset` is the group), not in a table of its own.
        "columns": ["id", "outcome_id", "outcome_group_id", "context_type",
                    "context_id", "workflow_state"],
        # The link's id is the port's own row id (Canvas keeps the link in
        # a content tag, whose id is Canvas'), so the dump numbers the rows
        # the port numbers them by: the outcome, then the group.
        "canvas": "row_number() OVER (ORDER BY content_id, associated_asset_id) AS id, "
                  "content_id AS outcome_id, "
                  "associated_asset_id AS outcome_group_id, "
                  "context_type, context_id, workflow_state",
        "from": "content_tags WHERE tag_type = 'learning_outcome_association' "
                "AND content_type = 'LearningOutcome'",
    },
    "rubrics": {
        "columns": ["id", "course_id", "title", "points_possible", "workflow_state",
                    "created_at", "updated_at"],
        "canvas": "id, context_id AS course_id, title, points_possible, "
                  "workflow_state, created_at, updated_at",
        "from": "rubrics",
    },
    "rubric_associations": {
        "columns": ["id", "rubric_id", "association_id", "association_type",
                    "context_id", "context_type", "title", "purpose", "bookmarked",
                    "use_for_grading", "workflow_state"],
        "canvas": "id, rubric_id, association_id, association_type, context_id, "
                  "context_type, title, purpose, coalesce(bookmarked, true) AS bookmarked, "
                  "use_for_grading, workflow_state",
        "from": "rubric_associations",
    },
    "lti_registrations": {
        "columns": ["id", "account_id", "root_account_id", "name", "description",
                    "lti_version", "workflow_state", "configuration", "created_at",
                    "updated_at"],
        "canvas": "id, account_id, root_account_id, name, description, lti_version, "
                  "workflow_state, configuration, created_at, updated_at",
        "from": "lti_registrations",
    },
    "pages": {
        # Canvas calls them wiki pages and knows the front page through the
        # wiki it belongs to.
        "columns": ["id", "course_id", "title", "body", "url", "workflow_state",
                    "editing_roles", "front_page", "created_at", "updated_at"],
        "canvas": "id, context_id AS course_id, title, body, url, workflow_state, "
                  "editing_roles, "
                  "CASE WHEN (SELECT w.front_page_id FROM wikis w "
                  "WHERE w.id = wiki_pages.wiki_id) = wiki_pages.id THEN true "
                  "ELSE false END AS front_page, created_at, updated_at",
        "from": "wiki_pages",
    },
    "page_revisions": {
        "columns": ["id", "page_id", "revision_id", "title", "body", "url", "user_id",
                    "created_at", "updated_at"],
        "canvas": "id, page_id, revision_id, title, body, url, user_id, "
                  "created_at, updated_at",
        "from": "page_revisions",
    },
}

# The ids the recorded corpus refers to. The oracle has more rows (the
# bootstrap data), and those are not what the cases ask about.
KEEP_IDS = {
    "accounts": [1, 4, 5, 6, 7],
    "users": [1, 2, 3, 4, 5, 6, 7, 8, 9],
    "courses": [1, 2, 3, 4, 5],
    "course_sections": [1, 2, 3],
    "enrollments": [9, 10, 11, 12],
    "account_users": [1],
    "role_overrides": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
    "group_categories": [1],
    "groups": [1],
    "group_memberships": [1, 2],
    "folders": [1, 2, 4, 7],
    "assignments": [1],
    "submissions": [14, 15],
    "submission_comments": [1, 2, 3],
    "discussion_topics": [1],
    "discussion_entries": [1],
    "discussion_topic_summaries": [1],
    "calendar_events": [1],
    "external_tools": [1],
    "files": [7],
    "learning_outcomes": [1, 2, 3, 4],
    "outcome_groups": [1, 2, 3, 4],
    "outcome_links": [3, 6, 9, 11, 13],
    "versions": [8, 15, 70, 71],
    "submission_versions": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    "rubrics": [1],
    "rubric_associations": [1],
    "lti_registrations": [5],
    "pages": [5],
    "page_revisions": [1],
}


# ---------------------------------------------------------------------------
# The snapshot conversion
# ---------------------------------------------------------------------------

def _yaml_loader():
    """Ruby's YAML, with the two Rails objects Canvas' snapshots carry.

    PyYAML is imported here and not at the top: only the snapshot conversion
    needs it, and the tools that only read the dump tool's specs (the audit's
    lint) must run without it.
    """
    import yaml

    class CanvasYaml(yaml.SafeLoader):
        pass

    def time_with_zone(loader, node):
        # `ActiveSupport::TimeWithZone` serialises as {utc:, zone:, time:};
        # the instant is the `time` value.
        mapping = loader.construct_mapping(node, deep=True)
        return mapping.get("time") or mapping.get("utc")

    def time_zone(loader, node):
        mapping = loader.construct_mapping(node, deep=True)
        return mapping.get("name")

    CanvasYaml.add_constructor(
        "!ruby/object:ActiveSupport::TimeWithZone", time_with_zone)
    CanvasYaml.add_constructor(
        "!ruby/object:ActiveSupport::TimeZone", time_zone)
    return CanvasYaml


def _iso(value):
    """A timestamp in Canvas' own shape: `2026-11-27T14:51:04Z`."""
    if value is None:
        return None
    if isinstance(value, datetime):
        return value.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    return str(value)


def snapshot_to_json(text: str) -> str:
    """A Canvas version snapshot, as the port stores it.

    Canvas writes the snapshot as Ruby's YAML; the port writes and reads it
    as JSON (`migration/crates/star-db/migrations/0281_*`), so the dump
    converts. The values are the oracle's own - the recording read them from
    there - and the timestamps become the instant Canvas' API renders.
    """
    if not text:
        return text
    import yaml

    data = yaml.load(text, Loader=_yaml_loader()) or {}
    if not isinstance(data, dict):
        return json.dumps(data)
    out = {}
    for key, value in data.items():
        out[key] = _iso(value) if isinstance(value, datetime) else value
    return json.dumps(out, sort_keys=True)


CONVERTERS = {"snapshot_to_json": snapshot_to_json}


def psql(sql: str) -> str:
    """Ask the oracle for rows."""
    sys.path.insert(0, str(HERE))
    import oracle_tool

    return oracle_tool.psql(sql)


def main() -> int:
    seed: dict[str, list[dict]] = {}
    for table, spec in TABLES.items():
        ids = KEEP_IDS.get(table, [])
        if not ids:
            continue
        id_list = ",".join(str(i) for i in ids)
        rows = psql(
            f"SELECT coalesce(json_agg(t), '[]'::json) FROM "
            f"(SELECT {spec['canvas']} FROM {spec['from']} WHERE id IN ({id_list}) ORDER BY id) t"
        )
        parsed = json.loads(rows)
        extra = spec.get("extra", {})
        out = []
        for row in parsed:
            record = dict(row)
            if spec.get("role_from_type"):
                # The Canvas enrollment type is the port's `type` column; the
                # copy under `enrollment_type` is what the role is mapped from.
                enrollment_type = record.pop("enrollment_type", "") or ""
                record["role"] = {
                    "TeacherEnrollment": "teacher",
                    "TaEnrollment": "ta",
                    "DesignerEnrollment": "designer",
                    # A preview enrollment is not a student enrollment.
                    "StudentViewEnrollment": "observer",
                    "StudentEnrollment": "student",
                }.get(enrollment_type, "student")
            for key, value in extra.items():
                if record.get(key) is None:
                    record[key] = value
            for column, converter_name in (spec.get("convert") or {}).items():
                convert = CONVERTERS.get(converter_name)
                if convert and isinstance(record.get(column), str):
                    record[column] = convert(record[column])
            out.append(record)
        seed[table] = {"columns": spec["columns"], "rows": out}
        print(f"{table}: {len(out)} row(s)")

    OUT.write_text(json.dumps(seed, indent=1, sort_keys=True) + "\n")
    print(f"wrote {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
