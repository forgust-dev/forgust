//! The audit event catalogue: every action the audit log holds, what it is
//! about (`target_type`) and the fields of its `details`. `forgust
//! audit-events` prints it for the docs, the admin API serves it, and every
//! write is checked against it in debug builds ([`mismatch`]), so the test
//! suite fails on an event, a target or a field it does not list.
//!
//! [`VERSION`] goes up when an event is renamed or removed, or a field
//! changes meaning or goes away; new events and new fields keep it.
//!
//! Conventions:
//! - a change records what it replaced: `previous_<field>` for one value,
//!   `previous` (an object, null when there was none) for several;
//! - `impersonated_by` (an administrator's user id) is on every event done
//!   while an administrator is signed in as the user;
//! - `repeated` is on throttled events (at most one row a minute per
//!   principal, action and target): how many were held back since the last
//!   row; `also_from`: a few of the other addresses those came from;
//! - people are referenced by id, never by name or address, so that erasing
//!   a person leaves nothing of them in `details` (the API looks names up
//!   when the log is read: `target_name`, and `user_name` for `user_id`, the
//!   other person an event is about).

use serde::Serialize;

/// The catalogue's version, see the module docs.
pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
pub struct EventType {
    pub name: &'static str,
    /// Area, for grouping in the docs.
    pub area: &'static str,
    /// `target_type`s it is written with (`project`, `namespace`, `user`);
    /// empty: none (instance-wide).
    pub targets: &'static [&'static str],
    /// Keys of `details` (besides the conventional ones); `["*"]`: the
    /// whole of some settings object, whatever its keys.
    pub fields: &'static [&'static str],
    pub description: &'static str,
}

const fn e(
    name: &'static str,
    area: &'static str,
    targets: &'static [&'static str],
    fields: &'static [&'static str],
    description: &'static str,
) -> EventType {
    EventType { name, area, targets, fields, description }
}

const SIGN_IN: &str = "Sign-in and sessions";
const ACCOUNT: &str = "Accounts and credentials";
const ADMIN: &str = "Administration";
const SPACES: &str = "Groups and projects";
const ACCESS: &str = "Access and protections";
const CODE: &str = "Repositories and code";
const BUILTIN: &str = "CI, registry and built-in services";
const REFUSED: &str = "Refusals";

const U: &[&str] = &["user"];
const P: &[&str] = &["project"];
const N: &[&str] = &["namespace"];
const PN: &[&str] = &["project", "namespace"];
const NONE: &[&str] = &[];
const SCHEDULE: &[&str] = &["schedule", "name", "ref", "cron", "cron_timezone", "active", "workflow", "owner_id"];

pub const EVENTS: &[EventType] = &[
    // sign-in and sessions
    e(
        "login",
        SIGN_IN,
        U,
        &["method"],
        "Signed in. `method`: password, totp, recovery_code, security_key, passkey, oidc, registration or setup.",
    ),
    e(
        "login_failed",
        SIGN_IN,
        U,
        &["reason", "method", "credential"],
        "A sign-in to this account was refused. `reason`: password, second_factor, passkey (`credential`: its id), blocked or bot; `method`: the step that failed.",
    ),
    e("logout", SIGN_IN, U, &[], "Signed out of a browser session."),
    e(
        "session_expired",
        SIGN_IN,
        U,
        &["session_id", "impersonated_by", "reason"],
        "A browser session ran out (principal `system`): `reason` `lifetime` (its maximum lifetime or expiry) or `idle` (the idle timeout); the row's IP is the session's.",
    ),
    e(
        "sessions_revoked",
        SIGN_IN,
        U,
        &["count"],
        "An administrator signed the user out everywhere, or the user signed out every other session of theirs (`count`).",
    ),
    e("session_revoked", SIGN_IN, U, &["session_id"], "One browser session of the user was signed out, by them or by an administrator."),
    e("recovery_code_used", SIGN_IN, U, &["remaining"], "A recovery code stood in for the second factor."),
    e(
        "webauthn_clone_suspected",
        SIGN_IN,
        U,
        &["credential"],
        "A security key's signature counter went backwards: it may have been cloned.",
    ),
    e("impersonation_started", SIGN_IN, U, &[], "An administrator signed in as the user."),
    e("impersonation_stopped", SIGN_IN, U, &[], "The administrator went back to their own account."),
    e(
        "impersonated_request",
        SIGN_IN,
        NONE,
        &["method", "path"],
        "A change made while an administrator was signed in as someone (`path`: the route).",
    ),
    e(
        "oauth_authorized",
        SIGN_IN,
        U,
        &["client", "client_id", "scopes"],
        "The user let an OAuth application (an MCP client) act for them.",
    ),
    e("first_admin_created", SIGN_IN, U, &["provider"], "The first administrator was created at setup (through `provider`, when given)."),
    // accounts and credentials
    e("password_changed", ACCOUNT, U, &[], "The user changed their password."),
    e("password_reset_requested", ACCOUNT, U, &[], "A password reset email was asked for."),
    e("password_reset", ACCOUNT, U, &[], "The password was reset, by email link or by an administrator."),
    e(
        "email_changed",
        ACCOUNT,
        U,
        &["confirmed"],
        "The account's address changed (`confirmed`: an administrator vouched for the new one).",
    ),
    e(
        "email_confirmed",
        ACCOUNT,
        U,
        &["by", "email_id"],
        "An address was confirmed (`by`: administrator when one vouched for it; `email_id`: one of the account's other addresses).",
    ),
    e(
        "email_added",
        ACCOUNT,
        U,
        &["email_id", "confirmed_by"],
        "Another address was added to the account (`confirmed_by`: admin or auto when it was confirmed as it was added, on an instance without email).",
    ),
    e(
        "email_removed",
        ACCOUNT,
        U,
        &["email_id", "by"],
        "One of the account's other addresses was removed (`by`: administrator when one did).",
    ),
    e("confirmation_resent", ACCOUNT, U, &[], "An administrator sent the confirmation email again."),
    e("profile_updated", ACCOUNT, U, &[], "The user changed their profile."),
    e(
        "profile_synced",
        ACCOUNT,
        U,
        &["provider", "name", "email"],
        "A sign-in provider updated the name or address (`name`, `email`: whether each changed).",
    ),
    e("identity_linked", ACCOUNT, U, &["provider"], "A sign-in provider identity was linked to the account."),
    e("identity_unlinked", ACCOUNT, U, &["provider"], "A sign-in provider identity was unlinked."),
    e("two_factor_enabled", ACCOUNT, U, &[], "Two-factor authentication turned on."),
    e("two_factor_disabled", ACCOUNT, U, &[], "Two-factor authentication turned off by the user."),
    e("two_factor_reset", ACCOUNT, U, &[], "An administrator turned the user's two-factor authentication off."),
    e("recovery_codes_reset", ACCOUNT, U, &[], "New recovery codes replaced the old ones."),
    e("webauthn_registered", ACCOUNT, U, &["kind", "name", "credential"], "A security key or passkey was added."),
    e("webauthn_renamed", ACCOUNT, U, &["credential", "name"], "A security key or passkey was renamed."),
    e("webauthn_removed", ACCOUNT, U, &["kind", "name", "credential"], "A security key or passkey was removed."),
    e("ssh_key_added", ACCOUNT, U, &["fingerprint", "usage_type"], "An SSH key was added."),
    e("ssh_key_removed", ACCOUNT, U, &["key_id"], "An SSH key was removed."),
    e("gpg_key_added", ACCOUNT, U, &["fingerprint"], "A GPG key was added."),
    e("gpg_key_removed", ACCOUNT, U, &["key_id"], "A GPG key was removed."),
    e(
        "token_created",
        ACCOUNT,
        U,
        &["token_id", "name", "prefix", "scopes"],
        "A personal access token was created (`prefix`: its first characters).",
    ),
    e("token_revoked", ACCOUNT, U, &["token_id", "name", "prefix"], "A personal access token was revoked."),
    e("token_removed", ACCOUNT, U, &["token_id", "name", "prefix"], "A revoked or expired personal access token was deleted by its owner."),
    e("tokens_revoked", ACCOUNT, U, &["count"], "An administrator revoked all of the user's personal access tokens."),
    // administration
    e("user_created", ADMIN, U, &["admin"], "An administrator created an account."),
    e("user_deleted", ADMIN, U, &["projects_deleted"], "An administrator deleted an account (who it was is not kept: erasure)."),
    e("user_blocked", ADMIN, U, &["previous_state"], "An administrator blocked the account."),
    e("user_unblocked", ADMIN, U, &["previous_state"], "An administrator unblocked the account."),
    e("user_made_external", ADMIN, U, &[], "The user became external (sees internal projects no more)."),
    e("user_made_internal", ADMIN, U, &[], "The user is internal again."),
    e("admin_granted", ADMIN, U, &["provider"], "The user became an administrator (`provider`: when a sign-in provider's groups said so)."),
    e("admin_revoked", ADMIN, U, &["provider"], "The user is no longer an administrator."),
    e("admin_bypass", ADMIN, PN, &["action"], "An administrator did something their own role would not allow (principal `admin`)."),
    e(
        "instance_settings_updated",
        ADMIN,
        NONE,
        &["*"],
        "Instance settings changed; `details` holds every setting after the change, `previous` those it changed.",
    ),
    e("banner_set", ADMIN, NONE, &["text", "tone", "until", "previous"], "The instance banner changed."),
    e(
        "storage_quota_changed",
        ADMIN,
        &["namespace", "project"],
        &["scope", "bytes", "previous_bytes"],
        "A storage quota changed (no target, `scope: default`: the default one).",
    ),
    e("backup_started", ADMIN, NONE, &[], "An administrator started a backup."),
    e("backup_deleted", ADMIN, NONE, &["name"], "An administrator deleted a backup."),
    e("blob_scan_started", ADMIN, NONE, &[], "An administrator started a scan of stored files."),
    e("repository_maintenance", ADMIN, P, &[], "An administrator queued repository maintenance."),
    e("task_run", ADMIN, NONE, &["task"], "An administrator ran a background task now."),
    e("job_retried", ADMIN, NONE, &["job"], "An administrator retried a failed background job."),
    e("job_dropped", ADMIN, NONE, &["job"], "An administrator dropped a failed background job."),
    e(
        "failed_jobs_retried",
        ADMIN,
        NONE,
        &["task", "count"],
        "An administrator retried the failed background jobs of `task` that failed the same way (`count` of them).",
    ),
    e(
        "failed_jobs_dropped",
        ADMIN,
        NONE,
        &["task", "count"],
        "An administrator dropped the failed background jobs of `task` that failed the same way (`count` of them).",
    ),
    e("test_email_sent", ADMIN, NONE, &[], "An administrator sent a test email."),
    e(
        "ai_review_instance_updated",
        ADMIN,
        NONE,
        &["*"],
        "AI review settings changed; `details` holds them, with `api_key` and `secret_options` as kept, removed or changed (the names set), never their values.",
    ),
    e("smart_view_instance_updated", ADMIN, NONE, &["*"], "Smart View settings changed; `details` holds them."),
    e("renovate_instance_updated", ADMIN, NONE, &["*"], "Renovate settings changed; `details` holds them (no secrets)."),
    e(
        "renovate_host_rule_added",
        ADMIN,
        P,
        &["host"],
        "A Renovate host rule (credentials for a registry) was added, for a project or (no target) the instance.",
    ),
    e("renovate_host_rule_removed", ADMIN, P, &["id"], "A Renovate host rule was removed, from a project or (no target) the instance."),
    e(
        "data_key_rotated",
        ADMIN,
        NONE,
        &["version", "values", "unreadable"],
        "The stored secrets were re-encrypted with a new data key (principal `system`; `values`: how many, `unreadable`: those no key opens).",
    ),
    e(
        "secrets_forgotten",
        ADMIN,
        NONE,
        &["values"],
        "Stored secrets whose key was lost were removed with `forgust admin forget-secrets` (principal `system`; `values`: how many).",
    ),
    e("security_scanning_settings", ADMIN, NONE, &[], "Security scanning settings changed."),
    e(
        "vulnerability_db_stored",
        ADMIN,
        NONE,
        &["name", "digest", "origin"],
        "A new copy of one of Trivy's databases is served (principal `system`; `origin`: the upstream it came from, or `file`).",
    ),
    // groups and projects
    e("group_created", SPACES, N, &["path"], "A group was created."),
    e("group_updated", SPACES, N, &["visibility", "previous_visibility"], "A group's name, description or visibility changed."),
    e("group_path_changed", SPACES, N, &["from", "to"], "A group was renamed (its path)."),
    e("group_transferred", SPACES, N, &["from", "to"], "A group moved under another parent."),
    e("group_deleted", SPACES, N, &["path"], "A group was deleted."),
    e(
        "org_policy_updated",
        SPACES,
        N,
        &["max_visibility", "require_two_factor", "project_creation_level", "subgroup_creation_level", "previous"],
        "An organization's policy changed.",
    ),
    e("project_created", SPACES, P, &["path"], "A project was created."),
    e(
        "project_updated",
        SPACES,
        P,
        &["visibility", "previous_visibility", "default_branch", "previous_default_branch"],
        "A project's name, description, default branch or visibility changed.",
    ),
    e("project_path_changed", SPACES, P, &["from", "to"], "A project was renamed (its path)."),
    e("project_transferred", SPACES, P, &["from", "to"], "A project moved to another namespace."),
    e("project_archived", SPACES, P, &[], "A project was archived."),
    e("install_line_hidden", SPACES, P, &["ecosystem", "name"], "A command of the project's Install card was hidden from visitors."),
    e("install_line_shown", SPACES, P, &["ecosystem", "name"], "A hidden command of the project's Install card was shown again."),
    e("install_package_added", SPACES, P, &["ecosystem", "name", "usage"], "A package was added to the project's Install card by hand."),
    e(
        "install_package_removed",
        SPACES,
        P,
        &["ecosystem", "name", "usage"],
        "A package added to the project's Install card by hand was taken back.",
    ),
    e("project_unarchived", SPACES, P, &[], "A project was unarchived."),
    e("project_deleted", SPACES, P, &["path"], "A project was deleted."),
    e("import_started", SPACES, N, &["import", "source", "url", "projects"], "An import from GitLab, GitHub, Gitea or Forgejo started."),
    e("pages_removed", SPACES, P, &[], "A project's Pages site was removed."),
    e("mirror_added", SPACES, P, &["mirror", "direction", "url"], "A pull or push mirror of a project's repository was added."),
    e(
        "mirror_changed",
        SPACES,
        P,
        &["mirror", "enabled", "only_protected", "trigger_pipelines", "interval_minutes", "credentials", "previous"],
        "A repository mirror was paused, resumed, or its options or credentials changed.",
    ),
    e("mirror_removed", SPACES, P, &["mirror", "direction", "url"], "A repository mirror was removed."),
    // access and protections
    e(
        "member_set",
        ACCESS,
        PN,
        &["user_id", "level", "previous_level"],
        "A member was added or their role changed (`previous_level` null: new member).",
    ),
    e("member_removed", ACCESS, PN, &["user_id", "previous_level"], "A member was removed."),
    e("shared_with_group", ACCESS, PN, &["group", "group_id", "max", "previous_max"], "Shared with a group, or the share's role changed."),
    e("unshared_with_group", ACCESS, PN, &["group", "group_id", "previous_max"], "A share with a group ended."),
    e("access_token_created", ACCESS, PN, &["bot", "level"], "A project or group access token (and its bot) was created."),
    e("access_token_revoked", ACCESS, PN, &["bot"], "A project or group access token was revoked."),
    e(
        "access_token_rotated",
        ACCESS,
        PN,
        &["bot", "overlap_hours"],
        "A project or group access token got a new secret; the one before works for `overlap_hours` more.",
    ),
    e("deploy_token_created", ACCESS, PN, &["name", "scopes"], "A deploy token was created."),
    e(
        "deploy_token_rotated",
        ACCESS,
        PN,
        &["name", "overlap_hours"],
        "A deploy token got a new secret; the one before works for `overlap_hours` more.",
    ),
    e("deploy_token_revoked", ACCESS, PN, &["token_id"], "A deploy token was revoked."),
    e("deploy_key_added", ACCESS, P, &["fingerprint", "can_push"], "A deploy key was added."),
    e("deploy_key_removed", ACCESS, P, &["key_id"], "A deploy key was removed."),
    e(
        "branch_protected",
        ACCESS,
        P,
        &["name", "push", "merge", "force_push", "deploy_keys", "code_owner_approval", "previous"],
        "A branch rule was added or changed (`previous`: the rule it replaced). Levels as stored: 0 no one, 30 developer, 40 maintainer.",
    ),
    e("branch_unprotected", ACCESS, P, &["id", "name", "previous"], "A branch rule was removed."),
    e("tag_protected", ACCESS, P, &["name", "create", "deploy_keys", "previous_create"], "A tag rule was added or changed."),
    e("tag_unprotected", ACCESS, P, &["id", "name", "previous_create"], "A tag rule was removed."),
    e("immutable_releases_enabled", ACCESS, P, &[], "The releases made in a project from now on are immutable."),
    e(
        "immutable_releases_disabled",
        ACCESS,
        P,
        &[],
        "The releases made in a project from now on are no longer immutable; the others stay so.",
    ),
    e("environment_protected", ACCESS, P, &["name", "level", "previous_level"], "An environment rule was added or changed."),
    e("environment_unprotected", ACCESS, P, &["id", "name", "previous_level"], "An environment rule was removed."),
    e(
        "approval_rule_set",
        ACCESS,
        P,
        &["name", "required", "min_access_level", "previous"],
        "A merge request approval rule was added or changed.",
    ),
    e("approval_rule_removed", ACCESS, P, &["id", "name", "previous"], "An approval rule was removed."),
    e("push_rules_changed", ACCESS, P, &["*"], "Push rules changed; `details` holds them, `previous` those it changed."),
    e("webhook_added", ACCESS, PN, &["url", "events", "format"], "A webhook was added (`url`: its site alone, the rest can be a secret)."),
    e(
        "webhook_secret_changed",
        ACCESS,
        PN,
        &["url"],
        "A webhook was given another secret, which turns it on if it was off (`url`: its site alone).",
    ),
    e("webhook_removed", ACCESS, PN, &["url", "events"], "A webhook was removed (`url`: its site alone)."),
    e(
        "ci_variable_set",
        ACCESS,
        PN,
        &["key", "source", "type", "protected", "masked", "value_entered", "previous"],
        "A CI/CD variable was added or changed (`previous` null: a new one; `value_entered`: whether its value was written, never the value).",
    ),
    e("ci_variable_removed", ACCESS, PN, &["key"], "A CI/CD variable was removed."),
    e("job_token_access_added", ACCESS, P, &["project", "project_id"], "Another project's CI jobs may read this one (`project`: which)."),
    e("job_token_access_removed", ACCESS, P, &["project", "project_id"], "Another project's CI jobs may no longer read this one."),
    e(
        "ci_settings_changed",
        ACCESS,
        P,
        &["*"],
        "CI/CD settings changed (what merging needs, job tokens, runners); `details` holds them, `previous` those it changed.",
    ),
    // repositories and code
    e(
        "push_rejected",
        CODE,
        P,
        &["reason", "refs", "via"],
        "A push was refused: by a branch rule or push rule (`refs`), or for the pusher's role (`via`: http or ssh; throttled).",
    ),
    e(
        "repository_read",
        CODE,
        P,
        &["via"],
        "A clone, fetch or archive of a private or internal repository (`via`: http, ssh or archive). Only with `audit.repository_reads`; throttled.",
    ),
    e("branch_created", CODE, P, &["branch", "sha"], "A branch was created from the web or the API."),
    e("branch_deleted", CODE, P, &["branch"], "A branch was deleted from the web or the API."),
    e(
        "merged_branches_deleted",
        CODE,
        P,
        &["count", "branches"],
        "Branches whose work is in another one already were deleted together (`branches`: their names).",
    ),
    e("tag_created", CODE, P, &["tag", "commit"], "A tag was created from the web or the API."),
    e("tag_deleted", CODE, P, &["tag"], "A tag was deleted from the web or the API."),
    e("web_commit", CODE, P, &["branch", "sha", "files"], "A commit made in the browser or through the API."),
    e(
        "change_reverted",
        CODE,
        P,
        &["commit", "merge_request", "branch", "sha", "opened"],
        "A `commit` or a merged `merge_request` was undone on `branch`: by the merge request `opened`, or straight on it.",
    ),
    e(
        "change_cherry_picked",
        CODE,
        P,
        &["commit", "branch", "sha", "opened"],
        "A `commit` was taken to `branch`: by the merge request `opened`, or straight on it.",
    ),
    e("suggestion_applied", CODE, P, &["iid", "note", "sha"], "A review suggestion was applied as a commit."),
    e("lfs_lock_removed", CODE, P, &["path", "user_id"], "Someone else's LFS lock was removed (`user_id`: its owner)."),
    e("merge_request_opened", CODE, P, &["iid"], "A merge request was opened."),
    e("merge_request_merged", CODE, P, &["iid", "method", "sha"], "A merge request was merged."),
    e("merge_train_added", CODE, P, &["iid"], "A merge request joined the merge train."),
    e("milestone_created", CODE, P, &["title"], "A milestone was created."),
    e("milestone_deleted", CODE, P, &["title"], "A milestone was deleted."),
    e("release_created", CODE, P, &["tag"], "A release was created."),
    e(
        "release_updated",
        CODE,
        P,
        &["tag", "name", "description", "released_at", "previous"],
        "A release's name, notes (`description`, its first 10,000 characters) or date changed: those that did, and what they were.",
    ),
    e(
        "release_deleted",
        CODE,
        P,
        &["tag", "name", "description", "released_at", "links"],
        "A release was deleted: its notes (`description`, the first 10,000 characters) and its links as they were.",
    ),
    e("release_link_added", CODE, P, &["tag", "name", "url", "path", "link_type"], "A link (an asset) was added to a release."),
    e("release_link_deleted", CODE, P, &["tag", "name", "url", "path", "link_type"], "A link (an asset) of a release was removed."),
    // CI, registry and built-in services
    e("runner_added", BUILTIN, PN, &["runner", "name", "kind"], "A runner was added, to a project, a group or (no target) the instance."),
    e(
        "runner_changed",
        BUILTIN,
        PN,
        &["runner", "name", "kind", "tags", "run_untagged", "protected_only", "paused", "maximum_timeout_secs", "host", "previous"],
        "A runner was paused, resumed, or what it takes changed (`previous`: what it changed).",
    ),
    e("runner_removed", BUILTIN, PN, &["runner", "name", "kind"], "A runner was removed."),
    e("runner_token_reset", BUILTIN, PN, &["runner", "name", "kind"], "A runner got a new token: its machine is to be registered again."),
    e("schedule_added", BUILTIN, P, SCHEDULE, "A pipeline schedule was added."),
    e(
        "schedule_changed",
        BUILTIN,
        P,
        &["schedule", "name", "ref", "cron", "cron_timezone", "active", "workflow", "owner_id", "previous"],
        "A pipeline schedule changed (`previous`: what it changed; who changes it becomes its owner).",
    ),
    e("schedule_removed", BUILTIN, P, SCHEDULE, "A pipeline schedule was removed."),
    e("environment_deleted", BUILTIN, P, &["environment"], "A stopped environment was deleted, with its deployments."),
    e("environment_stopped", BUILTIN, P, &["environment"], "An environment was stopped."),
    e(
        "deployed_again",
        BUILTIN,
        P,
        &["environment", "version", "sha", "previous"],
        "The job of an older deployment was run again, to put back what it deployed (`version`: its tag, else its commit; `previous`: the commit that ran there).",
    ),
    e("registry_tag_deleted", BUILTIN, P, &["repository", "tag"], "A container image tag was deleted."),
    e("registry_repository_deleted", BUILTIN, P, &["repository"], "A container image repository was deleted."),
    e("registry_chart_deleted", BUILTIN, P, &["repository"], "A Helm chart was deleted, with all its versions."),
    e(
        "registry_manifest_deleted",
        BUILTIN,
        P,
        &["repository", "digest"],
        "A container image was deleted by its digest, with all its tags.",
    ),
    e(
        "registry_cleanup",
        BUILTIN,
        P,
        &["removed", "tags"],
        "The registry's cleanup removed tags, run by hand or by its schedule (`system`); `tags` names the first hundred.",
    ),
    e(
        "registry_cleanup_policy_changed",
        BUILTIN,
        P,
        &["*"],
        "The registry cleanup policy changed; `details` holds it, `previous` what it changed.",
    ),
    e(
        "package_published",
        BUILTIN,
        P,
        &["format", "package", "version", "file", "sha256"],
        "A file of a package was published (principal `job`: by a CI job).",
    ),
    e(
        "package_yanked",
        BUILTIN,
        P,
        &["format", "package", "version", "reason"],
        "A version of a package was yanked: no longer picked by itself.",
    ),
    e("package_unyanked", BUILTIN, P, &["format", "package", "version"], "A yanked version of a package is offered again."),
    e("package_version_deleted", BUILTIN, P, &["format", "package", "version"], "A version of a package was deleted, with its files."),
    e("package_deleted", BUILTIN, P, &["format", "package"], "A package was deleted, with all its versions."),
    e("renovate_enabled", BUILTIN, P, &[], "Built-in Renovate turned on for the project."),
    e("renovate_disabled", BUILTIN, P, &[], "Built-in Renovate turned off for the project."),
    e("renovate_group_default", BUILTIN, N, &["enabled", "projects"], "A group turned Renovate on or off for its projects."),
    e("renovate_run", BUILTIN, P, &["pipeline_iid"], "A Renovate run was started by hand."),
    e("security_scanning_enabled", BUILTIN, P, &["scanners"], "Built-in security scanning turned on for the project."),
    e("security_scanning_disabled", BUILTIN, P, &["scanners"], "Built-in security scanning turned off for the project."),
    e(
        "security_scanning_group_default",
        BUILTIN,
        N,
        &["enabled", "projects"],
        "A group turned security scanning on or off for its projects.",
    ),
    e("sbom_on_tags_enabled", BUILTIN, P, &[], "SBOMs on new tags turned on for the project (with security scanning)."),
    e("sbom_on_tags_disabled", BUILTIN, P, &[], "SBOMs on new tags turned off for the project."),
    e("security_finding_dismissed", BUILTIN, P, &["finding", "reason"], "A security finding was dismissed."),
    e("security_finding_reopened", BUILTIN, P, &["finding"], "A dismissed security finding was reopened."),
    e("bot_enabled", BUILTIN, P, &[], "The Forgust bot turned on for the project."),
    e("bot_disabled", BUILTIN, P, &[], "The Forgust bot turned off for the project."),
    e("bot_group_default", BUILTIN, N, &["enabled", "projects"], "A group turned the Forgust bot on or off for its projects."),
    e(
        "bot_command",
        BUILTIN,
        P,
        &["command", "args", "by", "issue", "merge_request", "outcome", "reason"],
        "The Forgust bot ran a command written in a comment (`/label ~bug`): the principal is the bot, `by` the user who wrote it, \
         `outcome` `done` or `refused` (with the `reason`).",
    ),
    e(
        "bot_labels",
        BUILTIN,
        P,
        &["merge_request", "added", "removed"],
        "The Forgust bot labeled a merge request by the rules of `.forgust/bot.toml` (changed paths, size, the title's type).",
    ),
    e(
        "bot_reviewers",
        BUILTIN,
        P,
        &["merge_request", "reviewers", "code_owners"],
        "The Forgust bot asked for the review of a merge request by the `[reviewers]` rules of `.forgust/bot.toml`: `reviewers` are \
         the usernames it chose, `code_owners` those of them who own a changed file.",
    ),
    e(
        "backport_requested",
        BUILTIN,
        P,
        &["merge_request", "branch", "by", "label"],
        "Someone (`by`) asked the Forgust bot to carry a merge request over to another branch, with `/backport` or a label (`label`).",
    ),
    e(
        "backport_opened",
        BUILTIN,
        P,
        &["merge_request", "branch", "by", "backport"],
        "The Forgust bot opened the merge request `backport`, which carries `merge_request` over to `branch`, in the name of `by`.",
    ),
    e(
        "backport_failed",
        BUILTIN,
        P,
        &["merge_request", "branch", "by", "reason", "files"],
        "The Forgust bot could not carry a merge request over to `branch`: the `reason`, and the `files` in conflict.",
    ),
    e("ai_review_enabled", BUILTIN, P, &[], "AI review turned on for the project."),
    e("ai_review_disabled", BUILTIN, P, &[], "AI review turned off for the project."),
    e(
        "ai_review_requested",
        BUILTIN,
        P,
        &["merge_request", "pipeline_id", "command", "automatic"],
        "The AI was asked to review, describe, label or answer on a merge request (`automatic`: by the project's setting).",
    ),
    e(
        "ai_description_applied",
        BUILTIN,
        P,
        &["merge_request", "pipeline_id", "automatic"],
        "An AI-suggested title and description were applied to a merge request.",
    ),
    e("ai_labels_applied", BUILTIN, P, &["merge_request", "pipeline_id", "automatic"], "AI-suggested labels were put on a merge request."),
    e(
        "ai_review_auto_changed",
        BUILTIN,
        P,
        &["describe", "labels", "review"],
        "What the AI does by itself on a ready merge request changed: off, suggest or apply for `describe` and `labels`, and whether it makes a `review`.",
    ),
    e("smart_view_enabled", BUILTIN, P, &[], "The Smart View turned on for the project."),
    e("smart_view_disabled", BUILTIN, P, &[], "The Smart View turned off for the project."),
    e("analytics_metrics_enabled", BUILTIN, P, &[], "The project's analytics turned on in the instance's Prometheus metrics."),
    e("analytics_metrics_disabled", BUILTIN, P, &[], "The project's analytics turned off in the instance's Prometheus metrics."),
    e(
        "mcp_tool_call",
        BUILTIN,
        P,
        &["tool", "via", "token_id", "method", "route"],
        "An MCP client changed something through a tool (execute_api: once per call, with the method and route it called).",
    ),
    // refusals
    e(
        "token_refused",
        REFUSED,
        U,
        &["reason", "token_id"],
        "A personal access token was refused by the REST API or MCP (`reason`: revoked or expired; throttled).",
    ),
    e(
        "token_scope_refused",
        REFUSED,
        U,
        &["method", "path"],
        "A token was used for a request its scopes do not allow (`path`: the route, as `/api/v1/projects/{id}`; throttled).",
    ),
    e(
        "admin_access_refused",
        REFUSED,
        U,
        &["method", "path", "reason"],
        "The admin API was refused: `reason` not_admin, or token_scope (a token without `admin_mode`; throttled).",
    ),
];

/// Keys every event may carry, see the module docs.
const CONVENTIONAL: &[&str] = &["impersonated_by", "repeated", "also_from"];

/// What is wrong with an event about to be written, against its entry: not
/// catalogued, a target type it does not list, a `details` key it does not
/// list. Checked on every write in debug builds (so by the test suite).
pub fn mismatch(action: &str, target: Option<&str>, details: &serde_json::Value) -> Option<String> {
    let Some(e) = EVENTS.iter().find(|e| e.name == action) else {
        return Some(format!("`{action}` is not in the audit event catalogue"));
    };
    if let Some(t) = target
        && !e.targets.contains(&t)
    {
        return Some(format!("`{action}` is written about a `{t}`, the catalogue says {:?}", e.targets));
    }
    if e.fields == ["*"] {
        return None;
    }
    let unlisted: Vec<_> = details
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .filter(|k| !e.fields.contains(&k.as_str()) && !CONVENTIONAL.contains(&k.as_str()))
        .collect();
    (!unlisted.is_empty()).then(|| format!("`{action}` details {unlisted:?} are not in the catalogue"))
}

/// The catalogue as Markdown, for the docs (`forgust audit-events`).
pub fn markdown() -> String {
    let mut out = format!("# Audit events\n\nCatalogue version {VERSION}.\n");
    let mut area = "";
    for e in EVENTS {
        if e.area != area {
            area = e.area;
            out.push_str(&format!("\n## {area}\n\n| Event | Target | Details | |\n|---|---|---|---|\n"));
        }
        let targets = if e.targets.is_empty() { "—".to_string() } else { e.targets.join(", ") };
        let fields = if e.fields == ["*"] {
            "(the settings)".to_string()
        } else {
            e.fields.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ")
        };
        out.push_str(&format!("| `{}` | {targets} | {fields} | {} |\n", e.name, e.description));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use super::*;

    /// The text of every `.rs` file under `dir`.
    fn sources(dir: &Path, out: &mut String) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") && !path.ends_with("audit_events.rs") {
                out.push_str(&std::fs::read_to_string(&path).unwrap());
            }
        }
    }

    #[test]
    fn names_are_unique_and_snake_case() {
        let mut seen = HashSet::new();
        for e in EVENTS {
            assert!(seen.insert(e.name), "`{}` is in the catalogue twice", e.name);
            assert!(e.name.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "`{}`", e.name);
            assert!(!e.description.is_empty(), "`{}` has no description", e.name);
        }
    }

    /// The other way round from [`mismatch`]: no entry is left that nothing
    /// writes (in this crate or, for SQL that writes rows, `forgust-db`).
    #[test]
    fn every_catalogued_action_is_written_somewhere() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut all = String::new();
        sources(&root.join("src"), &mut all);
        sources(&root.join("../forgust-db/src"), &mut all);
        let stale: Vec<_> = EVENTS
            .iter()
            .filter(|e| !all.contains(&format!("\"{}\"", e.name)) && !all.contains(&format!("'{}'", e.name)))
            .map(|e| e.name)
            .collect();
        assert!(stale.is_empty(), "in the catalogue but never written: {stale:?}");
    }

    #[test]
    fn writes_are_checked_against_their_entry() {
        use serde_json::json;
        assert_eq!(mismatch("logout", Some("user"), &json!({})), None);
        assert_eq!(mismatch("logout", Some("user"), &json!({ "impersonated_by": 1 })), None, "conventional keys");
        assert_eq!(mismatch("logout", Some("user"), &json!({ "repeated": 2, "also_from": ["10.0.0.5"] })), None, "a throttled event's");
        assert!(mismatch("nope", None, &json!({})).is_some());
        assert!(mismatch("logout", Some("project"), &json!({})).is_some(), "a target it does not list");
        assert!(mismatch("logout", Some("user"), &json!({ "why": 1 })).is_some(), "a field it does not list");
        assert_eq!(mismatch("push_rules_changed", Some("project"), &json!({ "anything": true })), None, "a settings object");
    }

    #[test]
    fn markdown_lists_every_event() {
        let md = markdown();
        assert!(EVENTS.iter().all(|e| md.contains(&format!("| `{}` |", e.name))));
    }
}
