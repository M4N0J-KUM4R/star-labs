"""The externally visible effect of every job the pinned Canvas can run.

JOB-01 asks for one entry per externally visible effect: what the job
*produces* that a user or a client can observe — a file written, a grade
persisted, a notification sent, a row deleted — and where in the pinned
Canvas that production happens.

A queued row in `delayed_jobs` is **not** an effect: it is the record that
the work is pending. Every string below names the thing the work leaves
behind.

The keys are the tags of `job_inventory.py`. A key that is missing is a job
whose effect has not been established from the pinned source; the inventory
marks it `not_described` rather than guessing.
"""

from __future__ import annotations

# The job tag -> (the effect, the pinned source line that produces it).
JOB_EFFECTS: dict[str, tuple[str, str]] = {
    "AbstractAssignment#generate_comments_from_files": (
        "the submission comments of the assignment's attached files are written",
        "canvas-src/app/models/abstract_assignment.rb:3080-3110",
    ),
    "AbstractAssignment#hide_submissions": (
        "the assignment's submissions are hidden (the grades are hidden from the students)",
        "canvas-src/app/models/abstract_assignment.rb:4417-4440",
    ),
    "AbstractAssignment#post_scheduled_comments": (
        "the scheduled comment is posted (the comment is written into the submission)",
        "canvas-src/app/models/abstract_assignment.rb:4343-4358",
    ),
    "AbstractAssignment#post_scheduled_submissions": (
        "the scheduled submission is posted (the submission's workflow state is set to submitted)",
        "canvas-src/app/models/abstract_assignment.rb:4360-4366",
    ),
    "AbstractAssignment#post_submissions": (
        "the assignment's submissions are posted (the grades are released to the students)",
        "canvas-src/app/models/abstract_assignment.rb:4367-4390",
    ),
    "AbstractAssignment#touch_assignment_and_submittable": (
        "the assignment's and the submission's updated_at are touched, so the caches that hold them are invalidated",
        "canvas-src/app/models/abstract_assignment.rb:2015-2025",
    ),
    "Accessibility::CourseScanService#scan": (
        "the course's accessibility issues (the scan's rows) are written",
        "canvas-src/app/services/accessibility/course_scan_service.rb:35-60",
    ),
    "Accessibility::UserCourseScanService#perform_scan": (
        "the user's course accessibility scan rows are written",
        "canvas-src/app/services/accessibility/user_course_scan_service.rb:38-60",
    ),
    "Account#clear_downstream_caches": (
        "the account's downstream caches are cleared",
        "canvas-src/app/models/account.rb:810-815",
    ),
    "Account#clear_k5_cache": (
        "the account's cached pages are dropped from the K5 cache",
        "canvas-src/app/models/account.rb:2760-2770",
    ),
    "Account#delete_horizon_tenants": (
        "the Horizon tenants are deleted",
        "canvas-src/app/controllers/accounts_controller.rb:1195-1210",
    ),
    "Account#provision_horizon_tenants": (
        "the Horizon tenants are provisioned",
        "canvas-src/app/controllers/accounts_controller.rb:1195-1210",
    ),
    "Account#update_account_associations": (
        "the account associations of the imported SIS rows are written",
        "canvas-src/app/models/sis_batch.rb:190-205",
    ),
    "Account#update_user_dashboards": (
        "the dashboard rows of the account's users are refreshed",
        "canvas-src/app/models/account.rb:2750-2760",
    ),
    "Account.invalidate_inherited_caches": (
        "the caches the account inherits from its parent account are invalidated",
        "canvas-src/app/models/account.rb:1028-1040",
    ),
    "Account::BulkUpdate#remove_users": (
        "the users are removed from the account (the enrollments are ended and the users are unsubscribed)",
        "canvas-src/app/models/account/bulk_update.rb:56-90",
    ),
    "Account::BulkUpdate#update_users": (
        "the users' account settings are updated in bulk (the group memberships and the notification settings are written)",
        "canvas-src/app/models/account/bulk_update.rb:28-55",
    ),
    "AccountReport#delete_account_report_rows": (
        "the report's rows are deleted",
        "canvas-src/app/models/account_report.rb:187-192",
    ),
    "AccountReport#run_report": (
        "the report's CSV file and the attachment that holds it, the report's terminal state "
        "(complete / error) and the user's notification (Report Generated or Report Generation Failed)",
        "canvas-src/gems/plugins/account_reports/lib/account_reports.rb:256-287",
    ),
    "AccountReports::ReportHelper#run_account_report_runner": (
        "the parallel report's rows are written into account_report_rows and the report's file is assembled",
        "canvas-src/gems/plugins/account_reports/lib/account_reports/report_helper.rb:369-395",
    ),
    "Announcement#create_observer_alerts": (
        "the observers of the announcement get their alert",
        "canvas-src/app/models/announcement.rb:205-225",
    ),
    "Api::V1::Submission#process_attachment": (
        "the submission's attached file is processed and its file record written",
        "canvas-src/lib/api/v1/submission.rb:545-575",
    ),
    "AssetUserAccessLog.compact": (
        "the old asset access log rows are deleted",
        "canvas-src/app/models/asset_user_access_log.rb:230-245",
    ),
    "Assignment::BulkUpdate#run": (
        "the assignment's submissions are updated in bulk (the assignments are published or unpublished and the due dates are changed)",
        "canvas-src/app/models/assignment/bulk_update.rb:30-80",
    ),
    "AssignmentUtil.process_due_date_reminder": (
        "the due date reminder is sent to the students (the alert rows are written)",
        "canvas-src/lib/assignment_util.rb:79-110",
    ),
    "Attachment#infer_encoding": (
        "the attachment's detected encoding is stored on the attachment",
        "canvas-src/app/models/attachment.rb:280-300",
    ),
    "Attachment.migrate_attachments": (
        "the merged user's attachments are moved to the surviving user",
        "canvas-src/lib/user_merge.rb:212-228",
    ),
    "AutoGradeOrchestrationService#run_auto_grader": (
        "the assignment is graded (the grades are written onto the submissions)",
        "canvas-src/app/services/auto_grade_orchestration_service.rb:58-90",
    ),
    "BasicLTI::BasicOutcomes::LtiResponse#fetch_attachment_and_save_submission": (
        "the LTI attachment is fetched and the submission's file is saved",
        "canvas-src/lib/basic_lti/basic_outcomes.rb:260-280",
    ),
    "BounceNotificationProcessor#process": (
        "the bounced notifications are processed and the channel's bounce count is raised",
        "canvas-src/app/models/bounce_notification_processor.rb:35-55",
    ),
    "BrandConfig#save_and_sync_to_s3!": (
        "the brand config is saved and synced to the S3 bucket",
        "canvas-src/app/controllers/brand_configs_controller.rb:245-265",
    ),
    "BrandConfigRegenerator#process_sync": (
        "the brand config is regenerated and synced to the accounts that inherit it",
        "canvas-src/lib/brand_config_regenerator.rb:43-70",
    ),
    "CC::Importer::CCWorker": (
        "the Common Cartridge is imported (the course's items are written)",
        "canvas-src/lib/cc/importer/cc_worker.rb:21-45",
    ),
    "Canvas::Migration::Worker::CourseCopyWorker": (
        "the course is copied into the new course (the copied items are written)",
        "canvas-src/lib/canvas/migration/worker/course_copy_worker.rb:21-45",
    ),
    "Canvas::Migration::Worker::QtiWorker": (
        "the QTI package is converted (the migration's items are written)",
        "canvas-src/gems/plugins/qti_exporter/lib/canvas/migration/worker/qti_worker.rb:23-50",
    ),
    "Canvas::Migration::Worker::ZipFileWorker": (
        "the migration's zip package is unpacked (the migration's items are written)",
        "canvas-src/lib/canvas/migration/worker/zip_file_worker.rb:21-45",
    ),
    "CanvasOperations::BaseOperation#run": (
        "the canvas operation runs (the rows it writes are written)",
        "canvas-src/lib/canvas_operations/base_operation.rb:98-120",
    ),
    "CommunicationChannel::BulkActions::ResetBounceCounts#reset_bounce_counts!": (
        "the bounce counts of the communication channels are reset",
        "canvas-src/app/models/communication_channel/bulk_actions.rb:110-130",
    ),
    "ConditionalRelease::OverrideHandler#handle_grade_change": (
        "the conditional release overrides are applied (the submissions are released)",
        "canvas-src/app/models/conditional_release/override_handler.rb:25-60",
    ),
    "ContentExport#export": (
        "the export file is written and attached to the export row",
        "canvas-src/app/models/content_export.rb:160-180",
    ),
    "ContentMigration#<dynamic>": (
        "the content migration's worker runs (the migration's items are copied); the worker class is the plugin's setting, so the tag is only known when the job runs",
        "canvas-src/app/models/content_migration.rb:430-445",
    ),
    "ContentMigration#import_content": (
        "the course is copied: the new course and its content are created",
        "canvas-src/app/models/content_migration.rb:420-440",
    ),
    "ContentMigration#queue_migration": (
        "the migration's items are queued for copying",
        "canvas-src/app/models/content_migration.rb:470-490",
    ),
    "ContentZipper.process_attachment": (
        "the attachment's file is processed and its file record written",
        "canvas-src/lib/content_zipper.rb:38-60",
    ),
    "ContextExternalTool#update_unified_tool_id": (
        "the tool's unified tool id is written",
        "canvas-src/app/models/context_external_tool.rb:1535-1545",
    ),
    "ConversationBatch#deliver": (
        "the batch's messages are delivered: the conversations' messages are written",
        "canvas-src/app/models/conversation_batch.rb:120-140",
    ),
    "ConversationParticipant#process_new_message": (
        "the new message is written into the conversation",
        "canvas-src/app/helpers/conversations_helper.rb:95-115",
    ),
    "ConversationParticipant.do_batch_update": (
        "the conversation participants' settings are updated in bulk (the message preferences are written)",
        "canvas-src/app/models/conversation_participant.rb:594-620",
    ),
    "Course#batch_update_context_modules": (
        "the course's context modules are updated in bulk (the module items are created, updated or deleted)",
        "canvas-src/app/models/course.rb:4880-4960",
    ),
    "Course#bulk_assign_enrollment_paces": (
        "the course's enrollment paces are assigned in bulk (the pace items are written)",
        "canvas-src/app/models/course.rb:2771-2800",
    ),
    "Course#clear_todo_list_cache": (
        "the course's todo list cache is cleared",
        "canvas-src/app/models/course.rb:4597-4600",
    ),
    "Course#expire_pending_grade_publishing_statuses": (
        "the course's pending grade publishing statuses are expired",
        "canvas-src/app/models/course.rb:2610-2625",
    ),
    "Course#generate_csv": (
        "the course's CSV is generated (the course's rows are written into the file)",
        "canvas-src/app/models/course.rb:2809-2860",
    ),
    "Course#ingest_horizon_content": (
        "the Horizon content is ingested into the course",
        "canvas-src/app/models/course.rb:1710-1725",
    ),
    "Course#refresh_content_participation_counts": (
        "the course's content participation counts are refreshed (the counts are written)",
        "canvas-src/app/models/course.rb:4611-4640",
    ),
    "Course#sync_homeroom_enrollments": (
        "the homeroom course's enrollments are synchronised (the enrollments are written)",
        "canvas-src/app/models/course.rb:4265-4300",
    ),
    "Course#update_account_associations": (
        "the course's account associations (its sub-accounts) are written",
        "canvas-src/app/models/course.rb:570-590",
    ),
    "Course.do_batch_update": (
        "the course's enrollments are updated in bulk (the enrollments and the section settings are written)",
        "canvas-src/app/models/course.rb:4501-4533",
    ),
    "CourseLinkValidator#process": (
        "the course links are validated and the validation results are written",
        "canvas-src/lib/course_link_validator.rb:25-50",
    ),
    "CoursePace#publish": (
        "the course pace is published (the pace's items and the publish progress are written)",
        "canvas-src/app/models/course_pace.rb:145-170",
    ),
    "CourseReport#run_report": (
        "the course report's CSV file is written and the report's terminal state is set (complete or error)",
        "canvas-src/app/models/course_report.rb:64-110",
    ),
    "Courses::HorizonService#convert_course_to_horizon": (
        "the course is converted to a Horizon course (the Horizon records are written)",
        "canvas-src/app/services/courses/horizon_service.rb:52-90",
    ),
    "Courses::TimetableEventBuilder#create_or_update_events": (
        "the calendar events are created or updated",
        "canvas-src/app/controllers/calendar_events_api_controller.rb:1495-1515",
    ),
    "CoursesController#re_send_invitations!": (
        "the course's invitations are sent again (the invitation emails are sent)",
        "canvas-src/app/models/course.rb:4534-4560",
    ),
    "CustomGradebookColumnDatum#process_bulk_update_custom_columns": (
        "the values of the custom gradebook columns are written",
        "canvas-src/app/models/custom_gradebook_column_datum.rb:30-50",
    ),
    "DataFixup::ImportInstfsAttachments#run": (
        "the one-off data fixup runs (the attachments of the imported instances are copied)",
        "canvas-src/lib/data_fixup/import_instfs_attachments.rb:110-130",
    ),
    "Delayed::Batch.serial": (
        "the batched jobs run one after the other (each job of the batch leaves its own effect behind)",
        "canvas-src/app/controllers/application_controller.rb:126-135",
    ),
    "DelayedMessage.summarize": (
        "the delayed messages are consolidated into one digest message per conversation",
        "canvas-src/lib/summary_message_consolidator.rb:45-70",
    ),
    "DeveloperKey#manage_external_tools_multi_shard": (
        "the external tools are managed across the shards (the tool records are written on every shard)",
        "canvas-src/app/models/developer_key.rb:550-580",
    ),
    "DeveloperKey#manage_external_tools_on_shard": (
        "the developer's external tools on the shard are managed (created or removed)",
        "canvas-src/app/models/developer_key.rb:545-560",
    ),
    "DifferentiationTag::Jobs::Workers::TagOverrideConverterWorker#perform": (
        "the differentiation tag overrides are converted",
        "canvas-src/app/services/differentiation_tag/jobs/workers/tag_override_converter_worker.rb:15-35",
    ),
    "DiscussionEntry#broadcast_report_notification": (
        "the report notification is broadcast to the discussion's participants",
        "canvas-src/app/models/discussion_entry.rb:655-675",
    ),
    "DiscussionTopic#update_based_on_date": (
        "the discussion topic's availability is updated from its date",
        "canvas-src/app/models/discussion_topic.rb:355-370",
    ),
    "DiscussionTopic::MaterializedView#update_materialized_view": (
        "the discussion topic's materialized view rows are refreshed",
        "canvas-src/app/models/discussion_topic/materialized_view.rb:155-175",
    ),
    "Enrollment#re_send_confirmation_if_invited!": (
        "the enrollment's invitation email is sent again",
        "canvas-src/app/models/enrollment.rb:280-300",
    ),
    "Enrollment.batch_add_to_favorites": (
        "the enrollments are added to the favorites (the favorite rows are written)",
        "canvas-src/app/models/enrollment.rb:783-800",
    ),
    "Enrollment.recompute_due_dates_and_scores": (
        "the due dates and the course scores of the affected enrollments are recomputed",
        "canvas-src/app/models/enrollment.rb:1143-1180",
    ),
    "Enrollment::BatchStateUpdater.run_call_backs_for": (
        "the enrollments' state callbacks are run (the enrollment state rows are written)",
        "canvas-src/app/models/enrollment/batch_state_updater.rb:255-290",
    ),
    "Enrollment::BulkUpdate#bulk_enrollment": (
        "the enrollments are created, updated or ended in bulk (the enrollment rows are written)",
        "canvas-src/app/models/enrollment/bulk_update.rb:33-90",
    ),
    "EportfoliosController#process_attachment": (
        "the eportfolio's attachment is processed and its file record written",
        "canvas-src/app/controllers/eportfolios_controller.rb:230-250",
    ),
    "EpubExport#convert_to_epub": (
        "the epub file is converted",
        "canvas-src/app/models/epub_export.rb:175-190",
    ),
    "EpubExport#export": (
        "the epub export's file is written and attached",
        "canvas-src/app/models/epub_export.rb:115-135",
    ),
    "EpubExport#generate": (
        "the epub is generated",
        "canvas-src/app/models/epub_export.rb:135-155",
    ),
    "EpubExport#mark_exported": (
        "the epub export is marked exported",
        "canvas-src/app/models/epub_export.rb:130-142",
    ),
    "ErrorReport#send_to_external": (
        "the error report is sent to the external error service",
        "canvas-src/app/controllers/errors_controller.rb:165-185",
    ),
    "Folder#clear_active_users_cache": (
        "the folder's active users cache is dropped",
        "canvas-src/app/models/folder.rb:660-675",
    ),
    "Folder#clear_permissions_cache": (
        "the folder's permissions cache is dropped",
        "canvas-src/app/models/folder.rb:660-675",
    ),
    "Gradebook::ApplyScoreToUngradedSubmissions#process_apply_score": (
        "the score is applied to the ungraded submissions (the grades are written)",
        "canvas-src/lib/gradebook/apply_score_to_ungraded_submissions.rb:25-45",
    ),
    "Gradebook::FinalGradeOverrides#process_bulk_update": (
        "the final grade overrides are applied (the grades are written)",
        "canvas-src/lib/gradebook/final_grade_overrides.rb:40-65",
    ),
    "GradebookImporter#create_from": (
        "the gradebook upload's columns are created",
        "canvas-src/app/models/gradebook_upload.rb:25-45",
    ),
    "GradingPeriodGroup#recompute_course_scores": (
        "the course scores are recomputed for the grading period",
        "canvas-src/app/models/grading_period_group.rb:85-105",
    ),
    "GroupAndMembershipImporter#import_groups_from_attachment": (
        "the groups and their members are imported (the group rows are written)",
        "canvas-src/app/models/group_and_membership_importer.rb:45-80",
    ),
    "GroupCategory#assign_unassigned_members": (
        "the unassigned members are assigned to the groups",
        "canvas-src/app/models/group_category.rb:530-550",
    ),
    "HasContentTags#update_associated_content_tags": (
        "the content tags of the record are written",
        "canvas-src/lib/has_content_tags.rb:15-35",
    ),
    "IncomingMailProcessor::IncomingMessageProcessor#process": (
        "the incoming mail is processed (the message is handled and its errors are reported)",
        "canvas-src/gems/incoming_mail_processor/lib/incoming_mail_processor/incoming_message_processor.rb:176-200",
    ),
    "JobsV2Controller#run_unstucker!": (
        "the stuck jobs are unstuck (the job rows are released to run again)",
        "canvas-src/app/controllers/jobs_v2_controller.rb:718-760",
    ),
    "Lti::AssetProcessorTiiMigrationWorker#perform": (
        "the LTI tool migration runs (the migrated tool's records are written)",
        "canvas-src/lib/lti/asset_processor_tii_migration_worker.rb:40-80",
    ),
    "Lti::ContentItemUtil#<dynamic>": (
        "the LTI callback is sent to the tool's callback URL; the method is a runtime argument, so the "
        "tag is only known when the job runs",
        "canvas-src/gems/canvas_http/lib/canvas_http.rb:83-97",
    ),
    "Lti::LogoutService::Runner": (
        "the LTI logout is performed (the tool's logout session is ended)",
        "canvas-src/app/models/lti/logout_service.rb:60-105",
    ),
    "Lti::PlatformNotificationService#post": (
        "the LTI platform notification is posted to the tool's URL",
        "canvas-src/app/services/lti/platform_notification_service.rb:120-140",
    ),
    "MasterCourses::MasterMigration#perform_exports": (
        "the master migration's exports are performed (the exported content is written)",
        "canvas-src/app/models/master_courses/master_migration.rb:125-140",
    ),
    "MediaObject#add_media_files": (
        "the media (Studio / Kaltura) file records of the attachment are created",
        "canvas-src/app/models/attachment.rb:460-480",
    ),
    "MediaObject#create_if_id_exists": (
        "the media object is created when the external media exists",
        "canvas-src/app/models/media_object.rb:200-215",
    ),
    "MediaObject#request_captions": (
        "the captions are requested from the media service",
        "canvas-src/app/models/media_object.rb:335-350",
    ),
    "MediaObject#retrieve_details": (
        "the media object's details are retrieved and stored",
        "canvas-src/app/controllers/media_objects_controller.rb:390-405",
    ),
    "MediaObject#retrieve_details_ensure_codecs": (
        "the media's details and its codecs are retrieved and stored",
        "canvas-src/app/models/media_object.rb:225-240",
    ),
    "MediaObject#update_title_on_kaltura": (
        "the media's title is updated on the media service",
        "canvas-src/app/models/media_object.rb:65-85",
    ),
    "MediaObject#updated_viewed_at_and_retrieve_details": (
        "the media's viewed-at is updated and its details are retrieved",
        "canvas-src/app/models/media_object.rb:355-375",
    ),
    "MediaObject.refresh_media_files": (
        "the media object's files are refreshed from Kaltura (the file records are written)",
        "canvas-src/app/models/media_object.rb:179-200",
    ),
    "MediaTrack#sync_asr_subtitles": (
        "the automatic subtitles are synced onto the media track",
        "canvas-src/app/models/media_track.rb:85-100",
    ),
    "MessageDispatcher#deliver_batch": (
        "the batch of messages is delivered to their recipients (each message's delivered state is written)",
        "canvas-src/lib/message_dispatcher.rb:44-60",
    ),
    "MessageDispatcher::DeliverWorker": (
        "the message is delivered to its recipients (the message's delivered state is written)",
        "canvas-src/lib/message_dispatcher.rb:26-60",
    ),
    "MicrosoftSync::StateMachineJob#run": (
        "the Microsoft sync state machine runs (the sync records are written)",
        "canvas-src/lib/microsoft_sync/state_machine_job.rb:254-290",
    ),
    "Mutations::ImportOutcomes#execute": (
        "the outcomes are imported (the learning outcome rows are written)",
        "canvas-src/app/graphql/mutations/import_outcomes.rb:120-160",
    ),
    "Notifier#send_notification": (
        "the notification is sent (the message is written and delivered)",
        "canvas-src/app/models/notifier.rb:21-60",
    ),
    "OutcomeGroupsApiController#add_outcome_group_async": (
        "the outcome group is added (the outcome group rows are written)",
        "canvas-src/app/controllers/outcome_groups_api_controller.rb:743-780",
    ),
    "OutcomeImport#run": (
        "the outcomes are imported (the outcome rows are written)",
        "canvas-src/app/models/outcome_import.rb:85-100",
    ),
    "Outcomes::AccountOutcomeRollupOrchestrator#perform_rollup_calculation": (
        "the account's outcome rollup is calculated (the rollup rows are written)",
        "canvas-src/app/services/outcomes/account_outcome_rollup_orchestrator.rb:76-110",
    ),
    "PeriodicJobs#<dynamic>": (
        "every periodic entry of the schedule is enqueued through this one dispatch; the method is a "
        "runtime argument, so the tag is only known when the job runs",
        "canvas-src/config/initializers/periodic_jobs.rb:61-69",
    ),
    "Plannable#update_associated_planner_overrides": (
        "the planner overrides of the record are written",
        "canvas-src/lib/plannable.rb:125-140",
    ),
    "Progress#<dynamic>": (
        "the tracked work runs and the progress row moves from queued to running to completed; the target's class is a runtime argument, so the tag is only known when the job runs",
        "canvas-src/app/models/progress.rb:126-140",
    ),
    "Quizzes::QuizRegrader::Regrader.regrade!": (
        "the quiz is regraded (the submission scores are written)",
        "canvas-src/app/models/quizzes/quiz_regrader/regrader.rb:31-60",
    ),
    "Quizzes::QuizStatistics#__process_csv_job": (
        "the quiz statistics CSV is produced",
        "canvas-src/app/models/quizzes/quiz_statistics.rb:85-105",
    ),
    "Rubric#process_generate_criteria_via_llm": (
        "the rubric's criteria are generated (the rubric rows are written)",
        "canvas-src/app/models/rubric.rb:546-560",
    ),
    "Rubric#process_regenerate_criteria_via_llm": (
        "the rubric's criteria are regenerated (the rubric rows are written)",
        "canvas-src/app/models/rubric.rb:556-570",
    ),
    "RubricImport#run": (
        "the rubrics are imported (the rubric rows are written)",
        "canvas-src/app/models/rubric_import.rb:60-80",
    ),
    "SIS::CSV::ImportRefactored#run_parallel_importer": (
        "the SIS rows are imported: the users, courses, sections and enrollments are written",
        "canvas-src/lib/sis/csv/import_refactored.rb:360-390",
    ),
    "ScheduledPost#process_scheduled_posts": (
        "the scheduled posts that are due are published (the post is written to the recipients)",
        "canvas-src/app/models/scheduled_post.rb:50-70",
    ),
    "ScheduledPublication#publish_if_scheduled": (
        "the scheduled publication that is due is published",
        "canvas-src/app/models/scheduled_publication.rb:40-55",
    ),
    "Services::SubmitHomeworkService::CopyWorker": (
        "the attachment's file is cloned into the submitted submission (the attachment's file record is written)",
        "canvas-src/lib/services/submit_homework_service.rb:50-86",
    ),
    "Services::SubmitHomeworkService::EmailWorker": (
        "the submission's confirmation email is sent",
        "canvas-src/lib/services/submit_homework_service.rb:26-36",
    ),
    "SisBatch#<dynamic>": (
        "the SIS batch runs (the imported rows are written); the work object is a `Delayed::PerformableMethod`, so the tag is only known when the job runs",
        "canvas-src/app/models/sis_batch.rb:176-190",
    ),
    "SisBatch#restore_states_for_batch": (
        "the SIS import's enrollment states are restored (the enrollment state rows are written)",
        "canvas-src/app/models/sis_batch.rb:963-986",
    ),
    "SisBatch.process_all_for_account": (
        "the SIS batches of the account are imported: the users, courses, sections and enrollments are "
        "written, the batch's state becomes imported, and the errors report is written as a downloadable file",
        "canvas-src/app/models/sis_batch.rb:268-289",
    ),
    "SmartSearch#index_course": (
        "the course's documents are indexed for search (the search rows are written)",
        "canvas-src/lib/smart_search.rb:175-195",
    ),
    "SmartSearchable#generate_embeddings": (
        "the record's search embeddings are generated and stored",
        "canvas-src/lib/smart_searchable.rb:75-95",
    ),
    "SplitUsers#recompute_due_dates_and_scores": (
        "the split users' due dates and course scores are recomputed",
        "canvas-src/app/models/split_users.rb:530-550",
    ),
    "Submission#<dynamic>": (
        "the submission is sent to the plagiarism service it uses (Turnitin or Vericite); the method is "
        "a runtime argument, so the tag is only known when the job runs",
        "canvas-src/app/models/submission.rb:1522-1536",
    ),
    "Submission#check_turnitin_status": (
        "the submission's Turnitin status is checked and stored",
        "canvas-src/app/models/submission.rb:900-925",
    ),
    "Submission#check_vericite_status": (
        "the submission's Vericite status is checked and stored",
        "canvas-src/app/models/submission.rb:1295-1315",
    ),
    "Submission#context_module_action": (
        "the module items' completion requirements are updated for the students",
        "canvas-src/app/controllers/assignments_controller.rb:360-375",
    ),
    "Submission#get_web_snapshot": (
        "the submission's web snapshot is fetched and stored",
        "canvas-src/app/models/submission.rb:2025-2040",
    ),
    "Submission#process_bulk_update": (
        "the bulk grade update is applied: the submissions' grades are written",
        "canvas-src/app/models/submission.rb:3380-3400",
    ),
    "Submission#submit_to_turnitin": (
        "the submission is sent to Turnitin",
        "canvas-src/app/models/submission.rb:935-950",
    ),
    "Submission#submit_to_vericite": (
        "the submission is sent to Vericite",
        "canvas-src/app/models/submission.rb:1380-1400",
    ),
    "Switchman::DatabaseServer#<dynamic>": (
        "the work runs in the shard's region; the class and the method are runtime arguments, so the tag is only known when the job runs",
        "canvas-src/config/initializers/switchman.rb:185-205",
    ),
    "ToolConfiguration#update_unified_tool_id": (
        "the LTI tool's unified tool id is written",
        "canvas-src/app/models/lti/tool_configuration.rb:170-185",
    ),
    "Turnitin::OutcomeResponseProcessor#update_originality_data": (
        "the Turnitin originality data is written onto the submission",
        "canvas-src/lib/turnitin/outcome_response_processor.rb:65-90",
    ),
    "User#update_root_account_ids": (
        "the user's root account ids are written",
        "canvas-src/app/models/user.rb:710-730",
    ),
    "UserMerge#recompute_due_dates_and_scores": (
        "the merged user's due dates and course scores are recomputed",
        "canvas-src/lib/user_merge.rb:212-228",
    ),
    "VideoCaptionService#check_if_captions_are_ready": (
        "the caption job's status is checked and the captions are stored when they are ready",
        "canvas-src/app/services/video_caption_service.rb:70-90",
    ),
    "VideoCaptionService#poll_if_we_can_request_captions_yet": (
        "the caption request is polled for the next attempt",
        "canvas-src/app/services/video_caption_service.rb:30-50",
    ),
    "VideoCaptionService#request_to_start_caption_generation": (
        "the caption generation is requested from the media service",
        "canvas-src/app/services/video_caption_service.rb:60-80",
    ),
    "WebConference#invite_users_from_context": (
        "the users are invited to the conference (the invitations are sent)",
        "canvas-src/app/controllers/conferences_controller.rb:355-375",
    ),
    "WebZipExport#convert_to_offline_web_zip": (
        "the offline web zip is converted",
        "canvas-src/app/models/web_zip_export.rb:55-70",
    ),
    "WebZipExport#generate": (
        "the offline web zip is generated",
        "canvas-src/app/models/web_zip_export.rb:35-50",
    ),
    "YoutubeMigrationService#perform_conversion": (
        "the YouTube video is converted and the new media is written",
        "canvas-src/app/services/youtube_migration_service.rb:225-245",
    ),
    "YoutubeMigrationService#perform_selected_conversions": (
        "the selected YouTube videos are converted and the new media is written",
        "canvas-src/app/services/youtube_migration_service.rb:250-270",
    ),
    "YoutubeMigrationService#scan": (
        "the course's YouTube videos are scanned (the scan rows are written)",
        "canvas-src/app/services/youtube_migration_service.rb:70-90",
    ),
}

# The periodic entry name -> (the effect, the pinned source line).
SCHEDULED_EFFECTS: dict[str, tuple[str, str]] = {
    "SessionPersistenceToken.delete_all": (
        "the expired session persistence tokens are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:110-112",
    ),
    "ExternalFeedAggregator.process": (
        "the external feeds are fetched and their entries are written",
        "canvas-src/config/initializers/periodic_jobs.rb:114-116",
    ),
    "SummaryMessageConsolidator.process": (
        "the delayed messages are consolidated into one digest message per conversation",
        "canvas-src/config/initializers/periodic_jobs.rb:118-120",
    ),
    "Reporting::CountsReport.process": (
        "the report counts (the report's rows) are written",
        "canvas-src/config/initializers/periodic_jobs.rb:122-124",
    ),
    "Account.update_all_update_account_associations": (
        "the account associations of every account are refreshed",
        "canvas-src/config/initializers/periodic_jobs.rb:126-128",
    ),
    "StreamItem.destroy_stream_items": (
        "the old stream items are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:130-132",
    ),
    "IncomingMailProcessor::IncomingMessageProcessor#process": (
        "the incoming mail is processed: the messages are written into the conversations",
        "canvas-src/config/initializers/periodic_jobs.rb:134-141",
    ),
    "IncomingMailProcessor::Instrumentation#process": (
        "the incoming mail instrumentation is collected",
        "canvas-src/config/initializers/periodic_jobs.rb:143-145",
    ),
    "ErrorReport.destroy_error_reports": (
        "the old error reports are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:147-152",
    ),
    "Delayed::Job::Failed.cleanup_old_jobs": (
        "the old failed job rows are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:154-160",
    ),
    "Alerts::DelayedAlertSender.process": (
        "the queued alerts are sent to their recipients",
        "canvas-src/config/initializers/periodic_jobs.rb:162-164",
    ),
    "Attachment.do_notifications": (
        "the attachment notifications (the upload statuses) are sent to their recipients",
        "canvas-src/config/initializers/periodic_jobs.rb:166-169",
    ),
    "AccessToken.send_expiration_reminders": (
        "the expiring access tokens get their expiry reminder",
        "canvas-src/config/initializers/periodic_jobs.rb:171-173",
    ),
    "Attachments::GarbageCollector::ContentExportAndMigrationContextType.delete_content": (
        "the content export and content migration attachments that are past their window are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:175-177",
    ),
    "Attachments::GarbageCollector::ContentExportContextType.delete_content": (
        "the content export attachments that are past their window are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:179-181",
    ),
    "Ignore.cleanup": (
        "the old ignored records are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:184-186",
    ),
    "DelayedMessageScrubber.scrub_all": (
        "the delayed messages that hold personal data are scrubbed",
        "canvas-src/config/initializers/periodic_jobs.rb:188-190",
    ),
    "ConversationBatchScrubber.scrub_all": (
        "the conversation batches that hold personal data are scrubbed",
        "canvas-src/config/initializers/periodic_jobs.rb:192-194",
    ),
    "BounceNotificationProcessor.process": (
        "the bounced notifications are processed and the channels' bounce counts are raised",
        "canvas-src/config/initializers/periodic_jobs.rb:196-202",
    ),
    "YoutubeMigrationService.process_stuck_scans": (
        "the YouTube scans that got stuck are released",
        "canvas-src/config/initializers/periodic_jobs.rb:204-206",
    ),
    "NotificationFailureProcessor.process": (
        "the failed notifications are processed (the delivery failures are recorded)",
        "canvas-src/config/initializers/periodic_jobs.rb:208-210",
    ),
    "Auditors::ActiveRecord::Partitioner.process": (
        "the audit records are partitioned into their partitions",
        "canvas-src/config/initializers/periodic_jobs.rb:220-222",
    ),
    "Auditors::ActiveRecord::Partitioner.prune": (
        "the audit partitions that are past their window are dropped",
        "canvas-src/config/initializers/periodic_jobs.rb:224-230",
    ),
    "Quizzes::QuizSubmissionEventPartitioner.process": (
        "the quiz submission events are partitioned into their partitions",
        "canvas-src/config/initializers/periodic_jobs.rb:232-234",
    ),
    "Quizzes::QuizSubmissionEventPartitioner.prune": (
        "the quiz submission event partitions that are past their window are dropped",
        "canvas-src/config/initializers/periodic_jobs.rb:236-242",
    ),
    "Messages::Partitioner.process": (
        "the messages are partitioned into their partitions",
        "canvas-src/config/initializers/periodic_jobs.rb:244-246",
    ),
    "Messages::Partitioner.prune": (
        "the message partitions that are past their window are dropped",
        "canvas-src/config/initializers/periodic_jobs.rb:248-254",
    ),
    "SimplyVersioned::Partitioner.process": (
        "the simply versioned records are partitioned into their partitions",
        "canvas-src/config/initializers/periodic_jobs.rb:256-258",
    ),
    "AuthenticationProvider::SAML::MetadataRefresher.refresh_providers": (
        "the SAML providers' metadata is refreshed",
        "canvas-src/config/initializers/periodic_jobs.rb:261-266",
    ),
    "AuthenticationProvider::SAML::#{federation.class_name}.refresh_providers": (
        "the SAML federations' metadata is refreshed",
        "canvas-src/config/initializers/periodic_jobs.rb:268-275",
    ),
    "AuthenticationProvider::OpenIDConnect::DiscoveryRefresher.refresh_providers": (
        "the OpenID Connect providers' discovery documents are refreshed",
        "canvas-src/config/initializers/periodic_jobs.rb:277-279",
    ),
    "AuthenticationProvider::OpenIDConnect::JwksRefresher.refresh_providers": (
        "the OpenID Connect providers' signing keys are refreshed",
        "canvas-src/config/initializers/periodic_jobs.rb:281-283",
    ),
    "AuthenticationProvider::LDAP.ensure_tls_cert_validity": (
        "the LDAP provider's TLS certificate is checked and renewed when it is due",
        "canvas-src/config/initializers/periodic_jobs.rb:285-287",
    ),
    "SisBatchError.cleanup_old_errors": (
        "the old SIS batch errors are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:289-291",
    ),
    "AccountReport.delete_old_rows_and_runners": (
        "the old account report rows and runners are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:293-295",
    ),
    "SisBatchRollBackData.cleanup_expired_data": (
        "the expired SIS rollback data is deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:297-299",
    ),
    "EnrollmentState.recalculate_expired_states": (
        "the expired enrollment states are recalculated (the enrollments' workflow states are written)",
        "canvas-src/config/initializers/periodic_jobs.rb:301-303",
    ),
    "MissingPolicyApplicator.apply_missing_deductions": (
        "the missing-policy deductions are applied to the submissions",
        "canvas-src/config/initializers/periodic_jobs.rb:305-307",
    ),
    "ConcludedGradingStandardSetter.preserve_grading_standard_inheritance": (
        "the concluded courses keep their grading standard inheritance",
        "canvas-src/config/initializers/periodic_jobs.rb:309-311",
    ),
    "Assignment.clean_up_duplicating_assignments": (
        "the duplicating assignments are cleaned up",
        "canvas-src/config/initializers/periodic_jobs.rb:313-315",
    ),
    "Assignment.clean_up_cloning_alignments": (
        "the cloning alignments of the assignments are cleaned up",
        "canvas-src/config/initializers/periodic_jobs.rb:317-319",
    ),
    "Assignment.clean_up_importing_assignments": (
        "the assignments that are stuck importing are cleaned up",
        "canvas-src/config/initializers/periodic_jobs.rb:321-323",
    ),
    "Assignment.clean_up_migrating_assignments": (
        "the assignments that are stuck migrating are cleaned up",
        "canvas-src/config/initializers/periodic_jobs.rb:325-327",
    ),
    "ObserverAlert.clean_up_old_alerts": (
        "the old observer alerts are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:329-331",
    ),
    "ObserverAlert.create_assignment_missing_alerts": (
        "the alerts for the missing assignments are created for the observers",
        "canvas-src/config/initializers/periodic_jobs.rb:333-335",
    ),
    "Lti::KeyStorage.rotate_keys": (
        "the LTI signing keys are rotated",
        "canvas-src/config/initializers/periodic_jobs.rb:337-339",
    ),
    "Canvas::OAuth::KeyStorage.rotate_keys": (
        "the OAuth signing keys are rotated",
        "canvas-src/config/initializers/periodic_jobs.rb:341-343",
    ),
    "CanvasSecurity::ServicesJwt::KeyStorage.rotate_keys": (
        "the services JWT signing keys are rotated",
        "canvas-src/config/initializers/periodic_jobs.rb:345-347",
    ),
    "Purgatory.expire_old_purgatories": (
        "the old purging records are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:349-351",
    ),
    "Feature.remove_obsolete_flags": (
        "the obsolete feature flags are removed",
        "canvas-src/config/initializers/periodic_jobs.rb:353-355",
    ),
    "BrandConfigReconciler.process": (
        "the brand configs are reconciled with the account's branding",
        "canvas-src/config/initializers/periodic_jobs.rb:357-359",
    ),
    "Assignment.disable_post_to_sis_if_grading_period_closed": (
        "the assignments whose grading period closed stop posting to SIS",
        "canvas-src/config/initializers/periodic_jobs.rb:361-363",
    ),
    "ScheduledSmartAlert.queue_current_jobs": (
        "the smart alerts that are due are queued",
        "canvas-src/config/initializers/periodic_jobs.rb:365-367",
    ),
    "Course.sync_with_homeroom": (
        "the courses are synced with their homeroom account",
        "canvas-src/config/initializers/periodic_jobs.rb:369-373",
    ),
    "AssetUserAccessLog.compact": (
        "the old asset access log rows are deleted",
        "canvas-src/config/initializers/periodic_jobs.rb:375-380",
    ),
    "HaStore.validate_consul_event": (
        "the Consul event is validated",
        "canvas-src/config/initializers/periodic_jobs.rb:382-390",
    ),
    "Canvas::LiveEvents#heartbeat": (
        "the live events heartbeat is written",
        "canvas-src/config/initializers/periodic_jobs.rb:392-399",
    ),
    "ScheduledPost#process_scheduled_posts": (
        "the scheduled posts that are due are published (the post is written to the recipients)",
        "canvas-src/config/initializers/periodic_jobs.rb:401-403",
    ),
}
