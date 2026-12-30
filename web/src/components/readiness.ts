import i18next from "i18next";
import type { S } from "../api/client";
import { isActive } from "../pages/project/ci/Status";
import { size } from "../words";
import type { Tone } from "./decide";

type Status = S["MergeStatus"];
export type Reason = S["Blocker"];

/** One step between a merge request and its merge: what its page's card lists, and what the rings
 *  of "Your work" and of the commits page count. */
export type ReadyCheck = { key: string; kind: "pipeline" | "threads" | "conflicts" | "review" | "other"; tone: Tone; reason?: Reason };

/** What the steps every merge request has already say; and who may merge, which holds nothing back. */
const SAID: readonly Reason["kind"][] = ["not_open", "pipeline", "conflicts", "approvals", "code_owners", "changes_requested", "merge_rule"];

/** The steps of a merge request, from its merge status; `pipelineStatus` stands in when the status
 *  has none (the merge request's latest pipeline). `approvals`: how many it has, told without a
 *  rule that asks for one, once given. */
export function readinessChecks(s: Status, pipelineStatus?: string | null, approvals = 0): ReadyCheck[] {
  const other = (r: Reason): ReadyCheck => ({ key: r.kind, kind: "other", tone: "bad", reason: r });
  // a draft first: nothing else is asked of it yet
  const checks: ReadyCheck[] = s.reasons.filter((r) => r.kind === "draft").map(other);
  const pstatus = s.pipeline_status ?? pipelineStatus;
  if (pstatus || s.pipeline_required) {
    const running = pstatus != null && isActive(pstatus);
    checks.push({ key: "pipeline", kind: "pipeline", tone: pstatus === "success" ? "ok" : running ? "warn" : s.pipeline_required ? "bad" : "warn" });
  }
  checks.push({ key: "threads", kind: "threads", tone: s.unresolved_threads > 0 ? "warn" : "ok" });
  checks.push({ key: "conflicts", kind: "conflicts", tone: s.conflicts.length > 0 ? "bad" : "ok" });
  const lacks = s.approval_rules.some((r) => !r.satisfied) || s.reasons.some((r) => r.kind === "changes_requested");
  // nobody was asked, and nobody has to be: nothing to count
  checks.push({ key: "review", kind: "review", tone: lacks ? "bad" : s.reviews_awaited ? "warn" : approvals || s.approval_rules.length ? "ok" : "none" });
  return [...checks, ...s.reasons.filter((r) => r.kind !== "draft" && !SAID.includes(r.kind)).map(other)];
}

/** How many of the checks that count pass. */
export function readinessScore(checks: { tone: Tone }[]) {
  const scored = checks.filter((c) => c.tone !== "none");
  return { passed: scored.filter((c) => c.tone === "ok").length, total: scored.length };
}

/** Who may merge, for one who may not; none for one who may. */
export const mergeRule = (s: Status) => (s.user_can_merge ? undefined : s.reasons.find((r) => r.kind === "merge_rule"));

/** Nothing stands in the way: ready, for whoever may merge it. */
export const isReady = (s: Status) => s.can_merge || (s.reasons.length === 1 && !!mergeRule(s));

/** What keeps it off the merge train: the server's checks but the pipeline, which the train runs. */
export const trainBlockers = (s: Status) => s.reasons.filter((r) => r.kind !== "pipeline");

/** What holds a merge request back, or who may merge it, in a sentence (its code between `…`, for `Ticked`); none for
 *  what the steps every merge request has say. A component that calls it also calls `useTranslation`. */
export function reasonSays(r: Reason): string | undefined {
  const t = i18next.t;
  switch (r.kind) {
    case "draft":
      return t("reason.draft");
    case "after":
      return t("reason.after", { iid: r.iid });
    case "on_hold":
      return r.by ? t("reason.held_by", { name: r.by }) : t("reason.held");
    case "source_gone":
    case "target_gone":
      return t("reason.branch_gone", { branch: r.branch });
    case "findings":
      return t("reason.findings", { count: r.count });
    case "archived":
      return t("reason.archived");
    case "pull_mirror":
      return t("reason.mirror", { url: r.url });
    case "quota_reached":
      return t("reason.quota", { used: size(r.used), quota: size(r.quota) });
    case "merge_rule":
      return t(`reason.may.${r.may}`, { branch: r.branch });
    default:
      return undefined;
  }
}
