import { useEffect, useMemo, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { ArrowLeftRight, GitMerge } from "lucide-react";
import { api, ApiError, compareLink, qs, refLink, refName, type S } from "../../../api/client";
import { keepPreviousData, useQuery } from "../../../api/query";
import { mrLook, StateMark } from "../../../components/states";
import { Empty, ListHead, Q, readError, Spinner, Tabs, useNamed } from "../../../components/ui";
import { unlessLeft } from "../../../shell/arrive";
import { useCiLive, useMapLive } from "../../../shell/live";
import { usePageTitle } from "../../../shell/title";
import { useLastVisit } from "../../../shell/visits";
import { RefField, useBranches, useTags } from "../Code";
import { PagedDiff } from "../Diff";
import type { Ctx } from "../Project";
import { useMinute } from "../ci/Status";
import { Flow, Older, OtherWay } from "./Flow";
import { inHundreds, useBlocks, useCompared, useGraphLive, useLine, useSignaturesOf, useStatuses, useUnfolding, visitsOf } from "./queries";
import { lineOf } from "./rows";

/** `/-/compare/<from>...<to>`: what `to` has that `from` has not, its commits then its code (`?view=changes`).
 *  A way of reading the commits, not a place apart: what one was reading stays where it was, what it is
 *  compared with comes after it, and the way back is where Compare was. */
export function Compare({ ctx, spec }: { ctx: Ctx; spec: string }) {
  const { t } = useTranslation("code");
  const nav = useNavigate();
  const [params] = useSearchParams();
  const main = ctx.p.default_branch ?? "";
  const changes = params.get("view") === "changes";
  // the address says what is compared, and it alone
  const [asked, to] = spec.includes("...") ? spec.split("...") : [params.get("from") ?? (params.has("to") ? main : ""), params.get("to") ?? main];
  // nothing yet: the default branch and the last release it has, which the address then says
  const bare = !asked && !!main && to === main;
  const last = useLine(ctx, main, "", "", useLastVisit(visitsOf(ctx.p.id), main)?.head, bare);
  const from = asked || (bare && last.data?.pages[0].ahead?.release?.tag) || "";
  const linkTo = (from: string, to: string, code = changes) => compareLink(ctx.web, from, to) + qs({ view: code ? "changes" : undefined });
  const found = !asked && from ? linkTo(from, to) : "";
  useEffect(() => {
    if (found) unlessLeft(() => nav(found, { replace: true }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [found]);

  const ready = !!from && !!to && from !== to;
  const title = t("compare.title");
  usePageTitle(ready ? t("compare.page_title", { from: refName(from), to: refName(to) }) : title);
  // the menu says Commits, and the breadcrumbs the rest: its title is then left to assistive tech
  const named = useNamed(t("commits.title"));
  const line = useCompared(ctx, from, to, ready);
  const against = line.data?.pages[0].against;
  const compare = (from: string, to: string) => nav(linkTo(from, to));
  const back = (
    <Link className="btn" to={refLink(ctx.web, "commits", to || main || "main")}>
      {t("compare.back")}
    </Link>
  );
  return (
    <div className="stack list-page">
      {named ? <h1 className="visually-hidden">{title}</h1> : <ListHead title={title}>{back}</ListHead>}
      <div className="repo-toolbar">
        <Trans
          t={t}
          i18nKey="compare.two"
          components={{
            a: <span className="compare-side" />,
            to: <RefField ctx={ctx} value={to} label={t("ref.label")} placeholder={t("compare.choose")} onChange={(ref) => compare(from, ref)} />,
            b: (
              <SideAnd
                swap={
                  <button type="button" className="icon-btn" title={t("compare.swap")} aria-label={t("compare.swap")} onClick={() => compare(to, from)}>
                    <ArrowLeftRight size={16} />
                  </button>
                }
              />
            ),
            from: <RefField ctx={ctx} value={from} label={t("compare.with")} placeholder={t("compare.choose")} onChange={(ref) => compare(ref, to)} />,
          }}
        />
        <div className="spacer" />
        {/* the two together, under the refs where they don't fit beside them */}
        <span className="compare-side">
          {against && <MergeRequestLink ctx={ctx} from={from} to={to} branch={line.data!.pages[0].branch} against={against} />}
          {named && back}
        </span>
      </div>
      {ready ? (
        <Compared key={`${from}...${to}`} ctx={ctx} from={from} to={to} line={line} changes={changes} linkTo={linkTo} />
      ) : bare && last.isLoading ? (
        <Spinner page />
      ) : (
        (to || from) && <Empty>{t("compare.choose_what", { ref: refName(to || from) })}</Empty>
      )}
    </div>
  );
}

/** What it is compared with, and the button that swaps the two: together, on a line of their own on a phone. */
const SideAnd = ({ swap, children }: { swap: ReactNode; children?: ReactNode }) => (
  <span className="compare-side">
    {children}
    {swap}
  </span>
);

/** The merge request that takes the one into the other: the open one, else the page that opens it. */
function MergeRequestLink({ ctx, from, to, branch, against }: { ctx: Ctx; from: string; to: string; branch: boolean; against: S["GraphAgainst"] }) {
  const { t } = useTranslation("code");
  const iid = against.merge_request;
  // it goes from a branch into a branch: neither from a tag nor into one
  if (!iid && !(branch && against.branch && against.commits && ctx.p.can_push)) return null;
  return (
    <Link className="btn" to={`${ctx.web}/-/merge_requests/${iid ?? `new${qs({ source: to, target: from })}`}`}>
      {iid ? <StateMark look={mrLook("opened")} size={15} /> : <GitMerge size={15} />} {iid ? t("compare.its_mr", { iid }) : t("compare.open_mr")}
    </Link>
  );
}

type Sides = { ctx: Ctx; from: string; to: string; changes: boolean; linkTo: (from: string, to: string, code?: boolean) => string };

function Compared({ line, ...sides }: Sides & { line: ReturnType<typeof useCompared> }) {
  const { ctx, from, to, changes, linkTo } = sides;
  const { t, i18n } = useTranslation("code");
  const read = useMemo(() => line.data && lineOf(line.data.pages), [line.data]);
  useGraphLive(ctx.p.id);
  // the code of the two commits the list is about, wherever the two are by now
  const between = { from: read?.against?.commit, to: read?.head };
  const codeAt = (offset: number) => `${ctx.base}/compare${qs({ ...between, offset })}`;
  // how many files, for the tab: the page shows without it when it is late
  const files = useQuery({
    queryKey: ["compare", ctx.p.id, between.from, between.to],
    queryFn: async () => (await api.get<S["CompareResponse"]>(`${ctx.base}/compare${qs({ ...between, limit: 1 })}`)).diff.total_files,
    enabled: !!read?.against?.commits,
    placeholderData: keepPreviousData,
  }).data;

  // one that is not there: which of the two, as far as the lists tell
  const branches = useBranches(ctx, { later: true });
  const tags = useTags(ctx, { later: true });
  const error = readError(line);
  const gone = error instanceof ApiError && error.status === 404;
  if (gone && !(branches.data && tags.data)) return <Spinner page />;
  const unknown = gone ? [to, from].filter((ref) => ![...branches.data!, ...tags.data!].some((x) => x.name === ref)) : [];
  if (unknown.length > 0) return <Empty>{t("compare.unknown", { ref: new Intl.ListFormat(i18n.language, { type: "disjunction" }).format(unknown.map(refName)) })}</Empty>;
  return (
    <Q q={{ ...line, data: read }}>
      {(read) => {
        const { commits, behind, base } = read.against!;
        if (!commits) return <Nothing {...sides} behind={behind} />;
        return (
          <div>
            <Tabs
              label={t("compare.title")}
              items={[
                { to: linkTo(from, to, false), on: !changes, label: <Counted name={t("commits.title")} count={commits} /> },
                { to: linkTo(from, to, true), on: changes, label: <Counted name={t("compare.changes")} count={files} /> },
              ]}
            />
            {changes ? (
              <>
                {behind > 0 && (
                  <p className="row-meta compare-says">
                    <span>{t(base ? "compare.only" : "compare.all", { to: refName(to), from: refName(from) })}</span>
                    <span>
                      <OtherWay to={linkTo(to, from)} name={refName(from)} count={behind} />
                    </span>
                  </p>
                )}
                <PagedDiff web={ctx.web} url={codeAt} pick={(v) => (v as S["CompareResponse"]).diff} />
              </>
            ) : (
              <Its {...sides} line={line} read={read} />
            )}
          </div>
        );
      }}
    </Q>
  );
}

const Counted = ({ name, count }: { name: string; count?: number }) => {
  const { i18n } = useTranslation();
  return (
    <>
      {name} {count !== undefined && <span className="tab-count">{count.toLocaleString(i18n.language)}</span>}
    </>
  );
};

/** Nothing in it the other lacks: the other way round, there may be. */
function Nothing({ from, to, linkTo, behind }: Sides & { behind: number }) {
  const { t } = useTranslation("code");
  return (
    <div className="empty compare-nothing">
      <p>
        <Trans t={t} i18nKey={behind ? "compare.nothing" : "compare.same"} values={{ to: refName(to), from: refName(from) }} components={{ code: <code /> }} />
      </p>
      {behind > 0 && (
        <Link className="btn" to={linkTo(to, from)}>
          {t("compare.see_other", { count: behind, ref: refName(to) })}
        </Link>
      )}
    </div>
  );
}

/** Its commits, from where it is down to the one it is compared with. */
function Its({ ctx, from, to, linkTo, line, read }: Sides & { line: ReturnType<typeof useCompared>; read: ReturnType<typeof lineOf> }) {
  const pages = useMemo(() => line.data?.pages.flatMap((p) => inHundreds(p.commits.map((c) => c.id))) ?? [], [line.data]);
  useCiLive(ctx.p.id);
  useMapLive(ctx.p.id);
  const statuses = useStatuses(ctx, pages, read.branch ? to : undefined);
  const signatures = useSignaturesOf(ctx, pages);
  const blocks = useBlocks(ctx, pages);
  const unfolding = useUnfolding(ctx, read);
  const now = useMinute();
  return (
    <Flow
      web={ctx.web}
      branch={to}
      tree={false}
      now={now}
      line={read}
      statuses={statuses}
      signatures={signatures}
      blocks={blocks.of}
      byName={blocks.byName}
      {...unfolding}
      compared={{ name: from, swap: linkTo(to, from) }}
      older={line.hasNextPage && <Older q={line} />}
    />
  );
}
