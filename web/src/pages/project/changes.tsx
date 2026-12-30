/* What a deployment or a release brings, change by change: the cards that ask to start one, a deployment's and a
 * release's own row, and what asks before going back say it alike, in the server's order (`graph/changes`). */
import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { GitCommitHorizontal, GitMerge, Minus, RefreshCw } from "lucide-react";
import { api, compareLink, qs, refName, type S } from "../../api/client";
import { queryOptions, useQuery } from "../../api/query";
import type { DecideRow } from "../../components/decide";
import { Q } from "../../components/ui";
import type { Ctx } from "./Project";

type Change = S["GraphChange"];

/** What a deployment runs, by the name it keeps: its tag, else its commit (a branch goes on). */
export const runsAt = (d: Pick<S["Deployed"], "version" | "sha">) => d.version ?? d.sha;

/** A state of the code: what the server is asked for (a tag, a commit), and the name it keeps. */
export type At = { at: string; name: string };
export const deployedAt = (d: Pick<S["Deployed"], "version" | "sha">): At => ({ at: d.sha, name: runsAt(d) });
export const tagAt = (name: string): At => ({ at: name, name });

/** What changes where `ref` takes the place of `not`; nothing is asked while either is missing. */
export const changesQuery = (ctx: Ctx, ref?: string, not?: string) =>
  queryOptions({
    queryKey: ["graph", ctx.p.id, "changes", ref, not],
    queryFn: () => api.get<S["GraphChanges"]>(`${ctx.base}/graph/changes${qs({ ref, not })}`),
    enabled: !!ref && !!not && ref !== not,
    staleTime: 60_000,
  });
export const useChanges = (ctx: Ctx, ref?: string, not?: string) => useQuery(changesQuery(ctx, ref, not));

/** How many commits, then how many of them break something: one phrase everywhere; `since`: what they come after. */
export function useCommits() {
  const { t } = useTranslation();
  return (count: number, breaking: number, since?: string) => {
    if (!breaking) return since ? t("changes.since", { count, ref: since }) : t("changes.commits", { count });
    const said = t("changes.breaking_n", { count: breaking });
    return since ? t("changes.since_breaking", { count, ref: since, breaking: said }) : t("changes.commits_breaking", { count, breaking: said });
  };
}

/** What a change does, in the words of its title alone: neither its kind ("feat(web)!:") nor its number ("(#12)"). */
const plain = (title: string) => title.replace(/^[a-z]+(\([^)]*\))?!?:\s+/, "").replace(/\s*\([#!]\d+\)$/, "") || title;

/** The first of its changes, in a line: for a row that says them all once it is opened. */
export const FirstChanges = ({ of }: { of: Change[] }) => (
  <span className="first-changes">
    {of.map((c) => (
      <span key={c.commit}>{plain(c.title || c.commit.slice(0, 8))}</span>
    ))}
  </span>
);

/** Of a link in a window that asks something: it opens beside it, the question stays. */
const APART = { target: "_blank", rel: "noopener" };

const refOf = (c: Change) => (c.merge_request ? `!${c.merge_request}` : c.commit.slice(0, 8));

/** Its title, and whether what uses it must change. */
export function ChangeTitle({ web, c, apart }: { web: string; c: Change; apart?: boolean }) {
  const { t } = useTranslation();
  return (
    <span className="change-title">
      <Link to={c.merge_request ? `${web}/-/merge_requests/${c.merge_request}` : `${web}/-/commit/${c.commit}`} {...(apart && APART)}>
        {c.title || c.commit.slice(0, 8)}
      </Link>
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
function SeeCommits({ web, c, from, to, more, since, apart }: { web: string; c: S["GraphChanges"]; from: string; to: string; more: boolean; since?: string; apart?: boolean }) {
  const { t } = useTranslation();
  const words = more ? (since ? "changes.see_all_since" : "changes.see_all") : since ? "changes.see_since" : "changes.see";
  return (
    <Link to={c.commits ? compareLink(web, from, to) : compareLink(web, to, from)} {...(apart && APART)}>
      {t(words, { count: c.commits || c.behind, ref: since })}
    </Link>
  );
}

const numbers = (updates: number[]) => updates.slice(0, 4).map((iid) => `!${iid}`).join(" ");

/** What a deployment or a release changed, under its row: six of them, the dependency updates on a line, then the way to
 *  all of it. */
export function ChangeList({ ctx, from, to }: { ctx: Ctx; from: At; to: At }) {
  const q = useChanges(ctx, to.at, from.at);
  return <Q q={q}>{(c) => <ChangeLines web={ctx.web} c={c} from={from} to={to} most={6} since={c.commits ? refName(from.name) : undefined} />}</Q>;
}

/** The first `most` of these changes, a line each; `apart`: in a window that asks. */
export function ChangeLines({ web, c, from, to, most, since, apart }: { web: string; c: S["GraphChanges"]; from: At; to: At; most: number; since?: string; apart?: boolean }) {
  const { t } = useTranslation();
  const first = c.changes.slice(0, most);
  return (
    <ul className="change-list">
      {first.map((x) => (
        <li key={x.commit}>
          <span className="flow-num">{refOf(x)}</span>
          <ChangeTitle web={web} c={x} apart={apart} />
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
        <SeeCommits web={web} c={c} from={from.name} to={to.name} more={c.total > first.length + c.updates.length} since={since} apart={apart} />
      </li>
    </ul>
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
