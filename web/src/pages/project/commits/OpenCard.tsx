import { useMemo, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { api, type S } from "../../../api/client";
import { queryOptions, useQuery, useQueryClient, type QueryClient } from "../../../api/query";
import { Ticked } from "../../../components/labels";
import { isReady, mergeRule, readinessChecks, readinessScore, trainBlockers } from "../../../components/readiness";
import { ErrorBox } from "../../../components/ui";
import { fetchers, keys } from "../../../prefetch";
import { isActive } from "../ci/Status";
import { shortest } from "../mapWords";
import { useMrAct } from "../mrQueries";
import type { Ctx } from "../Project";
import { Fold } from "./Flow";
import type { Coming } from "./rows";

const pathOf = (ctx: Ctx, iid: number) => `/projects/${ctx.p.id}/merge_requests/${iid}`;
const mrQuery = (ctx: Ctx, iid: number) => queryOptions({ queryKey: keys.mr(ctx.p.id, iid), queryFn: () => fetchers.mr(ctx.p.id, iid) });
const statusQuery = (ctx: Ctx, iid: number) => queryOptions({ queryKey: ["mr", ctx.p.id, iid, "status"], queryFn: () => api.get<S["MergeStatus"]>(`${pathOf(ctx, iid)}/merge_status`) });
/** Every file it changes, and one of them in full. */
const changesQuery = (ctx: Ctx, iid: number) => queryOptions({ queryKey: ["mr", ctx.p.id, iid, "changes"], queryFn: () => api.get<S["Diff"]>(`${pathOf(ctx, iid)}/diff?limit=1`) });

/** What a card shows, asked for as soon as it may be opened. */
export function askCard(qc: QueryClient, ctx: Ctx, iid: number) {
  void qc.prefetchQuery({ ...mrQuery(ctx, iid), staleTime: 30_000 });
  void qc.prefetchQuery({ ...changesQuery(ctx, iid), staleTime: 30_000 });
}

/** The files it changes that a card names. */
const FILES = 3;

/** A merge request opened in its place: how its description starts, the files it changes most, where it
 *  stands, and the two ways on: its changes, or the branch. It opens once it has all that. */
export function OpenCard({ ctx, m, branch, closing }: { ctx: Ctx; m: Coming; branch: string; closing: boolean }) {
  const mr = useQuery(mrQuery(ctx, m.iid));
  const changes = useQuery(changesQuery(ctx, m.iid));
  const status = useQuery(statusQuery(ctx, m.iid));
  const text = useMemo(() => opening(mr.data?.description_html ?? ""), [mr.data?.description_html]);
  const error = [mr, changes].find((q) => q.error && !q.data)?.error;
  if (error)
    return (
      <Fold closing={closing}>
        <div className="flow-acts">
          <ErrorBox error={error} />
        </div>
      </Fold>
    );
  if (!mr.data || !changes.data) return null;
  const s = status.data ?? m.status ?? undefined;
  return (
    <Fold closing={closing}>
      <CardBody m={m} branch={branch} about={text} changes={changes.data} status={s} to={`${ctx.web}/-/merge_requests/${m.iid}/diffs`}>
        {s && <MergeButton ctx={ctx} m={m} mr={mr.data} s={s} branch={branch} />}
      </CardBody>
    </Fold>
  );
}

const scoreOn = (m: Coming, s: S["MergeStatus"]) => readinessScore(readinessChecks(s, undefined, m.approvals));

/** What it says, once read. `children`: Merge, after what opens its changes. */
export function CardBody({ m, branch, about, changes, status: s, to, children }: { m: Coming; branch: string; about?: string; changes: Pick<S["Diff"], "summary" | "additions" | "deletions">; status?: S["MergeStatus"]; to: string; children?: ReactNode }) {
  const { t, i18n } = useTranslation("commits");
  const { summary, additions, deletions } = changes;
  const score = s && scoreOn(m, s);
  // a file that is no text has no lines to count
  const most = summary
    .map((f) => ({ path: f.new_path || f.old_path, add: f.additions ?? 0, del: f.deletions ?? 0 }))
    .sort((a, b) => b.add + b.del - a.add - a.del)
    .slice(0, FILES);
  const names = shortest(most.map((f) => f.path));
  const widest = Math.max(1, ...most.map((f) => f.add + f.del));
  const n = (v: number) => v.toLocaleString(i18n.language);
  return (
    <>
      {about && <p className="flow-about">{about}</p>}
      {most.length > 0 && (
        <div className="flow-files">
          {most.map(({ path, add, del }, i) => (
            <div key={path} className="flow-file" title={path}>
              <span className="flow-path">
                <span>{path.slice(0, -names[i].length)}</span>
                <span>{names[i]}</span>
              </span>
              <span className="flow-bar" aria-hidden="true">
                {add > 0 && <i className="add" style={{ flexGrow: add }} />}
                {del > 0 && <i className="del" style={{ flexGrow: del }} />}
                <i style={{ flexGrow: widest - add - del }} />
              </span>
              <span className="stat-add">+{n(add)}</span>
              <span className="stat-del">−{n(del)}</span>
            </div>
          ))}
          {summary.length > most.length && <Link to={to}>{t("card.more_files", { count: summary.length - most.length })}</Link>}
        </div>
      )}
      <dl className="flow-facts">
        {score && <Fact name={t("card.checks")}>{t("card.pass", { count: score.passed, total: score.total })}</Fact>}
        <Fact name={t("card.lines")}>
          <span className="stat-add">+{n(additions)}</span> <span className="stat-del">−{n(deletions)}</span>
        </Fact>
        <Fact name={t("card.commits")}>{n(m.commits.length)}</Fact>
        <Fact name={t("card.behind", { branch })}>{m.behind ? t("row.commits", { count: m.behind }) : t("card.up_to_date")}</Fact>
      </dl>
      <div className="flow-acts">
        <Link className="btn primary" to={to}>
          {t("card.changes")}
        </Link>
        {children}
      </div>
    </>
  );
}

const Fact = ({ name, children }: { name: string; children: ReactNode }) => (
  <div>
    <dt>{name}</dt>
    <dd>{children}</dd>
  </div>
);

/** The first words of a description: its first paragraph, as text. */
const opening = (html: string) => {
  for (const p of new DOMParser().parseFromString(html, "text/html").querySelectorAll("p")) {
    const said = p.textContent?.trim();
    if (said) return said;
  }
};

/** Merge, by the rules of the merge request's own page (the same method, the version that was read), and
 *  why it cannot. */
function MergeButton({ ctx, m, mr, s, branch }: { ctx: Ctx; m: Coming; mr: S["MrDetail"]; s: S["MergeStatus"]; branch: string }) {
  const { t } = useTranslation("commits");
  const qc = useQueryClient();
  const act = useMrAct(ctx, m.iid);
  const [busy, setBusy] = useState(false);
  if (s.train_position != null) return null;
  if (mr.auto_merge_user) return <span className="flow-why">{t("card.alone")}</span>;
  const pipeline = s.pipeline_status;
  const runs = !!pipeline && isActive(pipeline);
  const train = s.merge_trains_enabled;
  const can = train ? !trainBlockers(s).length && pipeline !== "failed" && pipeline !== "canceled" : s.can_merge && !runs;
  const rule = mergeRule(s);
  const { passed, total } = scoreOn(m, s);
  const [other] = s.blockers;
  const why = s.conflicts.length
    ? t("card.conflicts", { branch })
    : m.draft
      ? t("card.draft")
      : rule && isReady(s)
        ? rule
        : can
          ? mr.squash && m.commits.length > 1 && t("card.squash", { count: m.commits.length })
          : runs
            ? t("card.running")
            : passed < total
              ? t("card.left", { count: total - passed })
              : other;
  const send = async () => {
    setBusy(true);
    // the head of the version read here, not the branch's own: the server refuses if they differ
    const merge = { method: mr.squash ? "squash" : "merge", sha: mr.versions[0]?.head_sha ?? s.head_sha, remove_source_branch: mr.remove_source_branch };
    if (train) await act(() => api.post(`${pathOf(ctx, m.iid)}/merge_train`, { squash: mr.squash, rebase: false, remove_source_branch: mr.remove_source_branch }), t("card.queued", { iid: m.iid }));
    else await act(() => api.post(`${pathOf(ctx, m.iid)}/merge`, merge), t("card.done", { iid: m.iid, branch }));
    await qc.invalidateQueries({ queryKey: ["graph", ctx.p.id] });
    setBusy(false);
  };
  return (
    <>
      {s.user_can_merge && (
        <button type="button" className="btn" disabled={!can || busy} aria-busy={busy} onClick={() => void send()}>
          {train ? t("card.train") : t("card.merge")}
        </button>
      )}
      {why && (
        <span className="flow-why">
          <Ticked text={why[0].toUpperCase() + why.slice(1)} />
        </span>
      )}
    </>
  );
}
