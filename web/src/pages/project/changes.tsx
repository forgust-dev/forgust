/* What a deployment or a release brings, change by change: the cards that ask to start one and a deployment's
 * own row say it alike, in the server's order (`graph/changes`). */
import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { GitCommitHorizontal, GitMerge, Minus, RefreshCw } from "lucide-react";
import { api, compareLink, qs, type S } from "../../api/client";
import { useQuery } from "../../api/query";
import type { DecideRow } from "../../components/decide";
import { Q } from "../../components/ui";
import type { Ctx } from "./Project";

type Change = S["GraphChange"];

/** What a deployment runs, by the name it keeps: its tag, else its commit (a branch goes on). */
export const runsAt = (d: S["Deployment"]) => (d.tag ? d.ref : d.sha);

/** What changes where `ref` takes the place of `not`; nothing is asked while either is missing. */
export const useChanges = (ctx: Ctx, ref?: string, not?: string) =>
  useQuery({
    queryKey: ["graph", ctx.p.id, "changes", ref, not],
    queryFn: () => api.get<S["GraphChanges"]>(`${ctx.base}/graph/changes${qs({ ref, not })}`),
    enabled: !!ref && !!not && ref !== not,
    staleTime: 60_000,
  });

const refOf = (c: Change) => (c.merge_request ? `!${c.merge_request}` : c.commit.slice(0, 8));

/** Its title, and whether what uses it must change. */
function ChangeTitle({ web, c }: { web: string; c: Change }) {
  const { t } = useTranslation();
  return (
    <span className="change-title">
      <Link to={c.merge_request ? `${web}/-/merge_requests/${c.merge_request}` : `${web}/-/commit/${c.commit}`}>{c.title || c.commit.slice(0, 8)}</Link>
      {c.breaking && (
        <span className="pill" title={t("changes.breaking_tip")}>
          {t("changes.breaking")}
        </span>
      )}
    </span>
  );
}

/** To all of its commits, saying so where some of its changes are not told here (`more`): those that come with `to` in
 *  the place of `from`, or, when it goes back, those that go. `since`: what they come after, where nothing else says it. */
function SeeCommits({ web, c, from, to, more, since }: { web: string; c: S["GraphChanges"]; from: string; to: string; more: boolean; since?: string }) {
  const { t } = useTranslation();
  const words = more ? (since ? "changes.see_all_since" : "changes.see_all") : since ? "changes.see_since" : "changes.see";
  return <Link to={c.commits ? compareLink(web, from, to) : compareLink(web, to, from)}>{t(words, { count: c.commits || c.behind, ref: since })}</Link>;
}

const numbers = (updates: number[]) => updates.slice(0, 4).map((iid) => `!${iid}`).join(" ");

/** What a deployment changed, under its row: six of them, the dependency updates on a line, then the way to all of it. */
export function ChangeList({ ctx, from, to }: { ctx: Ctx; from: S["Deployment"]; to: S["Deployment"] }) {
  const { t } = useTranslation();
  const { web } = ctx;
  const q = useChanges(ctx, to.sha, from.sha);
  return (
    <Q q={q}>
      {(c) => {
        const first = c.changes.slice(0, 6);
        return (
          <ul className="change-list">
            {first.map((x) => (
              <li key={x.commit}>
                <span className="flow-num">{refOf(x)}</span>
                <ChangeTitle web={web} c={x} />
              </li>
            ))}
            {c.updates.length > 0 && (
              <li>
                <span>
                  {t("changes.updates", { count: c.updates.length })} <span className="flow-num">{numbers(c.updates)}</span>
                </span>
              </li>
            )}
            <li>
              <SeeCommits web={web} c={c} from={runsAt(from)} to={runsAt(to)} more={c.total > first.length + c.updates.length} since={c.commits ? (from.tag ? from.ref : from.sha.slice(0, 8)) : undefined} />
            </li>
          </ul>
        );
      }}
    </Q>
  );
}

/** The same in a card: four rows, the dependency updates together on the last one, and the way to all of it. Where it
 *  goes back, a minus says that they go. */
export function useChangeRows(web: string) {
  const { t } = useTranslation();
  return (c: S["GraphChanges"], from: string, to: string): { rows: DecideRow[]; foot: ReactNode } => {
    const first = c.changes.slice(0, c.updates.length ? 3 : 4);
    const rows: DecideRow[] = first.map((x) => {
      const Icon = !c.commits ? Minus : x.merge_request ? GitMerge : GitCommitHorizontal;
      return { key: x.commit, icon: <Icon size={15} className="row-ic" />, text: <ChangeTitle web={web} c={x} />, aside: refOf(x) };
    });
    if (c.updates.length) {
      const Icon = c.commits ? RefreshCw : Minus;
      rows.push({ key: "updates", icon: <Icon size={15} className="row-ic" />, text: t("changes.updates", { count: c.updates.length }), aside: numbers(c.updates) });
    }
    return { rows, foot: <SeeCommits web={web} c={c} from={from} to={to} more={c.total > first.length + c.updates.length} /> };
  };
}
