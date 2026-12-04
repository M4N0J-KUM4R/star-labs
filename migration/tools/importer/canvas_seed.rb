# frozen_string_literal: true
#
# Seeds the disposable Canvas with two tenants and real attachment bytes.
#
# Runs INSIDE the Canvas container, through `rails runner`, against the
# disposable database the boot script migrated. It is the data path's
# fixture: two root accounts (two tenants), each with a course, a teacher,
# a student, two enrollments, an assignment, a graded submission and one
# attachment whose bytes are written into Canvas' own file store.
#
# The bytes are real: they are written to disk and handed to Canvas the way
# a browser upload hands a file to it, so the row Canvas keeps carries the
# MD5 of the bytes it stored, and the extraction finds those bytes by that
# digest. The summary the script writes names the digest of exactly those
# bytes, so the lane can assert the digest -- not the size -- of what the
# import wrote.
#
# The summary is JSON, and it is read by the mutation script and by the
# check. It holds ids and digests only: no credential, no token.
#
# Usage:
#   RECOVERY_OUT_DIR=/recovery/out RECOVERY_SEED_DIR=/recovery/seed \
#     bundle exec rails runner /recovery/canvas_seed.rb

require "digest"
require "fileutils"
require "json"

OUT_DIR = ENV.fetch("RECOVERY_OUT_DIR", "/recovery/out")
SEED_DIR = ENV.fetch("RECOVERY_SEED_DIR", "/recovery/seed")

TENANTS = [
  { "key" => "tenant-a", "name" => "Recovery Tenant A", "label" => "A" },
  { "key" => "tenant-b", "name" => "Recovery Tenant B", "label" => "B" }
].freeze

FileUtils.mkdir_p(OUT_DIR)
FileUtils.mkdir_p(SEED_DIR)

# Canvas' own seed creates the two special accounts before anything else
# (`canvas-src/tmp/seed.rb:74-75`):
#
#   default_account = Account.default(force_create: true)
#   site_admin      = Account.site_admin(force_create: true)
#
# They are not optional in PRODUCTION mode: `Account.site_admin` reads the
# `site_admin_account_id` setting and does NOT create the account when
# Rails is in production
# (`canvas-src/app/models/account.rb:2122-2153`), so a production Canvas
# without them answers nil — and the AccountUser observer calls
# `Account.site_admin.id` on every AccountUser it saves
# (`canvas-src/app/observers/cacher.rb:48`). The first AccountUser of the
# first tenant therefore died with "undefined method 'id' for nil" before
# a single byte was written.
#
# The lane boots Canvas with RAILS_ENV=production, so the seed creates them
# the way Canvas' own seed does.
Account.default(force_create: true)
Account.site_admin(force_create: true)

# The bytes of one attachment. They are printable, so a failure to read
# them back is visible in a log, and they name the tenant they belong to,
# so the two tenants' bytes can never be confused for each other.
def attachment_bytes(key, label)
  "recovery lane attachment bytes\ntenant=#{key}\nlabel=#{label}\n".b
end

# The bytes on disk, where Canvas' own upload path can read them.
def write_seed_file(name, bytes)
  path = File.join(SEED_DIR, name)
  File.binwrite(path, bytes)
  path
end

# One attachment, uploaded the way an upload arrives: through the file
# store, so the row carries the digest of the bytes it stored.
def upload_attachment(submission, user, name, bytes)
  path = write_seed_file(name, bytes)
  uploaded = Canvas::UploadedFile.new(path, "text/plain")
  attachment = Attachment.create_data_attachment(submission, uploaded, name)
  AttachmentAssociation.create!(attachment: attachment, context: submission, user: user)
  attachment
end

# One pseudonym for a user, in the default account.
#
# Canvas' own seed gives every user one (`canvas-src/tmp/seed.rb:121-133`).
# The pseudonym is what a bearer resolves to, and it is one of the families
# the importer writes.
def ensure_pseudonym(user, unique_id)
  account = Account.default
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

def build_tenant(spec)
  account = Account.create!(name: spec["name"])

  # Canvas' User#email= creates the communication channel on the user, so
  # the user has to EXIST before the email is set: assigning the email
  # while the record is still unsaved raises "You cannot call create
  # unless the parent is saved" (app/models/user.rb:1185-1199).
  teacher = User.create!(name: "Recovery Teacher #{spec['label']}")
  teacher.email = "teacher-#{spec['key']}@recovery.invalid"
  teacher.save!
  AccountUser.create!(account: account, user: teacher)
  student = User.create!(name: "Recovery Student #{spec['label']}")
  student.email = "student-#{spec['key']}@recovery.invalid"
  student.save!
  AccountUser.create!(account: account, user: student)

  # Every user needs a PSEUDONYM in the default account, exactly as Canvas'
  # own seed gives them (`canvas-src/tmp/seed.rb:110-135`).
  #
  # A bearer token only authenticates if its user owns a pseudonym in the
  # DOMAIN root account: `AuthenticationMethods#load_pseudonym_from_access_token`
  # resolves the pseudonym for `Account.default`, and when it is nil the
  # request answers 401 even though the token is active and the enrollment
  # is right. It is also what the extraction reads: the pseudonyms family
  # is one of the families the importer writes, and a Canvas whose users
  # have no pseudonym is not the Canvas a real install has.
  ensure_pseudonym(teacher, teacher.email)
  ensure_pseudonym(student, student.email)

  course = Course.create!(name: "Recovery Course #{spec['label']}", account: account)
  teacher_enrollment = course.enroll_user(teacher, "TeacherEnrollment", enrollment_state: "active")
  student_enrollment = course.enroll_user(student, "StudentEnrollment", enrollment_state: "active")

  assignment = course.assignments.create!(title: "Recovery Assignment #{spec['label']}",
                                          points_possible: 100.0)
  submission = assignment.submissions.create!(user: student)
  # The grade needs a GRADER: Canvas refuses a grade change whose grader
  # cannot manage grades in the course ("Grade cannot be changed at this
  # time: You don't have permission to manage grades for this course",
  # `canvas-src/app/models/submission.rb:1933-1951`). The grader is the
  # teacher, who holds the permission through the TeacherEnrollment. The
  # same grader is what makes the LATER grade change (the mutation the
  # lane performs) legal.
  submission.update!(grader: teacher, workflow_state: "graded",
                     submitted_at: Time.now.utc, posted_at: Time.now.utc,
                     score: 80.0, grade: "80")

  bytes = attachment_bytes(spec["key"], spec["label"])
  filename = "recovery-#{spec['key']}.txt"
  attachment = upload_attachment(submission, student, filename, bytes)

  stored = attachment.saved_change_to_md5? || attachment.md5.present?
  raise "the attachment carries no md5" unless stored
  raise "the attachment holds no bytes" if attachment.size.to_i != bytes.bytesize
  raise "the attachment has no filename" if attachment.filename.blank?

  {
    "key" => spec["key"],
    "account_id" => account.id,
    "course_id" => course.id,
    "teacher_id" => teacher.id,
    "student_id" => student.id,
    "teacher_enrollment_id" => teacher_enrollment.id,
    "student_enrollment_id" => student_enrollment.id,
    "assignment_id" => assignment.id,
    "submission_id" => submission.id,
    "attachment_id" => attachment.id,
    "object_uuid" => attachment.uuid,
    "filename" => attachment.filename,
    "content_sha256" => Digest::SHA256.hexdigest(bytes),
    "content_md5" => Digest::MD5.hexdigest(bytes),
    "content_size" => bytes.bytesize,
    "initial_score" => 80.0,
    "initial_grade" => "80"
  }
end

tenants = TENANTS.map { |spec| build_tenant(spec) }

summary = {
  "tenants" => tenants,
  "attachment_count" => tenants.sum { |tenant| 1 }
}
File.write(File.join(OUT_DIR, "seed-summary.json"), JSON.pretty_generate(summary) + "\n")

tenants.each do |tenant|
  puts "seeded tenant #{tenant['key']}: account=#{tenant['account_id']} " \
       "course=#{tenant['course_id']} submission=#{tenant['submission_id']} " \
       "attachment=#{tenant['attachment_id']}"
end
puts "seed summary written to #{File.join(OUT_DIR, 'seed-summary.json')}"
