# Seed the disposable Canvas oracle from the recorded replay fixture.
#
# The oracle is only an oracle if it answers the recorded request the way the
# recording says it did. The recorded case `courses-get-courses` pins a whole
# world behind one answer: an actor, an account, a course, a course section,
# an enrollment term, two built-in roles, a developer key and an access
# token, each with an exact id. This script rebuilds that world from
# `migration/tools/parity/replay-seed.json` -- the fixture the Rust side is
# seeded with -- so both backends answer the same request from the same rows.
#
# What it does NOT do:
#
# * it does not invent a fixture of its own. Every row comes from the
#   committed replay seed, so the oracle and the port see the same data.
# * it does not write the access token anywhere a log can see it. The token
#   goes to a file with mode 0600 inside the container; stdout carries only
#   ids, counts and the names of the tables that were not created.
# * it does not promise that every column of every table in the fixture is
#   reproduced. The tables this script does not create are listed in the
#   summary's `skipped` list with the reason, never dropped silently.
#
# Run inside the Canvas container:
#   REPLAY_SEED_PATH=/corpus/tools/parity/replay-seed.json \
#     bundle exec rails runner /oracle/seed_from_replay_seed.rb
#
# Re-running the script is safe: every row is found first and updated, so a
# second run repairs a partial seed instead of duplicating it.
require "json"
require "securerandom"
require "fileutils"

ORACLE_DIR = ENV.fetch("ORACLE_DIR", "/tmp/oracle")
SEED_PATH = ENV["REPLAY_SEED_PATH"] || ARGV[0]

raise "REPLAY_SEED_PATH is not set" if SEED_PATH.nil? || SEED_PATH.strip.empty?
raise "the replay seed #{SEED_PATH} does not exist" unless File.file?(SEED_PATH)

FIXTURE = JSON.parse(File.read(SEED_PATH))

# The ids the recorded case pins.
#
# * The actor is user 1: the recorded `x-canvas-user-id` is 10000000000001,
#   which is Canvas' global id (shard 1 * 10^13 + row id).
# * The developer key is 1 and the access token is 7: the recorded
#   `x-canvas-meta` carries `dk=10000000000001` and `at=10000000000007`.
# * The course is 1, in account 6, and account 6 is its own root account, so
#   the course's `root_account_id` is 6 and the account's AccountAdmin role
#   carries the `:manage_sis` right the recorded body shows.
# * The course section is 3 and the enrollment term is 6, both as the
#   recorded body shows.
# * The teacher's enrollment carries the built-in TeacherEnrollment role of
#   that root account, which the recording pins to the role id 44 (43 is the
#   matching StudentEnrollment role).
PINNED = {
  "account_id" => 6,
  "user_id" => 1,
  "course_id" => 1,
  "course_section_id" => 3,
  "enrollment_term_id" => 6,
  "teacher_role_id" => 44,
  "student_role_id" => 43,
  "developer_key_id" => 1,
  "access_token_id" => 7,
}.freeze

# The fixture's actor is the parity user; the denied actor is the fixture's
# user 2, which has no enrollment in the parity course. The listing route is
# enrollment-backed on both sides, so a user without the enrollment cannot
# see the course -- that is the denial the probe checks on the LISTING route.
OUTSIDER_USER_ID = 2
OUTSIDER_DEVELOPER_KEY_ID = 2
OUTSIDER_ACCESS_TOKEN_ID = 8

# The pilot's OTHER identities: the student and the observer.
#
# The pilot answers one teacher today. Widening it to a student and to an
# observer is the next step, and before that happens their live Canvas
# cases have to be recorded -- otherwise "the student stays on Rails" would
# be a claim about a shape nobody has seen Canvas answer.
#
# Both are in the fixture (the port is seeded from it), so the oracle holds
# the same callers the port holds: user 3 is enrolled in the parity course
# as a student, user 8 as a read-only observer. The seed creates their
# enrollments with the fixture's rows; what it was missing was a CREDENTIAL
# for each, because a Canvas answer is per identity.
STUDENT_USER_ID = 3
OBSERVER_USER_ID = 8
STUDENT_DEVELOPER_KEY_ID = 3
STUDENT_ACCESS_TOKEN_ID = 9
OBSERVER_DEVELOPER_KEY_ID = 4
OBSERVER_ACCESS_TOKEN_ID = 10

# The summary grows as the seed runs: the helpers below add to the
# nested lists, and the fixture ids are added at the end. The hash itself
# is NOT frozen -- a frozen hash cannot take the fixture ids at the end,
# which is exactly where the seed adds them.
SUMMARY = {
  "fixture" => File.basename(SEED_PATH),
  "seeded" => {},
  "skipped" => [],
  "deviations" => [],
}

def note_seed(item, value)
  SUMMARY["seeded"][item] = value
end

def note_skip(table, reason)
  SUMMARY["skipped"] << { "table" => table, "reason" => reason }
end

def note_deviation(item, reason)
  SUMMARY["deviations"] << { "item" => item, "reason" => reason }
end

# Canvas allocates ids from a per-table sequence. A row created with an
# explicit id does not move that sequence, so the next row would collide with
# it. Every pinned id therefore moves its sequence with it.
# The ids the recording pins: the developer key, the access token and the
# roles. They are low numbers, so every sequence the seed touches is moved
# ABOVE them first.
#
# Canvas creates its own "User-Generated" developer key lazily: an access
# token with no developer key association asks for
# `DeveloperKey.default`, which creates the key if it is missing
# (`app/models/developer_key.rb`, `get_special_key`). That key takes the
# next id from the sequence, so a sequence sitting at 1 hands it the id
# the recording pins for the oracle's second key.
SEQUENCE_FLOOR = 100

def set_sequence(table, value)
  ActiveRecord::Base.connection.execute(
    "SELECT setval('#{table}_id_seq', #{value.to_i})"
  )
end

def raise_sequences_above_the_pinned_ids
  %w[developer_keys access_tokens].each do |table|
    set_sequence(table, SEQUENCE_FLOOR)
  end
end

def rows_of(table)
  spec = FIXTURE[table]
  return [] unless spec
  columns = spec["columns"]
  spec["rows"].map { |row| columns.to_h { |column| [column, row[column]] } }
end

# ----------------------------------------------------------------------
# Accounts
# ----------------------------------------------------------------------

# The fixture's accounts, at the fixture's ids, with the fixture's names and
# parents.
#
# `Account.default` and `Account.site_admin` do NOT resolve by name and they
# do NOT take the lowest id. `get_special_account`
# (`app/models/account.rb:2122-2153`) reads the SETTING that names the
# account - `Setting.get("default_account_id")` - and mints a new account
# only when that setting names nothing. What the oracle's DOMAIN root
# account IS therefore decided by that setting, not by any account's name.
#
# In the recording environment the setting named 4 and 5
# (`default_account_id=4`, `site_admin_account_id=5`) - the fixture's
# `Default Account` and `Site Admin` - and the pseudonyms live in account 4,
# because a bearer token only authenticates when its user owns a pseudonym in
# the domain root account. An oracle whose setting names a different account
# authenticates in a different account than the recording did, and its ids
# are the ids of a different world.
#
# So the seed creates the FIXTURE's accounts at the FIXTURE's ids and points
# the settings at the fixture's `Default Account` and `Site Admin` BEFORE
# either is asked for. Asking first is what minted Canvas' own accounts at
# ids 1 and 2 and left the fixture's ids 4 and 5 empty.
def ensure_account(id:, name:, root_account_id: 0, parent_account_id: nil)
  account = Account.find_by(id: id)
  if account.nil?
    account = Account.new(id: id, name: name)
    account.root_account_id = root_account_id
    account.workflow_state = "registered"
    account.save!
    set_sequence("accounts", account.id)
  else
    account.name = name
    account.root_account_id = root_account_id
    account.workflow_state = "registered"
    account.save!
  end

  # The parent is written with `update_column`, never through the model.
  # Canvas refuses a parent that would put the account in its own chain
  # (`account_chain_loop`, `app/models/account.rb:217` and `:1340-1348`), and
  # the recording environment HELD such a row: account 7 hung under itself,
  # and it was written a fraction of a second after the row was created
  # (created 2026-11-26 20:21:17.234783, updated 20:21:17.514774). The
  # fixture carries that parent, so the seed writes it the way the recording
  # wrote it - around the validation - and the row it wrote is named.
  if account.parent_account_id != parent_account_id
    account.update_column(:parent_account_id, parent_account_id)
    puts "[seed] account #{id} parent_account_id=#{parent_account_id} written " \
         "around Canvas' account_chain_loop validation"
  end

  account
end

fixture_accounts = rows_of("accounts")
fixture_by_id = fixture_accounts.each_with_object({}) { |row, out| out[row["id"]] = row }

default_row = fixture_accounts.find { |row| row["name"] == "Default Account" }
site_admin_row = fixture_accounts.find { |row| row["name"] == "Site Admin" }
parity_row = fixture_by_id[PINNED["account_id"]]
raise "the replay seed has no Default Account row" unless default_row
raise "the replay seed has no Site Admin row" unless site_admin_row
raise "the replay seed has no Parity Account row" unless parity_row

# The accounts come up in the order the recording environment held them, and
# the ones that come AFTER the parity account are created after the roles are
# pinned: every account that comes up creates a built-in role set, and the
# two role ids the recording pins (43 and 44) have to stay free.
ordered_accounts = fixture_accounts.sort_by { |row| row["id"] }
parity_index = ordered_accounts.index { |row| row["id"] == PINNED["account_id"] }
raise "the replay seed has no Parity Account row" if parity_index.nil?
accounts_before_parity = ordered_accounts[0...parity_index]
accounts_after_parity = ordered_accounts[(parity_index + 1)..] || []

accounts_before_parity.each do |row|
  ensure_account(id: row["id"], name: row["name"],
                 parent_account_id: row["parent_account_id"])
end

# The parity account is its own root account: Canvas' root convention is
# `root_account_id.zero?`, and the recorded body carries `root_account_id: 6`
# for the course, which only happens when account 6 resolves to itself. It
# also has to be its own root for the account's AccountAdmin role to carry
# the `:manage_sis` right the recorded body shows.
parity_account = ensure_account(id: PINNED["account_id"], name: parity_row["name"],
                                parent_account_id: parity_row["parent_account_id"])

# The two settings name the two special accounts, and they are pointed at the
# FIXTURE's accounts before `Account.default` or `Account.site_admin` is
# asked for. Neither is asked with `force_create: true`: a setting that
# names nothing must FAIL the seed loudly rather than mint a second account
# and leave the oracle answering a different world.
Setting.set("default_account_id", default_row["id"])
Setting.set("site_admin_account_id", site_admin_row["id"])

default_account = Account.default
site_admin_account = Account.site_admin
raise "the default account is missing" unless default_account
raise "the site admin account is missing" unless site_admin_account

note_seed("default_account_id", default_account.id)
note_seed("site_admin_account_id", site_admin_account.id)
note_seed("parity_account_id", parity_account.id)

# ----------------------------------------------------------------------
# Built-in roles
# ----------------------------------------------------------------------

# The recorded body carries `role_id: 44` for the teacher's enrollment and 43
# for the student's. Those are the built-in roles of the parity root account,
# and Canvas allocates their ids from the roles sequence, so the ids depend
# on how many accounts created a role set before this one. The recording
# pinned them at 43 and 44, so those two roles are rewritten onto that block.
#
# The rewrite happens before anything references those roles: the
# enrollments and the account membership below are created afterwards.
def pin_builtin_roles(account, wanted_ids)
  roles = Role.where(root_account_id: account.id).where(base_role_type: Role::BASE_TYPES).order(:id).to_a
  by_type = roles.each_with_object({}) { |role, out| out[role.base_role_type] = role }

  already = wanted_ids.all? { |name, id| by_type[name] && by_type[name].id == id }
  return by_type if already

  highest = 0
  wanted_ids.each do |base_type, wanted_id|
    role = by_type[base_type]
    next unless role

    if Role.where(id: wanted_id).where.not(id: role.id).exists?
      raise "the role id the recording pins (#{wanted_id} for #{base_type}) is " \
            "already taken by another role"
    end

    # Nothing references these rows yet, so the role can be removed and
    # recreated with the id the recording carries.
    Role.where(id: role.id).delete_all
    Role.create!(id: wanted_id, name: base_type, base_role_type: base_type,
                 workflow_state: :built_in, root_account_id: account.id)
    highest = wanted_id if wanted_id > highest
  end
  set_sequence("roles", highest) unless highest.zero?

  Role.where(root_account_id: account.id).where(base_role_type: Role::BASE_TYPES)
      .each_with_object({}) { |role, out| out[role.base_role_type] = role }
end

roles = pin_builtin_roles(
  parity_account,
  "StudentEnrollment" => PINNED["student_role_id"],
  "TeacherEnrollment" => PINNED["teacher_role_id"]
)
raise "the parity account has no built-in TeacherEnrollment role" unless roles["TeacherEnrollment"]

note_seed("teacher_role_id", roles["TeacherEnrollment"].id)
note_seed("student_role_id", roles["StudentEnrollment"].id)

# The accounts that come AFTER the parity account. They are created after
# the role pinning on purpose: every account that comes up creates a built-in
# role set, and the two role ids the recording pins have to stay free.
accounts_after_parity.each do |row|
  ensure_account(id: row["id"], name: row["name"],
                 parent_account_id: row["parent_account_id"])
end

# ----------------------------------------------------------------------
# Users, communication channels and pseudonyms
# ----------------------------------------------------------------------

# A bearer token only authenticates when its user owns a pseudonym in the
# domain root account (`Account.default`): without one every request answers
# 401, whatever the token says. The fixture's users carry the email the
# recording's pseudonym had, so the pseudonym is created with that
# unique_id.
# Whether the fixture's value is an address Canvas will accept as an
# email channel.
#
# Canvas validates an email channel's path with `EmailAddressValidator`
# (`app/models/communication_channel.rb:190-200`). The fixture's users
# carry the value their pseudonym had, and for some rows that value is
# the pseudonym's unique_id rather than an address -- the recorded
# corpus has users whose login is a hash, not an address. An email
# channel with such a path is refused by Canvas, so the channel is only
# created when the value is an address; the pseudonym carries the value
# either way, and the pseudonym is what authenticates.
def email_address?(value)
  !!(value.to_s =~ /\A[^@\s]+@[^@\s]+\z/)
end

def ensure_user(id:, name:, sortable_name:, email:)
  user = User.find_by(id: id)
  if user.nil?
    user = User.new(id: id, name: name, sortable_name: sortable_name)
    user.workflow_state = "registered"
    user.save!
    set_sequence("users", user.id)
  else
    user.name = name
    user.sortable_name = sortable_name
    user.workflow_state = "registered"
    user.save!
  end

  if email_address?(email)
    channel = user.communication_channels.where(path: email).first_or_initialize
    channel.path_type = "email"
    channel.workflow_state = "active"
    channel.save!
  end

  user
end

def ensure_pseudonym(user, account, unique_id)
  pseudonym = Pseudonym.where(user_id: user.id, account_id: account.id)
                       .where.not(workflow_state: "deleted").first
  if pseudonym.nil?
    pseudonym = Pseudonym.new(user: user, account: account, unique_id: unique_id)
    pseudonym.save!
  end
  unless pseudonym.active?
    pseudonym.update!(workflow_state: "active")
  end
  pseudonym
end

users = {}
rows_of("users").each do |row|
  email = row["email"]
  if email.nil? || email.strip.empty?
    note_skip("users", "row #{row['id']} has no email, so it has no pseudonym and " \
                       "cannot authenticate")
    next
  end
  users[row["id"]] = ensure_user(id: row["id"], name: row["name"],
                                sortable_name: row["sortable_name"] || row["name"],
                                email: email)
  ensure_pseudonym(users[row["id"]], default_account, email)
end
raise "the replay seed has no parity user" unless users[PINNED["user_id"]]
note_seed("users", users.keys.sort)

# ----------------------------------------------------------------------
# Enrollment term
# ----------------------------------------------------------------------

# The recorded body carries `enrollment_term_id: 6`. Canvas gives every
# account a default term of its own, and the id that default term gets
# depends on how many accounts existed before, so the term the course points
# at is created with the recorded id instead.
def ensure_term(id:, root_account_id:)
  term = EnrollmentTerm.find_by(id: id)
  if term.nil?
    term = EnrollmentTerm.new(id: id, root_account_id: root_account_id,
                               name: "Parity Term", term_code: "parity-term",
                               workflow_state: "active",
                               start_at: 1.year.ago, end_at: 1.year.from_now,
                               accepting_enrollments: true, can_manually_enroll: true)
    term.save!
    set_sequence("enrollment_terms", term.id)
    return term
  end
  term.update!(root_account_id: root_account_id, workflow_state: "active")
  term
end

term = ensure_term(id: PINNED["enrollment_term_id"],
                    root_account_id: parity_account.id)
note_seed("enrollment_term_id", term.id)

# ----------------------------------------------------------------------
# Courses and course sections
# ----------------------------------------------------------------------

# The recorded body pins the course's own fields: the exact `created_at`, the
# exact `uuid`, the account, the term, the time zone and the quota. Canvas
# writes `created_at` and `uuid` itself, so both are set explicitly here.
def ensure_course(id:, attributes:, account:, term:)
  course = Course.find_by(id: id)
  if course.nil?
    course = Course.new(id: id)
  end
  course.account = account
  course.name = attributes["name"]
  course.course_code = attributes["course_code"]
  course.enrollment_term_id = term.id
  course.root_account_id = account.root_account_id.zero? ? account.id : account.root_account_id
  course.default_view = attributes["default_view"] if attributes.key?("default_view")
  course.start_at = attributes["start_at"] if attributes.key?("start_at")
  # Canvas' course table has no `end_at`: the column is `conclude_at`
  # (`db/migrate/20101210192618_init_canvas_db.rb`, the `courses` table).
  # The API serializer calls it `end_at`, which is why the fixture carries
  # that name.
  course.conclude_at = attributes["end_at"] if attributes.key?("end_at")
  course.is_public = attributes["is_public"] if attributes.key?("is_public")
  course.public_syllabus = attributes["public_syllabus"] if attributes.key?("public_syllabus")
  course.public_syllabus_to_auth = attributes["public_syllabus_to_auth"] if attributes.key?("public_syllabus_to_auth")
  course.is_public_to_auth_users = attributes["is_public_to_auth_users"] if attributes.key?("is_public_to_auth_users")
  course.time_zone = attributes["time_zone"] if attributes.key?("time_zone")
  course.storage_quota = attributes["storage_quota"] if attributes.key?("storage_quota")
  course.uuid = attributes["uuid"] if attributes.key?("uuid")
  course.created_at = attributes["created_at"] if attributes.key?("created_at")
  # The fixture carries the course's own state. Canvas reports a course
  # stored as `created` or `claimed` as `unpublished`
  # (`canvas-src/app/models/course.rb:1934-1938`), and the account course
  # listing keeps those states (`accounts_controller.rb:811`), so the
  # recorded body carries "unpublished" for the courses the fixture stores
  # as "created". A course with no state in the fixture is available.
  workflow_state = attributes["workflow_state"] || "available"
  course.workflow_state = workflow_state
  course.save!
  course.update!(workflow_state: workflow_state)
  set_sequence("courses", course.id)
  course
end

courses = {}
rows_of("courses").each do |row|
  courses[row["id"]] = ensure_course(id: row["id"], attributes: row,
                                     account: parity_account, term: term)
end
note_seed("courses", courses.keys.sort)

def ensure_section(id:, course:, name:)
  section = CourseSection.find_by(id: id)
  section ||= CourseSection.new(id: id)
  section.course = course
  section.name = name
  section.workflow_state = "active"
  section.save!
  set_sequence("course_sections", section.id)
  section
end

sections = {}
rows_of("course_sections").each do |row|
  course = courses[row["course_id"]]
  if course.nil?
    note_skip("course_sections", "row #{row['id']} points at course " \
                                "#{row['course_id']}, which is not in the fixture")
    next
  end
  sections[row["id"]] = ensure_section(id: row["id"], course: course, name: row["name"])
end
note_seed("course_sections", sections.keys.sort)

# ----------------------------------------------------------------------
# Enrollments
# ----------------------------------------------------------------------

# The listing route is enrollment-backed on both sides: the answer is the
# courses the caller has an enrollment in. The recorded body carries the
# actor's teacher enrollment, with the built-in role id 44.
def ensure_enrollment(id:, user:, course:, section:, type:, role_id:, workflow_state:)
  enrollment = Enrollment.find_by(id: id)
  enrollment ||= Enrollment.new(id: id)
  enrollment.user = user
  enrollment.course = course
  enrollment.type = type
  enrollment.course_section = section
  enrollment.workflow_state = workflow_state
  enrollment.role_id = role_id if role_id
  enrollment.save!
  enrollment.update!(workflow_state: workflow_state)
  set_sequence("enrollments", enrollment.id)
  enrollment
end

rows_of("enrollments").each do |row|
  user = users[row["user_id"]]
  course = courses[row["course_id"]]
  if user.nil? || course.nil?
    note_skip("enrollments", "row #{row['id']} points at a user or a course " \
                             "the fixture does not have")
    next
  end
  section = sections[row["course_section_id"]]
  role_id = row["role_id"]
  role_id = nil unless row["type"].to_s.start_with?("Teacher", "Student", "Ta", "Designer", "Observer")

  ensure_enrollment(id: row["id"], user: user, course: course, section: section,
                    type: row["type"], role_id: role_id,
                    workflow_state: row["workflow_state"] || "active")
end
note_seed("enrollments", rows_of("enrollments").map { |row| row["id"] }.sort)

# ----------------------------------------------------------------------
# Outcomes, outcome groups and their links
# ----------------------------------------------------------------------

# The outcome-group routes read the course's outcome groups and the links
# from a group to an outcome. Canvas keeps a group in
# `learning_outcome_groups` and a link in `content_tags`
# (`app/models/learning_outcome_group.rb:82-95`: the link's
# `associated_asset` is the group), so the seed creates both.
#
# The order is the references': the outcomes first, then the groups (a
# group's parent is another group), then the links (a link points at a group
# and at an outcome).

def ensure_outcome(id:, title:, short_description:, description:, context:, workflow_state:)
  outcome = LearningOutcome.find_by(id: id)
  outcome ||= LearningOutcome.new(id: id)
  outcome.title = title
  outcome.short_description = short_description
  outcome.description = description
  outcome.context = context if context
  outcome.workflow_state = workflow_state
  outcome.save!
  set_sequence("learning_outcomes", outcome.id)
  outcome
end

outcomes = {}
rows_of("learning_outcomes").each do |row|
  context = row["context_type"] == "Course" ? courses[row["context_id"]] : nil
  if context.nil?
    note_skip("learning_outcomes", "row #{row['id']} points at a context the fixture does not have")
    next
  end
  outcomes[row["id"]] = ensure_outcome(
    id: row["id"], title: row["title"], short_description: row["short_description"],
    description: row["description"], context: context,
    workflow_state: row["workflow_state"] || "active"
  )
end
note_seed("learning_outcomes", outcomes.keys.sort)

def ensure_outcome_group(id:, title:, description:, context:, parent:, workflow_state:)
  group = LearningOutcomeGroup.find_by(id: id)
  group ||= LearningOutcomeGroup.new(id: id)
  group.title = title
  group.description = description
  # The global root group has no context at all; the port calls that scope
  # `Global` with context id 0.
  group.context = context if context
  group.learning_outcome_group_id = parent&.id
  group.workflow_state = workflow_state
  group.save!
  set_sequence("learning_outcome_groups", group.id)
  group
end

outcome_groups = {}
rows_of("outcome_groups").each do |row|
  context = case row["context_type"]
            when "Course" then courses[row["context_id"]]
            when "Account"
              row["context_id"] == parity_account.id ? parity_account : nil
            end
  if context.nil? && row["context_type"] != "Global"
    note_skip("outcome_groups", "row #{row['id']} points at a context the fixture does not have")
    next
  end
  parent = outcome_groups[row["parent_outcome_group_id"]]
  outcome_groups[row["id"]] = ensure_outcome_group(
    id: row["id"], title: row["title"], description: row["description"],
    context: context, parent: parent, workflow_state: row["workflow_state"] || "active"
  )
end
note_seed("outcome_groups", outcome_groups.keys.sort)

rows_of("outcome_links").each do |row|
  outcome = outcomes[row["outcome_id"]]
  group = outcome_groups[row["outcome_group_id"]]
  if outcome.nil? || group.nil?
    note_skip("outcome_links", "row #{row['id']} points at an outcome or a group the fixture does not have")
    next
  end
  link = ContentTag.find_by(tag_type: "learning_outcome_association",
                            content_type: "LearningOutcome",
                            content_id: outcome.id,
                            associated_asset_id: group.id)
  link ||= ContentTag.new(tag_type: "learning_outcome_association",
                          content_type: "LearningOutcome",
                          content: outcome,
                          associated_asset: group)
  link.context = group.context || group
  link.workflow_state = row["workflow_state"] || "active"
  link.save!
end
note_seed("outcome_links", rows_of("outcome_links").map { |row| row["id"] }.sort)

# ----------------------------------------------------------------------
# Account membership
# ----------------------------------------------------------------------

# The actor administers the parity account. Without that row the account's
# AccountAdmin role never reaches the user and the listing answers a body
# without the SIS fields the recording carries.
rows_of("account_users").each do |row|
  account = Account.find_by(id: row["account_id"])
  user = users[row["user_id"]]
  if account.nil? || user.nil?
    note_skip("account_users", "row #{row['id']} points at an account or a user " \
                               "the fixture does not have")
    next
  end
  role = Role.get_built_in_role("AccountAdmin", root_account_id: account.resolved_root_account_id)
  if role.nil?
    note_skip("account_users", "row #{row['id']} has no built-in AccountAdmin role " \
                               "for account #{account.id}")
    next
  end

  link = AccountUser.find_by(id: row["id"])
  link ||= AccountUser.new(id: row["id"])
  link.account = account
  link.user = user
  link.role_id = role.id
  link.workflow_state = "active"
  link.save!
  link.update!(role_id: role.id, workflow_state: "active")
  set_sequence("account_users", link.id)
end

# ----------------------------------------------------------------------
# Developer key, account binding and access token
# ----------------------------------------------------------------------

# The bearer token lives on AccessToken, not on the developer key, and
# `DeveloperKey#create_access_token` does not exist in this Canvas version.
# The key has to be bound to an account for `usable_in_context?` to pass, and
# the token's workflow state has to be "active": the Workflow gem's initial
# state for an access token is "pending", and a pending token is not usable.
def mint_token(user:, key_id:, token_id:, account:, email:, purpose:)
  key = DeveloperKey.where(user_id: user.id).where.not(workflow_state: "deleted").first
  if key.nil?
    key = DeveloperKey.new(id: key_id, user_id: user.id, api_key: SecureRandom.hex(16),
                           root_account_id: account.resolved_root_account_id,
                           workflow_state: "active", email: email)
    key.save!
    puts "[seed] minted developer key id=#{key.id} for user #{user.id}"
  else
    key.update!(workflow_state: "active", auto_expire_tokens: false,
                root_account_id: account.resolved_root_account_id)
    if key.id != key_id
      note_deviation("developer key #{email}",
                     "the key already existed as id #{key.id}; the recording pins " \
                     "id #{key_id}")
    end
  end

  binding = DeveloperKeyAccountBinding.where(developer_key_id: key.id,
                                             account_id: account.id).first_or_initialize
  binding.workflow_state = "on"
  binding.save!

  AccessToken.where(developer_key_id: key.id, purpose: purpose)
             .where.not(workflow_state: "deleted").update_all(workflow_state: "deleted")

  token = AccessToken.new(id: token_id, developer_key_id: key.id, user_id: user.id,
                          purpose: purpose, workflow_state: "active")
  token.token = SecureRandom.hex(32)
  token.save!
  puts "[seed] minted access token id=#{token.id} for key #{key.id}"
  token.update!(workflow_state: "active")

  [token.full_token, key.id]
end

# The recorded headers pin the developer key and the access token ids, so
# the oracle has to mint them at exactly those ids: `x-canvas-meta`
# carries `dk=10000000000001` and `at=10000000000007`.
#
# Canvas' own `db:load_environment` creates developer keys of its own --
# the site admin's -- and those rows can hold the ids the recording
# pins. Nothing in a disposable oracle references them, so the rows that
# hold a pinned id are removed first, the way the built-in roles are
# rewritten above. A deviation is recorded when a row is removed.
def raw_rows(sql)
  ActiveRecord::Base.connection.select_all(sql).to_a
end

def free_the_pinned_ids(key_ids, token_ids)
  # The inventory first, read with RAW SQL: a disposable oracle's own rows
  # are disposable, and the recorded headers pin the key and token ids.
  # The model's own query is not enough -- a row the model cannot see still
  # holds its id, and the insert of the recorded id fails on it.
  puts "[seed] developer_keys rows: " +
       raw_rows("SELECT id, user_id, root_account_id, workflow_state FROM developer_keys ORDER BY id").inspect
  puts "[seed] access_tokens rows: " +
       raw_rows("SELECT id, developer_key_id, user_id, workflow_state FROM access_tokens ORDER BY id").inspect
  puts "[seed] developer_keys sequence: " +
       raw_rows("SELECT last_value, is_called FROM developer_keys_id_seq").inspect
  puts "[seed] users before: " +
       User.order(:id).map { |u| "#{u.id}(#{u.name})" }.join(", ")

  key_ids.each do |key_id|
    next if raw_rows("SELECT id FROM developer_keys WHERE id = #{key_id.to_i}").empty?

    # Canvas' `destroy` is a SOFT delete for both of these models
    # (`app/models/developer_key.rb` and `app/models/access_token.rb` set
    # `workflow_state = "deleted"` and keep the row), so the row has to
    # go for the id to be free again.
    ActiveRecord::Base.connection.execute(
      "DELETE FROM access_tokens WHERE developer_key_id = #{key_id.to_i}"
    )
    ActiveRecord::Base.connection.execute(
      "DELETE FROM developer_key_account_bindings WHERE developer_key_id = #{key_id.to_i}"
    )
    ActiveRecord::Base.connection.execute(
      "DELETE FROM developer_keys WHERE id = #{key_id.to_i}"
    )
    note_deviation("developer key #{key_id}",
                   "a key already held the id the recording pins; it was " \
                   "removed so the oracle can mint its own at that id")
  end

  token_ids.each do |token_id|
    next if raw_rows("SELECT id FROM access_tokens WHERE id = #{token_id.to_i}").empty?

    ActiveRecord::Base.connection.execute(
      "DELETE FROM access_tokens WHERE id = #{token_id.to_i}"
    )
    note_deviation("access token #{token_id}",
                   "a token already held the id the recording pins; it was removed")
  end

  puts "[seed] developer_keys after: " +
       raw_rows("SELECT id, user_id, root_account_id, workflow_state FROM developer_keys ORDER BY id").inspect
end

free_the_pinned_ids(
  [PINNED["developer_key_id"], OUTSIDER_DEVELOPER_KEY_ID,
   STUDENT_DEVELOPER_KEY_ID, OBSERVER_DEVELOPER_KEY_ID],
  [PINNED["access_token_id"], OUTSIDER_ACCESS_TOKEN_ID,
   STUDENT_ACCESS_TOKEN_ID, OBSERVER_ACCESS_TOKEN_ID]
)
raise_sequences_above_the_pinned_ids

actor = users[PINNED["user_id"]]
outsider = users[OUTSIDER_USER_ID]
raise "the replay seed has no denied actor (user #{OUTSIDER_USER_ID})" unless outsider
student = users[STUDENT_USER_ID]
raise "the replay seed has no student (user #{STUDENT_USER_ID})" unless student
observer = users[OBSERVER_USER_ID]
raise "the replay seed has no observer (user #{OBSERVER_USER_ID})" unless observer

actor_token, actor_key_id = mint_token(
  user: actor, key_id: PINNED["developer_key_id"], token_id: PINNED["access_token_id"],
  account: site_admin_account, email: "parity@example.com", purpose: "Parity oracle"
)
outsider_token, outsider_key_id = mint_token(
  user: outsider, key_id: OUTSIDER_DEVELOPER_KEY_ID, token_id: OUTSIDER_ACCESS_TOKEN_ID,
  account: site_admin_account, email: "user2@example.com", purpose: "Parity oracle denied"
)
# The pilot's other identities. Their answers are per identity, so each one
# needs its OWN credential: a bearer is what says who is asking.
student_token, student_key_id = mint_token(
  user: student, key_id: STUDENT_DEVELOPER_KEY_ID, token_id: STUDENT_ACCESS_TOKEN_ID,
  account: site_admin_account, email: "student@example.com", purpose: "Pilot oracle student"
)
observer_token, observer_key_id = mint_token(
  user: observer, key_id: OBSERVER_DEVELOPER_KEY_ID, token_id: OBSERVER_ACCESS_TOKEN_ID,
  account: site_admin_account, email: observer.email,
  purpose: "Pilot oracle observer"
)

note_seed("developer_key_id", actor_key_id)
note_seed("access_token_id", PINNED["access_token_id"])

# ----------------------------------------------------------------------
# The tables this seed does not create
# ----------------------------------------------------------------------

# The fixture carries more tables than the pilot route depends on. Every one
# of them is named here with the reason, so a reader can tell the difference
# between "not needed" and "forgotten".
CREATED_TABLES = %w[
  accounts users courses course_sections enrollments account_users
  learning_outcomes outcome_groups outcome_links
].freeze

FIXTURE.each_key do |table|
  next if CREATED_TABLES.include?(table)

  note_skip(table, "the pilot listing case does not read this table, and its " \
                   "rows carry Canvas' own model semantics (attachments, " \
                   "context modules, SIS imports) that this seed does not " \
                   "reproduce")
end

# Two fixture columns are the port's own concepts and have no Canvas
# counterpart: `users.role` and `enrollments.role` name what the port stores,
# while Canvas keeps the role in the account membership and in
# `enrollments.type`. The seed records that rather than pretending to set it.
note_deviation("users.role", "the fixture's role column is the port's own " \
                              "concept; Canvas keeps the role in the account " \
                              "membership and the enrollment rows")
note_deviation("enrollments.role", "the fixture's role column is the port's own " \
                                   "concept; Canvas names the role in " \
                                   "enrollments.type")

# ----------------------------------------------------------------------
# The summary
# ----------------------------------------------------------------------

FileUtils.mkdir_p(ORACLE_DIR)
FileUtils.chmod(0o700, ORACLE_DIR)

# The tokens go to files with mode 0600 and are never printed: a token in a
# CI log is a credential in a log.
File.write(File.join(ORACLE_DIR, "token_actor"), actor_token)
File.chmod(0o600, File.join(ORACLE_DIR, "token_actor"))
File.write(File.join(ORACLE_DIR, "token_outsider"), outsider_token)
File.chmod(0o600, File.join(ORACLE_DIR, "token_outsider"))
# The pilot's other identities get their own credentials, in their own
# files. A Canvas answer is per identity, so a recording of the student or
# of the observer needs that caller's own bearer.
File.write(File.join(ORACLE_DIR, "token_student"), student_token)
File.chmod(0o600, File.join(ORACLE_DIR, "token_student"))
File.write(File.join(ORACLE_DIR, "token_observer"), observer_token)
File.chmod(0o600, File.join(ORACLE_DIR, "token_observer"))

fixture = {
  "parity_account_id" => parity_account.id,
  "parity_user_id" => actor.id,
  "denied_user_id" => outsider.id,
  "student_user_id" => student.id,
  "observer_user_id" => observer.id,
  "course_id" => courses[PINNED["course_id"]]&.id,
  "course_section_id" => sections[PINNED["course_section_id"]]&.id,
  "enrollment_term_id" => term.id,
  "teacher_role_id" => roles["TeacherEnrollment"].id,
  "developer_key_id" => actor_key_id,
  "access_token_id" => PINNED["access_token_id"],
  "student_developer_key_id" => student_key_id,
  "observer_developer_key_id" => observer_key_id,
}
File.write(File.join(ORACLE_DIR, "fixture.json"), JSON.generate(fixture))
SUMMARY["fixture_ids"] = fixture

summary_text = JSON.pretty_generate(SUMMARY)
File.write(File.join(ORACLE_DIR, "seed-summary.json"), summary_text + "\n")

# stdout carries ids, counts and skip reasons. No token, no credential.
puts summary_text
