import type { S } from "../api/client";
import { isActive } from "../pages/project/ci/Status";
import type { Tone } from "./decide";

/** One check between a merge request and its merge: what its page's readiness card
 *  lists, and what the small rings of "Your work" count. */
export type ReadyCheck = { key: string; kind: "pipeline" | "approvals" | "rule" | "threads" | "conflicts"; tone: Tone; rule?: S["RuleStatus"] };

/** The checks of a merge request, from its merge status; `pipelineStatus` stands in
 *  when the status has none (the merge request's latest pipeline). `approvals`: how many
 *  it has, told without a rule that asks for one, once given. */
export function readinessChecks(s: S["MergeStatus"], pipelineStatus?: string | null, approvals = 0): ReadyCheck[] {
  const checks: ReadyCheck[] = [];
  const pstatus = s.pipeline_status ?? pipelineStatus;
  if (pstatus || s.pipeline_required) {
    const running = pstatus != null && isActive(pstatus);
    checks.push({ key: "pipeline", kind: "pipeline", tone: pstatus === "success" ? "ok" : running ? "warn" : s.pipeline_required ? "bad" : "warn" });
  }
  if (s.approval_rules.length === 0 && approvals > 0) checks.push({ key: "approvals", kind: "approvals", tone: "ok" });
  for (const r of s.approval_rules) checks.push({ key: `rule:${r.name}`, kind: "rule", tone: r.satisfied ? "ok" : "bad", rule: r });
  checks.push({ key: "threads", kind: "threads", tone: s.unresolved_threads > 0 ? "warn" : "ok" });
  checks.push({ key: "conflicts", kind: "conflicts", tone: s.conflicts.length > 0 ? "bad" : "ok" });
  return checks;
}

/** How many of the checks that count pass. */
export function readinessScore(checks: { tone: Tone }[]) {
  const scored = checks.filter((c) => c.tone !== "none");
  return { passed: scored.filter((c) => c.tone === "ok").length, total: scored.length };
}

/** Who may merge, for one who may not: the server's own words; none for one who may. */
export const mergeRule = (s: S["MergeStatus"]) => (s.user_can_merge ? undefined : s.blockers.find((b) => / merge into `[^`]+`$/.test(b)));

/** Nothing stands in the way: ready, for whoever may merge it. */
export const isReady = (s: S["MergeStatus"]) => s.can_merge || (!!mergeRule(s) && s.blockers.length === 1);

/** What keeps it off the merge train: the server's checks but the pipeline, which the train runs. */
export const trainBlockers = (s: S["MergeStatus"]) => s.blockers.filter((b) => !b.startsWith("the pipeline must succeed"));
