/* The issues by how far each got, a column for each stop on the way to production. Who has an issue and what its merge
 * request became say where it is: nobody moves a card. */
import { useState, type CSSProperties, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { GitMerge } from "lucide-react";
import { api, qs, type S } from "../../api/client";
import { keepPreviousData, useQuery } from "../../api/query";
import { LabelLine } from "../../components/labels";
import { ConfidentialMark } from "../../components/ui";
import { BranchChip, DueFact, MrNumber, OnIt, onIt, type Issue } from "./issueNext";
import type { Ctx } from "./Project";
import { Said, Waits, listWith } from "./turns";

/** The cards of a column at first (the server's own count), then once more are asked for. */
const MORE = 100;

/** `d`: the first cards of each column; more of them once asked for, with the same `filters`. */
export function IssueBoard({ ctx, d: first, filters }: { ctx: Ctx; d: S["IssueBoard"]; filters: { search: string; label: string; milestone: string } }) {
  const { t } = useTranslation("turns");
  // the columns whose cards were all asked for
  const [whole, setWhole] = useState<readonly string[]>([]);
  const more = useQuery({
    queryKey: ["issues", ctx.p.id, "board", filters],
    queryFn: () => api.get<S["IssueBoard"]>(`/projects/${ctx.p.id}/issues_board${qs({ ...filters, cards: MORE })}`),
    enabled: whole.length > 0,
    placeholderData: keepPreviousData,
  });
  const column = <C extends { id: number }>(key: string, pick: (d: S["IssueBoard"]) => { total: number; issues: C[] } | null | undefined, title: string, card: (i: C) => ReactNode, says?: string) => {
    const c = (whole.includes(key) && more.data && pick(more.data)) || pick(first);
    if (!c) return null;
    const left = c.total - c.issues.length;
    return (
      <section className="turn-col" aria-labelledby={`turn-col-${key}`}>
        <div className="turn-col-head">
          <h2 id={`turn-col-${key}`}>
            {title} <span className="section-count">{c.total}</span>
          </h2>
          {says && <span className="muted small">{says}</span>}
        </div>
        {c.issues.map(card)}
        {c.total === 0 && <p className="turn-col-none">{t("board.none")}</p>}
        {left > 0 &&
          (c.issues.length >= MORE ? (
            <p className="turn-col-none">
              <Trans t={t} i18nKey="board.left" count={left} components={{ list: <Link to={listWith({ view: "list" })} /> }} />
            </p>
          ) : (
            <button type="button" className="btn small ghost" disabled={whole.includes(key)} aria-busy={whole.includes(key)} onClick={() => setWhole((w) => [...w, key])}>
              {t("board.more", { count: Math.min(left, MORE - c.issues.length) })}
            </button>
          ))}
      </section>
    );
  };
  const open = (i: Issue) => (
    <IssueCard key={i.id} ctx={ctx} i={i} who={onIt(i)}>
      {i.merge_request ? (
        <>
          <MrNumber ctx={ctx} iid={i.merge_request.iid} title={i.merge_request.title} />
          <Waits turn={i.merge_request.turn} bare />
        </>
      ) : (
        i.branch && <BranchChip ctx={ctx} name={i.branch.name} />
      )}
    </IssueCard>
  );
  const until = first.merged?.until;
  return (
    <div className="turn-board">
      <div className="turn-cols" style={{ "--cols": 2 + (first.in_review ? 1 : 0) + (first.merged ? 1 : 0) } as CSSProperties}>
        {column("nobody", (d) => d.nobody, t("group.nobody"), open)}
        {column("in_progress", (d) => d.in_progress, t("board.in_progress"), open)}
        {column("in_review", (d) => d.in_review, t("board.in_review"), open)}
        {column(
          "merged",
          (d) => d.merged,
          t("board.merged"),
          (i: S["MergedIssue"]) => (
            <IssueCard key={i.id} ctx={ctx} i={i} who={i.assignees[0] ?? i.merged_by_author}>
              <MrNumber ctx={ctx} iid={i.merged_by} title={i.merged_by_title} icon={<GitMerge size={13} className="ic-merged" aria-hidden />} />
              {/* not released yet: its column says so */}
              {(i.environment || until === "production") && <Said>{i.environment ? t("board.in", { name: i.environment }) : t("board.not_deployed")}</Said>}
            </IssueCard>
          ),
          until && t(`board.until_${until}`),
        )}
      </div>
    </div>
  );
}

function IssueCard({ ctx, i, who, children }: { ctx: Ctx; i: S["IssueDto"]; who?: S["UserBrief"] | null; children?: ReactNode }) {
  const labelTo = (l: S["Label"]) => `${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`;
  return (
    <article className="card turn-card">
      <Link to={`${ctx.web}/-/issues/${i.iid}`} className="turn-card-title">
        {i.title}
      </Link>
      {(i.confidential || i.labels.length > 0) && (
        <div className="turn-card-labels">
          {i.confidential && <ConfidentialMark />}
          <LabelLine labels={i.labels} to={labelTo} />
        </div>
      )}
      {children && <div className="turn-card-mr">{children}</div>}
      <div className="turn-card-foot">
        <span className="row-meta">
          <span>#{i.iid}</span>
          <DueFact i={i} />
        </span>
        {who && <OnIt who={who} />}
      </div>
    </article>
  );
}
