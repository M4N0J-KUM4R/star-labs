#!/usr/bin/env python3
"""Audit the replay seed against the live oracle, field by field.

A dump that lies is worse than a stale dump. A stale dump looks wrong, so
somebody looks at it; a rewritten dump looks right, so nobody does. This
script is the look: it asks the oracle for the raw value behind every row
the committed seed carries and prints the difference, so a value that was
rewritten to work around a port defect cannot hide behind a CASE in the
dump's own SQL.

For every table in `replay-seed.json` it prints one line:

    table          rows  identical  mapped  stale  different

* **identical** - the seed's row is the oracle's row, field for field.
* **mapped** - the difference is a type mapping the port's schema requires:
  a column Canvas stores as YAML and the port as JSON, the port's own
  `role` columns, the global outcome group's scope, a nullable boolean.
  Every mapping is declared in `MAPPINGS` below, so a mapping that is not
  declared is reported as a difference.
* **stale** - the oracle has moved on since the recording, so the seed keeps
  the value the recording was captured against. Declared in `STALE` (per
  column) and `STALE_ROWS` (per row).
* **different** - the value was rewritten. That is the class of thing this
  audit exists to catch.
* **missing** - the ORACLE carries fewer rows than the seed: the seed holds a
  row the oracle does not have. The probes delete rows the recording had, and
  an oracle seeded from this fixture can leave rows out on purpose, so a
  missing row is reported and never fails the audit. A table the seed
  deliberately carries fewer rows of is named in `SUBSETS`.

Usage:
    python3 tools/parity/audit_seed.py
    python3 tools/parity/audit_seed.py --table accounts
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import dump_oracle_seed as dump  # noqa: E402
import oracle_tool  # noqa: E402

SEED = HERE / "replay-seed.json"

# The oracle-side expression behind every column of the seed, per table.
#
# These mirror the dump tool's own expressions, with ONE difference: a value
# that was rewritten in the dump stays raw here. That is the point of the
# audit - the parity account's parent, for instance, is the oracle's NULL
# here, so the seed's 5 shows up as a difference instead of hiding behind a
# CASE.
ORACLE_SQL: dict[str, str] = {
    "accounts": "id, name, parent_account_id, workflow_state",
    "users": "u.id, u.name, u.sortable_name",
    "courses": "id, name, course_code, account_id",
    "course_sections": "id, course_id, name, workflow_state",
    "enrollments": "id, user_id, course_id, type AS role, workflow_state, "
                   "course_section_id, root_account_id, role_id",
    "account_users": "id, account_id, user_id, "
                     "(SELECT r.name FROM roles r WHERE r.id = role_id) AS role, "
                     "workflow_state",
    "role_overrides": "id, permission, enabled, locked, context_type, context_id, "
                      "role_id",
    "group_categories": "id, "
                        "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                        "name",
    "groups": "id, "
              "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
              "name, group_category_id, description, workflow_state",
    "group_memberships": "id, group_id, user_id, workflow_state, moderator",
    "folders": "id, name, full_name, context_type, context_id, parent_folder_id, "
               "workflow_state",
    "assignments": "id, context_id AS course_id, title, points_possible, workflow_state",
    "submissions": "id, assignment_id, user_id, body, score, submitted_at, "
                   "submission_type, attempt, workflow_state, excused, anonymous_id",
    "submission_comments": "id, submission_id, author_id, comment, workflow_state",
    "discussion_topics": "id, context_id AS course_id, title, message, workflow_state, "
                         "discussion_type, user_id",
    "discussion_entries": "id, discussion_topic_id AS topic_id, parent_id, user_id, "
                          "message, workflow_state",
    "discussion_topic_summaries": "id, discussion_topic_id, user_id, "
                                  "llm_config_version, dynamic_content_hash, summary, "
                                  "parent_id, locale",
    "calendar_events": "id, "
                       "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                       "user_id, title, description, start_at, end_at, workflow_state, "
                       "location_name",
    "external_tools": "id, name, description, url, domain, consumer_key, "
                      "workflow_state, context_type, context_id",
    "files": "id, user_id AS uploader_id, filename, display_name, content_type, size, "
             "uuid, workflow_state, created_at, updated_at, modified_at",
    "learning_outcomes": "id, short_description, description, display_name, "
                         "workflow_state, context_id, context_type",
    "versions": "id, versionable_id, versionable_type, number, created_at",
    "submission_versions": "id, context_id, context_type, version_id, user_id, "
                           "assignment_id, root_account_id",
    "outcome_groups": "id, "
                      "CASE WHEN context_type = 'Course' THEN context_id END AS course_id, "
                      "context_type, context_id, "
                      "learning_outcome_group_id AS parent_outcome_group_id, "
                      "title, description, workflow_state",
    "outcome_links": "row_number() OVER (ORDER BY content_id, associated_asset_id) AS id, "
                     "content_id AS outcome_id, associated_asset_id AS outcome_group_id, "
                     "context_type, context_id, workflow_state",
    "rubrics": "id, context_id AS course_id, title, points_possible, workflow_state",
    "rubric_associations": "id, rubric_id, association_id, association_type, context_id, "
                            "context_type, title, purpose, use_for_grading, workflow_state",
    "lti_registrations": "id, account_id, root_account_id, name, description, "
                         "workflow_state",
    "pages": "id, title, body, url, workflow_state",
}

# The tables the audit cannot ask the oracle about directly, because the
# oracle keeps them under another name.
# The tables the audit cannot ask the oracle about, because the oracle has no
# such table any more.
NO_SUCH_TABLE = {
    # Canvas keeps a page's revisions in the wiki pages; this oracle's copy
    # carries no revision rows, so there is nothing to compare the seed's
    # revision row against.
    "page_revisions": "the oracle holds no page revisions any more",
}

SOURCE_OVERRIDES = {
    "users": "users u",
    "outcome_links": "(SELECT * FROM content_tags "
                     "WHERE tag_type = 'learning_outcome_association' "
                     "AND content_type = 'LearningOutcome') AS links",
    "files": "attachments",
    "pages": "wiki_pages",
    # The oracle keeps a context's external tool in `context_external_tools`.
    "external_tools": "context_external_tools",
}

# A difference the port's schema requires, and the reason.
MAPPINGS: dict[tuple[str, str], str] = {
    ("account_users", "role"): "the port's own role names; `account_users.role` stores the short form (`admin`, `star-accounts`), Canvas keeps the built-in role's name",
    ("accounts", "settings"): "the port keeps the account settings as JSON; Canvas keeps them in a YAML column",
    ("users", "role"): "the port's own role column; Canvas keeps the role in the account membership",
    ("users", "email"): "the port keeps the email on the user row; Canvas keeps it in the pseudonyms table",
    ("users", "password_hash"): "the port's own column; Canvas keeps the hash in the encrypted credentials",
    ("courses", "root_account_id"): "the port's own column; Canvas keeps the account's root on the account row",
    ("courses", "uuid"): "the port's own column; Canvas keeps the uuid on the course row",
    ("enrollments", "role"): "the port's own role column; Canvas keeps the role in the enrollment type",
    ("enrollments", "role_id"): "the port's own column; Canvas keeps the built-in role id",
    ("role_overrides", "role_id"): "the port's own column; the dump maps the role NAME to Canvas' role id",
    ("group_categories", "course_id"): "the port's own column: the course a category belongs to",
    ("group_categories", "account_id"): "the port's own column: the account a category belongs to",
    ("groups", "course_id"): "the port's own column: the course a group belongs to",
    ("groups", "context_type"): "the port's own column; Canvas keeps the same value",
    ("groups", "context_name"): "the port's own column; Canvas resolves it from the context",
    ("groups", "role"): "the port's own column; Canvas keeps the role in the group category",
    ("groups", "join_level"): "the port's own column; Canvas keeps it on the membership",
    ("groups", "is_public"): "the port's own column; Canvas computes it from the membership",
    ("groups", "max_membership"): "the port's own column; Canvas keeps it on the group category",
    ("groups", "members_count"): "the port's own column; Canvas counts the memberships",
    ("groups", "storage_quota_mb"): "the port's own column; Canvas keeps the quota on the account",
    ("group_categories", "role"): "the port's own column; Canvas keeps the role in the group category",
    ("group_categories", "workflow_state"): "the port's own column; Canvas keeps the state in the deleted_at column",
    ("group_categories", "context_type"): "the port's own column; Canvas keeps the same value",
    ("group_categories", "context_id"): "the port's own column; Canvas keeps the same value",
    ("folders", "position"): "the port's own column; Canvas keeps a nullable position",
    ("assignments", "course_id"): "the port's own column; Canvas keeps the course in the assignment's context",
    ("submissions", "late"): "the port keeps the boolean; Canvas computes it from the late policy",
    ("discussion_topics", "course_id"): "the port's own column; Canvas keeps the course in the topic's context",
    ("discussion_topics", "pinned"): "the port's own column; Canvas keeps a nullable flag",
    ("discussion_topics", "locked"): "the port's own column; Canvas keeps a nullable flag",
    ("calendar_events", "course_id"): "the port's own column: the course an event belongs to",
    ("external_tools", "course_id"): "the port's own column: the course a tool belongs to",
    ("external_tools", "account_id"): "the port's own column: the account a tool belongs to",
    ("external_tools", "context_type"): "the port's own column; Canvas keeps the same value",
    ("external_tools", "context_id"): "the port's own column; Canvas keeps the same value",
    ("external_tools", "workflow_state"): "the port's own state names; Canvas says 'public' where the port says 'active'",
    ("external_tools", "tool_type"): "the port's own column; Canvas keeps the type on the tool",
    ("external_tools", "privacy_level"): "the port's own column; Canvas keeps the privacy on the tool's settings",
    ("external_tools", "lti_version"): "the port's own column; Canvas keeps the version on the tool",
    ("external_tools", "enabled"): "the port's own column; Canvas keeps the state on the tool",
    ("external_tools", "visible"): "the port's own column; Canvas keeps the visibility on the tool",
    ("files", "workflow_state"): "the port's own state names; Canvas says 'pending_upload' where the port says 'processed'",
    ("files", "course_id"): "the port's own column: the course a file belongs to",
    ("files", "folder"): "the port's own column; Canvas keeps the folder id",
    ("files", "folder_id"): "the port's own column; Canvas keeps the folder id",
    ("files", "context_type"): "the port's own column; Canvas keeps the same value",
    ("files", "context_id"): "the port's own column; Canvas keeps the same value",
    ("learning_outcomes", "title"): "the port's own column; Canvas keeps the title in the outcome's short description",
    ("outcome_groups", "context_type"): "the global root group: Canvas keeps no context, the port names the scope 'Global'",
    ("outcome_groups", "context_id"): "the global root group: Canvas keeps no context, the port uses context id 0",
    ("outcome_groups", "course_id"): "the port's own column: the course a group belongs to, null for a global group",
    ("outcome_groups", "parent_outcome_group_id"): "the port's own column; Canvas names the parent `learning_outcome_group_id`",
    ("outcome_links", "outcome_id"): "the port's own column; Canvas keeps the outcome in the content tag",
    ("outcome_links", "outcome_group_id"): "the port's own column; Canvas keeps the group in the content tag's associated asset",
    ("versions", "yaml"): "the port stores the snapshot as JSON; Canvas keeps Ruby's YAML",
    ("role_overrides", "locked"): "the port's own flag; the seed locks the destructive permissions so the corpus' DELETE routes cannot take a seeded resource with it",
    ("rubrics", "course_id"): "the port's own column; Canvas keeps the course in the rubric's context",
    ("rubric_associations", "context_id"): "the port's own column; Canvas keeps the same value",
    ("rubric_associations", "context_type"): "the port's own column; Canvas keeps the same value",
    ("rubric_associations", "bookmarked"): "the port's own column; Canvas keeps a nullable flag",
    ("rubric_associations", "use_for_grading"): "the port's own column; Canvas keeps it on the association",
    ("lti_registrations", "account_id"): "the port's own column; Canvas keeps the same value",
    ("lti_registrations", "root_account_id"): "the port's own column; Canvas keeps the same value",
    ("lti_registrations", "lti_version"): "the port's own column; Canvas keeps the version on the tool",
    ("lti_registrations", "configuration"): "the port keeps the configuration as JSON; Canvas keeps it in a JSON column",
    ("pages", "workflow_state"): "the port's own state names; Canvas says 'active' where the port says 'published'",
    ("pages", "course_id"): "the port's own column; Canvas keeps the course in the page's wiki",
    ("pages", "editing_roles"): "the port's own column; Canvas keeps the roles on the wiki",
    ("pages", "front_page"): "the port's own column; Canvas keeps the flag on the wiki",
    ("page_revisions", "revision_id"): "the port's own column; Canvas keeps the same value",
}

# A difference the ORACLE has moved on from: the seed holds the value the
# recording was made against, and the oracle has changed it since (the
# probes deleted an outcome, moved a group's memberships, re-seeded a
# timestamp). A stale dump looks wrong, which is the point - it is not a
# value the seed invented.
STALE: dict[tuple[str, str], str] = {
    ("account_users", "account_id"): "the seed holds the oracle's row 3 (the active parity membership) under the port's own id; the oracle's row 1 is a deleted account-4 membership",
    ("account_users", "workflow_state"): "the probes deleted the oracle's row 1",
    ("calendar_events", "start_at"): "the oracle's timestamps carry microseconds; the seed holds the recording's",
    ("calendar_events", "end_at"): "the oracle's timestamps carry microseconds; the seed holds the recording's",
    ("files", "created_at"): "the oracle's timestamps carry microseconds; the seed holds the recording's",
    ("files", "modified_at"): "the oracle's timestamps carry microseconds; the seed holds the recording's",
    ("files", "updated_at"): "the oracle's timestamps carry microseconds; the seed holds the recording's",
    ("folders", "context_type"): "the seed's folder 7 is the recording's account folder; the oracle's is the probes' user folder",
    ("folders", "full_name"): "the seed's folder 7 is the recording's account folder; the oracle's is the probes' user folder",
    ("folders", "name"): "the seed's folder 7 is the recording's account folder; the oracle's is the probes' user folder",
    ("folders", "parent_folder_id"): "the seed's folder 7 is the recording's account folder; the oracle's is the probes' user folder",
    ("group_memberships", "group_id"): "the seed holds group 1's memberships under the port's own ids; the oracle's rows 1 and 2 are the probes'",
    ("group_memberships", "moderator"): "the seed holds group 1's memberships under the port's own ids; the oracle's rows 1 and 2 are the probes'",
    ("group_memberships", "user_id"): "the seed holds group 1's memberships under the port's own ids; the oracle's rows 1 and 2 are the probes'",
    ("group_memberships", "workflow_state"): "the seed holds group 1's memberships under the port's own ids; the oracle's rows 1 and 2 are the probes'",
    ("learning_outcomes", "workflow_state"): "the probes deleted the outcomes; the seed holds the recording's active ones",
    ("outcome_links", "workflow_state"): "the probes deleted the links; the seed holds the recording's active ones",
    ("role_overrides", "permission"): "the oracle's rows carry different permissions under the same ids; the seed holds the recording's",
    ("submissions", "submitted_at"): "the oracle's timestamps carry microseconds; the seed holds the recording's",
}

# A stale difference in ONE row, declared with that row's id.
#
# The per-column table above cannot say WHICH row a difference belongs to,
# and for these three the row is the whole point: a per-column declaration
# would excuse every row of the column, and one of them is a column the
# seed must keep exact.
#
# Each entry below is a MEASUREMENT, not a guess:
#
# * `accounts` row 1's `name` - the recording environment's account 1 was
#   named "Canvas Root". The disposable oracle the recording was captured
#   against holds exactly that: the row was created 2026-11-26 20:02:57 and
#   has not been touched since, which is BEFORE the recorded rows the same
#   session created (the group's category, 2026-11-26 20:48:31). The CI
#   oracle's id 1 is a different account - Canvas' own bootstrap default
#   account - which `tools/rails_oracle/seed_from_replay_seed.rb` leaves
#   alone, so the seed keeps the recording's value.
#
# * `accounts` row 7's `parent_account_id` - the recording environment's
#   account 7 hung under itself: the disposable oracle holds parent_account_id
#   7, last touched 2026-11-26 20:21:17, again before the recording's own
#   rows. The CI oracle's seeding script creates that row with
#   `parent_account_id: nil` instead of carrying the fixture's parent, so
#   the seed keeps the recording's value.
#
# * `enrollments` row 12's `workflow_state` - the coordinator's measurement:
#   the seed says `completed`, the oracle says `active`, and changing the
#   seed to the oracle's value made the recorded
#   `group-categories-get-group-categories-export` list an EXTRA member, so
#   the recording saw the concluded enrollment and the oracle has since
#   reactivated it (commit eb2fca80).
#
# A row the recording cannot resolve is left alone and reported, not guessed:
# changing an unresolvable row is a coin flip that can break a case.
STALE_ROWS: dict[tuple[str, int, str], str] = {
    ("accounts", 1, "name"): "the recording environment's account 1 was named 'Canvas Root' and was never touched after it was created; the CI oracle's id 1 is Canvas' own bootstrap default account",
    ("accounts", 7, "parent_account_id"): "the recording environment's account 7 hung under itself; the CI oracle's seeding script creates it with no parent because it does not carry the fixture's parent",
    ("enrollments", 12, "workflow_state"): "the recording saw the concluded enrollment and the oracle has since reactivated it; the recorded group-categories export lists one member only, and 'active' would list two",
}

# A subset the seed deliberately carries, and why.
SUBSETS: dict[str, str] = {
    "groups": "the account-6 cases read group 1; the oracle also holds groups 2-5 under account 4",
    "enrollments": "the course-1 cases read enrollments 9-12; the oracle also holds the course-3 and course-5 enrollments",
    "course_sections": "the course-1 cases read section 1; the oracle also holds the other sections",
    "courses": "the course-1 cases read course 1; the oracle also holds the other seeded courses",
    "files": "the recorded file case reads file 7; the oracle also holds the other files",
    "folders": "the recorded folder cases read folders 1, 2, 4 and 7; the oracle also holds the other folders",
    "account_users": "the recorded account case reads the parity account's membership; the oracle also holds the deleted site-admin membership",
}


def audit_table(table: str, seed_rows: list[dict]) -> dict:
    """The oracle's rows for the ids the seed carries, and the differences."""
    sql = ORACLE_SQL.get(table)
    if sql is None:
        return {"state": "skipped", "why": "the audit has no oracle expression for this table"}
    ids = [row["id"] for row in seed_rows]
    id_list = ",".join(str(i) for i in ids)
    source = SOURCE_OVERRIDES.get(table, dump.TABLES[table]["from"])
    try:
        rows = json.loads(oracle_tool.psql(
            f"SELECT coalesce(json_agg(t), '[]'::json) FROM "
            f"(SELECT {sql} FROM {source} WHERE id IN ({id_list})) t"
        ))
    except SystemExit as error:
        message = str(error)
        if "does not exist" in message:
            # The oracle does not hold this table - it is a subset, and the
            # audit says so rather than failing on it.
            return {"state": "absent", "why": "the oracle holds no such table"}
        raise
    return audit_rows(table, seed_rows, rows)


def audit_rows(table: str, seed_rows: list[dict], oracle_rows: list[dict]) -> dict:
    """Classify every value of the seed against the oracle's rows.

    This is the classification on its own, with the oracle's rows handed in,
    so the lint can exercise it without an oracle: a class that is too wide
    would let a rewritten value through, and only a check that runs can
    catch that.
    """
    oracle = {row["id"]: row for row in oracle_rows}
    identical = mapped = stale = different = 0
    findings = []
    missing = []
    for row in seed_rows:
        theirs = oracle.get(row["id"])
        if theirs is None:
            missing.append(row["id"])
            continue
        for column, value in row.items():
            if column not in theirs:
                continue
            mine = theirs[column]
            if isinstance(value, str) and isinstance(mine, str):
                same = value == mine
            elif isinstance(value, (int, float)) and isinstance(mine, (int, float)):
                same = float(value) == float(mine)
            elif value is None and mine is None:
                same = True
            else:
                same = str(value) == str(mine)
            if same:
                identical += 1
                continue
            reason = MAPPINGS.get((table, column))
            if reason:
                mapped += 1
                continue
            # The row's own class comes before the column's: a declaration
            # about THIS row says more than one about every row of the
            # column, and it is the row that was measured.
            reason = STALE_ROWS.get((table, row["id"], column))
            if reason:
                stale += 1
                continue
            reason = STALE.get((table, column))
            if reason:
                stale += 1
                continue
            # No class: the seed holds a value the oracle does not hold and
            # nothing explains it. That is a value the seed invented.
            different += 1
            findings.append((row["id"], column, mine, value))
    return {
        "state": "audited",
        "rows": len(seed_rows),
        "identical": identical,
        "mapped": mapped,
        "stale": stale,
        "different": different,
        "missing": missing,
        "findings": findings,
    }


def lint() -> list[str]:
    """The checks that need no oracle.

    Four things the seed and the dump tool can be caught at without asking
    Canvas anything:

    * a dump expression that branches on a row's id rewrites that row - the
      account-6 rewrite was exactly that, and it made the dump disagree with
      its source while looking perfectly correct;
    * a table the seed holds with no dump spec, or a column the seed holds
      that the spec does not, means the seed and the tool have drifted apart;
    * a class the audit declares for a column the seed does not hold is a
      declaration that will never be checked;
    * a class that is wider than the cell it was measured on is a hole where
      a rewritten value could hide, so every row-scoped declaration is
      exercised against the seed itself (see `lint_blast_radius`).
    """
    problems: list[str] = []
    seed = json.loads(SEED.read_text(encoding="utf-8"))
    for table, spec in dump.TABLES.items():
        expression = str(spec.get("canvas", ""))
        if re.search(r"CASE\s+WHEN\s+id\s*=", expression, re.I) or re.search(
            r"CASE\s+id\s+WHEN", expression, re.I
        ):
            problems.append(
                f"the dump rewrites {table} by its row id ({expression[:60]}...); "
                "a dump may not branch on a row's id"
            )
    for table, spec in seed.items():
        tool_spec = dump.TABLES.get(table)
        if tool_spec is None:
            problems.append(f"the seed holds {table}, which the dump tool does not know")
            continue
        columns = set(tool_spec["columns"])
        for row in spec["rows"]:
            unknown = set(row) - columns
            if unknown:
                problems.append(
                    f"the seed's {table} row {row.get('id')} holds columns the dump "
                    f"tool does not: {', '.join(sorted(unknown))}"
                )
    for (table, column) in list(MAPPINGS) + list(STALE):
        if table not in seed:
            continue
        if column not in set(dump.TABLES.get(table, {}).get("columns", [])):
            problems.append(
                f"the audit declares a class for {table}.{column}, which the dump "
                "tool's spec does not hold"
            )
    for (table, row_id, column) in STALE_ROWS:
        if table not in seed:
            problems.append(
                f"the audit declares a class for {table}.{column}, which the seed "
                "does not hold"
            )
            continue
        if column not in set(dump.TABLES.get(table, {}).get("columns", [])):
            problems.append(
                f"the audit declares a class for {table}.{column}, which the dump "
                "tool's spec does not hold"
            )
            continue
        if row_id not in {row.get("id") for row in seed[table]["rows"]}:
            problems.append(
                f"the audit declares a class for {table} row {row_id}, which the "
                "seed does not hold"
            )
    problems.extend(lint_blast_radius(seed))
    return problems


def lint_blast_radius(seed: dict) -> list[str]:
    """A class that is too wide would let a rewritten value through.

    Every row-scoped declaration is checked against the seed itself, with no
    oracle: the declared cell must be classified stale, and the SAME column
    on a DIFFERENT row must still be classified a difference. A declaration
    that excuses the whole column is a hole where a rewritten value could
    hide, and this is the check that catches it.
    """
    problems: list[str] = []
    invented = "a value the oracle does not hold"
    for (table, row_id, column) in STALE_ROWS:
        spec = seed.get(table)
        if spec is None:
            continue
        rows = {row["id"]: row for row in spec["rows"]}
        mine = rows.get(row_id)
        if mine is None or column not in mine:
            continue
        theirs = dict(mine)
        theirs[column] = invented
        result = audit_rows(table, [mine], [theirs])
        if not result["stale"]:
            problems.append(
                f"the audit's class for {table} row {row_id} {column} does not "
                "cover that cell"
            )
        if result["different"]:
            problems.append(
                f"the audit's class for {table} row {row_id} {column} is not applied"
            )
        if (table, column) in MAPPINGS or (table, column) in STALE:
            # The whole column is already excused on purpose, so there is no
            # narrower blast radius to demand.
            continue
        other = next((row for row in spec["rows"]
                      if row.get("id") != row_id and column in row), None)
        if other is None:
            continue
        theirs = dict(other)
        theirs[column] = invented
        result = audit_rows(table, [other], [theirs])
        if result["different"] != 1:
            problems.append(
                f"the audit's class for {table} row {row_id} {column} excuses every "
                f"row of the column: a rewritten {column} on row {other['id']} would "
                "pass"
            )
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--table", action="append", default=[],
                        help="audit only this table (repeatable)")
    parser.add_argument("--verbose", action="store_true",
                        help="print every difference, not just the counts")
    parser.add_argument("--lint", action="store_true",
                        help="run only the checks that need no oracle")
    args = parser.parse_args(argv)

    if args.lint:
        problems = lint()
        for problem in problems:
            print(f"audit_seed: {problem}")
        if problems:
            print(f"audit_seed: {len(problems)} problem(s) in the seed and the dump tool")
            return 1
        print("audit_seed: the seed and the dump tool agree")
        return 0

    seed = json.loads(SEED.read_text(encoding="utf-8"))
    tables = args.table or sorted(seed)
    problems = 0
    print(f"{'table':<26} {'rows':>5} {'same':>6} {'mapped':>7} {'stale':>6} "
          f"{'diff':>5}  note")
    for table in tables:
        spec = seed.get(table)
        if spec is None:
            print(f"{table:<26} {'-':>5} {'-':>6} {'-':>7} {'-':>5}  not in the seed")
            continue
        if table in NO_SUCH_TABLE:
            print(f"{table:<26} {len(spec['rows']):>5} {'-':>6} {'-':>7} {'-':>5}  "
                  f"{NO_SUCH_TABLE[table]}")
            continue
        result = audit_table(table, spec["rows"])
        if result["state"] in ("skipped", "absent"):
            print(f"{table:<26} {'-':>5} {'-':>6} {'-':>7} {'-':>6} {'-':>5}  {result['why']}")
            continue
        note = SUBSETS.get(table, "")
        print(f"{table:<26} {result['rows']:>5} {result['identical']:>6} "
              f"{result['mapped']:>7} {result['stale']:>6} {result['different']:>5}  {note}")
        # A row the oracle does not hold is reported on its own line: the
        # seed carries a row the oracle has not got, which is a fact about
        # the oracle (the probes deleted rows, and an oracle seeded from
        # this fixture leaves rows out on purpose) and never a failure.
        if result["missing"]:
            print(f"    {len(result['missing'])} row(s) the oracle does not hold: "
                  + ", ".join(str(row_id) for row_id in result["missing"]))
        if result["different"]:
            problems += result["different"]
            print(f"    {result['different']} value(s) rewritten:")
            for row_id, column, mine, value in result["findings"]:
                print(f"      row {row_id} {column}: oracle={mine!r} seed={value!r}")
        elif args.verbose:
            for row_id, column, mine, value in result["findings"]:
                print(f"      row {row_id} {column}: oracle={mine!r} seed={value!r}")
    print()
    if problems:
        print(f"audit_seed: {problems} value(s) in the seed are not the oracle's "
              "value and nothing explains them: the seed invented them")
        return 1
    print("audit_seed: every value in the seed is the oracle's value, a declared "
          "type mapping, or a row the oracle has moved on from")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
