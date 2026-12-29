import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { keepPreviousData, useQuery, type QueryClient } from "../../../api/query";
import { CircleCheck, CircleDot, GitMerge } from "lucide-react";
import { api, qs, type S } from "../../../api/client";
import { closable, daysUntil, localIso, nextDue } from "../../../dates";
import { PeopleAvatars } from "../../../components/people";
import { mrLook } from "../../../components/states";
import { ConfidentialMark, ErrorBox, Spinner } from "../../../components/ui";
import { day } from "../../../words";
import type { Ctx } from "../Project";

/*
 * How a milestone stands, the same on the path (Road.tsx), on the calendar and on its own page: what its
 * date asks for, what is done, what is on its way, and what is left.
 */

export type M = S["Milestone"];

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "milestones");

/** `later`: what a list still closed offers, which its page does not wait for. */
export function useMilestones(projectId: number, state: "active" | "closed" | "all" = "active", { later = false } = {}) {
  return useQuery({ queryKey: ["milestones", projectId, state], queryFn: () => api.get<M[]>(`/projects/${projectId}/milestones${qs({ state })}`), placeholderData: keepPreviousData, meta: { later } });
}

/** An issue closed, a merge request merged, one moved to another milestone: what they hold is counted again,
 *  in the lists and on their pages. */
export function recount(qc: QueryClient, projectId: number) {
  for (const key of ["milestones", "milestone"]) qc.invalidateQueries({ queryKey: [key, projectId] });
}

/** Past due (and still open). */
export function overdue(d?: string | null) {
  if (!d) return false;
  return d < localIso();
}

/** What is still open in a milestone. */
export const leftOf = (m: M) => m.open_issues + m.open_merge_requests;

/** What is done: its issues closed, its merge requests merged. */
export const doneOf = (m: M) => m.closed_issues + m.merged_merge_requests;

/** How far a milestone is: its issues closed and its merge requests merged, together, as what
 *  is left is said ("2 issues and 1 merge request left"). */
export function progressOf(m: M) {
  const issues = m.open_issues + m.closed_issues;
  const mrs = m.open_merge_requests + m.merged_merge_requests;
  const title = [issues > 0 && say("issues_closed", { done: m.closed_issues, count: issues }), mrs > 0 && say("mrs_merged", { done: m.merged_merge_requests, count: mrs })].filter(Boolean).join(", ");
  return { done: doneOf(m), total: issues + mrs, title: title || say("empty") };
}

/** How much of it is done, from 0 to 1: what was left in one that was closed stays to be seen. */
export const shareOf = (m: M) => {
  const total = doneOf(m) + leftOf(m);
  return total > 0 ? doneOf(m) / total : m.state === "closed" ? 1 : 0;
};

/** Nothing left in it, and something done or its date past: it can be closed, it is not late. */
export const canClose = (m: M) => m.state === "active" && closable(m.due_date, leftOf(m), doneOf(m));

/** The active milestone due first with work left in it (`nextDue`); none without dates. */
export const nextMilestone = (list: M[]) => nextDue(list.filter((m) => m.state === "active"), leftOf);

/** Past this many days, a date is counted in months. */
const LONG = 100;
const months = (days: number) => Math.round(days / 30.44);

/** How late a date that is past is: "3 days late". */
export function lateBy(d: string) {
  const n = -daysUntil(d);
  return n < LONG ? say("late_by", { count: n }) : say("late_by_months", { count: months(n) });
}

/** What a milestone's date asks for, in a few words and their tone; once all is done, that it is. */
function whenOf(m: M): { says: string; tone?: "ok" | "warn" | "danger" | "muted" } {
  if (m.state === "closed") return { says: say("closed"), tone: "muted" };
  if (canClose(m)) return doneOf(m) > 0 ? { says: say("all_done"), tone: "ok" } : { says: say("can_close"), tone: "muted" };
  if (!m.due_date) return { says: say("no_due"), tone: "muted" };
  const n = daysUntil(m.due_date);
  if (n < 0) return { says: lateBy(m.due_date), tone: "danger" };
  if (n === 0) return { says: say("due_today"), tone: "warn" };
  if (n === 1) return { says: say("due_tomorrow"), tone: "warn" };
  if (n >= LONG) return { says: say("due_in_months", { count: months(n) }) };
  return { says: say("due_in", { count: n }), tone: n <= 7 ? "warn" : undefined };
}

export function When({ m, className }: { m: M; className?: string }) {
  useTranslation("milestones");
  const { says, tone } = whenOf(m);
  return <span className={`ms-when${tone ? ` ${tone}` : ""}${className ? ` ${className}` : ""}`}>{says}</span>;
}

/** Its dates, from the first to the last: "Oct 18, 2026 – Dec 7, 2026"; nothing without any. */
export function datesOf(m: M): string | null {
  if (m.start_date && m.due_date) return `${day(m.start_date)} – ${day(m.due_date)}`;
  if (m.due_date) return m.state === "closed" ? say("due", { date: day(m.due_date) }) : day(m.due_date);
  return m.start_date ? say("from", { date: day(m.start_date) }) : null;
}

/** What is done, what is on its way (a merge request is open for it) and what is still to do: how much of
 *  each, drawn, then in words; in words alone for one closed with nothing left. */
export function Parts({ m }: { m: M }) {
  const { t } = useTranslation("milestones");
  const closed = m.state === "closed";
  const parts = [
    { key: "done", n: doneOf(m), says: t("parts.done", { count: doneOf(m) }) },
    { key: "doing", n: m.open_merge_requests, says: t("parts.doing", { count: m.open_merge_requests }) },
    { key: "todo", n: m.open_issues, says: t("parts.todo", { count: m.open_issues }) },
  ].filter((p) => p.n > 0);
  if (parts.length === 0) return closed ? null : <p className="ms-parts none">{t("empty")}</p>;
  return (
    <div className="ms-parts">
      {(!closed || leftOf(m) > 0) && (
        <div className="ms-parts-bar" aria-hidden>
          {parts.map((p) => (
            <span key={p.key} className={p.key} style={{ flexGrow: p.n }} />
          ))}
        </div>
      )}
      <ul className="ms-parts-key">
        {parts.map((p) => (
          <li key={p.key}>
            <span className={`dot ${p.key}`} aria-hidden /> {p.says}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** A merge request has its people, or else whoever opened it. */
const peopleOf = (r: S["MrListItem"]): { people: S["UserBrief"][]; whose: "assignee" | "author" } =>
  r.assignees.length > 0 || !r.author_username || r.author_id == null
    ? { people: r.assignees, whose: "assignee" }
    : { people: [{ id: r.author_id, username: r.author_username, name: r.author_username }], whose: "author" };

/** What is left in a milestone, or done in it, `max` rows at most: its merge requests first, the closest
 *  to done, then its issues, each in the tone of its part (`Parts`). `foot`: what comes after them, given
 *  how many are not shown. */
export function Items({ ctx, m, of, max, foot }: { ctx: Ctx; m: M; of: "left" | "done"; max: number; foot?: (more: number) => ReactNode }) {
  const { t } = useTranslation(["milestones", "common"]);
  const left = of === "left";
  const on = { milestone: m.title, per_page: max };
  const counts = left ? { issues: m.open_issues, mrs: m.open_merge_requests } : { issues: m.closed_issues, mrs: m.merged_merge_requests };
  const issues = useQuery({
    queryKey: ["issues", ctx.p.id, "milestone", m.id, m.title, of, max],
    queryFn: () => api.get<S["IssueList"]>(`/projects/${ctx.p.id}/issues${qs({ ...on, state: left ? "opened" : "closed" })}`),
    enabled: counts.issues > 0,
    placeholderData: keepPreviousData,
  });
  const mrs = useQuery({
    queryKey: ["mrs", ctx.p.id, "milestone", m.id, m.title, of, max],
    queryFn: () => api.get<S["MrListItem"][]>(`/projects/${ctx.p.id}/merge_requests${qs({ ...on, state: left ? "opened" : "merged" })}`),
    enabled: counts.mrs > 0 && ctx.p.can_read_code,
    placeholderData: keepPreviousData,
  });
  if (issues.isLoading || mrs.isLoading) return <Spinner />;
  const error = (!issues.data && issues.error) || (!mrs.data && mrs.error);
  if (error) return <ErrorBox error={error} />;
  const Mr = (draft: boolean) => {
    const { icon: Icon } = mrLook("opened", draft);
    return <Icon size={15} className="row-icon ic-info" aria-hidden />;
  };
  const rows = [
    ...(counts.mrs > 0 ? (mrs.data ?? []) : []).map((r) => ({
      reference: `!${r.iid}`,
      to: `merge_requests/${r.iid}`,
      title: r.title,
      icon: left ? Mr(r.draft) : <GitMerge size={15} className="row-icon ic-merged" aria-hidden />,
      draft: r.draft,
      confidential: false,
      ...peopleOf(r),
    })),
    ...(counts.issues > 0 ? (issues.data?.issues ?? []) : []).map((i) => ({
      reference: `#${i.iid}`,
      to: `issues/${i.iid}`,
      title: i.title,
      icon: left ? <CircleDot size={15} className="row-icon faint" aria-hidden /> : <CircleCheck size={15} className="row-icon ic-ok" aria-hidden />,
      draft: false,
      confidential: i.confidential,
      people: i.assignees,
      whose: "assignee" as const,
    })),
  ].slice(0, max);
  const more = foot?.(counts.issues + counts.mrs - rows.length);
  if (rows.length === 0 && !more) return null;
  return (
    <div className="list rows ms-items">
      {rows.map((r) => (
        <div className="item whole-title" key={r.reference}>
          {r.icon}
          <div className="row-title grow">
            {r.draft && <span className="draft-tag">{t("common:mr_state.draft")}</span>}
            <Link to={`${ctx.web}/-/${r.to}`} className="ellipsis">
              {r.title}
            </Link>
            {r.confidential && <ConfidentialMark />}
          </div>
          <PeopleAvatars people={r.people} label={t(r.whose)} />
          <span className="ms-ref">{r.reference}</span>
        </div>
      ))}
      {more && <div className="item ms-more">{more}</div>}
    </div>
  );
}

/** The first words of a description, as text: its first paragraph that is not a heading nor a
 *  template's comment, its marks taken off. */
export function opening(md: string): string {
  const said = md
    .replace(/<!--[\s\S]*?(-->|$)/g, "")
    .replace(/^#.*$/gm, "")
    .split(/\r?\n\s*\r?\n/)
    .map((p) => p.trim())
    .find((p) => p && !/^(```|~~~|[-*+]\s|\d+[.)]\s|\||<|!\[|>)/.test(p));
  return (said ?? "")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/(\*\*|__|~~|`)/g, "")
    .replace(/(^|\s)[*_](\S[^*_]*)[*_](?=\W|$)/g, "$1$2")
    .replace(/\s+/g, " ")
    .trim();
}
