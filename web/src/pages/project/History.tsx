import { Fragment, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, queryOptions, useAhead, useQuery } from "../../api/query";
import { ArrowLeftRight, ChevronDown, ChevronUp, FolderCode, GitCommitHorizontal } from "lucide-react";
import { api, byHundreds, encPath, qs, refName, type S } from "../../api/client";
import { ago, inLocale } from "../../words";
import { Avatar, Empty, GitPerson, ListHead, Q, ShaCopy, Pager, StateBadge } from "../../components/ui";
import { useListAddress } from "../../components/listAddress";
import { PagedDiff, firstOf } from "./Diff";
import { iso, PathCrumbs, RefPicker, useResolved } from "./Code";
import type { Ctx } from "./Project";
import { useCiLive } from "../../shell/live";
import { StatusIcon } from "./ci/Status";
import { SignatureBadge, useSignatures } from "./Signatures";
import { ReachOf, reachQuery } from "./reach";
import { ReplayButton } from "./Replay";
import { usePageTitle } from "../../shell/title";
import { chunk } from "../../lazy";
import { withWords } from "../../i18n";

/** Latest pipeline status per commit, for lists; `on` a branch, what its own say too. */
export const commitStatusesQuery = (ctx: Ctx, shas: string[], on?: string) =>
  queryOptions({
    queryKey: ["commit-statuses", ctx.p.id, shas.join(","), on],
    queryFn: async () => (await byHundreds(shas, (some) => api.get<S["CommitStatus"][]>(`/projects/${ctx.p.id}/commit_statuses${qs({ shas: some.join(","), ref: on })}`))).flat(),
    enabled: shas.length > 0 && ctx.p.can_read_code,
    staleTime: 10_000,
    // a mark at the end of a row: its page does not wait for it
    meta: { later: true },
  });

export function useCommitStatuses(ctx: Ctx, shas: string[]) {
  useCiLive(ctx.p.id);
  const q = useQuery(commitStatusesQuery(ctx, shas));
  return new Map((q.data ?? []).map((s) => [s.sha, s]));
}

export function CommitRow({ ctx, c, status, signature }: { ctx: Ctx; c: S["CommitInfo"]; status?: S["CommitStatus"]; signature?: S["Verification"] }) {
  const { t } = useTranslation("code");
  const to = `${ctx.web}/-/commit/${c.id}`;
  const pipeline = status && t(`pipeline_is.${status.status as "success"}`, { defaultValue: `Pipeline ${status.status}` }); // not words: a status the catalogs lack
  const coAuthored = c.committer.name !== c.author.name;
  return (
    <div className="item commit-row">
      <Avatar name={c.author.name} username={c.author.username} />
      <div className="grow" style={{ minWidth: 0 }}>
        <Link to={to} className="row-title">
          <span className="ellipsis">{c.subject}</span>
        </Link>
        <div className="row-meta">
          <span>
            <Trans
              t={t}
              i18nKey={coAuthored ? "commits.authored_committed" : "commits.committed"}
              values={{ when: ago(iso(c.committer.time)) }}
              components={{ strong: <strong />, who: <GitPerson p={c.author} />, by: <GitPerson p={c.committer} /> }}
            />
          </span>
        </div>
      </div>
      {/* beside the text; under it in a narrow list (`.commit-list`) */}
      <div className="commit-row-end">
        <SignatureBadge v={signature} />
        {status && (
          <Link to={`${ctx.web}/-/pipelines/${status.pipeline_iid}`} aria-label={pipeline} title={pipeline}>
            <StatusIcon status={status.status} size={18} />
          </Link>
        )}
        <ShaCopy sha={c.id} to={to} />
        <Link to={`${ctx.web}/-/tree/${c.id}`} className="icon-btn" title={t("commits.browse")} aria-label={t("commits.browse")}>
          <FolderCode size={16} />
        </Link>
      </div>
    </div>
  );
}

const day = (secs: number) => inLocale(new Date(secs * 1000), { weekday: "short", year: "numeric", month: "short", day: "numeric" });

/** Commits grouped by the day they were committed. */
export function CommitList({ ctx, list }: { ctx: Ctx; list: S["CommitInfo"][] }) {
  const { t, i18n } = useTranslation("code");
  const statuses = useCommitStatuses(ctx, list.map((c) => c.id));
  const signatures = useSignatures(ctx, list.map((c) => c.id));
  const groups = useMemo(() => {
    const out: { day: string; commits: S["CommitInfo"][] }[] = [];
    for (const c of list) {
      const d = day(c.committer.time);
      if (out.length && out[out.length - 1].day === d) out[out.length - 1].commits.push(c);
      else out.push({ day: d, commits: [c] });
    }
    return out;
    // the days are in words: again as the language changes
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [list, i18n.language]);
  return (
    <div className="commit-days">
      {groups.map((g) => (
        <section key={g.day} className="commit-day">
          <h2 className="commit-day-head">
            <GitCommitHorizontal size={15} /> {t("commits.on_day", { day: g.day })}
          </h2>
          <div className="list rows commit-list">
            {g.commits.map((c) => (
              <CommitRow key={c.id} ctx={ctx} c={c} status={statuses.get(c.id)} signature={signatures[c.id]} />
            ))}
          </div>
        </section>
      ))}
    </div>
  );
}

/** A branch's page: its commits a row each merge request, and the tree of what is coming into it. */
export const branchCommits = chunk(withWords(["ci", "code", "commits", "mergeRequests"], () => import("./commits/BranchCommits")));
const BranchCommits = branchCommits.page((m) => m.BranchCommits);

/** Where the commits are: a branch's (or a tag's, or from a commit down), or those of a file or a folder. */
export const Commits = ({ ctx, refAndPath }: { ctx: Ctx; refAndPath: string }) =>
  // no path in it: the name alone says it all
  !refAndPath.includes("/") || refAndPath === ctx.p.default_branch ? (
    <BranchCommits key={refAndPath} ctx={ctx} gitRef={refAndPath} />
  ) : (
    <Resolved key={refAndPath} ctx={ctx} refAndPath={refAndPath} />
  );

function Resolved({ ctx, refAndPath }: { ctx: Ctx; refAndPath: string }) {
  const r = useResolved(ctx, refAndPath);
  return <Q q={r}>{(res) => (res.path ? <PathCommits ctx={ctx} refAndPath={refAndPath} /> : <BranchCommits ctx={ctx} gitRef={res.ref} />)}</Q>;
}

const PER_PAGE = 40;

function PathCommits({ ctx, refAndPath }: { ctx: Ctx; refAndPath: string }) {
  const { t } = useTranslation(["code", "common"]);
  const r = useResolved(ctx, refAndPath);
  const { page, setPage } = useListAddress();
  const q = useQuery({
    queryKey: ["commits", ctx.p.id, r.data?.commit, r.data?.path, page],
    queryFn: () => api.get<S["CommitInfo"][]>(`${ctx.base}/commits${qs({ ref: r.data!.commit, path: r.data!.path, page, per_page: PER_PAGE })}`),
    enabled: !!r.data,
    placeholderData: keepPreviousData,
  });
  return (
    <Q q={r}>
      {(res) => (
        <div className="stack list-page">
          <ListHead title={t("commits.title")} />
          <div className="repo-toolbar">
            <RefPicker ctx={ctx} current={res.ref} path={res.path} kind="commits" />
            <PathCrumbs ctx={ctx} gitRef={res.ref} path={res.path} />
            <div className="spacer" />
            <CompareButton ctx={ctx} gitRef={res.ref} />
          </div>
          <Q q={q}>{(list) => (list.length === 0 ? <Empty>{t("commits.none")}</Empty> : <CommitList ctx={ctx} list={list} />)}</Q>
          <Pager q={q} page={page} count={q.data?.length} perPage={PER_PAGE} onPage={setPage} labels={[t("common:pager.newer"), t("common:pager.older")]} />
        </div>
      )}
    </Q>
  );
}

/** To the Compare page: what the ref read has that the default branch has not; from the default
 *  branch, the page to pick the other side. */
export function CompareButton({ ctx, gitRef }: { ctx: Ctx; gitRef: string }) {
  const { t } = useTranslation("code");
  const base = ctx.p.default_branch;
  const other = !!base && gitRef !== base;
  return (
    <Link
      className="btn"
      to={other ? `${ctx.web}/-/compare/${encPath(`${base}...${gitRef}`)}` : `${ctx.web}/-/compare`}
      title={other ? t("commits.compare_with", { ref: refName(gitRef), base }) : t("commits.compare_two")}
    >
      <ArrowLeftRight size={14} aria-hidden /> <span className="repo-wide-only">{t("compare.title")}</span>
    </Link>
  );
}

/** A commit message body: the first lines, the rest on demand. */
/** A commit message's text, its merge requests (`!8`) and issues (`#3`) as links. */
function Refs({ text, web }: { text: string; web: string }) {
  return (
    <>
      {text.split(/((?<![\w&/])[!#]\d+\b)/g).map((part, i) => {
        const m = part.match(/^([!#])(\d+)$/);
        return m ? (
          <Link key={i} to={`${web}/-/${m[1] === "!" ? "merge_requests" : "issues"}/${m[2]}`}>
            {part}
          </Link>
        ) : (
          <Fragment key={i}>{part}</Fragment>
        );
      })}
    </>
  );
}

function CommitBody({ body, web }: { body: string; web: string }) {
  const { t } = useTranslation("code");
  const lines = body.replace(/\s+$/, "").split("\n");
  const long = lines.length > 8;
  const [open, setOpen] = useState(false);
  return (
    <div className="commit-body">
      <pre>
        <Refs text={long && !open ? lines.slice(0, 6).join("\n") : lines.join("\n")} web={web} />
      </pre>
      {long && (
        <button className="link-btn small" onClick={() => setOpen(!open)}>
          {open ? (
            <>
              <ChevronUp size={14} /> {t("commit.less")}
            </>
          ) : (
            <>
              <ChevronDown size={14} /> {t("commit.more_lines", { count: lines.length - 6 })}
            </>
          )}
        </button>
      )}
    </div>
  );
}

export function Commit({ ctx, sha }: { ctx: Ctx; sha: string }) {
  const { t } = useTranslation("code");
  const c = useQuery({ queryKey: ["commit", ctx.p.id, sha], queryFn: () => api.get<S["CommitInfo"]>(`${ctx.base}/commits/${sha}`) });
  usePageTitle(c.data && t("commit.page_title", { subject: c.data.subject, sha: c.data.id.slice(0, 8) }));
  // most links name it whole: what is said of it, and what it changes, asked with it
  const id = c.data?.id ?? (/^([0-9a-f]{40}|[0-9a-f]{64})$/.test(sha) ? sha : undefined);
  const statuses = useCommitStatuses(ctx, id ? [id] : []);
  const signatures = useSignatures(ctx, id ? [id] : []);
  const diff = (offset: number) => `${ctx.base}/commits/${id}/diff${qs({ offset })}`;
  useAhead(!!id && firstOf(diff), !!id && reachQuery(ctx, { commit: id }));
  return (
    <Q q={c}>
      {(commit) => {
        const status = statuses.get(commit.id);
        const other = commit.committer.name !== commit.author.name;
        return (
          <div className="stack">
            <header className="mr-head commit-head">
              <div className="mr-status">
                <StateBadge tone="neutral" icon={GitCommitHorizontal} className="mr-state">
                  {t("ref.commit")}
                </StateBadge>
                <span>{commit.id.slice(0, 8)}</span>
                <span>
                  <Trans t={t} i18nKey="commit.authored" values={{ when: ago(iso(commit.author.time)) }} components={{ who: <GitPerson p={commit.author} /> }} />
                </span>
                {other && (
                  <span>
                    <Trans t={t} i18nKey="commit.committed" values={{ when: ago(iso(commit.committer.time)) }} components={{ who: <GitPerson p={commit.committer} /> }} />
                  </span>
                )}
              </div>
              <h1 className="mr-title">
                <Refs text={commit.subject} web={ctx.web} />
              </h1>
              {commit.body && <CommitBody body={commit.body} web={ctx.web} />}
              <div className="commit-facts">
                <Avatar name={commit.author.name} username={commit.author.username} />
                <ShaCopy sha={commit.id} />
                <SignatureBadge v={signatures[commit.id]} />
                {commit.parents.length > 0 && (
                  <span className="commit-parents">
                    {t("commit.parents", { count: commit.parents.length })}
                    {commit.parents.map((p) => (
                      <Link key={p} to={`${ctx.web}/-/commit/${p}`} className="sha">
                        {p.slice(0, 8)}
                      </Link>
                    ))}
                  </span>
                )}
                {status?.pipelines.map((p) => (
                  <Link key={p.iid} to={`${ctx.web}/-/pipelines/${p.iid}`} className="commit-pipeline" title={t("commit.pipeline", { iid: p.iid })}>
                    <StatusIcon status={p.status} size={16} /> {status.pipelines.length > 1 ? p.workflow : t("commit.pipeline", { iid: p.iid })}
                  </Link>
                ))}
                <ReachOf ctx={ctx} of={{ commit: commit.id }} />
                <span className="grow" />
                <div className="detail-actions" style={{ marginTop: 0 }}>
                  {ctx.p.can_write_repository && commit.parents.length > 0 && (
                    <>
                      <ReplayButton ctx={ctx} how="revert" path={`${ctx.base}/commits/${commit.id}`} branch={ctx.p.default_branch ?? undefined} />
                      <ReplayButton ctx={ctx} how="cherry_pick" path={`${ctx.base}/commits/${commit.id}`} />
                    </>
                  )}
                  <Link to={`${ctx.web}/-/tree/${commit.id}`} className="btn">
                    <FolderCode size={15} /> {t("commit.browse")}
                  </Link>
                </div>
              </div>
            </header>
            <PagedDiff
              url={diff}
              web={ctx.web}
              empty={t(commit.parents.length > 1 ? "commit.empty_merge" : "commit.empty")}
            />
          </div>
        );
      }}
    </Q>
  );
}
