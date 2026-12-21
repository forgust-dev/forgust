import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { bytes, listAnd, plural, type S } from "../api/client";

/**
 * The audit log in words: a sentence per event, from its action, who did it, what it is
 * about and its details (`services/audit_events.rs` lists them all). An event this file
 * does not know yet says its name in words.
 */

type Ev = S["AuditEvent"];
type Details = Record<string, unknown>;

/** What a sentence is made of. `t` (the target) is counted as said once read: `in` is
 *  for the events whose sentence leaves it out. */
type Ctx = {
  /** Who did it: a person, the bot, Forgust itself, someone signed out. */
  who: ReactNode;
  /** What it is about (a project, a group, an account), a link while it exists. */
  t: ReactNode;
  /** " in acme/shop", where the list mixes projects (the admin's); else nothing. */
  in: ReactNode;
  /** The account it is about is the doer's own. */
  self: boolean;
  /** "their" or "alice's": the account's, said from the doer. */
  whose: ReactNode;
  /** The other person it is about (`details.user_id`). */
  user: ReactNode;
  /** A merge request of the project, linked (`!12`). */
  mr: (iid: unknown) => ReactNode;
};

const s = (v: unknown) => (typeof v === "string" ? v : v == null ? "" : String(v));
const n = (v: unknown) => (typeof v === "number" ? v : Number(v) || 0);
const ROLES: Record<number, string> = { 0: "no one", 10: "Guest", 20: "Reporter", 30: "Developer", 40: "Maintainer", 50: "Owner" };
/** A role by its level: "Developer". */
const role = (level: unknown) => ROLES[n(level)] ?? `level ${s(level)}`;
/** Those of a level and above, who may do something: "Developers", "no one". */
const roles = (level: unknown) => (n(level) === 0 ? "no one" : `${role(level)}s`);
const ref = (name: unknown) => <span className="ref-chip">{s(name)}</span>;
const quoted = (v: unknown) => <>“{s(v)}”</>;
const onOff = (on: unknown) => (on === true || on === "true" ? "on" : "off");
const KEY: Record<string, string> = { security_key: "security key", passkey: "passkey" };

const SIGN_IN_WITH: Record<string, string> = {
  password: "with their password",
  totp: "with their password and an authenticator code",
  recovery_code: "with a recovery code",
  security_key: "with their password and a security key",
  passkey: "with a passkey",
  oidc: "through a sign-in provider",
  setup: "at setup",
};
const REFUSED_FOR: Record<string, string> = {
  password: "wrong password",
  second_factor: "wrong second-factor code",
  passkey: "a passkey the account does not have",
  blocked: "the account is blocked",
  bot: "a bot cannot sign in",
};
/** What an administrator's rights allowed (`admin_bypass`). */
export const RIGHT: Record<string, string> = {
  Push: "push",
  Admin: "settings",
  Own: "rename, move or delete",
  CreateProject: "create projects",
  CreateSubgroup: "create subgroups",
  ManageMembers: "members",
};

/** A branch rule in words: "Maintainers can push and merge, force push allowed". */
function branchRule(d: Details) {
  const push = roles(d.push);
  const merge = roles(d.merge);
  const can = push === merge ? `${push} can push and merge` : `${push} can push, ${merge} can merge`;
  return `${can}${d.force_push ? ", force push allowed" : ""}`;
}

const WORDS: Record<string, (d: Details, x: Ctx) => ReactNode> = {
  // signing in
  login: (d, x) => (d.method === "registration" ? <>{x.who} created their account</> : <>{x.who} signed in {SIGN_IN_WITH[s(d.method)] ?? ""}</>),
  login_failed: (d, x) => (
    <>
      A sign-in to {x.t} was refused: {REFUSED_FOR[s(d.reason)] ?? s(d.reason)}
    </>
  ),
  logout: (_, x) => <>{x.who} signed out</>,
  session_expired: (d, x) => (
    <>
      A session of {x.t} ended: {d.reason === "idle" ? "unused for too long" : "it reached its time limit"}
    </>
  ),
  session_revoked: (_, x) => (x.self ? <>{x.who} signed out one of their sessions</> : <>{x.who} signed {x.t} out of one session</>),
  sessions_revoked: (d, x) =>
    x.self ? (
      <>
        {x.who} signed out their {plural(n(d.count), "other session")}
      </>
    ) : (
      <>
        {x.who} signed {x.t} out everywhere ({plural(n(d.count), "session")})
      </>
    ),
  recovery_code_used: (d, x) => (
    <>
      {x.who} used a recovery code ({n(d.remaining)} left)
    </>
  ),
  impersonation_started: (_, x) => <>{x.who} signed in as {x.t}</>,
  impersonation_stopped: (_, x) => <>{x.who} stopped acting as {x.t}</>,
  impersonated_request: (d, x) => (
    <>
      {x.who} made a change while an administrator acted as them ({s(d.method)} <code>{s(d.path)}</code>)
    </>
  ),
  webauthn_clone_suspected: (_, x) => <>A security key of {x.t} may have been copied: its counter went backwards</>,
  oauth_authorized: (d, x) => (
    <>
      {x.who} let {quoted(d.client)} act for them
    </>
  ),
  first_admin_created: (d, x) => (
    <>
      {x.t} became the first administrator, at setup{d.provider ? `, through ${s(d.provider)}` : ""}
    </>
  ),

  // accounts
  password_changed: (_, x) => <>{x.who} changed their password</>,
  password_reset_requested: (_, x) => <>A link to reset {x.whose} password was asked for</>,
  password_reset: (_, x) => (x.self ? <>{x.who} chose a new password through an email link</> : <>{x.who} set a new password for {x.t}</>),
  confirmation_resent: (_, x) => <>{x.who} sent {x.whose} confirmation email again</>,
  profile_updated: (_, x) => <>{x.who} changed {x.whose} profile</>,
  profile_synced: (d, x) => (
    <>
      {s(d.provider)} updated {x.whose} {d.name && d.email ? "name and address" : d.name ? "name" : "address"}
    </>
  ),
  identity_linked: (d, x) => (
    <>
      {x.who} linked {x.whose} {s(d.provider)} account
    </>
  ),
  identity_unlinked: (d, x) => (
    <>
      {x.who} unlinked {x.whose} {s(d.provider)} account
    </>
  ),
  two_factor_enabled: (_, x) => <>{x.who} turned on two-factor authentication</>,
  two_factor_disabled: (_, x) => <>{x.who} turned off two-factor authentication</>,
  two_factor_reset: (_, x) => <>{x.who} turned off {x.whose} two-factor authentication</>,
  recovery_codes_reset: (_, x) => <>{x.who} made new recovery codes</>,
  webauthn_registered: (d, x) => (
    <>
      {x.who} added the {KEY[s(d.kind)] ?? "security key"} {quoted(d.name)}
    </>
  ),
  webauthn_renamed: (d, x) => (
    <>
      {x.who} renamed a security key or passkey {quoted(d.name)}
    </>
  ),
  webauthn_removed: (d, x) => (
    <>
      {x.who} removed the {KEY[s(d.kind)] ?? "security key"} {quoted(d.name)}
    </>
  ),
  ssh_key_added: (d, x) => (
    <>
      {x.who} added an SSH key{d.usage_type === "auth" ? " to sign in" : d.usage_type === "signing" ? " to sign commits" : ""}
    </>
  ),
  ssh_key_removed: (_, x) => <>{x.who} removed an SSH key</>,
  gpg_key_added: (_, x) => <>{x.who} added a GPG key</>,
  gpg_key_removed: (_, x) => <>{x.who} removed a GPG key</>,
  token_created: (d, x) => (
    <>
      {x.who} created the access token {quoted(d.name)}
    </>
  ),
  token_revoked: (d, x) => (
    <>
      {x.who} revoked {x.self ? "" : <>{x.whose} </>}access token {quoted(d.name)}
    </>
  ),
  token_removed: (d, x) => (
    <>
      {x.who} deleted the access token {quoted(d.name)}
    </>
  ),
  tokens_revoked: (d, x) => (
    <>
      {x.who} revoked {x.whose} {plural(n(d.count), "access token")}
    </>
  ),
  email_changed: (d, x) => (
    <>
      {x.who} changed {x.whose} email address{d.confirmed ? ", and vouched for the new one" : ""}
    </>
  ),
  email_confirmed: (d, x) => (
    <>
      {x.who} confirmed {x.whose} {d.email_id ? "other" : ""} email address
    </>
  ),
  email_added: (_, x) => <>{x.who} added an email address to {x.self ? "their account" : x.t}</>,
  email_removed: (_, x) => <>{x.who} removed an email address from {x.self ? "their account" : x.t}</>,

  // administration
  user_created: (_, x) => <>{x.who} created the account {x.t}</>,
  user_deleted: (d, x) => (
    <>
      {x.who} deleted an account{n(d.projects_deleted) > 0 ? ` and its ${plural(n(d.projects_deleted), "project")}` : ""}
    </>
  ),
  user_blocked: (_, x) => <>{x.who} blocked {x.t}</>,
  user_unblocked: (_, x) => <>{x.who} unblocked {x.t}</>,
  user_made_external: (_, x) => <>{x.who} made {x.t} external: they see internal projects no more</>,
  user_made_internal: (_, x) => <>{x.who} made {x.t} internal again</>,
  admin_granted: (d, x) => (d.provider ? <>{s(d.provider)}&apos;s groups made {x.t} an administrator</> : <>{x.who} made {x.t} an administrator</>),
  admin_revoked: (d, x) => (d.provider ? <>{s(d.provider)}&apos;s groups took {x.whose} administrator rights</> : <>{x.who} took {x.whose} administrator rights</>),
  admin_bypass: (d, x) => (
    <>
      {x.who} used administrator rights in {x.t}: {RIGHT[s(d.action)] ?? s(d.action)}
    </>
  ),
  instance_settings_updated: (_, x) => <>{x.who} changed the instance&apos;s settings</>,
  banner_set: (d, x) =>
    d.text ? (
      <>
        {x.who} set the banner: {quoted(d.text)}
      </>
    ) : (
      <>{x.who} took the banner down</>
    ),
  backup_started: (_, x) => <>{x.who} started a backup</>,
  backup_deleted: (d, x) => (
    <>
      {x.who} deleted the backup <code>{s(d.name)}</code>
    </>
  ),
  blob_scan_started: (_, x) => <>{x.who} started a scan of the stored files</>,
  repository_maintenance: (_, x) => <>{x.who} queued the repository maintenance of {x.t}</>,
  task_run: (d, x) => (
    <>
      {x.who} ran the task <code>{s(d.task)}</code> now
    </>
  ),
  job_retried: (_, x) => <>{x.who} retried a failed background job</>,
  job_dropped: (_, x) => <>{x.who} dropped a failed background job</>,
  failed_jobs_retried: (d, x) => (
    <>
      {x.who} retried {n(d.count) === 1 ? "a" : n(d.count)} failed <code>{s(d.task)}</code> job{n(d.count) === 1 ? "" : "s"}
    </>
  ),
  failed_jobs_dropped: (d, x) => (
    <>
      {x.who} dropped {n(d.count) === 1 ? "a" : n(d.count)} failed <code>{s(d.task)}</code> job{n(d.count) === 1 ? "" : "s"}
    </>
  ),
  test_email_sent: (_, x) => <>{x.who} sent a test email</>,
  smart_view_instance_updated: (_, x) => <>{x.who} changed the Smart View&apos;s settings</>,
  renovate_instance_updated: (_, x) => <>{x.who} changed Renovate&apos;s settings</>,
  ai_review_instance_updated: (_, x) => <>{x.who} changed AI review&apos;s settings</>,
  renovate_host_rule_added: (d, x) => (
    <>
      {x.who} added Renovate credentials for {s(d.host)}
      {x.in}
    </>
  ),
  renovate_host_rule_removed: (_, x) => (
    <>
      {x.who} removed Renovate credentials{x.in}
    </>
  ),
  security_scanning_settings: (_, x) => <>{x.who} changed the security scanning settings</>,
  storage_quota_changed: (d, x) => {
    const of = d.scope === "default" ? "the default" : <>{x.t}&apos;s</>;
    return d.bytes == null ? (
      <>
        {x.who} removed {of} storage quota
      </>
    ) : (
      <>
        {x.who} set {of} storage quota to {bytes(n(d.bytes))}
      </>
    );
  },
  vulnerability_db_stored: (d) => <>A new copy of Trivy&apos;s {s(d.name)} database is served</>,

  // groups and projects
  group_created: (_, x) => <>{x.who} created the group {x.t}</>,
  group_updated: (d, x) => (
    <>
      {x.who} changed {x.t}&apos;s settings{d.visibility && d.visibility !== d.previous_visibility ? `, now ${s(d.visibility)}` : ""}
    </>
  ),
  group_path_changed: (d, x) => (
    <>
      {x.who} renamed the group {s(d.from)} to {x.t}
    </>
  ),
  group_transferred: (d, x) => (
    <>
      {x.who} moved the group {s(d.from)} to {x.t}
    </>
  ),
  group_deleted: (d, x) => (
    <>
      {x.who} deleted the group {s(d.path)}
    </>
  ),
  project_created: (_, x) => <>{x.who} created the project {x.t}</>,
  project_updated: (d, x) => (
    <>
      {x.who} changed {x.t}&apos;s settings{d.visibility && d.visibility !== d.previous_visibility ? `, now ${s(d.visibility)}` : ""}
    </>
  ),
  project_path_changed: (d, x) => (
    <>
      {x.who} renamed {s(d.from)} to {x.t}
    </>
  ),
  project_transferred: (d, x) => (
    <>
      {x.who} moved {s(d.from)} to {x.t}
    </>
  ),
  project_archived: (_, x) => <>{x.who} archived {x.t}</>,
  project_unarchived: (_, x) => <>{x.who} unarchived {x.t}</>,
  project_deleted: (d, x) => (
    <>
      {x.who} deleted the project {s(d.path)}
    </>
  ),
  install_line_hidden: (d, x) => (
    <>
      {x.who} hid the install command of {s(d.name)} from visitors{x.in}
    </>
  ),
  install_line_shown: (d, x) => (
    <>
      {x.who} showed the install command of {s(d.name)} again{x.in}
    </>
  ),
  install_package_added: (d, x) => (
    <>
      {x.who} added the package {s(d.name)} to the Install card{x.in}
    </>
  ),
  install_package_removed: (d, x) => (
    <>
      {x.who} took the package {s(d.name)} off the Install card{x.in}
    </>
  ),
  import_started: (d, x) => (
    <>
      {x.who} started importing {plural(n(d.projects), "project")} from {s(d.source)} into {x.t}
    </>
  ),
  pages_removed: (_, x) => (
    <>
      {x.who} removed the Pages site{x.in}
    </>
  ),
  mirror_added: (d, x) => (
    <>
      {x.who} added a {s(d.direction)} mirror of {s(d.url)}
      {x.in}
    </>
  ),
  mirror_removed: (d, x) => (
    <>
      {x.who} removed the {s(d.direction)} mirror of {s(d.url)}
      {x.in}
    </>
  ),
  mirror_changed: (d, x) => {
    const was = (d.previous ?? {}) as Details;
    const verb = d.enabled === false && was.enabled !== false ? "paused" : d.enabled === true && was.enabled === false ? "resumed" : "changed";
    return (
      <>
        {x.who} {verb} a mirror{x.in}
      </>
    );
  },
  org_policy_updated: (_, x) => <>{x.who} changed {x.t}&apos;s policy</>,

  // access
  member_set: (d, x) =>
    d.previous_level == null ? (
      <>
        {x.who} added {x.user} as {role(d.level)}
        {x.in}
      </>
    ) : (
      <>
        {x.who} made {x.user} {role(d.level)}
        {x.in} (was {role(d.previous_level)})
      </>
    ),
  member_removed: (d, x) => (
    <>
      {x.who} removed {x.user}
      {x.in} (was {role(d.previous_level)})
    </>
  ),
  shared_with_group: (d, x) =>
    d.previous_max == null ? (
      <>
        {x.who} shared {x.t} with {s(d.group)}, up to {role(d.max)}
      </>
    ) : (
      <>
        {x.who} let {s(d.group)} have up to {role(d.max)} in {x.t} (was {role(d.previous_max)})
      </>
    ),
  unshared_with_group: (d, x) => (
    <>
      {x.who} stopped sharing {x.t} with {s(d.group)}
    </>
  ),
  access_token_created: (d, x) => (
    <>
      {x.who} created an access token{x.in}, as {role(d.level)}
    </>
  ),
  access_token_revoked: (_, x) => (
    <>
      {x.who} revoked an access token{x.in}
    </>
  ),
  deploy_token_created: (d, x) => (
    <>
      {x.who} created the deploy token {quoted(d.name)}
      {x.in}
    </>
  ),
  deploy_token_revoked: (_, x) => (
    <>
      {x.who} revoked a deploy token{x.in}
    </>
  ),
  deploy_key_added: (d, x) => (
    <>
      {x.who} added a deploy key{d.can_push ? " that can push" : ""}
      {x.in}
    </>
  ),
  deploy_key_removed: (_, x) => (
    <>
      {x.who} removed a deploy key{x.in}
    </>
  ),
  branch_protected: (d, x) => (
    <>
      {x.who} {d.previous == null ? "protected" : "changed the rule of"} {ref(d.name)}
      {x.in}: {branchRule(d)}
    </>
  ),
  branch_unprotected: (d, x) => (
    <>
      {x.who} removed the rule of {ref(d.name)}
      {x.in}
    </>
  ),
  tag_protected: (d, x) => (
    <>
      {x.who} protected the tags {ref(d.name)}
      {x.in}: {roles(d.create)} can create them
    </>
  ),
  tag_unprotected: (d, x) => (
    <>
      {x.who} removed the rule of the tags {ref(d.name)}
      {x.in}
    </>
  ),
  environment_protected: (d, x) => (
    <>
      {x.who} protected the environment {s(d.name)}
      {x.in}: {roles(d.level)} can deploy
    </>
  ),
  environment_unprotected: (d, x) => (
    <>
      {x.who} removed the rule of the environment {s(d.name)}
      {x.in}
    </>
  ),
  approval_rule_set: (d, x) => (
    <>
      {x.who} set the approval rule {quoted(d.name)}
      {x.in}: {plural(n(d.required), "approval")}
    </>
  ),
  approval_rule_removed: (d, x) => (
    <>
      {x.who} removed the approval rule {quoted(d.name)}
      {x.in}
    </>
  ),
  push_rules_changed: (_, x) => (
    <>
      {x.who} changed the push rules{x.in}
    </>
  ),
  webhook_added: (d, x) => (
    <>
      {x.who} added a webhook to {s(d.url)}
      {x.in}
    </>
  ),

  // code
  branch_created: (d, x) => (
    <>
      {x.who} created the branch {ref(d.branch)}
      {x.in}
    </>
  ),
  branch_deleted: (d, x) => (
    <>
      {x.who} deleted the branch {ref(d.branch)}
      {x.in}
    </>
  ),
  tag_created: (d, x) => (
    <>
      {x.who} created the tag {ref(d.tag)}
      {x.in}
    </>
  ),
  tag_deleted: (d, x) => (
    <>
      {x.who} deleted the tag {ref(d.tag)}
      {x.in}
    </>
  ),
  web_commit: (d, x) => (
    <>
      {x.who} committed {d.files != null ? plural(n(d.files), "file") : ""} to {ref(d.branch)}
      {x.in} from the browser
    </>
  ),
  suggestion_applied: (d, x) => (
    <>
      {x.who} applied a suggestion of {x.mr(d.iid)}
      {x.in}
    </>
  ),
  lfs_lock_removed: (d, x) => (
    <>
      {x.who} took {x.user}&apos;s lock off <code>{s(d.path)}</code>
      {x.in}
    </>
  ),
  merge_request_opened: (d, x) => (
    <>
      {x.who} opened {x.mr(d.iid)}
      {x.in}
    </>
  ),
  merge_request_merged: (d, x) => (
    <>
      {x.who} merged {x.mr(d.iid)}
      {x.in}
    </>
  ),
  merge_train_added: (d, x) => (
    <>
      {x.who} put {x.mr(d.iid)} on the merge train{x.in}
    </>
  ),
  milestone_created: (d, x) => (
    <>
      {x.who} created the milestone {quoted(d.title)}
      {x.in}
    </>
  ),
  milestone_deleted: (d, x) => (
    <>
      {x.who} deleted the milestone {quoted(d.title)}
      {x.in}
    </>
  ),
  release_created: (d, x) => (
    <>
      {x.who} published the release {ref(d.tag)}
      {x.in}
    </>
  ),
  release_deleted: (d, x) => (
    <>
      {x.who} deleted the release {ref(d.tag)}
      {x.in}
    </>
  ),
  push_rejected: (d, x) => (
    <>
      A push by {x.who} was refused{x.in}: {s(d.reason)}
    </>
  ),
  repository_read: (d, x) =>
    d.via === "archive" ? (
      <>
        {x.who} downloaded an archive of {x.t}
      </>
    ) : (
      <>
        {x.who} cloned or fetched {x.t} over {d.via === "ssh" ? "SSH" : "HTTPS"}
      </>
    ),

  // built-in tools
  environment_stopped: (d, x) => (
    <>
      {x.who} stopped the environment {s(d.environment)}
      {x.in}
    </>
  ),
  registry_tag_deleted: (d, x) => (
    <>
      {x.who} deleted the image {s(d.repository)}:{s(d.tag)}
      {x.in}
    </>
  ),
  registry_repository_deleted: (d, x) => (
    <>
      {x.who} deleted the images of {s(d.repository)}
      {x.in}
    </>
  ),
  registry_cleanup_policy_changed: (_, x) => (
    <>
      {x.who} changed the registry&apos;s cleanup{x.in}
    </>
  ),
  renovate_enabled: (_, x) => (
    <>
      {x.who} turned Renovate on{x.in}
    </>
  ),
  renovate_disabled: (_, x) => (
    <>
      {x.who} turned Renovate off{x.in}
    </>
  ),
  renovate_group_default: (d, x) => (
    <>
      {x.who} turned Renovate {onOff(d.enabled)} for {x.t}&apos;s projects
    </>
  ),
  renovate_run: (_, x) => (
    <>
      {x.who} ran Renovate{x.in}
    </>
  ),
  security_scanning_enabled: (_, x) => (
    <>
      {x.who} turned security scanning on{x.in}
    </>
  ),
  security_scanning_disabled: (_, x) => (
    <>
      {x.who} turned security scanning off{x.in}
    </>
  ),
  security_scanning_group_default: (d, x) => (
    <>
      {x.who} turned security scanning {onOff(d.enabled)} for {x.t}&apos;s projects
    </>
  ),
  sbom_on_tags_enabled: (_, x) => (
    <>
      {x.who} turned SBOMs on new tags on{x.in}
    </>
  ),
  sbom_on_tags_disabled: (_, x) => (
    <>
      {x.who} turned SBOMs on new tags off{x.in}
    </>
  ),
  security_finding_dismissed: (d, x) => (
    <>
      {x.who} dismissed a security finding{x.in}
      {d.reason ? `: ${s(d.reason).replaceAll("_", " ")}` : ""}
    </>
  ),
  security_finding_reopened: (_, x) => (
    <>
      {x.who} reopened a security finding{x.in}
    </>
  ),
  bot_enabled: (_, x) => (
    <>
      {x.who} turned the Forgust bot on{x.in}
    </>
  ),
  bot_disabled: (_, x) => (
    <>
      {x.who} turned the Forgust bot off{x.in}
    </>
  ),
  bot_group_default: (d, x) => (
    <>
      {x.who} turned the Forgust bot {onOff(d.enabled)} for {x.t}&apos;s projects
    </>
  ),
  bot_command: (d, x) => (
    <>
      {x.who} {d.outcome === "refused" ? "refused" : "ran"} <code>/{s(d.command)}</code>
      {d.merge_request != null ? <> on {x.mr(d.merge_request)}</> : d.issue != null ? ` on #${s(d.issue)}` : ""}
      {x.in}
      {d.outcome === "refused" && d.reason ? `: ${s(d.reason)}` : ""}
    </>
  ),
  bot_labels: (d, x) => (
    <>
      {x.who} labeled {x.mr(d.merge_request)}
      {x.in}
    </>
  ),
  bot_reviewers: (d, x) => (
    <>
      {x.who} asked {listAnd((Array.isArray(d.reviewers) ? d.reviewers : []).map((r) => `@${s(r)}`))} to review {x.mr(d.merge_request)}
      {x.in}
    </>
  ),
  ai_review_enabled: (_, x) => (
    <>
      {x.who} turned AI review on{x.in}
    </>
  ),
  ai_review_disabled: (_, x) => (
    <>
      {x.who} turned AI review off{x.in}
    </>
  ),
  ai_review_requested: (d, x) => (
    <>
      {x.who} asked the AI about {x.mr(d.merge_request)}
      {x.in}
    </>
  ),
  ai_description_applied: (d, x) => (
    <>
      {x.who} took the AI&apos;s title and description for {x.mr(d.merge_request)}
      {x.in}
    </>
  ),
  smart_view_enabled: (_, x) => (
    <>
      {x.who} turned the Smart View on{x.in}
    </>
  ),
  smart_view_disabled: (_, x) => (
    <>
      {x.who} turned the Smart View off{x.in}
    </>
  ),
  analytics_metrics_enabled: (_, x) => <>{x.who} added {x.t}&apos;s analytics to the Prometheus metrics</>,
  analytics_metrics_disabled: (_, x) => <>{x.who} took {x.t}&apos;s analytics out of the Prometheus metrics</>,
  mcp_tool_call: (d, x) => (
    <>
      {x.who} changed something through an MCP client (<code>{s(d.tool)}</code>){x.in}
    </>
  ),

  // refusals
  token_refused: (d, x) => (
    <>
      An access token of {x.t} was refused: {d.reason === "expired" ? "it expired" : "it was revoked"}
    </>
  ),
  token_scope_refused: (d, x) => (
    <>
      A token of {x.t} was refused: its scopes do not allow {s(d.method)} <code>{s(d.path)}</code>
    </>
  ),
  admin_access_refused: (d, x) => (
    <>
      {x.t} was refused the admin API: {d.reason === "token_scope" ? "the token has no admin_mode scope" : "not an administrator"}
    </>
  ),
};

/** Who did it, in words. */
function doer(e: Ev): ReactNode {
  if (e.principal_name) return <strong>{e.principal_name}</strong>;
  switch (e.principal_kind) {
    case "system":
      return "Forgust";
    case "anonymous":
      return "Someone signed out";
    case "bot":
      return "The Forgust bot";
    case "deploy_key":
      return "A deploy key";
    case "deploy_token":
      return "A deploy token";
    case "job":
      return "A CI job";
    default:
      return "A deleted account";
  }
}

/** What it is about, a link while it exists. */
export function about(e: Ev): ReactNode {
  if (!e.target_type) return "the instance";
  if (!e.target_name) return e.target_type === "user" ? "a deleted account" : e.target_type === "project" ? "a deleted project" : "a deleted group";
  return <Link to={`/${e.target_name}`}>{e.target_name}</Link>;
}

/** The event in a sentence. `where`: the list mixes projects and groups (the admin's): say
 *  which one each is about. */
export function auditSentence(e: Ev, where: boolean): ReactNode {
  const d = (e.details ?? {}) as Details;
  const t = about(e);
  const self = e.target_type === "user" && e.principal_id != null && e.principal_id === e.target_id;
  const project = e.target_type === "project" ? e.target_name : null;
  const x: Ctx = {
    who: doer(e),
    t,
    in: where && e.target_type && e.target_type !== "user" ? <> in {t}</> : null,
    self,
    whose: self ? "their" : <>{t}&apos;s</>,
    user: e.user_name ? <Link to={`/${e.user_name}`}>{e.user_name}</Link> : "a deleted account",
    mr: (iid) => (project ? <Link to={`/${project}/-/merge_requests/${s(iid)}`}>!{s(iid)}</Link> : `!${s(iid)}`),
  };
  const words = WORDS[e.action];
  const said = words ? (
    words(d, x)
  ) : (
    // one this list does not know yet: its name, in words
    <>
      {x.who}: {e.action.replaceAll("_", " ")}
      {e.target_type ? <> · {t}</> : null}
    </>
  );
  return (
    <>
      {said}
      {d.impersonated_by != null && ", while an administrator acted as them"}
      {n(d.repeated) > 0 && ` (${plural(n(d.repeated), "more time")})`}
    </>
  );
}
