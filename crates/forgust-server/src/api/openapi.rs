//! OpenAPI document: the single source of truth for frontend types (ADR-0001).

use axum::Json;
use utoipa::OpenApi;

use super::{
    actions, admin, ai_review, analytics, attention, auth, avatars, awards, bot, broken, ci, code_nav, coverage, dto, environments,
    folder_block, graph, groups, imports, install, issues, milestones, mirrors, mr, mr_lines, notifications, packages, projects, registry,
    releases, renovate, repo, review, search, secret_storage, security, smart_view, tests, turns, user,
};

#[derive(OpenApi)]
#[openapi(
    info(title = "Forgust API", version = "v1", description = "Forgust REST API (v1)"),
    paths(
        auth::login, auth::login_totp, auth::login_recovery, auth::second_factors, auth::security_key_start, auth::login_webauthn, auth::passkey_start, auth::passkey_finish, auth::session, auth::forgot_password, auth::reset_password, auth::confirm_email,
        user::me, user::list_identities, user::list_keys, user::list_emails, user::list_tokens, user::mcp_agents, user::mcp_agent, user::token_self, user::list_sessions, user::revoke_session, user::revoke_other_sessions, crate::oauth::authorize_info, crate::oauth::authorize, user::my_projects, user::starred, user::my_project_states, user::work, user::todos, user::contributions, user::profile,
        groups::list_top, groups::create, groups::show, groups::subgroups, groups::projects, groups::project_states, groups::members, groups::inherited, groups::storage,
        projects::explore, projects::protected_tags, projects::storage, projects::pages, projects::protect_tag, projects::unprotect_tag, projects::create, projects::show, projects::project_state, projects::star, projects::unstar, attention::attention, projects::members, projects::inherited_members, projects::users, projects::protected_branches,
        repo::tree, repo::last_commits, repo::stats, repo::lines, repo::blob, code_nav::definitions, code_nav::references, repo::commits, repo::commit, repo::commit_diff, repo::branches, repo::branch_groups, repo::delete_merged_branches, repo::blame, repo::templates, repo::create_branch, repo::create_commit, repo::revert_commit, repo::cherry_pick_commit, repo::create_tag, repo::delete_tag,
        turns::merge_requests, turns::issues, turns::board, mr::list, mr::count, mr::create, mr::show, mr::stack_on, mr::auto_merge, mr::merge_status, mr::merge, mr::diff, mr::notes, mr::set_labels,
        awards::mr_reactions, awards::mr_react, awards::issue_reactions, awards::issue_react,
        notifications::mine, notifications::channels, notifications::set_channel, notifications::inbox, notifications::unsubscribe_info, notifications::unsubscribe, notifications::set_mine, notifications::project, notifications::set_project,
        search::search, search::code, search::code_languages, security::findings, security::finding, security::dismiss, security::reopen, security::merge_request, security::scanning, security::set_scanning, security::run_scan,
        security::group_scanning, security::set_group_scanning, security::admin_scanning, security::set_admin_scanning, tests::pipeline_tests, tests::pipeline_test_cases, tests::mr_tests, coverage::mr_line_coverage, coverage::mr_coverage_change, analytics::project_health, analytics::project_ci, analytics::project_coverage, analytics::project_contributors, analytics::metrics_export, analytics::set_metrics_export, analytics::group_health, analytics::group_ci, analytics::group_contributors, analytics::group_project_summaries,
        milestones::list, milestones::show, milestones::create, milestones::update, milestones::delete,
        releases::list, releases::show, releases::create, releases::update, releases::delete, releases::add_link, releases::delete_link, releases::immutable, releases::set_immutable, releases::hide_reminder, releases::show_reminder, releases::upload,
        issues::list, issues::create, issues::show, issues::update, issues::notes, issues::create_note, issues::edit_note,
        issues::delete_note, issues::labels, issues::create_label, issues::update_label, issues::delete_label,
        mirrors::list, mirrors::create, mirrors::update, mirrors::delete, mirrors::update_now, imports::sources, imports::connect, imports::projects, imports::lookup, imports::suggest, imports::create, imports::list, imports::show, imports::users, imports::start, imports::cancel, imports::retry,
        ci::instance_runners, ci::create_instance_runner, ci::group_runners, ci::create_group_runner, ci::project_runners,
        ci::create_project_runner, ci::show_runner, ci::update_runner, ci::delete_runner, ci::reset_runner_token, ci::runner_jobs, ci::runner_running_jobs,
        ci::list_pipelines, ci::manual_workflows, ci::lint_workflows, ci::run_pipeline, ci::show_pipeline, ci::cancel_pipeline, ci::retry_pipeline, ci::commit_statuses,
        ci::mr_pipelines, ci::show_job, ci::job_trace, ci::job_raw, ci::cancel_job, ci::retry_job, ci::play_job, ci::job_artifacts,
        ci::ci_settings, ci::update_ci_settings, ci::project_variables, ci::set_project_variable, ci::delete_project_variable,
        ci::group_variables, ci::set_group_variable, ci::delete_group_variable, ci::artifact_tree, ci::artifact_file, ci::job_token_allowlist, ci::allow_job_token,
        ci::disallow_job_token, ci::list_schedules, ci::create_schedule, ci::update_schedule, ci::delete_schedule, ci::play_schedule,
        review::push_rule, review::set_push_rule, review::list_gpg_keys, review::add_gpg_key, review::commit_signature, review::signatures,
        review::code_owners, review::lfs_locks, smart_view::map, smart_view::path_block, smart_view::map_ci, smart_view::history, smart_view::parts, smart_view::mr_blocks,
        smart_view::get, smart_view::set, smart_view::admin_get, smart_view::admin_set,
        broken::of_map, broken::of_pipeline, broken::yours, folder_block::show, mr_lines::show, graph::show, graph::blocks, graph::changes, graph::open, graph::conflicts, graph::reach, graph::versions,
        install::show, install::hide, install::add,
        packages::list, packages::show, packages::version, packages::file, packages::yank, packages::unyank, packages::delete_version, packages::delete,
        registry::info, registry::newest, registry::repository, registry::images, registry::tags, registry::tag, registry::preview_cleanup, registry::cleanup_policy, registry::set_cleanup_policy,
        renovate::get, renovate::set, renovate::run_now, renovate::host_rules, renovate::add_host_rule, renovate::delete_host_rule, renovate::admin_host_rules, renovate::admin_add_host_rule, renovate::admin_delete_host_rule,
        renovate::group_get, renovate::group_set, renovate::admin_get, renovate::admin_set,
        bot::get, bot::set, bot::commands, bot::group_get, bot::group_set,
        ai_review::get, ai_review::set, ai_review::mr_status, ai_review::mr_request, ai_review::mr_apply_description, ai_review::mr_apply_labels, ai_review::admin_get, ai_review::admin_set, ai_review::admin_models,
        environments::list, environments::recent, environments::show, environments::deploy_again, environments::protected, environments::protect,
        mr::add_to_train, mr::merge_trains,
        // the rest of the router: every route is documented (code mode's search_api reads this)
        super::resolve_path, super::highlight_css, super::version, spec,
        secret_storage::status,
        actions::in_use,
        admin::overview, admin::image_versions, admin::storage, admin::projects, admin::project_maintenance, admin::groups, admin::backups, admin::start_backup, admin::delete_backup,
        admin::scan_storage, admin::set_default_quota, admin::set_namespace_quota, admin::set_project_quota, admin::health, admin::jobs, admin::users,
        admin::create_user, admin::update_user, admin::delete_user, admin::reset_two_factor, admin::sign_out, admin::user_sessions, admin::revoke_user_session, admin::link_identity, admin::unlink_identity,
        admin::revoke_tokens, admin::resend_confirmation, admin::confirm_email, admin::retry_job, admin::drop_job, admin::retry_failed, admin::drop_failed, admin::runnable, admin::update_status,
        admin::run_task, admin::test_email, admin::banner_settings, admin::set_banner, admin::banner, admin::settings, admin::update_settings, admin::audit,
        admin::audit_catalogue, admin::list_user_emails, admin::confirm_user_email, admin::remove_user_email,
        user::add_email, user::remove_email, user::resend_email,
        auth::logout, auth::register, auth::providers, auth::oidc_start, auth::oidc_callback, auth::setup_status, auth::setup, auth::setup_through_provider, auth::impersonate, auth::stop_impersonating,
        mr::update, mr::close, mr::reopen, mr::remove_from_train, mr::cancel_auto_merge, mr::rebase, mr::revert, mr::approve, mr::unapprove, mr::request_changes, mr::leave_stack,
        mr::rebase_stack, mr::rerequest_review, mr::commits, mr::create_note, mr::edit_note, mr::delete_note, mr::resolve_note, mr::apply_suggestion, mr::rules,
        mr::upsert_rule, mr::delete_rule, mr::list_hooks, mr::create_hook, mr::set_hook_secret, mr::delete_hook, mr::hook_deliveries, mr::events,
        environments::delete, environments::stop, environments::unprotect, registry::delete_repository, registry::delete_tag, registry::run_cleanup,
        review::delete_gpg_key, review::unlock, notifications::read_all, notifications::read_one, ci::unschedule_job,
        projects::update, projects::delete, projects::rename, projects::transfer, projects::archive, projects::unarchive, projects::add_member, projects::remove_member,
        projects::shares, projects::share, projects::unshare, projects::protect_branch, projects::unprotect_branch, projects::remove_pages, projects::deploy_keys,
        projects::add_deploy_key, projects::generate_deploy_key, projects::remove_deploy_key, projects::list_deploy_tokens, projects::create_deploy_token, projects::revoke_deploy_token,
        projects::list_access_tokens, projects::create_access_token, projects::revoke_access_token, projects::rotate_access_token, projects::rotate_deploy_token, projects::audit_log,
        groups::update, groups::delete, groups::set_policy, groups::rename, groups::transfer, groups::add_member, groups::remove_member, groups::shares, groups::share,
        groups::unshare, groups::list_access_tokens, groups::create_access_token, groups::revoke_access_token, groups::list_deploy_tokens, groups::create_deploy_token,
        groups::revoke_deploy_token, groups::rotate_access_token, groups::rotate_deploy_token,
        user::update_me, user::change_password, user::link_identity, user::unlink_identity, user::add_key, user::delete_key, user::create_token, user::revoke_token, user::remove_token,
        user::totp_setup, user::totp_enable, user::totp_disable, user::recovery_codes, user::recovery_codes_reset, user::webauthn_list, user::webauthn_register_start,
        user::webauthn_register_finish, user::webauthn_rename, user::webauthn_remove, user::todos_done, user::todo_done, user::search_users, user::resend_confirmation,
        avatars::user_avatar, avatars::user_avatars, avatars::set_my_avatar, avatars::delete_my_avatar, avatars::project_avatar, avatars::set_project_avatar, avatars::delete_project_avatar,
        avatars::group_avatar, avatars::set_group_avatar, avatars::delete_group_avatar,
        repo::resolve, repo::raw, repo::readme, repo::archive, repo::compare, repo::delete_branch, repo::tags, repo::files, repo::markdown,
    ),
    components(schemas(
        super::ServerVersion,
        ci::RunnerDto, ci::MachineDto, crate::ci::forgust_runner::RunnerRelease, forgust_db::ci::RunnerJob, ci::RunningJobDto, ci::NewRunnerToken, ci::RunnerBody, ci::JobDto, ci::PipelineDetail,
        ci::PhaseDto, ci::ActionPin, ci::PipelineSummary, ci::KeyValue,
        ci::RunPipeline, forgust_db::ci::CommitStatus, ci::JobDetail, ci::TraceChunk, ci::CiSettingsBody, ci::VariableDto, ci::VariableBody,
        forgust_db::ci::Runner, forgust_db::ci::RunnerMachine, forgust_db::ci::Pipeline, forgust_db::ci::Artifact,
        forgust_db::ci::ProjectCiSettings, forgust_db::ci::AllowedProject, ci::AllowProject,
        forgust_db::ci::Schedule, ci::ScheduleDto, crate::ci::schedule::ScheduleWeeks, crate::ci::schedule::ScheduleDay, crate::ci::schedule::ScheduleRun, crate::ci::schedule::ScheduleFailing, ci::ScheduleBody, ci::KeyValueOut,
        auth::LoginRequest, auth::LoginResponse, auth::SessionInfo, auth::TotpLogin, auth::RecoveryLogin, auth::PendingLogin, auth::SecondFactors, auth::WebauthnChallenge, auth::WebauthnLogin, auth::PasskeyStart, auth::PasskeyFinish, auth::RegisterRequest, auth::Provider,
        auth::SetupRequest, auth::SetupStatus, auth::ForgotPassword, auth::ResetPassword, auth::ConfirmEmail,
        user::Work, user::Profile, user::Contributions, forgust_db::contributions::Day, forgust_db::contributions::Activity, forgust_db::people::WorkMr, forgust_db::people::WorkIssue, forgust_db::todos::Todo,
        crate::oauth::AuthorizeInfo, crate::oauth::AuthorizeDecision, crate::oauth::AuthorizeRedirect, crate::oauth::AuthorizeRequest, user::UpdateMe, user::AddEmail, forgust_db::user_emails::UserEmail, user::ChangePassword, user::AddKey, user::CreateToken, user::TotpSetup, user::TotpCode, user::TotpEnabled, user::TotpDisable, user::RecoveryCodesLeft, user::NewRecoveryCodes, user::WebauthnCredentials, user::WebauthnRegisterStart, user::WebauthnRegistration, user::WebauthnRegisterFinish, user::WebauthnRegistered, user::WebauthnRename, forgust_db::webauthn::CredentialInfo, forgust_db::webauthn::CredentialKind, user::LinkedProvider, user::ConfirmPassword, user::LinkStart, user::MyProject,
        groups::CreateGroup, groups::UpdateGroup, groups::PolicyRequest, groups::NewPath, groups::TransferGroup, groups::AddMember,
        groups::ShareRequest, groups::CreateAccessToken, groups::CreateDeployToken,
        projects::CreateProject, projects::UpdateProject, projects::NewPath, projects::TransferProject, projects::ProtectBranch, projects::AddDeployKey, projects::GenerateDeployKey, projects::GeneratedDeployKey,
        repo::RefResolved, repo::TreeResponse, repo::PathCommit, repo::LastCommits, repo::RepoStats, repo::RepoLines, crate::languages::LanguageLines, crate::languages::LanguageShare, repo::BlobResponse, crate::code_nav::lookup::Definitions, crate::code_nav::lookup::Definition, crate::code_nav::lookup::Place, crate::code_nav::lookup::Precision, crate::code_nav::lookup::Hover, crate::code_nav::lookup::IndexSource, crate::code_nav::exact::References, crate::code_nav::exact::Reference, repo::LfsInfo, repo::FilePreview, repo::ModelFormat, repo::Delimiter, repo::ReadmeResponse, repo::CompareResponse, repo::BranchDto, repo::BranchPipeline, repo::BranchMergeRequest, repo::BranchGroups, repo::BranchesOfGroup, repo::DeleteMergedBranches, crate::services::branches::BranchGroup, crate::services::branches::SeenBranch, crate::services::branches::DeletedBranches, repo::TagDto, repo::BlameResponse, repo::FileList, smart_view::SmartView, smart_view::MapRun, smart_view::MapRunState, smart_view::SmartViewSettings, smart_view::SmartViewSettingsBody, smart_view::AdminSmartView, smart_view::AdminSmartViewStatus, actions::ActionsInUse, actions::ActionInUse, forgust_db::ci_actions::UseKind, forgust_db::ci_actions::UsedBy, secret_storage::SecretStorageStatus, secret_storage::SecretStorageConnection, secret_storage::SecretStoragePurpose, secret_storage::SecretStoragePurposeKind, secret_storage::SecretStorageRootKey, smart_view::RepoMap, smart_view::MapBlock, smart_view::MapKind, smart_view::MapRole, smart_view::MapLanguage, smart_view::MapPath, smart_view::MapPerson, smart_view::MapReviewer, smart_view::PathBlock, broken::BrokenBlocks, broken::BrokenBlock, broken::YourBrokenBlock, folder_block::FolderBlock, folder_block::NearBlocks, mr_lines::MrLine, graph::Graph, graph::GraphCommit, graph::GraphMergeRequest, graph::GraphRelease, graph::GraphEnvironment, graph::GraphAhead, graph::GraphAgainst, graph::GraphBlocks, graph::BlockChoice, graph::ChangedBlock, graph::BlockCommit, graph::GraphMapChange, graph::GraphChanges, graph::GraphChange, graph::GraphOpen, graph::ComingMergeRequest, graph::ComingBranch, graph::GraphConflict, graph::GraphReach, graph::GraphVersions, graph::GraphVersion, graph::ReachRelease, graph::ReachEnvironment, crate::services::reach::ReachNext, smart_view::MapCi, smart_view::MapPipeline, smart_view::MapJob, smart_view::MapCoverage, smart_view::BlockCoverage, smart_view::CoverageElsewhere, smart_view::MapTests, smart_view::BlockTests, smart_view::BlockFailure, smart_view::TestsElsewhere, smart_view::MapFindings, smart_view::BlockFindings, smart_view::SeverityCount, smart_view::MapFinding, smart_view::MrBlocks, smart_view::MrBlock, smart_view::MrReader, smart_view::MapChanges, smart_view::BlockChange, smart_view::MapContractChange, smart_view::MapContractKind, smart_view::MapContractHow, smart_view::MapContractElement, smart_view::MapContractElementKind, smart_view::MapMigrationsChange, smart_view::MapDbChange, smart_view::MapDbWhat, smart_view::MapLink, smart_view::MapLinkKind, smart_view::MapParts, smart_view::MainParts, smart_view::PartsSay, smart_view::MainPart, smart_view::PartNeed, smart_view::RunsWith, smart_view::MapHistory, smart_view::HistoryStart, smart_view::MapChapter, smart_view::ChapterAuthor, smart_view::ChapterMergeRequest, smart_view::ChapterChanges, smart_view::ChapterBlock, smart_view::ChapterRename, smart_view::ChapterKind, repo::MarkdownBody, repo::MarkdownHtml, repo::DescriptionTemplate, repo::NewBranch, repo::CommitBody, crate::services::edits::FileAction, crate::services::edits::ActionKind, crate::services::edits::Committed,
        super::admin::Overview, super::admin::ImageVersionsBody, super::admin::ImageVersions, super::admin::CreateUser, super::admin::UpdateUser, super::admin::ConfirmUserEmail, super::admin::LinkIdentity,
        super::admin::StorageOverview, super::admin::SetQuota, super::admin::Backups, super::admin::BackupEntry, forgust_db::admin::AdminProject, forgust_db::admin::AdminGroup, super::admin::Runnable, super::admin::TestEmail, forgust_db::admin::AdminUser, forgust_db::admin::Banner, super::admin::Health, super::admin::HealthCheck, super::admin::JobsOverview, super::admin::UpdateStatus,
        forgust_db::admin::InstanceCounts, forgust_db::admin::CiActivity, forgust_db::admin::PipelineDay, forgust_db::admin::BusyProject,
        forgust_db::admin::StorageKinds, forgust_db::admin::ProjectStorage, forgust_db::admin::GroupStorage,
        forgust_db::admin::BlobScan, forgust_db::admin::PrefixUsage, forgust_db::admin::TaskQueue, forgust_db::admin::FailedJob, forgust_db::admin::FailedGroup, super::admin::FailedGroupRef, super::admin::FailedGroupDone,
        dto::Resolved, dto::UserDto, dto::GroupDto, dto::GroupDetail, dto::OrgPolicyDto, dto::Breadcrumb, dto::ProjectDto, forgust_db::projects::ProjectState, dto::ProjectDetail, projects::StarDto, attention::ProjectAttention, attention::AttentionEnvironment, attention::AttentionFindings, attention::AttentionMilestone, releases::HideReminder,
        dto::MemberDto, dto::InheritedMemberDto, dto::InheritedFrom, dto::ShareDto, dto::ProtectedBranchDto, dto::NewToken, dto::AccessTokenDto,
        forgust_db::ssh_keys::SshKey, forgust_db::ssh_keys::KeyUsage, forgust_db::ssh_keys::DeployKey, forgust_db::tokens::AccessToken, forgust_db::tokens::DeployToken, forgust_db::mcp::McpAgent, forgust_db::mcp::McpCall, user::McpAgentActivity, user::McpAgents, user::McpAgentCalls,
        forgust_db::audit::AuditEvent, forgust_db::settings::InstanceSettings, super::admin::UpdateInstanceSettings,
        forgust_storage::TreeEntry, forgust_storage::EntryKind, forgust_storage::CommitInfo, forgust_storage::CommitSummary, forgust_storage::Person,
        forgust_storage::BlameHunk, forgust_storage::Diff, forgust_storage::DiffFile, forgust_storage::DiffHunk, forgust_storage::DiffLine,
        forgust_storage::DiffLineKind, forgust_storage::FileStat,
        forgust_db::merge_requests::MergeRequest, forgust_db::merge_requests::MrDiff, forgust_db::merge_requests::Note,
        forgust_db::merge_requests::Approval, forgust_db::merge_requests::ApprovalRule, forgust_db::webhooks::Webhook, forgust_db::webhooks::Delivery,
        mr::CreateMr, mr::MrDetail, mr::ClosedIssue, mr::UpdateMr, mr::MergeRequestBody, mr::NoteDto, mr::CreateNote, mr::EditNote, mr::ResolveBody,
        mr::RuleBody, mr::HookBody, mr::MrListItem, mr::LabelsBody, mr::StackOnBody, mr::AutoMergeBody, mr::AutoMergeResult, crate::services::auto_merge::Outcome,
        crate::services::stack::StackView, crate::services::stack::StackEntry, crate::services::stack::StackBadge,
        issues::IssueDto, issues::IssueList, issues::CreateIssueBody, issues::IssueDetail, issues::RelatedMr, issues::UpdateIssueBody, issues::IssueNoteDto,
        issues::NoteBody, issues::LabelBody, forgust_db::issues::Issue, forgust_db::issues::IssueNote, forgust_db::issues::Label,
        forgust_db::issues::LabelWithCounts, forgust_db::people::UserBrief, forgust_db::people::Reviewer,
        mirrors::MirrorDto, mirrors::NewMirrorBody, mirrors::MirrorChangeBody, forgust_db::project_mirrors::Mirror, imports::SourceInfo, imports::ConnectBody, imports::ProjectsBody, imports::LookupBody, imports::SuggestedProject, imports::Suggestions, imports::Connected, imports::ImportProjectBody, imports::CreateImportBody, imports::ImportDetail,
        imports::StartBody, imports::RetryBody, forgust_db::imports::Import, forgust_db::imports::ImportProject, forgust_db::imports::ImportUser, forgust_db::imports::ImportPeople,
        crate::import::model::SourceProject, crate::import::model::SourceNamespace, crate::import::model::Kind, crate::import::model::Report, crate::import::Options,
        mr::MrStatus, crate::services::mr::Blocker, crate::services::mr::MayMerge, crate::services::turns::Turn, crate::services::turns::Step, crate::services::turns::Group,
        crate::services::turns::TurnPipeline, crate::services::turns::TurnJob, crate::services::issue_turns::Until, crate::services::issue_turns::IssueBranch, turns::MrTurns, turns::MrsOfTurn, turns::MrOfTurn,
        turns::IssueTurns, turns::IssuesOfTurn, turns::IssueOfTurn, turns::ClosingMr, turns::IssueBoard, turns::MergedIssues, turns::MergedIssue,
        crate::services::mr::MergeStatus, crate::services::mr::RuleStatus, crate::services::mr::MappedPosition,
        crate::services::mr::MergeMethod, crate::services::mr::NewPosition,
        forgust_db::push_rules::PushRules, forgust_db::gpg_keys::GpgKey, forgust_db::lfs_locks::LfsLock, review::AddGpgKey, review::SignaturesQuery,
        crate::services::signatures::Verification, crate::services::codeowners::CodeOwners, crate::services::codeowners::SectionReport,
        packages::PackageSummary, packages::PackageDetail, packages::PackageVersionDetail, packages::YankPackage,
        forgust_db::packages::Package, forgust_db::packages::PackageVersion, forgust_db::packages::PackageFile,
        crate::packages::python::PythonMetadata, crate::packages::python::PackageUrl, dto::PackageAddresses, dto::PythonIndex,
        registry::RegistryInfo, registry::ImageRepository, forgust_db::registry::RepositorySummary, forgust_db::registry::ManifestKind, registry::ImagesPage, forgust_db::registry::TaggedImage, forgust_db::registry::ListedBy, forgust_db::registry::RegistryPart,
        forgust_db::registry::BuiltImage, forgust_db::registry::NewestImage, registry::NewestPush, ci::PushedImage, forgust_db::registry::ImageTag,
        registry::CleanupPreview, registry::CleanupPreviewTag, crate::services::images::ImageTagDetail, crate::services::images::ImageDetail, crate::services::images::ImageLayer,
        forgust_db::registry::CleanupPolicy,
        renovate::RenovateStatus, renovate::RenovateRun, renovate::RenovateSettingsBody, renovate::RenovateRunStarted,
        renovate::NewHostRule, forgust_db::renovate::HostRule, renovate::GroupRenovate, renovate::GroupRenovateStatus, renovate::AdminRenovate,
        renovate::AdminRenovateStatus,
        bot::BotStatus, bot::BotLabelRules, bot::BotCommand, bot::BotSettingsBody, bot::GroupBot, bot::GroupBotStatus,
        ai_review::AiReviewSettings, ai_review::AiReviewSettingsBody, ai_review::AiReviewRun, ai_review::AiReviewStatus, ai_review::AiLabels, ai_review::AiDescription,
        ai_review::AdminAiReview, ai_review::AdminAiReviewStatus, ai_review::AdminAiReviewModelsBody, ai_review::AdminAiReviewModels,
        environments::EnvironmentDetail, environments::DeploymentRow, environments::Again, environments::NextDeployment, environments::Already, environments::RecentDeployment, forgust_db::environments::Shown, forgust_db::merge_requests::MrRef, environments::ProtectEnvironment, forgust_db::environments::Environment,
        mr::RequestChangesBody, notifications::Inbox, forgust_db::notifications::Notification, super::admin::AuditCatalogue,
        crate::services::audit_events::EventType, super::admin::CodeIndexStorage,
        environments::Deployed, environments::EnvironmentRow, environments::EnvironmentBehind, environments::Brought, forgust_db::environments::Deployment, forgust_db::environments::ProtectedEnvironment,
        ci::JobEnvironment, forgust_db::merge_trains::Car,
    )),
    tags((name = "admin"), (name = "auth"), (name = "user"), (name = "groups"), (name = "projects"), (name = "repository"), (name = "merge_requests"), (name = "issues"), (name = "releases"), (name = "imports"), (name = "registry"), (name = "packages"))
)]
pub struct ApiDoc;

pub fn document() -> utoipa::openapi::OpenApi {
    ApiDoc::openapi()
}

/// This document: the OpenAPI description of `/api/v1`.
#[utoipa::path(get, path = "/api/v1/openapi.json", responses((status = 200)), tag = "auth")]
pub async fn spec() -> Json<utoipa::openapi::OpenApi> {
    Json(document())
}

#[cfg(test)]
mod committed {
    /// `web/openapi.json` is what `forgust openapi` prints. Checked here rather than
    /// by running the binary in CI: `cargo run` builds the server a second time,
    /// with other features.
    #[test]
    fn committed_spec_is_up_to_date() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/openapi.json");
        let committed = std::fs::read_to_string(path).unwrap();
        let generated = serde_json::to_string_pretty(&super::document()).unwrap() + "\n";
        assert!(
            committed == generated,
            "web/openapi.json is out of date: run `cargo run -p forgust-server -- openapi > web/openapi.json`, then `(cd web && npm run gen:api)`"
        );
    }

    /// A parameter "in path" is in its path: without `#[into_params(parameter_in = Query)]`, utoipa
    /// makes a query's fields required parameters of the path.
    #[test]
    fn path_parameters_are_in_their_path() {
        let doc = serde_json::to_value(super::document()).unwrap();
        let mut misplaced = Vec::new();
        for (path, methods) in doc["paths"].as_object().unwrap() {
            for (method, operation) in methods.as_object().unwrap() {
                for parameter in operation["parameters"].as_array().into_iter().flatten() {
                    let name = parameter["name"].as_str().unwrap();
                    if parameter["in"] == "path" && !path.contains(&format!("{{{name}}}")) {
                        misplaced.push(format!("{method} {path}: {name}"));
                    }
                }
            }
        }
        assert!(misplaced.is_empty(), "not in their path (parameter_in = Query is missing): {misplaced:#?}");
    }

    /// Every route of the router is in the document, with a summary (the
    /// handler's `///`, before its `#[utoipa::path]`): the MCP server's code
    /// mode finds endpoints there (`search_api`), so one left out is one an
    /// assistant cannot find. Read from the router's source, `.route(...)` by
    /// `.route(...)`.
    #[test]
    fn every_route_is_documented() {
        let src = include_str!("mod.rs");
        let doc = serde_json::to_value(super::document()).unwrap();
        let method = regex::Regex::new(r"\b(get|post|put|patch|delete)\(").unwrap();
        let (mut missing, mut unsummed) = (Vec::new(), Vec::new());
        // `.route("…"`, also when rustfmt put the path on the next line
        let route = regex::Regex::new(r#"\.route\(\s*""#).unwrap();
        assert_eq!(route.find_iter(src).count(), src.matches(".route(").count(), "a .route( this test cannot read");
        for found in route.find_iter(src) {
            let rest = &src[found.end()..];
            let path = &rest[..rest.find('"').unwrap()];
            // the call's arguments, up to its closing parenthesis
            let mut depth = 1;
            let end = rest.char_indices().find(|&(_, ch)| {
                depth += match ch {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth == 0
            });
            let args = &rest[path.len()..end.unwrap().0];
            let documented = format!("/api/v1{}", path.replace("{*", "{"));
            for m in method.captures_iter(args) {
                let op = &doc["paths"][&documented][&m[1]];
                if op.is_null() {
                    missing.push(format!("{} {documented}", m[1].to_uppercase()));
                } else if op["summary"].as_str().is_none_or(str::is_empty) {
                    unsummed.push(format!("{} {documented}", m[1].to_uppercase()));
                }
            }
        }
        assert!(missing.is_empty(), "routes without #[utoipa::path] (or not in ApiDoc's paths): {missing:#?}");
        assert!(unsummed.is_empty(), "routes without a summary (a `///` line before #[utoipa::path]): {unsummed:#?}");
    }
}
