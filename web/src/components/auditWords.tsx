import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import type { S } from "../api/client";
import { listed, size } from "../words";
import { When } from "./ui";

/**
 * The audit log in words: a sentence per event, from its action, who did it, what it is
 * about and its details (`services/audit_events.rs` lists them all). The sentences are the
 * catalog's (`audit.json`, `event`), one per action by its name, or several, which `WAYS`
 * chooses from. An event neither knows yet says its name in words.
 */

type Ev = S["AuditEvent"];
type Details = Record<string, unknown>;

/** Which of an action's sentences: its name under the action's (none: the action has one alone),
 *  the words it takes besides `SAID`, and its parts that show only at times
 *  (`<why>: {{reason}}</why>`): those it has. */
type Way = { way?: string; count?: number; values?: Record<string, string>; parts?: Partial<Record<Part, boolean>> };
type Part = (typeof PARTS)[number];
const PARTS = ["main", "now", "push", "via", "vouched", "why"] as const;

/** The details a sentence can say as they are (`{{name}}`). */
const SAID = ["branch", "client", "command", "direction", "environment", "file", "from", "group", "host", "issue", "key", "method", "name", "package", "path", "project", "provider", "reason", "repository", "tag", "task", "text", "title", "tool", "url", "version"] as const;

// in the language chosen as it is called: what shows it renders again when that changes
const t = i18next.getFixedT(null, "audit");

const s = (v: unknown) => (typeof v === "string" ? v : v == null ? "" : String(v));
const n = (v: unknown) => (typeof v === "number" ? v : Number(v) || 0);
/** `v` when it is one of those that have a sentence, else `other`. */
const oneOf = (v: unknown, known: readonly string[], other = "other") => (known.includes(s(v)) ? s(v) : other);
const ROLES = { 10: "guest", 20: "reporter", 30: "developer", 40: "maintainer", 50: "owner" } as unknown as Record<number, "guest">;
/** A role by its level: "Developer". */
const role = (level: unknown) => (n(level) === 0 ? t("role.none") : i18next.t(`role.${ROLES[n(level)]}`, { defaultValue: t("role.level", { level: s(level) }) }));
/** What an administrator's rights allowed (`admin_bypass`). */
export const rightWord = (action: string) => t(`right.${action as "Push"}`, { defaultValue: action });

/** A branch rule in words: "Maintainers can push and merge, force push allowed". */
function branchRule(d: Details) {
  const push = n(d.push);
  const merge = n(d.merge);
  const who = push === merge ? (push === 0 ? "nobody" : "same") : push === 0 ? "no_push" : merge === 0 ? "no_merge" : "each";
  return t(`rule.${who}${d.force_push ? "_force" : ""}`, { push: role(d.push), merge: role(d.merge) });
}

/** A runner or a schedule by the name someone gave it, else by its number. */
const named = (d: Details): Way => ({ values: { name: s(d.name) || `#${s(d.runner ?? d.schedule)}` } });
/** What a change replaced. */
const was = (d: Details) => (d.previous ?? {}) as Details;
/** Paused or resumed when that changed (`before` is there), else changed. */
const switched = (on: boolean, before: unknown) => (before === undefined ? "changed" : on ? "resumed" : "paused");
const visibilityWord = (d: Details): Way => ({
  values: { visibility: t(`visibility.${s(d.visibility) as "private"}`, { defaultValue: s(d.visibility) }) },
  parts: { now: !!d.visibility && d.visibility !== d.previous_visibility },
});
const byOwner = (_: Details, self: boolean): Way => ({ way: self ? "self" : "other" });
const byKind = (d: Details): Way => ({ way: oneOf(d.kind, ["passkey"], "security_key") });
const byRole = (level: unknown): Way => (n(level) === 0 ? { way: "nobody" } : { way: "roles", values: { role: role(level) } });
const byEnabled = (d: Details): Way => ({ way: d.enabled === true || d.enabled === "true" ? "on" : "off" });
/** A revert's or a cherry-pick's: of a commit or a merge request, through one it opened or not. */
const replayed = (d: Details): Way => ({
  way: d.merge_request != null ? "mr" : "commit",
  values: { sha: s(d.commit).slice(0, 8), ref: `!${s(d.opened)}` },
  parts: { via: d.opened != null },
});
const byCount = (d: Details): Way => ({ count: n(d.count) });

/** The actions with more to say than their details as they are. `self`: the account it is about
 *  is the doer's own. */
const WAYS: Record<string, (d: Details, self: boolean) => Way> = {
  // signing in
  login: (d) => ({ way: oneOf(d.method, ["registration", "password", "totp", "recovery_code", "security_key", "passkey", "oidc", "setup"]) }),
  login_failed: (d) => ({ way: oneOf(d.reason, ["password", "second_factor", "passkey", "blocked", "bot"]) }),
  session_expired: (d) => ({ way: oneOf(d.reason, ["idle"], "limit") }),
  session_revoked: byOwner,
  sessions_revoked: (d, self) => ({ ...byOwner(d, self), count: n(d.count) }),
  recovery_code_used: (d) => ({ count: n(d.remaining) }),
  first_admin_created: (d) => ({ way: d.provider ? "provider" : "plain" }),

  // accounts
  password_reset_requested: byOwner,
  password_reset: byOwner,
  confirmation_resent: byOwner,
  profile_updated: byOwner,
  profile_synced: (d, self) => ({ way: `${d.name && d.email ? "both" : d.name ? "name" : "address"}.${self ? "self" : "other"}` }),
  identity_linked: byOwner,
  identity_unlinked: byOwner,
  two_factor_reset: byOwner,
  webauthn_registered: byKind,
  webauthn_removed: byKind,
  ssh_key_added: (d) => ({ way: oneOf(d.usage_type, ["auth", "signing"]) }),
  token_revoked: byOwner,
  tokens_revoked: (d, self) => ({ ...byOwner(d, self), count: n(d.count) }),
  email_changed: (d, self) => ({ ...byOwner(d, self), parts: { vouched: !!d.confirmed } }),
  email_confirmed: (d, self) => ({ way: `${self ? "self" : "other"}${d.email_id ? "_second" : ""}` }),
  email_added: byOwner,
  email_removed: byOwner,

  // administration
  user_deleted: (d) => (n(d.projects_deleted) > 0 ? { way: "projects", count: n(d.projects_deleted) } : { way: "plain" }),
  admin_granted: (d) => ({ way: d.provider ? "provider" : "person" }),
  admin_revoked: (d, self) => ({ way: `${d.provider ? "provider." : ""}${self ? "self" : "other"}` }),
  admin_bypass: (d) => ({ values: { right: rightWord(s(d.action)) } }),
  banner_set: (d) => ({ way: d.text ? "set" : "removed" }),
  failed_jobs_retried: byCount,
  failed_jobs_dropped: byCount,
  storage_quota_changed: (d) => ({ way: `${d.scope === "default" ? "default_" : ""}${d.bytes == null ? "removed" : "set"}`, values: { size: size(n(d.bytes)) } }),

  // groups and projects
  group_updated: visibilityWord,
  project_updated: (d) => {
    const { values, parts } = visibilityWord(d);
    return { values: { ...values, main: s(d.default_branch) }, parts: { ...parts, main: !!d.default_branch } };
  },
  import_started: (d) => ({ count: n(d.projects), values: { origin: s(d.source) } }),
  mirror_changed: (d) => {
    const before = was(d).enabled;
    return { way: d.enabled === false && before !== false ? "paused" : d.enabled === true && before === false ? "resumed" : "changed" };
  },

  // access
  member_set: (d) => ({ way: d.previous_level == null ? "added" : "changed", values: { role: role(d.level), was: role(d.previous_level) } }),
  member_removed: (d) => ({ values: { was: role(d.previous_level) } }),
  shared_with_group: (d) => ({ way: d.previous_max == null ? "shared" : "changed", values: { max: role(d.max), was: role(d.previous_max) } }),
  access_token_created: (d) => ({ values: { role: role(d.level) } }),
  deploy_key_added: (d) => ({ parts: { push: !!d.can_push } }),
  branch_protected: (d) => ({ way: d.previous == null ? "protected" : "changed", values: { rule: branchRule(d) } }),
  tag_protected: (d) => byRole(d.create),
  environment_protected: (d) => byRole(d.level),
  approval_rule_set: (d) => ({ count: n(d.required) }),
  ci_variable_set: (d) => ({ way: d.previous == null ? "added" : "changed" }),

  // code
  merged_branches_deleted: byCount,
  web_commit: (d) => (d.files != null ? { way: "files", count: n(d.files) } : { way: "plain" }),
  change_reverted: replayed,
  change_cherry_picked: replayed,
  repository_read: (d) => (d.via === "archive" ? { way: "archive" } : { way: "git", values: { protocol: d.via === "ssh" ? "SSH" : "HTTPS" } }),

  // built-in tools
  runner_added: named,
  runner_changed: (d) => ({ way: switched(!d.paused, was(d).paused), ...named(d) }),
  runner_removed: named,
  runner_token_reset: named,
  schedule_added: named,
  schedule_changed: (d) => ({ way: switched(!!d.active, was(d).active), ...named(d) }),
  schedule_removed: named,
  registry_manifest_deleted: (d) => ({ values: { digest: s(d.digest).slice(0, 19) } }),
  registry_cleanup: (d) => ({ count: n(d.removed) }),
  package_yanked: (d) => ({ parts: { why: !!d.reason } }),
  renovate_group_default: byEnabled,
  security_scanning_group_default: byEnabled,
  security_finding_dismissed: (d) => ({
    values: { reason: t(`reason.${s(d.reason) as "false_positive"}`, { defaultValue: s(d.reason).replaceAll("_", " ") }) },
    parts: { why: !!d.reason },
  }),
  bot_group_default: byEnabled,
  bot_command: (d) => ({
    way: `${d.outcome === "refused" ? "refused" : "ran"}${d.merge_request != null ? "_mr" : d.issue != null ? "_issue" : ""}`,
    parts: { why: !!d.reason },
  }),
  backport_failed: (d) => ({ parts: { why: !!d.reason } }),
  backport_opened: (d) => ({ values: { ref: `!${s(d.backport)}` } }),
  bot_reviewers: (d) => ({ values: { people: listed((Array.isArray(d.reviewers) ? d.reviewers : []).map((r) => `@${s(r)}`)) } }),

  // refusals
  token_refused: (d) => ({ way: oneOf(d.reason, ["expired"], "revoked") }),
  admin_access_refused: (d) => ({ way: oneOf(d.reason, ["token_scope"], "not_admin") }),
};

/** Who did it, in words. */
function doer(e: Ev): ReactNode {
  if (e.principal_name) return <strong>{e.principal_name}</strong>;
  return t(`who.${oneOf(e.principal_kind, ["system", "anonymous", "bot", "deploy_key", "deploy_token", "job"], "deleted") as "deleted"}`);
}

/** What it is about, a link while it exists. */
export function about(e: Ev): ReactNode {
  if (!e.target_type) return t("about.instance");
  if (!e.target_name) return t(`about.${oneOf(e.target_type, ["user", "project"], "group") as "group"}`);
  return <Link to={`/${e.target_name}`}>{e.target_name}</Link>;
}

/** The event in a sentence. `where`: the list mixes projects and groups (the admin's): say
 *  which one each is about. */
export function AuditSentence({ e, where }: { e: Ev; where: boolean }) {
  const { t, i18n } = useTranslation("audit");
  const d = (e.details ?? {}) as Details;
  const self = e.target_type === "user" && e.principal_id != null && e.principal_id === e.target_id;
  const iid = s(d.iid ?? d.merge_request);
  const mr = e.target_type === "project" && e.target_name ? <Link to={`/${e.target_name}/-/merge_requests/${iid}`}>!{iid}</Link> : `!${iid}`;
  const { way, count, values, parts }: Way = WAYS[e.action]?.(d, self) ?? {};
  const key = `event.${e.action}${way ? `.${way}` : ""}`;
  const slots = { who: <>{doer(e)}</>, about: <>{about(e)}</> };
  let said = i18n.exists(count == null ? key : `${key}_other`, { ns: "audit" }) ? (
    <Trans
      t={t}
      i18nKey={key as "event.logout"}
      count={count}
      values={{ ...Object.fromEntries(SAID.map((k) => [k, s(d[k])])), ...values }}
      components={{
        ...slots,
        user: <>{e.user_name ? <Link to={`/${e.user_name}`}>{e.user_name}</Link> : t("about.user")}</>,
        mr: <>{mr}</>,
        ref: <span className="ref-chip" />,
        code: <code />,
        in: <When on={where && !!e.target_type && e.target_type !== "user"} />,
        ...Object.fromEntries(PARTS.map((p) => [p, <When key={p} on={!!parts?.[p]} />])),
      }}
    />
  ) : (
    // one the catalog does not know yet: its name, in words
    <Trans t={t} i18nKey={e.target_type ? "unknown.about" : "unknown.plain"} values={{ event: e.action.replaceAll("_", " ") }} components={slots} />
  );
  if (d.impersonated_by != null) said = <Trans t={t} i18nKey="impersonated" components={{ said: <>{said}</> }} />;
  if (n(d.repeated) > 0) said = <Trans t={t} i18nKey="repeated" count={n(d.repeated)} components={{ said: <>{said}</> }} />;
  return said;
}
