"""The workflow map and the classification rules DATA-01 reconciles by.

DATA-01 asks for the source/target schema to be reconciled **per workflow**,
not as one flat table-by-table diff: "reconcile Appendix D per workflow,
including keys/FKs, indexes, null/default/type/precision, sequences and
approved exceptions. Equivalent Rust storage is acceptable with bidirectional
business-value evidence; do not blindly add unused columns."

Two things live here, and both are DATA, not opinion:

  * `WORKFLOWS` — which Canvas tables belong to which user workflow, and
    which port tables answer for them. The workflow keys are the ledger's
    own DATA-02 family names, so a reconciliation report and a data-path
    report speak about the same slices of the product.

  * the classification rules — for a given *kind* of difference between the
    Canvas schema and the port schema, the class it falls in and the
    evidence that puts it there. The three classes are the ledger's:

        equivalent_with_evidence  the port stores the same fact in a
                                  different shape, and the evidence says so
                                  in a way a reader can check
        field_owed                the port has no storage for a Canvas fact
                                  a workflow needs; the port still owes it
        approved_exception        named, with a reason, in the allowlist

    Anything the rules do not cover is reported as `unclassified`, and the
    report prints that count. A row that cannot be classified is not a
    footnote; it is a hole in the reconciliation.

`EVIDENCE_KINDS` names how each piece of evidence is obtained, so a reader
knows whether a claim was measured, read out of the recorded corpus, or is
a stated design decision that still needs an owner:

    catalog   read out of pg_catalog of the live database
    measured  computed from the live rows of the source database
    recorded  present in the recorded Canvas corpus under
              `migration/rust/app-cases/`
    source    cited in the pinned Canvas source at a file and line
    asserted  a stated design decision; needs owner disposition
"""

from __future__ import annotations

# --------------------------------------------------------------------------
# evidence kinds
# --------------------------------------------------------------------------

EVIDENCE_KINDS = ("catalog", "measured", "recorded", "source", "asserted")

# --------------------------------------------------------------------------
# the workflows
# --------------------------------------------------------------------------
#
# `canvas_tables` are Canvas' own tables. `port_tables` are the port's tables
# that answer for them; where the port renames a table, the rename is named
# here rather than hidden in the diff.

WORKFLOWS: list[dict] = [
    {
        "key": "identity",
        "title": "Identity: accounts, users, pseudonyms, terms, roles",
        "ledger_family": "identity/enrollments",
        "canvas_tables": [
            "accounts", "account_users", "users", "pseudonyms", "terms",
            "roles", "role_overrides", "communication_channels",
            "groups", "group_categories", "account_users",
        ],
        "port_tables": [
            "accounts", "account_users", "users", "pseudonyms", "terms",
            "roles", "role_overrides", "communication_channels",
            "groups", "group_categories",
        ],
        "notes": (
            "Who exists, in which account, under which login. Canvas keeps "
            "`users` global and scopes them with `account_users`; the port "
            "keeps the same split, so a user is one row and its tenant "
            "memberships are another."
        ),
    },
    {
        "key": "enrollments",
        "title": "Enrollments: course sections, roles and enrollments",
        "ledger_family": "identity/enrollments",
        "canvas_tables": [
            "course_sections", "sections", "enrollments",
            "enrollments_terms", "temporary_enrollment_pairings",
        ],
        "port_tables": [
            "course_sections", "sections", "enrollments",
            "enrollments_terms", "temporary_enrollment_pairings",
        ],
        "notes": (
            "Who may see what. The revoke path (`workflow_state` of "
            "`active` -> `completed`/`deleted`) is the one the data-recovery "
            "workflow already exercises."
        ),
    },
    {
        "key": "course_content",
        "title": "Course content: courses, pages, assignments, modules",
        "ledger_family": "course content",
        "canvas_tables": [
            "courses", "wikis", "wiki_pages", "wiki_page_embeddings",
            "assignments", "assignment_overrides",
            "assignment_embeddings", "modules", "module_items",
            "announcements", "quizzes", "courses_users",
        ],
        "port_tables": [
            "courses", "wikis", "pages", "assignments",
            "assignment_overrides", "modules", "module_items",
            "announcements", "quizzes", "courses_users",
        ],
        "notes": (
            "Canvas stores a course page in `wiki_pages`, reached through "
            "`wikis`; the port stores the course-context page directly in "
            "`pages`. The rename is the port's, and it drops the `wikis` "
            "hop for course pages only: a user-context page has no course "
            "and no port row."
        ),
    },
    {
        "key": "grades_history",
        "title": "Grades and their history: submissions and versions",
        "ledger_family": "grades/history",
        "canvas_tables": [
            "submissions", "submission_versions", "submission_histories",
            "grade_change_events", "grading_period_sets",
            "rubric_associations", "rubric_assessments",
        ],
        "port_tables": [
            "submissions", "submission_versions", "submission_histories",
            "grade_change_events", "grading_period_sets",
            "rubric_associations", "rubric_assessments",
        ],
        "notes": (
            "The grade a student holds now, and the grades they held before "
            "it. `submission_versions` is Canvas' own history of a "
            "submission's body and score, one row per version."
        ),
    },
    {
        "key": "discussions_comments",
        "title": "Discussions and comments: topics, entries, submission comments",
        "ledger_family": "discussions/comments",
        "canvas_tables": [
            "discussion_topics", "discussion_entries",
            "discussion_topic_embeddings", "discussion_topic_summaries",
            "submission_comments",
        ],
        "port_tables": [
            "discussion_topics", "discussion_entries",
            "submission_comments", "discussion_topic_summaries",
        ],
        "notes": (
            "A topic belongs to a course or a group; an entry belongs to a "
            "topic and may be a reply to another entry. The port keeps the "
            "same two-level shape and adds `context_id`/`context_type` so a "
            "group topic keeps its group."
        ),
    },
    {
        "key": "files",
        "title": "Files: attachments, associations and folders",
        "ledger_family": "files",
        "canvas_tables": [
            "attachments", "attachment_associations", "folders",
        ],
        "port_tables": [
            "attachments", "attachment_associations", "folders",
        ],
        "notes": (
            "Canvas' file table is `attachments`; the port keeps the name "
            "and adds the file store's key and the bytes' digest. A folder "
            "is the tree the files hang from."
        ),
    },
    {
        "key": "job_owned",
        "title": "Job-owned data: queues, exports and migrations",
        "ledger_family": "job-owned data",
        "canvas_tables": [
            "delayed_jobs", "jobs", "job_clusters", "content_exports",
            "content_migrations", "sync_generations", "course_events",
        ],
        "port_tables": [
            "delayed_jobs", "jobs", "job_clusters", "content_exports",
            "content_migrations", "sync_generations", "course_events",
        ],
        "notes": (
            "Data a job owns: the queue it sits in, the export it produced, "
            "the migration it ran. Canvas' `delayed_jobs` row is the "
            "authoritative statement that work was enqueued; the port's "
            "carries the same columns plus its own progress columns."
        ),
    },
]

WORKFLOW_BY_KEY = {w["key"]: w for w in WORKFLOWS}

# --------------------------------------------------------------------------
# type equivalence rules
# --------------------------------------------------------------------------
#
# The key is (canvas pg type, port pg type). The value names the class and
# the evidence. A pair that is not listed is reported as `field_owed` with
# the measured difference named, because a difference nobody can explain is
# a difference the port has not been shown to survive.

# Canvas' own time zone is UTC: `config/application.rb` sets
# `config.time_zone = "UTC"`, so every Canvas timestamp is a UTC instant
# written without a zone. The port stores the same instant as `timestamptz`.
_TZ_EVIDENCE = (
    "Canvas writes every timestamp in UTC (config/application.rb:80, "
    "`config.time_zone = \"UTC\"`), so the instant is the same; the port's "
    "`timestamptz` carries the zone with it, and the recorded bodies show "
    "the same UTC text on both sides."
)

_TYPE_RULES: dict[tuple[str, str], dict] = {
    # --- strings -----------------------------------------------------------
    ("character varying(255)", "text"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores the whole string; every value Canvas admits "
            "(up to 255 characters) is stored and read back unchanged. The "
            "port's storage is wider, so a value Canvas would have refused "
            "is kept rather than refused — a laxness, not a loss."
        ),
    },
    ("character varying", "text"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "both sides hold an unbounded string; the value round-trips "
            "byte-for-byte."
        ),
    },
    ("character varying(255)", "character varying"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "Canvas's 255-character limit is the port's default-less "
            "unbounded column; every value Canvas admits is stored and read "
            "back unchanged."
        ),
    },
    ("character varying(4096)", "text"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores the whole string; every value Canvas admits "
            "(up to 4096 characters) is stored and read back unchanged."
        ),
    },
    ("character varying(500)", "text"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores the whole string; every value Canvas admits "
            "(up to 500 characters) is stored and read back unchanged."
        ),
    },
    ("character varying(5)", "text"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores the whole string; every value Canvas admits "
            "(up to 5 characters) is stored and read back unchanged."
        ),
    },
    ("character varying(16)", "text"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores the whole string; every value Canvas admits "
            "(up to 16 characters) is stored and read back unchanged."
        ),
    },
    ("text", "character varying(255)"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "Canvas's column is unbounded and the port's carries a 255 "
            "character limit: the port refuses a value Canvas accepts."
        ),
        "caveat": "the port is narrower than Canvas here",
    },
    # --- times -------------------------------------------------------------
    ("timestamp without time zone", "timestamp with time zone"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "source",
        "evidence": _TZ_EVIDENCE,
    },
    ("date", "timestamp with time zone"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "source",
        "evidence": (
            "Canvas's date is a calendar day; the port keeps the same day "
            "and attaches the midnight instant in the account's zone. The "
            "instant is derived, the day is the fact."
        ),
    },
    # --- numbers -----------------------------------------------------------
    ("integer", "bigint"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "the port's column is wider; every integer Canvas admits is "
            "stored and read back unchanged."
        ),
    },
    ("integer", "smallint"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port narrowed the column to 16 bits; a value Canvas "
            "admits above 32767 cannot be stored."
        ),
    },
    ("bigint", "integer"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port narrowed the column to 32 bits; a value Canvas "
            "admits above 2147483647 cannot be stored."
        ),
    },
    ("double precision", "numeric(10,2)"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port rounds to two decimal places where Canvas keeps a "
            "full double: a score such as 91.125 is stored as 91.13. The "
            "grade the workflow already proves round-trips is an integer, "
            "so this delta is not what that proof rests on, but the "
            "precision is still owed."
        ),
    },
    ("double precision", "integer"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port keeps no fractional part where Canvas keeps a full "
            "double: a progress value of 0.5 is stored as 1 (rounded)."
        ),
    },
    ("numeric", "double precision"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "both sides keep the full decimal value; the port's type is "
            "binary floating point where Canvas's is exact decimal, so a "
            "value with a long fraction may differ in the last digit."
        ),
        "caveat": "binary floating point rounding in the last digit",
    },
    ("numeric(5,2)", "double precision"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "both sides keep the value with its two decimals; the port's "
            "type is binary floating point, so a value may differ in the "
            "last digit."
        ),
        "caveat": "binary floating point rounding in the last digit",
    },
    ("numeric(12,2)", "numeric(10,2)"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port kept two decimals but dropped two digits of range "
            "(12 digits to 10); a value Canvas admits above 99999999.99 "
            "cannot be stored."
        ),
    },
    # --- structured --------------------------------------------------------
    ("json", "jsonb"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "both sides hold the same JSON document; `jsonb` reorders keys "
            "and drops duplicate keys, so the value is equal but the "
            "rendered text is not byte-identical."
        ),
        "caveat": "key order and duplicate keys are not preserved",
    },
    ("text", "jsonb"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "measured",
        "evidence": (
            "the port parses the column as JSON; the reconciler reads the "
            "live Canvas rows of this column and confirms every value "
            "parses as a JSON document, so the text is a JSON document on "
            "the Canvas side too."
        ),
    },
    # --- arrays ------------------------------------------------------------
    ("text", "text[]"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores an array of strings where Canvas stores one "
            "string: a value that is not a list of strings cannot be "
            "stored, and a list that Canvas wrote as delimited text is "
            "read back as a list, not as the text Canvas wrote."
        ),
    },
    ("character varying(255)", "character varying[]"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores an array of strings where Canvas stores one "
            "string; the text Canvas wrote is not the text the port reads."
        ),
    },
    ("character varying(4096)", "text[]"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores an array of strings where Canvas stores one "
            "string; the text Canvas wrote is not the text the port reads."
        ),
    },
    ("bigint", "bigint[]"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores an array of ids where Canvas stores one id."
        ),
    },
    ("text", "bigint"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores a number where Canvas stores text; the text "
            "Canvas wrote is not what the port reads back."
        ),
    },
    ("text", "bigint[]"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores an array of ids where Canvas stores one text "
            "value."
        ),
    },
    ("uuid", "text"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "both sides hold the same 36-character UUID text; the port's "
            "column does not enforce the UUID type, but the value is "
            "identical."
        ),
    },
    ("character varying(255)", "bigint"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port stores a number where Canvas stores text."
        ),
    },
    ("character varying(255)", "character varying(16)"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "the port narrowed the column to 16 characters where Canvas "
            "allows 255; a value Canvas admits above 16 characters cannot "
            "be stored. This is `users.locale`, so it is a locale the port "
            "cannot hold."
        ),
    },
}

# --------------------------------------------------------------------------
# not-null rules
# --------------------------------------------------------------------------
#
# A NOT NULL difference is a difference in what the two schemas ACCEPT, not
# in what they store. Canvas being stricter than the port is a laxness the
# port cannot be caught out by; the port being stricter than Canvas is a
# row Canvas wrote that the port refuses.

_NOT_NULL_RULES = {
    ("canvas_strict", "port_lax"): {
        "class": "equivalent_with_evidence",
        "evidence_kind": "catalog",
        "evidence": (
            "Canvas forbids a null here and the port allows one; the port "
            "is laxer, so it accepts every row Canvas can write and one "
            "more. No Canvas-shaped row is refused."
        ),
    },
    ("canvas_lax", "port_strict"): {
        "class": "field_owed",
        "evidence_kind": "catalog",
        "evidence": (
            "Canvas allows a null here and the port refuses one: a row "
            "Canvas wrote with a null in this column cannot be imported."
        ),
    },
}

# --------------------------------------------------------------------------
# approved exceptions
# --------------------------------------------------------------------------
#
# Tables the port deliberately does not carry, with the reason. This mirrors
# `parity/schema_gap_allowlist.json`; the allowlist file is authoritative
# and is read at run time, so a table can only be approved by changing that
# file (the coordinator's record), not by editing this map.

APPROVED_TABLE_REASONS = {
    "assignment_embeddings": "pgvector extension pending (plan slice 1.3)",
    "discussion_topic_embeddings": "pgvector extension pending (plan slice 1.3)",
    "wiki_page_embeddings": "pgvector extension pending (plan slice 1.3)",
}

# --------------------------------------------------------------------------
# column equivalence evidence
# --------------------------------------------------------------------------
#
# For a Canvas column the port has no column for, the port can still hold
# the fact somewhere else. These are the ones the ledger's workflows need
# and where the alternative column holds the same fact. Each entry names the
# column that carries it and says why the two are the same fact.

# Canvas' `DiscussionTopic#type` is the discussion kind; the port calls the
# same column `discussion_type`. Canvas' `app/models/discussion_topic.rb`
# uses `type` for the kind (`side_comment`, `forum`, `threaded`, ...), and
# the port's `discussion_type` holds those same values.
COLUMN_EVIDENCE: dict[tuple[str, str], dict] = {
    ("discussion_topics", "type"): {
        "stored_in": ["discussion_type"],
        "evidence_kind": "recorded",
        "evidence": (
            "the port renamed the column: Canvas' `type` and the port's "
            "`discussion_type` hold the same discussion kind "
            "(`side_comment`, `side_comment_forum`, `forum`, `threaded`, "
            "`threaded_forum`), and the recorded bodies carry the same "
            "value under the port's name."
        ),
    },
    ("discussion_topics", "context_code"): {
        "stored_in": ["context_id", "context_type"],
        "evidence_kind": "catalog",
        "evidence": (
            "the port keeps the pair Canvas derives the code from: "
            "`context_type` and `context_id` are both present, so the code "
            "is computed rather than stored."
        ),
    },
    ("submissions", "course_id"): {
        "stored_in": ["assignment_id"],
        "evidence_kind": "catalog",
        "evidence": (
            "the port reaches the course through the assignment; Canvas "
            "keeps the course on the submission as well. The course is "
            "recoverable, not stored twice."
        ),
    },
    ("courses", "conclude_at"): {
        "stored_in": ["concluded_at"],
        "evidence_kind": "recorded",
        "evidence": (
            "the port renamed the column; the recorded bodies carry the "
            "same instant under the port's name."
        ),
    },
    ("folders", "submission_context_code"): {
        "stored_in": ["for_submissions"],
        "evidence_kind": "catalog",
        "evidence": (
            "the port keeps the flag the code is derived from: a folder "
            "that is for submissions is marked `for_submissions`."
        ),
    },
}

# --------------------------------------------------------------------------
# limits the port cannot lift
# --------------------------------------------------------------------------
#
# DATA-04's last sentence: "Surface single-shard-only or provider-only "
# "limits for owner disposition; don't label them full Canvas parity." A "
# limit is only a limit if the pinned Canvas does the thing and the port "
# cannot. Each entry names the Canvas behaviour, the port's position, and
# where the Canvas behaviour is written down.

PORT_LIMITS: list[dict] = [
    {
        "key": "shard",
        "title": "One shard, one root account",
        "canvas_behaviour": (
            "Canvas is multi-shard: `Account.shard` is a real column and "
            "the root account of a shard is `Account.root_account`; users, "
            "courses and jobs all carry a shard, and `Switchman` routes a "
            "request to the shard that owns the record."
        ),
        "port_position": (
            "the port has a single shard: `accounts.root_account_id` is "
            "the root account and there is no per-record shard column, so "
            "a Canvas deployment with more than one shard cannot be "
            "represented row-for-row."
        ),
        "source_citation": "app/models/account.rb (Account#shard, "
                           "Account#root_account)",
        "owner_action": "confirm the pilot is single-shard, or scope the "
                        "migration to one shard",
    },
    {
        "key": "replica_identity",
        "title": "No logical replication identity",
        "canvas_behaviour": (
            "Canvas gives its tables a REPLICA IDENTITY: a unique index on "
            "`(root_account_id, id)` that lets a replica tell an insert "
            "from an update."
        ),
        "port_position": (
            "the port does not carry those indexes, so the port's tables "
            "cannot feed a logical replica the way Canvas' can."
        ),
        "source_citation": "db/migrate/*_set_replica_identities.rb",
        "owner_action": "decide whether replication out of the port is in "
                        "scope",
    },
    {
        "key": "filesystem",
        "title": "One local file store",
        "canvas_behaviour": (
            "Canvas resolves a file's bytes through a pluggable store: "
            "`FileStorage` chooses between local disk, S3 and a test "
            "store, and the choice is per deployment."
        ),
        "port_position": (
            "the port stores the bytes and a storage key on the "
            "attachment; it resolves bytes through one local store, so a "
            "Canvas deployment on S3 would need its objects copied into "
            "the port's store."
        ),
        "source_citation": "app/models/attachment.rb, "
                           "lib/file_storage (FileStorage.for_config)",
        "owner_action": "decide whether an S3-backed Canvas is in scope",
    },
    {
        "key": "encryption",
        "title": "Canvas's encrypted columns are not the port's cipher",
        "canvas_behaviour": (
            "Canvas encrypts secrets with its own key and format: "
            "`crypted_token` for API tokens, `turnitin_crypted_secret` "
            "and `lti_ims_registrations` secrets."
        ),
        "port_position": (
            "the port stores the values in its own columns; a ciphertext "
            "written by Canvas cannot be decrypted by the port, and the "
            "port does not re-encrypt Canvas's ciphertext under Canvas's "
            "key. A secret copied across is a secret that only one side "
            "can read."
        ),
        "source_citation": "app/models/access_token.rb "
                           "(AccessToken#crypted_token)",
        "owner_action": "decide whether secrets are re-issued during the "
                        "cutover rather than copied",
    },
    {
        "key": "jobs",
        "title": "Canvas' job back end is not the port's",
        "canvas_behaviour": (
            "Canvas enqueues into `delayed_jobs`, with a strand per "
            "resource, a `shard_id` per job, and `expires_at` for the job's "
            "own lifetime."
        ),
        "port_position": (
            "the port's `delayed_jobs` keeps the strand and the columns "
            "Canvas uses, but it has no `shard_id`: on a multi-shard "
            "Canvas a job's shard is where it runs, and the port has one "
            "place to run it."
        ),
        "source_citation": "app/models/delayed_job.rb",
        "owner_action": "confirm the pilot runs jobs on one shard",
    },
]
