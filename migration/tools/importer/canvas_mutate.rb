# frozen_string_literal: true
#
# Changes the disposable Canvas after the first import.
#
# Runs INSIDE the Canvas container, through `rails runner`, against the same
# disposable database the seed filled. It is the second half of the data
# path's fixture: the changes a live Canvas makes after an import are the
# ones the incremental import has to carry over.
#
# Four changes, and each of them has to survive the incremental import:
#
#   * an enrollment is DEACTIVATED. The row stays in Canvas, with another
#     workflow state. An import that only adds rows leaves the port's
#     active grant behind, and the port keeps a grant Canvas revoked.
#   * an enrollment is DESTROYED. Canvas soft-deletes it, so the row leaves
#     the extraction entirely. An import that never deletes leaves the
#     grant in the port for good.
#   * a submission's grade is CHANGED. The row count does not move, so only
#     the value tells the two states apart.
#   * a submission is UPLOADED, with a file whose bytes are new. The
#     attachment, its association and its bytes have to arrive together.
#
# The summary it writes names what it changed and what it expects the port
# to hold afterwards: the ids, the workflow states, the grades, and the
# digest of the bytes it uploaded. The check reads that summary, so the
# expectation is written down by the thing that made the change, not by the
# thing that checks it.
#
# Usage:
#   RECOVERY_OUT_DIR=/recovery/out RECOVERY_SEED_DIR=/recovery/seed \
#     bundle exec rails runner /recovery/canvas_mutate.rb

require "digest"
require "fileutils"
require "json"

OUT_DIR = ENV.fetch("RECOVERY_OUT_DIR", "/recovery/out")
SEED_DIR = ENV.fetch("RECOVERY_SEED_DIR", "/recovery/seed")
SEED_SUMMARY = File.join(OUT_DIR, "seed-summary.json")

raise "the seed summary #{SEED_SUMMARY} is missing" unless File.exist?(SEED_SUMMARY)

seed = JSON.parse(File.read(SEED_SUMMARY))
tenants = seed.fetch("tenants")
tenant_a = tenants.find { |tenant| tenant["key"] == "tenant-a" }
tenant_b = tenants.find { |tenant| tenant["key"] == "tenant-b" }
raise "the seed holds no tenant-a" unless tenant_a
raise "the seed holds no tenant-b" unless tenant_b

# The bytes of the uploaded file. They are new bytes: the digest of these
# is not the digest of the file the seed wrote, so a port that kept the old
# file cannot pass the check.
def upload_bytes(label)
  "recovery lane uploaded bytes\nlabel=#{label}\nsecond line\n".b
end

def upload_attachment(submission, user, name, bytes)
  path = File.join(SEED_DIR, name)
  File.binwrite(path, bytes)
  uploaded = Canvas::UploadedFile.new(path, "text/plain")
  attachment = Attachment.create_data_attachment(submission, uploaded, name)
  AttachmentAssociation.create!(attachment: attachment, context: submission, user: user)
  attachment
end

def enrollment(id)
  found = Enrollment.find_by(id: id)
  raise "the enrollment #{id} is not there" unless found
  found
end

def submission(id)
  found = Submission.find_by(id: id)
  raise "the submission #{id} is not there" unless found
  found
end

# ---- the revocations -------------------------------------------------------

student_enrollment = enrollment(tenant_a["student_enrollment_id"])
raise "the student enrollment is not active" unless student_enrollment.active?
student_enrollment.deactivate
raise "the student enrollment did not deactivate" unless student_enrollment.reload.workflow_state == "inactive"

teacher_enrollment = enrollment(tenant_a["teacher_enrollment_id"])
raise "the teacher enrollment is not active" unless teacher_enrollment.active?
teacher_enrollment.destroy
raise "the teacher enrollment did not delete" unless teacher_enrollment.reload.workflow_state == "deleted"

# ---- the grade change ------------------------------------------------------

graded = submission(tenant_a["submission_id"])
previous_score = graded.score.to_f
graded.update!(score: 91.0, grade: "91", posted_at: Time.now.utc, workflow_state: "graded")
raise "the grade did not change" if graded.reload.score.to_f == previous_score

graded_b = submission(tenant_b["submission_id"])
previous_score_b = graded_b.score.to_f
graded_b.update!(score: 77.0, grade: "77", posted_at: Time.now.utc, workflow_state: "graded")
raise "the grade did not change" if graded_b.reload.score.to_f == previous_score_b

# ---- the upload ------------------------------------------------------------

course = Course.find(tenant_a["course_id"])
assignment = course.assignments.create!(title: "Recovery Upload Assignment",
                                        points_possible: 50.0)
upload = assignment.submissions.create!(user: User.find(tenant_a["student_id"]))
upload.update!(workflow_state: "submitted", submitted_at: Time.now.utc,
               posted_at: Time.now.utc)

bytes = upload_bytes(tenant_a["key"])
filename = "recovery-upload-tenant-a.txt"
attachment = upload_attachment(upload, User.find(tenant_a["student_id"]), filename, bytes)
raise "the uploaded attachment carries no md5" unless attachment.md5.present?
raise "the uploaded attachment holds no bytes" if attachment.size.to_i != bytes.bytesize

# ---- the summary -----------------------------------------------------------

summary = {
  "revoked" => [
    {
      "enrollment_id" => tenant_a["student_enrollment_id"],
      "user_id" => tenant_a["student_id"],
      "course_id" => tenant_a["course_id"],
      "kind" => "deactivated",
      "expected_workflow_state" => "inactive",
      "expected_present" => true
    },
    {
      "enrollment_id" => tenant_a["teacher_enrollment_id"],
      "user_id" => tenant_a["teacher_id"],
      "course_id" => tenant_a["course_id"],
      "kind" => "deleted",
      "expected_workflow_state" => nil,
      "expected_present" => false
    }
  ],
  "grades" => [
    {
      "submission_id" => tenant_a["submission_id"],
      "user_id" => tenant_a["student_id"],
      "course_id" => tenant_a["course_id"],
      "kind" => "changed",
      "previous_score" => previous_score,
      "previous_grade" => "80",
      "expected_score" => 91.0,
      "expected_grade" => "91"
    },
    {
      "submission_id" => tenant_b["submission_id"],
      "user_id" => tenant_b["student_id"],
      "course_id" => tenant_b["course_id"],
      "kind" => "changed",
      "previous_score" => previous_score_b,
      "previous_grade" => "80",
      "expected_score" => 77.0,
      "expected_grade" => "77"
    }
  ],
  "uploads" => [
    {
      "submission_id" => upload.id,
      "assignment_id" => assignment.id,
      "user_id" => tenant_a["student_id"],
      "course_id" => tenant_a["course_id"],
      "attachment_id" => attachment.id,
      "object_uuid" => attachment.uuid,
      "filename" => attachment.filename,
      "content_sha256" => Digest::SHA256.hexdigest(bytes),
      "content_md5" => Digest::MD5.hexdigest(bytes),
      "content_size" => bytes.bytesize
    }
  ]
}

File.write(File.join(OUT_DIR, "mutation-summary.json"), JSON.pretty_generate(summary) + "\n")

summary["revoked"].each do |entry|
  puts "revoked enrollment #{entry['enrollment_id']} (#{entry['kind']})"
end
summary["grades"].each do |entry|
  puts "changed the grade of submission #{entry['submission_id']} to #{entry['expected_grade']}"
end
summary["uploads"].each do |entry|
  puts "uploaded submission #{entry['submission_id']} with attachment #{entry['attachment_id']}"
end
puts "mutation summary written to #{File.join(OUT_DIR, 'mutation-summary.json')}"
