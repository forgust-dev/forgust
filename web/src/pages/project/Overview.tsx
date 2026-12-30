import { useMemo, useState, type ReactNode } from "react";
import { useQueries, useQuery, useQueryClient } from "../../api/query";
import { Link, useLocation } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import {
  Archive,
  ArrowRight,
  BadgeAlert,
  BadgeCheck,
  Bot,
  Boxes,
  CalendarDays,
  ChevronDown,
  ChevronUp,
  Code2,
  GitCommitHorizontal,
  Folder,
  Globe,
  Handshake,
  HardDrive,
  History as HistoryIcon,
  Plus,
  Milestone as MilestoneIcon,
  RefreshCw,
  Scale,
  ShieldCheck,
  Star,
  Tag,
  UserCheck,
  Users as UsersIcon,
} from "lucide-react";
import { FileIcon } from "../../components/FileIcon";
import { api, botName, encPath, filesLink, nameOf, qs, refLink, refName, type S } from "../../api/client";
import { AS_TYPED, Avatar, awaiting, Badge, CopyCommand, CopyIcon, ErrorBox, Field, Spinner, StateBadge, Tile, useCopy, levelMark } from "../../components/ui";
import { Segmented, Select } from "../../components/controls";
import { KindIcon, partOf, registryLink, takeCommand } from "../../components/registry";
import { VisibilityBadge } from "../../components/visibility";
import { FormActions, FormDialog } from "../../components/FormDialog";
import { ago, inLocale, listed, moment, size } from "../../words";
import { chunk, useChunk } from "../../lazy";
import { useProjectEvents } from "../../shell/live";
import { NotificationBell } from "../../components/Notifications";
import { TONE_ICON } from "../../components/states";
import { useSession } from "../../session";
import { usePref } from "../../shell/theme";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { attentionQuery, keys } from "../../prefetch";
import { StatusIcon, statusWord } from "./ci/Status";
import { Ask, brokenNow, whatFailed, whyFailed, type Broken } from "./broken";
import { blockTitle, blockTo } from "./blocks";
import { CloneMenu, ReadmeCard, useRootEntries, useRootReadme } from "./Code";
import { daysUntil } from "../../dates";
import { canClose, nextMilestone, progressOf, useMilestones } from "./Milestones";
import { RecentBranchBanner } from "./MrStack";
import { PartRows, mainParts, partsToShow, useBlocksNow, type BlocksNow } from "./parts";
import { DecisionCard, DecisionRow, latestOf, useDeployDecision, useOpenFindings, useTriageDecision, useUnreleasedDecision, type Decision } from "./decisions";
import { versionOf } from "./deploy";
import { seesFindings } from "../../shell/navItems";
import type { Ctx } from "./Project";

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "overview");

/** `github.com/owner/repo` from a repository's address. */
const hostPath = (u: string) => {
  try {
    const x = new URL(u);
    return `${x.host}${x.pathname.replace(/\.git$/, "")}`;
  } catch {
    return u;
  }
};

/** An address to open in the browser: a web one only (as Environments links them). */
const siteOf = (u?: string | null) => (u && /^https?:\/\//i.test(u) ? u : null);

/** `shop.example.com` from `https://shop.example.com/`: the host and the path, as read. */
const siteName = (u: string) => {
  try {
    const x = new URL(u);
    return `${x.host}${x.pathname}`.replace(/\/$/, "");
  } catch {
    return u;
  }
};

/** Activity's chart: the chart library is no part of the main bundle, so it loads with the
 *  Overview, which waits for it as for its data. */
const chartCode = chunk(() => import("../../components/charts"));
type Charts = Awaited<ReturnType<typeof chartCode.preload>>;

/** Whether the project's code is there to read: the full Overview, the header's Clone. */
const withCode = (p: S["ProjectDetail"]) => p.can_read_code && !p.empty_repo;

/** The Overview's head: the project's name and what it is, its star and Clone. */
export function ProjectHeader({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("overview");
  const { p } = ctx;
  const { user } = useSession();
  return (
    <div className="page-head repo-head">
      <div className="row wrap" style={{ gap: 12 }}>
        <Tile name={p.name} src={p.avatar_url} big />
        <h1 style={{ margin: 0 }}>{p.name}</h1>
        <VisibilityBadge v={p.visibility} />
        {/* // not words: a format's name */}
        {p.ref_format === "reftable" && <span className="pill">reftable</span>}
        {/* // not words: a format's name */}
        {p.object_format === "sha256" && <span className="pill" title={t("head.sha256")}>SHA-256</span>}
        {p.pull_mirror && (
          <span className="pill" title={t("head.mirror_hint", { url: p.pull_mirror })}>
            <RefreshCw size={13} /> {t("head.mirror", { host: hostPath(p.pull_mirror) })}
          </span>
        )}
        {p.archived && (
          <StateBadge tone="neutral" icon={Archive} title={p.archived_at ? t("head.archived_on", { when: moment(p.archived_at) }) : undefined}>
            {t("head.archived")}
          </StateBadge>
        )}
        <span className="grow" />
        {p.access_level !== "none" && <Badge>{levelMark(p.access_level)}</Badge>}
        {user && <NotificationBell projectId={p.id} name={p.name} />}
        <StarButton p={p} />
        {withCode(p) && <CloneMenu ctx={ctx} gitRef={p.default_branch ?? "main"} small />}
      </div>
      {p.description && <p className="repo-desc">{p.description}</p>}
    </div>
  );
}

/**
 * A person's star: the project comes first in their switcher and on their Projects page; the
 * count says how many people starred it (none yet: the word alone). Signed out, it leads to
 * signing in, and back.
 */
function StarButton({ p }: { p: S["ProjectDetail"] }) {
  const { t, i18n } = useTranslation("overview");
  const { user } = useSession();
  const { pathname } = useLocation();
  const qc = useQueryClient();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const count = p.star_count > 0 ? <span className="star-count">{p.star_count.toLocaleString(i18n.language)}</span> : null;
  if (!user) {
    return (
      <Link className="btn small star-btn" to={`/login?next=${encodeURIComponent(pathname)}`} title={t("star.sign_in")}>
        <Star size={14} aria-hidden /> {t("star.star")} {count}
      </Link>
    );
  }
  const toggle = async () => {
    setBusy(true);
    try {
      const r = p.starred ? await api.del<S["StarDto"]>(`/projects/${p.id}/star`) : await api.put<S["StarDto"]>(`/projects/${p.id}/star`, {});
      qc.setQueryData(keys.project(p.id), (old: S["ProjectDetail"] | undefined) => old && { ...old, starred: r.starred, star_count: r.star_count });
      qc.invalidateQueries({ queryKey: ["starred"] });
      // the lists' counters too
      qc.invalidateQueries({ queryKey: ["my-projects"] });
    } catch (e) {
      toast.error(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <button
      type="button"
      className={`btn small star-btn${p.starred ? " on" : ""}`}
      aria-pressed={p.starred}
      aria-busy={busy || undefined}
      disabled={busy}
      onClick={toggle}
      title={t(p.starred ? "star.on_hint" : "star.add_hint")}
    >
      <Star size={14} aria-hidden /> {t(p.starred ? "star.starred" : "star.star")} {count}
    </button>
  );
}

/**
 * The project's own address, for everyone who may see it. With code: what it is (its README)
 * and, beside it, where it is (its default branch's pipeline, its latest release, its next
 * milestone) and what it holds (About, the languages). Without (a Guest, an empty repository):
 * `instead`, why, beside its latest release and next milestone; nothing of the code is asked.
 */
export function Overview({ ctx, instead }: { ctx: Ctx; instead: ReactNode }) {
  return withCode(ctx.p) ? <CodeOverview ctx={ctx} /> : <CodelessOverview ctx={ctx} instead={instead} />;
}

/** The Status card's milestone: the one due next, or one without a date when none has one. */
const shownMilestone = (list: S["Milestone"][] = []) => nextMilestone(list) ?? list[0];

function CodelessOverview({ ctx, instead }: { ctx: Ctx; instead: ReactNode }) {
  const milestones = useMilestones(ctx.p.id, "active");
  // a release reads without the code (a Guest's too)
  const releases = useReleases(ctx.p.id);
  if (awaiting(milestones) || awaiting(releases)) return <Spinner page />;
  return (
    <div className="repo-layout overview">
      <div className="repo-main stack">{instead}</div>
      <div className="overview-side">
        <WhereItIs ctx={ctx} release={latestOf(releases.data)} milestone={shownMilestone(milestones.data)} />
      </div>
    </div>
  );
}

/** Asked together and waited for: nothing moves once it shows. On a phone, where it is comes
 *  first, then the README, then the rest. */
function CodeOverview({ ctx }: { ctx: Ctx }) {
  const { p } = ctx;
  const ref = p.default_branch ?? "main";
  const branch = useBranchState(p.id);
  const entries = useRootEntries(p.id, ref);
  const readme = useRootReadme(p.id, ref);
  const releases = useReleases(p.id);
  // the project says whether its registry holds something: not asked for otherwise
  const image = useQuery({
    queryKey: ["registry", p.id, "newest"],
    queryFn: () => api.get<S["NewestPush"] | null>(`/projects/${p.id}/registry/newest`),
    enabled: p.registry_parts.length > 0,
  });
  const milestones = useMilestones(p.id, "active");
  const environments = useEnvironments(p.id);
  const production = useProduction(p.id, environments.data);
  const pages = usePages(p.id);
  const pictures = useFirstPictures(readme.data?.html);
  const latest = latestOf(releases.data);
  const forYou = useForYou(ctx, latest);
  const contributors = useContributors(ctx);
  const install = useInstall(ctx);
  // the parts of the Smart View broken now: none while it is off
  const broken = useQuery(brokenNow(p.id));
  // its main parts, beside the root's files in the code's card when there are two or more (the
  // choice kept in this browser), and what goes on in them now: asked with them (a request or
  // two), so that choosing them shows them at once
  const parts = useQuery({ ...mainParts(p.id), enabled: p.can_read_code });
  const made = partsToShow(parts.data?.parts) ? parts.data?.parts : undefined;
  const [codeShows, showCode] = usePref<CodeShows>("overview.code", "files");
  const onParts = !!made && codeShows === "parts";
  const going = useBlocksNow(ctx, !!made);
  // the page waits for that on arrival, when the parts show; chosen later, the card does alone
  const [shown, setShown] = useState<number>();
  const me = useSession().user?.username;
  const charts = useChunk(chartCode);
  // Activity draws a chart once the commits are counted (now or later), unless there are none
  const charted = !!contributors.data && !(contributors.data.counted && contributors.data.commits === 0);
  // asked now and not waited for (slow on a big repository): its rows keep their place
  const stats = useRepoStats(p.id, ref);
  if (
    [branch, entries.resolved, entries.root, readme, releases, image, milestones, environments, pages, contributors, install, broken, parts].some(awaiting) ||
    (onParts && going.waiting && shown !== p.id) ||
    !pictures ||
    production.pending ||
    forYou.pending ||
    (charted && charts === undefined)
  )
    return <Spinner page />;
  if (shown !== p.id) setShown(p.id);
  // the project's Pages site, once published
  const site = pages.data?.enabled && pages.data.deployment && siteOf(pages.data.url) ? pages.data : undefined;
  return (
    <div className="repo-layout overview">
      <div className="repo-main stack">
        <RecentBranchBanner ctx={ctx} />
        <ForYou decisions={forYou.decisions} />
        {!!entries.root.data?.entries.length && (
          <CodeGlance
            web={ctx.web}
            gitRef={ref}
            tree={entries.root.data}
            commits={stats.isLoading ? null : stats.data?.commit_count}
            parts={made && parts.data ? { told: made, blocks: parts.data.blocks, now: going.now, waiting: going.waiting } : undefined}
            shows={codeShows}
            onShow={showCode}
            me={me}
          />
        )}
        {readme.data && <ReadmeCard ctx={ctx} gitRef={ref} readme={readme.data} />}
      </div>
      <div className="overview-side">
        {install.data && (
          <InstallCard
            card={install.data}
            onHide={install.data.editable ? install.hide : undefined}
            onAdd={install.data.editable ? install.setAdded : undefined}
          />
        )}
        <ActivityCard web={ctx.web} branch={ref} c={contributors.data} charts={charts} last={entries.root.data?.last_commit} />
        <WhereItIs
          ctx={ctx}
          pipeline={toldPipeline(branch.data)}
          broken={broken.data}
          production={production.rows}
          site={site}
          release={latest}
          image={image.data}
          milestone={shownMilestone(milestones.data)}
        />
        <AboutCard ctx={ctx} gitRef={ref} started={contributors.data?.first_day} />
        <RepoLanguages ctx={ctx} gitRef={ref} />
      </div>
    </div>
  );
}

/** The most entries the code at a glance lists before "+N more": the README stays in sight. */
const GLANCE_ENTRIES = 10;

type CodeShows = "files" | "parts";

/** The main parts the code's card offers, with what goes on in them (`waiting`: not known yet). */
type CardParts = { told: S["MapParts"]; blocks: S["MapBlock"][]; now: BlocksNow; waiting: boolean };

/**
 * What the project looks like, at a glance: the folders and files at its root by name, each
 * opening in Files, in Files' order, ten at most and then how many more (one more is listed),
 * and its branch's last commit on one line. For whoever may read its code, a visitor of a public
 * project too; someone who sees the project but not its code has no Files. When the Smart View
 * has two or more main parts, "Files | Main parts" in its head shows those instead (`shows`), once
 * what goes on in them is known: till then the files stay. After the last commit, how many the
 * branch has, into its commits (`null` while counted: its place kept).
 */
export function CodeGlance({
  web,
  gitRef,
  tree,
  commits,
  parts,
  shows = "files",
  onShow,
  me,
}: {
  web: string;
  gitRef: string;
  tree: S["TreeResponse"];
  commits?: number | null;
  parts?: CardParts;
  shows?: CodeShows;
  onShow?: (to: CodeShows) => void;
  me?: string;
}) {
  const { t } = useTranslation("overview");
  const c = tree.last_commit;
  const onParts = !!parts && shows === "parts" && !parts.waiting;
  const shown = tree.entries.length > GLANCE_ENTRIES + 1 ? tree.entries.slice(0, GLANCE_ENTRIES) : tree.entries;
  const more = tree.entries.length - shown.length;
  return (
    <section className="card code-glance" aria-label={t("code.title")}>
      <div className="card-head">
        {onParts ? <Boxes size={15} className="muted" aria-hidden /> : <Code2 size={15} className="muted" aria-hidden />}
        <strong>{t("code.title")}</strong>
        <span className="ref-chip">{refName(gitRef)}</span>
        {parts && onShow && (
          <Segmented<CodeShows>
            label={t("code.show")}
            value={shows}
            onChange={onShow}
            options={[
              { value: "files", label: t("code.files") },
              { value: "parts", label: t("code.parts") },
            ]}
          />
        )}
        <div className="spacer" />
        {onParts ? (
          <Link className="small code-glance-all" to={`${web}/-/smart_view`}>
            {t("code.open_map")} <ArrowRight size={13} aria-hidden />
          </Link>
        ) : (
          <Link className="small code-glance-all" to={filesLink(web, gitRef)}>
            {t("code.browse")} <ArrowRight size={13} aria-hidden />
          </Link>
        )}
      </div>
      {onParts ? (
        <PartRows web={web} told={parts.told} blocks={parts.blocks} now={parts.now} gitRef={gitRef} me={me} />
      ) : (
        <>
          {c && (
            <div className="code-glance-commit">
              <Avatar name={c.author.name} username={c.author.username} title={c.author.name} />
              <Link className="ellipsis" to={`${web}/-/commit/${c.id}`} title={c.subject}>
                {c.subject}
              </Link>
              <span className="faint nowrap">{agoOf(c.committer.time)}</span>
              {commits === null ? (
                <span className="skeleton" style={{ width: 72 }} />
              ) : (
                commits != null && (
                  <Link className="code-glance-commits nowrap" to={refLink(web, "commits", gitRef)} title={t("code.commits_of", { ref: refName(gitRef) })}>
                    <GitCommitHorizontal size={15} aria-hidden /> {t("commits", { count: commits })}
                  </Link>
                )
              )}
            </div>
          )}
          <ul className="code-glance-list">
            {shown.map((e) => (
              <li key={e.path}>
                {e.kind === "submodule" ? (
                  // another repository: named, not followed
                  <span>
                    <Folder size={14} aria-hidden /> <span className="ellipsis">{e.name}</span>
                  </span>
                ) : (
                  <Link to={e.kind === "tree" ? filesLink(web, gitRef, e.path) : refLink(web, "blob", gitRef, e.path)}>
                    {e.kind === "tree" ? <Folder size={14} className="ic-folder" aria-hidden /> : <FileIcon name={e.name} size={14} />}
                    <span className="ellipsis">{e.name}</span>
                  </Link>
                )}
              </li>
            ))}
            {more > 0 && (
              <li>
                <Link className="code-glance-more" to={filesLink(web, gitRef)}>
                  {t("code.more", { count: more })}
                </Link>
              </li>
            )}
          </ul>
        </>
      )}
    </section>
  );
}

/**
 * What waits on the one reading, from the sections' own decisions (decisions.tsx): a deployment
 * of production to start or run again, critical or high findings to triage, a tag or commits to
 * release; each only for whoever can act on it. A failure or a critical finding first, then in
 * that order. `pending` while what they are made of is still on its way.
 */
function useForYou(ctx: Ctx, latest: S["ReleaseDto"] | undefined) {
  const { p } = ctx;
  // production that failed or waits, as the menu's note says it: the same answer (the server's rule)
  const attention = useQuery(attentionQuery(p.id));
  const env = attention.data?.production;
  const deploy = useDeployDecision(ctx, env ? { name: env.name, may: env.can_deploy } : undefined, env?.deployment, env?.live);
  const findings = useOpenFindings(ctx, seesFindings(p));
  const triage = useTriageDecision(ctx, findings.data?.counts, findings.data?.findings);
  const unreleased = useUnreleasedDecision(ctx, latest);
  const all = [deploy, triage, unreleased];
  const decisions = all.map((a) => a.decision).filter((d): d is Decision => !!d);
  return {
    decisions: [...decisions.filter((d) => d.late), ...decisions.filter((d) => !d.late)],
    pending: awaiting(attention) || awaiting(findings) || all.some((a) => a.pending),
  };
}

/** What waits on you: the most pressing as the page's dark card, the others as rows under it. */
function ForYou({ decisions }: { decisions: Decision[] }) {
  const { t } = useTranslation("overview");
  const [first, ...rest] = decisions;
  if (!first) return null;
  return (
    <section className="stack" aria-label={t("for_you")} style={{ gap: 8 }}>
      <div className="section-head">
        <h2 className="section-title">
          {t("for_you")}<span className="section-count"> {decisions.length}</span>
        </h2>
      </div>
      <DecisionCard d={first} />
      {rest.length > 0 && (
        <div className="list rows">
          {rest.map((d) => (
            <DecisionRow key={d.key} d={d} />
          ))}
        </div>
      )}
    </section>
  );
}

/**
 * Whether the first pictures of a README are in: an image has no size until it loads, and the
 * README here is at the top of the page, so one coming late pushed the page down. Waited for a
 * second at most; a README without pictures shows at once.
 */
function useFirstPictures(html: string | undefined) {
  // as the page will ask them: a parsed document has no address of its own to read them against
  const srcs = useMemo(
    () =>
      html
        ? [...new DOMParser().parseFromString(html, "text/html").images]
            .slice(0, 8)
            .map((i) => i.getAttribute("src"))
            .filter((s): s is string => !!s)
            .flatMap((s) => {
              // a malformed address the browser could not load anyway is left out, not thrown
              try {
                return [new URL(s, location.href).href];
              } catch {
                return [];
              }
            })
        : [],
    [html],
  );
  const q = useQuery({
    queryKey: ["first-pictures", srcs],
    queryFn: () =>
      Promise.race([
        Promise.allSettled(
          srcs.map((src) => {
            const img = new Image();
            img.src = src;
            return img.decode();
          }),
        ),
        new Promise((r) => setTimeout(r, 1000)),
      ]).then(() => true),
    enabled: srcs.length > 0,
    staleTime: Infinity,
  });
  return html === undefined || srcs.length === 0 || q.data === true;
}

/** The weeks Activity shows: this one and the 19 before it. */
const ACTIVITY_WEEKS = 20;

/** The days back to the Monday they start on, in UTC as the count's days are: the first week
 *  whole, not cut where 140 days back falls. */
const activityDays = () => 7 * (ACTIVITY_WEEKS - 1) + ((new Date().getUTCDay() + 6) % 7);

/**
 * The default branch's commits of the last 20 weeks, as Analytics counts them (in the
 * background, merges left out, one person per account or name, bots apart). Asked again when a
 * count ends; a first count is asked after a while too, in case its event is missed.
 */
function useContributors(ctx: Ctx) {
  const qc = useQueryClient();
  const base = `/projects/${ctx.p.id}`;
  // once, as the page opens: a new day (past UTC midnight) is not a new query, nor a spinner
  const [days] = useState(activityDays);
  const q = useQuery({
    queryKey: ["analytics", base, "contributors", days],
    queryFn: () => api.get<S["Contributors"]>(`${base}/analytics/contributors?days=${days}`),
    refetchInterval: (query) => (query.state.data && !query.state.data.counted && query.state.dataUpdateCount < 40 ? 3000 : false),
  });
  useProjectEvents(ctx.p.id, (ev) => {
    if (ev.type === "contributors") qc.invalidateQueries({ queryKey: ["analytics", base, "contributors"] });
  });
  return q;
}

/** How long ago a commit was made (its moment in seconds). */
const agoOf = (secs: number) => ago(new Date(secs * 1000).toISOString());

/** A day (`YYYY-MM-DD`, a week's Monday), as the chart's axis writes it: "Nov 24". */
const shortDay = (d: string) => inLocale(new Date(`${d}T00:00:00`), { month: "short", day: "numeric" });

/** "Apr 30", or "Apr 30, 2025" another year. */
function dayOf(t: number) {
  const d = new Date(t * 1000);
  return inLocale(d, { month: "short", day: "numeric", year: d.getFullYear() === new Date().getFullYear() ? undefined : "numeric" });
}

/**
 * Whether the project lives, for a visitor: its default branch's commits each week of the last
 * 20, how many people wrote them and who most; when nobody did, since when it is quiet (its last
 * commit, `last`). Its place is kept while the commits are counted; a server without the count
 * shows none.
 */
export function ActivityCard({
  web,
  branch,
  c,
  charts,
  last,
}: {
  web: string;
  branch: string;
  c?: S["Contributors"];
  charts: Charts | null | undefined;
  last?: S["CommitInfo"] | null;
}) {
  const { t } = useTranslation("overview");
  if (!c) return null;
  const first = c.weeks[0]?.week;
  // a project that began after the first week shown says since when
  const began = c.first_day && first && Date.parse(c.first_day) >= Date.parse(first) + 7 * 86_400_000 ? c.first_day : null;
  const period = began ? t("activity.since", { day: shortDay(began) }) : t("activity.last_weeks", { weeks: ACTIVITY_WEEKS });
  // its weeks start with it: none before it existed; under four, the figures say enough
  const weeks = began ? c.weeks.filter((w) => Date.parse(w.week) + 7 * 86_400_000 > Date.parse(began)) : c.weeks;
  const chart = weeks.length >= 4 ? weeks[0].week : null;
  const figures = `${t("commits", { count: c.commits })} · ${t("activity.people", { count: c.authors })}`;
  const bots = listed(c.bots.map((b) => botName(b.name)));
  return (
    <section className="side-card activity-card" aria-label={t("activity.title")}>
      <div className="activity-card-head">
        <h2>{t("activity.title")}</h2>
        <Link className="small activity-more" to={`${web}/-/analytics`}>
          {t("activity.analytics")} <ArrowRight size={13} aria-hidden />
        </Link>
      </div>
      {!c.counted ? (
        <p className="activity-wait">{t("activity.counting", { branch })}</p>
      ) : c.commits === 0 ? (
        <p className="activity-quiet">
          {c.bots.length > 0
            ? t("activity.only_bots", { branch, weeks: ACTIVITY_WEEKS, bots })
            : last && first && last.committer.time * 1000 < Date.parse(first)
              ? // its last commit before the weeks shown (a merge in them is no work of its own)
                t("activity.quiet", { day: dayOf(last.committer.time), branch, when: agoOf(last.committer.time) })
              : t("activity.none", { branch, weeks: ACTIVITY_WEEKS })}
        </p>
      ) : (
        <>
          {charts && chart ? (
            <charts.ColumnChart
              title={figures}
              sub={period}
              series={[{ label: t("activity.series"), tone: "neutral" }]}
              points={weeks.map((w) => ({ label: shortDay(w.week), values: [w.commits], note: w.active > 0 ? t("activity.people", { count: w.active }) : undefined }))}
              height={48}
              per="week"
              axes={false}
              ends={[shortDay(chart), t("activity.this_week")]}
            />
          ) : (
            // without its code (it could not be loaded), or a few weeks old: the figures alone
            <p className="activity-figures">
              <strong>{figures}</strong> <span className="muted">{period}</span>
            </p>
          )}
          <ActivityPeople c={c} bots={bots} />
        </>
      )}
    </section>
  );
}

/** The people with the most commits, their faces side by side (each says who and how many,
 *  and leads to their profile when they have an account), the others counted; bots apart. */
function ActivityPeople({ c, bots }: { c: S["Contributors"]; bots: string }) {
  const { t } = useTranslation("overview");
  const shown = c.top.slice(0, 5);
  const others = c.authors - shown.length;
  const names = shown.map((a) => a.name || a.username || "?");
  const said = others > 0 ? t("activity.and_others", { names: names.join(", "), count: others }) : listed(names);
  return (
    <div className="activity-people">
      <span className="avatars overlap" role="group" aria-label={t("activity.most", { who: said })}>
        {shown.map((a, i) => {
          const who = `${names[i]} · ${t("commits", { count: a.commits })}`;
          const face = <Avatar name={names[i]} username={a.username} title={who} />;
          return a.username ? (
            <Link key={i} to={`/${a.username}`} aria-label={who}>
              {face}
            </Link>
          ) : (
            <span key={i}>{face}</span>
          );
        })}
      </span>
      {others > 0 && (
        <span className="more-count" title={t("activity.others", { count: others })}>
          +{others}
        </span>
      )}
      {c.bots.length > 0 && (
        <span className="activity-bots" title={`${c.bots.map((b) => `${b.name} · ${t("commits", { count: b.commits })}`).join("\n")}\n${t("activity.bots_apart")}`}>
          <Bot size={13} aria-hidden /> {bots}
        </span>
      )}
    </div>
  );
}

/**
 * The Install card's commands (a public project's): asked again when they change (read again
 * after a push, a registry answered, a Maintainer hid one); `hide` hides one from visitors or
 * shows it again.
 */
function useInstall(ctx: Ctx) {
  const qc = useQueryClient();
  const toast = useToast();
  const key = ["install", ctx.p.id];
  const q = useQuery({
    queryKey: key,
    queryFn: () => api.get<S["InstallCard"]>(`/projects/${ctx.p.id}/install`),
    enabled: ctx.p.visibility === "public",
  });
  useProjectEvents(ctx.p.id, (ev) => {
    if (ev.type === "install") qc.invalidateQueries({ queryKey: key });
  });
  const hide = async (l: S["InstallLine"], hidden: boolean) => {
    try {
      const card = await api.put<S["InstallCard"]>(`/projects/${ctx.p.id}/install/hidden`, { ecosystem: l.ecosystem, name: l.name, hidden });
      qc.setQueryData(key, card);
    } catch (e) {
      toast.error(e);
    }
  };
  /** add a package by hand, or take it back: throws what the server refused */
  const setAdded = async (pkg: Package, added: boolean) => {
    const card = await api.put<S["InstallCard"]>(`/projects/${ctx.p.id}/install/added`, { ...pkg, added });
    qc.setQueryData(key, card);
  };
  return { ...q, hide, setAdded };
}

/** A package a Maintainer adds to the Install card by hand. */
type Package = { ecosystem: string; name: string; usage: string };
type SetAdded = (pkg: Package, added: boolean) => Promise<void>;

/** The most commands the Install card shows before the others are asked for (one more is shown
 *  whole): the cards under it stay in sight. */
const INSTALL_SHOWN = 3;

/**
 * How to install the project's packages (a public project's): each command in a box with Copy
 * (the package named like the project first); under it the registry, which leads to the
 * package's page, the version an install gets, and "verified" in green when the registry says
 * the package is this project's (its tip: the address that says so, when it is not the project's
 * own: where it was imported or is mirrored from), else "not verified" in amber, on its
 * Maintainers' word (its tip: why). Four commands at most are shown whole, else the first three
 * and the others on asking. A Maintainer hides one from visitors and shows one: a command its
 * registry does not verify is hidden until they show it (one added by hand shows at once); a
 * hidden one stays listed for them, after the others. Its Maintainers also see the commands
 * never shown (the registry has no such package, withdrew or deprecated it), with why, and why
 * the default branch could not be read whole; they add a package by name and remove it. No card
 * without one, but for them.
 */
export function InstallCard({
  card,
  onHide,
  onAdd,
}: {
  card: S["InstallCard"];
  onHide?: (l: S["InstallLine"], hidden: boolean) => Promise<void>;
  onAdd?: SetAdded;
}) {
  const { t } = useTranslation("overview");
  const [open, setOpen] = useState(false);
  const [adding, setAdding] = useState(false);
  const empty = card.lines.length === 0 && card.hidden.length === 0 && card.unconfirmed.length === 0;
  if (empty && !card.incomplete && !onAdd) return null;
  const key = (l: Package) => `${l.ecosystem}:${l.name}:${l.usage}`;
  const rows = [
    ...card.lines.map((l) => <InstallRow key={key(l)} l={l} hidden={false} onHide={onHide} onAdd={onAdd} />),
    ...card.hidden.map((l) => <InstallRow key={key(l)} l={l} hidden onHide={onHide} onAdd={onAdd} />),
    ...card.unconfirmed.map((u) => <UnconfirmedRow key={key(u)} u={u} onAdd={onAdd} />),
  ];
  const folds = card.lines.length > INSTALL_SHOWN + 1;
  return (
    <section className="side-card install-card" aria-label={t("install.title")}>
      <h2>{t("install.title")}</h2>
      {rows.length > 0 && <ul>{folds && !open ? rows.slice(0, INSTALL_SHOWN) : rows}</ul>}
      {folds && (
        <button type="button" className="link-btn small install-more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? <ChevronUp size={14} aria-hidden /> : <ChevronDown size={14} aria-hidden />}
          {open ? t("install.less") : t("install.more", { count: rows.length - INSTALL_SHOWN })}
        </button>
      )}
      {card.incomplete && <p className="install-note">{incompleteText(card.incomplete)}</p>}
      {onAdd && (
        <>
          {empty && !card.incomplete && <p className="install-note">{t("install.none")}</p>}
          <button type="button" className="btn ghost small install-add" onClick={() => setAdding(true)}>
            <Plus size={14} aria-hidden /> {t("install.add")}
          </button>
          <FormDialog open={adding} onClose={() => setAdding(false)} title={t("install.add")}>
            {adding && <AddPackage onAdd={onAdd} onCancel={() => setAdding(false)} />}
          </FormDialog>
        </>
      )}
    </section>
  );
}

const REGISTRIES = [
  { value: "cargo", label: "crates.io" },
  { value: "npm", label: "npm" }, // not words: its name
  { value: "pypi", label: "PyPI" }, // not words: its name
];

/** How each registry's tool installs a library into a project, and a command for the user. */
const INSTALLED_WITH: Record<string, { library: string; command: string }> = {
  cargo: { library: "cargo add", command: "cargo install" }, // not words: commands
  npm: { library: "npm install", command: "npm install -g" }, // not words: commands
  pypi: { library: "uv add", command: "uv tool install" }, // not words: commands
};

/** A package its README does not name, added by name: shown at once, verified once its registry says it is this project's. */
function AddPackage({ onAdd, onCancel }: { onAdd: SetAdded; onCancel: () => void }) {
  const { t } = useTranslation("overview");
  const [name, setName] = useState("");
  const [ecosystem, setEcosystem] = useState("cargo");
  const [usage, setUsage] = useState("library");
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const registry = REGISTRIES.find((r) => r.value === ecosystem)?.label;
  const verbs = INSTALLED_WITH[ecosystem];
  const usages = [
    { value: "library", label: t("install.library", { command: verbs.library }) },
    { value: "command", label: t("install.command", { command: verbs.command }) },
  ];
  return (
    <form
      className="stack"
      onSubmit={async (e) => {
        e.preventDefault();
        setError(null);
        setBusy(true);
        try {
          await onAdd({ ecosystem, name: name.trim(), usage }, true);
          onCancel();
        } catch (err) {
          setError(err);
        } finally {
          setBusy(false);
        }
      }}
    >
      <ErrorBox error={error} />
      <Field label={t("install.name")} hint={t("install.name_hint", { registry })}>
        <input value={name} onChange={(e) => setName(e.target.value)} autoFocus {...AS_TYPED} />
      </Field>
      <Field label={t("install.registry")}>
        <Select value={ecosystem} onChange={setEcosystem} options={REGISTRIES} label={t("install.registry")} />
      </Field>
      <Field label={t("install.with")}>
        <Select value={usage} onChange={setUsage} options={usages} label={t("install.with")} />
      </Field>
      <FormActions label={t("install.submit")} disabled={!name.trim()} busy={busy} onCancel={onCancel} />
    </form>
  );
}

/** Remove a package added by hand from the card, asked first. */
function RemoveButton({ pkg, onAdd }: { pkg: Package & { command: string }; onAdd: SetAdded }) {
  const { t } = useTranslation("overview");
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      className="link-btn small danger"
      aria-label={t("install.remove_named", { command: pkg.command })}
      aria-busy={busy || undefined}
      disabled={busy}
      onClick={async () => {
        const ok = await confirm({
          title: t("install.remove_title", { name: pkg.name }),
          body: t("install.remove_body"),
          action: t("install.remove_action"),
          danger: true,
        });
        if (!ok) return;
        setBusy(true);
        try {
          await onAdd({ ecosystem: pkg.ecosystem, name: pkg.name, usage: pkg.usage }, false);
        } catch (e) {
          toast.error(e);
          setBusy(false);
        }
      }}
    >
      {t("install.remove")}
    </button>
  );
}

/** A registry's name, leading to the package's page when it has one. */
function RegistryLink({ r, children }: { r: { registry: string; url?: string | null }; children?: ReactNode }) {
  // `??`: a sentence (Trans) passes null for none
  const name = children ?? r.registry;
  return r.url ? (
    <a href={r.url} target="_blank" rel="noreferrer">
      {name}
    </a>
  ) : (
    <>{name}</>
  );
}

/** Why a command is never on the card, in words (its Maintainers only see it). */
function Reason({ u }: { u: S["InstallUnconfirmed"] }) {
  const { t } = useTranslation("overview");
  const components = { registry: <RegistryLink r={u} /> };
  switch (u.reason) {
    case "missing":
      return <>{t("not_shown.missing", { registry: u.registry, name: u.name })}</>;
    case "yanked":
      return <Trans t={t} i18nKey={u.ecosystem === "pypi" ? "not_shown.withdrawn" : "not_shown.yanked"} components={components} />;
    case "no_files":
      return <Trans t={t} i18nKey="not_shown.no_files" components={components} />;
    case "deprecated":
      return u.message ? <Trans t={t} i18nKey="not_shown.deprecated_said" values={{ message: u.message }} components={components} /> : <Trans t={t} i18nKey="not_shown.deprecated" components={components} />;
    default:
      return <>{t("not_shown.other")}</>;
  }
}

/** Why the default branch could not be read whole, in words. */
function incompleteText(why: string) {
  if (why === "too many files") return say("incomplete.too_many");
  if (why === "a file too large") return say("incomplete.too_large");
  return say("incomplete.other", { why });
}

/** A command never on the card: for its Maintainers, with why. */
function UnconfirmedRow({ u, onAdd }: { u: S["InstallUnconfirmed"]; onAdd?: SetAdded }) {
  const { t } = useTranslation("overview");
  return (
    <li className="install-hidden install-unconfirmed">
      <div className="install-command">
        <code>{u.command}</code>
      </div>
      <div className="install-source">
        <span>
          <Reason u={u} />
          {!u.read && <> · {t("install.by_hand")}</>}
        </span>
        {onAdd && !u.read && <RemoveButton pkg={u} onAdd={onAdd} />}
      </div>
    </li>
  );
}

/** That a registry does not verify a package it says nothing against, and why, in words. */
function unverifiedText(l: S["InstallLine"]) {
  switch (l.reason) {
    case "pending":
    case "not_asked":
    case "failing":
    case "no_address":
      return say(`verification.${l.reason}`, { registry: l.registry });
    case "elsewhere":
      return say("verification.elsewhere", { registry: l.registry, addresses: listed(l.addresses) });
    default:
      return say("verification.none");
  }
}

/** What verified a command, or why it is not, in words: the tip of its mark. A Maintainer is
 *  told where to write the project's address when the registry names none. */
function verificationText(l: S["InstallLine"], hidden: boolean, maintainer: boolean) {
  if (l.verified) {
    if (l.via === "hosted") return say("verification.hosted");
    if (l.via === "mirror") return say("verification.mirror", { registry: l.registry, address: l.address });
    if (l.via === "import") return say("verification.import", { registry: l.registry, address: l.address });
    return say("verification.own", { registry: l.registry });
  }
  return [unverifiedText(l), !hidden && say("verification.on_word"), maintainer && l.reason === "no_address" && say(`add_address.${l.ecosystem as "cargo"}`, { defaultValue: "" })].filter(Boolean).join(" ");
}

/** A command's mark beside its registry: "verified" in green, else "not verified" in amber; what
 *  verified it, or why not, in its tip. */
function VerifiedMark({ l, hidden, maintainer }: { l: S["InstallLine"]; hidden: boolean; maintainer: boolean }) {
  const { t } = useTranslation("overview");
  const tip = verificationText(l, hidden, maintainer);
  const [Icon, tone, word] = l.verified ? [BadgeCheck, TONE_ICON.ok, t("install.verified")] : [BadgeAlert, TONE_ICON.warn, t("install.unverified")];
  return (
    <span className={`install-mark ${l.verified ? "install-verified" : "install-unverified"} ${tone}`} tabIndex={0} title={tip}>
      <Icon size={13} aria-hidden /> {word}
      <span className="visually-hidden">{t("install.mark_tip", { tip })}</span>
    </span>
  );
}

/** A command; what verified it, or why not, in a tip on its mark beside the registry. */
function InstallRow({
  l,
  hidden,
  onHide,
  onAdd,
}: {
  l: S["InstallLine"];
  hidden: boolean;
  onHide?: (l: S["InstallLine"], hidden: boolean) => Promise<void>;
  onAdd?: SetAdded;
}) {
  const { t } = useTranslation(["overview", "common"]);
  const [copied, copy, shown] = useCopy<HTMLElement>();
  const [busy, setBusy] = useState(false);
  const toggle = async () => {
    if (!onHide) return;
    setBusy(true);
    await onHide(l, !hidden);
    setBusy(false);
  };
  return (
    <li className={hidden ? "install-hidden" : undefined}>
      <div className="install-command">
        <code ref={shown}>{l.command}</code>
        <button type="button" className="icon-btn small-icon" title={t("common:copy.copy")} aria-label={t("install.copy", { command: l.command })} onClick={() => copy(l.command)}>
          <CopyIcon copied={copied} size={14} />
        </button>
      </div>
      <div className="install-source">
        <span>
          <RegistryLink r={l}>
            {l.registry}
            {l.version && <> · {l.version}</>}
          </RegistryLink>
          <VerifiedMark l={l} hidden={hidden} maintainer={!!onAdd} />
          {!l.read && onAdd && <> · {t("install.by_hand")}</>}
        </span>
        {!l.read && onAdd && <RemoveButton pkg={l} onAdd={onAdd} />}
        {onHide && (
          <button
            type="button"
            className="link-btn small"
            aria-label={t(hidden ? "install.show_named" : "install.hide_named", { command: l.command })}
            aria-busy={busy || undefined}
            disabled={busy}
            onClick={toggle}
          >
            {t(hidden ? "install.show" : "install.hide")}
          </button>
        )}
      </div>
    </li>
  );
}

/** "due in 6 days", "due today", "3 days late". */
function dueText(due: string) {
  const d = daysUntil(due);
  if (d < 0) return say("due.late", { count: -d });
  if (d === 0) return say("due.today");
  if (d === 1) return say("due.tomorrow");
  return say("due.in_days", { count: d });
}

/** A production deployment that ran, in words: "deployed" once it went through, else that it
 *  runs or failed. */
function deployText(d: S["Deployed"]) {
  if (d.status === "running") return say("deploy.deploying", { version: versionOf(d) });
  const when = ago(d.finished_at ?? d.created_at);
  if (d.status !== "success") return say("deploy.did_fail", { version: versionOf(d), when });
  return d.version ? say("deploy.tag_done", { ref: d.version, when }) : say("deploy.done", { when });
}

/** The most parts broken now that the Status card names; the others are counted. */
const BROKEN_SHOWN = 3;

/**
 * Where the project is: its default branch's own latest pipeline and the parts of the Smart View
 * broken there now, each with who to ask; production (its address and its newest deployment that
 * ran) and its Pages site, its latest release, the image pushed last, and the milestone it works
 * towards. Each row only when the project has it; no card when it has none.
 */
function WhereItIs({
  ctx,
  pipeline,
  broken,
  production = [],
  site,
  release,
  image,
  milestone,
}: {
  ctx: Ctx;
  pipeline?: ToldPipeline;
  broken?: S["BrokenBlocks"];
  production?: Ran[];
  site?: S["PagesInfo"];
  release?: S["ReleaseDto"];
  image?: S["NewestPush"] | null;
  milestone?: S["Milestone"];
}) {
  const { t } = useTranslation("overview");
  const parts = broken?.blocks ?? [];
  if (!pipeline && !parts.length && production.length === 0 && !site && !release && !image && !milestone) return null;
  const more = parts.length - Math.min(parts.length, BROKEN_SHOWN) + (broken?.more ?? 0);
  const ref = ctx.p.default_branch ?? "main";
  const progress = milestone && progressOf(milestone);
  const pct = progress && progress.total > 0 ? Math.round((progress.done / progress.total) * 100) : 0;
  return (
    <section className="side-card where-card" aria-label={t("where.status")}>
      <h2>{t("where.status")}</h2>
      <ul>
        {pipeline && (
          <li>
            <StatusIcon status={pipeline.status} size={15} />
            <div>
              <strong>{ref}</strong>
              <Link to={`${ctx.web}/-/pipelines/${pipeline.iid}`}>
                {t("where.pipeline", { iid: pipeline.iid, status: statusWord(pipeline.status).toLowerCase(), when: ago(pipeline.created_at) })}
              </Link>
            </div>
          </li>
        )}
        {parts.slice(0, BROKEN_SHOWN).map((b) => (
          <BrokenRow key={b.block.id} web={ctx.web} b={b} />
        ))}
        {more > 0 && (
          <li>
            <StatusIcon status="failed" size={15} />
            <Link to={`${ctx.web}/-/smart_view`}>{t("where.more_broken", { count: more })}</Link>
          </li>
        )}
        {production.map(({ env: e, d }) => {
          const url = siteOf(e.external_url);
          return (
            <li key={e.id}>
              <StatusIcon status={d.status} size={15} />
              <div>
                <Link to={`${ctx.web}/-/environments/${e.id}`}>
                  <strong>{e.name}</strong>
                </Link>
                {/* its address on a line of its own: a long one wraps there, nothing else with it */}
                {url && (
                  <a className="where-site" href={url} target="_blank" rel="noreferrer">
                    {siteName(url)}
                  </a>
                )}
                <span>{deployText(d)}</span>
              </div>
            </li>
          );
        })}
        {site?.url && site.deployment && (
          <li>
            <Globe size={15} />
            <div>
              <strong>{t("where.pages")}</strong>
              <a className="where-site" href={site.url} target="_blank" rel="noreferrer">
                {siteName(site.url)}
              </a>
              <span>{t("where.published", { when: ago(site.deployment.created_at) })}</span>
            </div>
          </li>
        )}
        {release && (
          <li>
            <Tag size={15} />
            <div>
              <Link to={`${ctx.web}/-/releases/${encPath(release.tag_name)}`}>
                <strong>{release.tag_name}</strong>
              </Link>
              <span>
                {t("where.released", { when: ago(release.released_at) })}
                {release.links.length > 0 && <> · {t("where.files", { count: release.links.length })}</>}
              </span>
            </div>
          </li>
        )}
        {image && <ImageRow web={ctx.web} image={image} />}
        {milestone && progress && (
          <li>
            <MilestoneIcon size={15} />
            <div>
              <Link to={`${ctx.web}/-/milestones/${milestone.id}`}>
                <strong>{milestone.title}</strong>
              </Link>
              <span title={progress.title}>
                {progress.total > 0 ? t("where.done", { done: progress.done, total: progress.total }) : t("where.empty")}
                {canClose(milestone) ? ` · ${t("where.closable")}` : milestone.due_date && <> · {dueText(milestone.due_date)}</>}
              </span>
              {progress.total > 0 && (
                <div className="ms-bar" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label={t("where.progress", { title: milestone.title })}>
                  <span style={{ width: `${pct}%` }} />
                </div>
              )}
            </div>
          </li>
        )}
      </ul>
    </section>
  );
}

/** The image pushed last (a chart, where there is no image), under its most precise tag, into that tag's
 *  page, and its command to copy; then how many more there are, into their list. */
function ImageRow({ web, image }: { web: string; image: S["NewestPush"] }) {
  const { t } = useTranslation("overview");
  const part = partOf(image.kind);
  const chart = part === "helm";
  const name = `${image.repository || nameOf(image.location)}:${image.tag}`;
  return (
    <li>
      <KindIcon kind={image.kind} size={15} />
      <div className="grow">
        <div className="where-image">
          <Link to={registryLink(web, part, image.repository_id, image.tag)}>
            <strong>{name}</strong>
          </Link>
          <CopyCommand text={takeCommand(part, image.location, image.tag)} of={name} />
        </div>
        <span>
          {t(chart ? "where.pushed_chart" : "where.pushed_image", { when: ago(image.updated_at) })}
          {image.others > 0 && (
            <>
              {" · "}
              <Link className="where-more" to={registryLink(web, part)}>
                {t(chart ? "where.more_charts" : "where.more_images", { count: image.others })}
              </Link>
            </>
          )}
        </span>
      </div>
    </li>
  );
}

/** A part broken now, as on the pipeline that broke it: its name into the Smart View, what fails
 *  into why, and who to ask. */
function BrokenRow({ web, b }: { web: string; b: Broken }) {
  const { t } = useTranslation("overview");
  return (
    <li className="where-broken">
      <StatusIcon status="failed" size={15} />
      <div>
        <Link to={blockTo(web, b.block.id)} title={t("where.see_in_map")}>
          <strong>{blockTitle(b.block)}</strong>
        </Link>
        <Link to={whyFailed(web, b)}>{whatFailed(b)}</Link>
        {b.ask && <Ask web={web} b={b} who={b.ask} />}
      </div>
    </li>
  );
}

/** Share of each language, as a bar and a legend (small ones grouped as "Other"); with their lines
 *  of code once counted, in all in its head (`lines`: null while they are, nothing when the tree is
 *  too large to read). */
function Languages({ langs, lines }: { langs: S["LanguageShare"][]; lines?: S["RepoLines"] | null }) {
  const { t, i18n } = useTranslation("overview");
  const total = langs.reduce((n, l) => n + l.bytes, 0) || 1;
  const shown = langs.filter((l) => l.bytes / total >= 0.005).slice(0, 8);
  const rest = total - shown.reduce((n, l) => n + l.bytes, 0);
  const counted = lines && !lines.too_large ? lines : undefined;
  // each language's lines (0 until counted); Other's, what the shown ones leave
  const byName = new Map(counted?.languages.map((l) => [l.name, l.lines]));
  const lined = shown.map((l) => ({ name: l.name, color: l.color, bytes: l.bytes, lines: byName.get(l.name) ?? 0 }));
  const otherLines = (counted?.lines ?? 0) - lined.reduce((n, l) => n + l.lines, 0);
  const rows = [...lined, ...(rest > 0 ? [{ name: t("languages.other"), color: "var(--text-faint)", bytes: rest, lines: otherLines }] : [])];
  const pct = (b: number) => {
    const v = (100 * b) / total;
    const digits = v >= 10 ? 0 : 1;
    return Number(v.toFixed(digits)).toLocaleString(i18n.language, { minimumFractionDigits: digits });
  };
  return (
    <section className="side-card languages">
      <h2>
        {t("languages.title")}
        {lines === null ? (
          <span className="skeleton" style={{ width: 80 }} />
        ) : (
          counted && <span className="lang-lines">{t("languages.lines", { count: counted.lines })}</span>
        )}
      </h2>
      <div className="lang-bar" role="img" aria-label={rows.map((r) => t("languages.share", { name: r.name, pct: pct(r.bytes) })).join(", ")}>
        {rows.map((r) => (
          <span key={r.name} style={{ flexGrow: r.bytes, background: r.color }} title={t("languages.share", { name: r.name, pct: pct(r.bytes) })} />
        ))}
      </div>
      <ul>
        {rows.map((r) => (
          <li key={r.name}>
            <span className="lang-dot" style={{ background: r.color }} />
            <strong>{r.name}</strong> <span className="muted">{t("languages.percent", { pct: pct(r.bytes) })}</span>
            {r.lines > 0 && <span className="lang-lines">{t("languages.lines", { count: r.lines })}</span>}
          </li>
        ))}
      </ul>
    </section>
  );
}

/** A ref's languages: under About, and on a phone after the README (they come late). */
function RepoLanguages({ ctx, gitRef }: { ctx: Ctx; gitRef: string }) {
  const stats = useRepoStats(ctx.p.id, gitRef);
  const has = !!stats.data && stats.data.languages.length > 0;
  // the default branch's (the server counts no other), once per commit, each file read: asked
  // after the languages, never waited for
  const lines = useQuery({
    queryKey: ["repo-lines", ctx.p.id, stats.data?.commit],
    queryFn: () => api.get<S["RepoLines"]>(`/projects/${ctx.p.id}/repository/lines`),
    staleTime: 60_000,
    enabled: has && gitRef === ctx.p.default_branch,
  });
  return has ? <Languages langs={stats.data!.languages} lines={lines.isLoading ? null : lines.data} /> : null;
}

/** How the default branch is doing, as the lists of projects say: failing while one of its jobs
 *  failed at its last run there (a newer pipeline that did not run it does not mend it), told by the
 *  pipeline where it did; else by its newest pipeline. Refetched with the pipelines. */
const useBranchState = (projectId: number) =>
  useQuery({
    queryKey: ["pipelines", projectId, "state"],
    queryFn: () => api.get<S["ProjectState"]>(`/projects/${projectId}/state`),
  });

/** The pipeline that tells how the default branch is doing, with the branch's status. */
type ToldPipeline = { iid: number; status: string; created_at: string };
const toldPipeline = (st?: S["ProjectState"]): ToldPipeline | undefined =>
  st?.pipeline_iid != null && st.pipeline_status && st.pipeline_created_at
    ? { iid: st.pipeline_iid, status: st.pipeline_status, created_at: st.pipeline_created_at }
    : undefined;

/** The available environments: the same request as the Environments page. */
const useEnvironments = (projectId: number) =>
  useQuery({
    queryKey: ["environments", projectId, false],
    queryFn: () => api.get<S["EnvironmentRow"][]>(`/projects/${projectId}/environments?state=available`),
  });

/** A deployment that ran: it went through, runs or failed. One that waits, was skipped or was
 *  canceled is passed over: it says nothing of what runs there. */
const RAN = new Set(["running", "success", "failed"]);

/** A production environment and its newest deployment that ran. */
type Ran = { env: S["EnvironmentRow"]; d: S["Deployed"] };

/**
 * What runs in production: each production environment's newest deployment that ran. Its last
 * one most of the time; when that one waits (each pipeline makes its deployment as it starts),
 * was skipped or canceled, the environment's own list says, asked only then (the same request as
 * its page). None ran, no row.
 */
function useProduction(projectId: number, envs: S["EnvironmentRow"][] | undefined) {
  const prod = (envs ?? []).filter((e) => e.tier === "production" && e.last_deployment);
  const behind = prod.filter((e) => !RAN.has(e.last_deployment!.status));
  const lists = useQueries({
    queries: behind.map((e) => ({
      queryKey: ["environment", projectId, e.id],
      queryFn: () => api.get<S["EnvironmentDetail"]>(`/projects/${projectId}/environments/${e.id}`),
    })),
  });
  const rows = prod.flatMap((env): Ran[] => {
    const i = behind.indexOf(env);
    const d = i < 0 ? env.last_deployment! : lists[i].data?.deployments.find((x) => RAN.has(x.status));
    return d ? [{ env, d }] : [];
  });
  return { pending: lists.some(awaiting), rows };
}

/** The project's Pages site: the same request as its settings. */
const usePages = (projectId: number) =>
  useQuery({ queryKey: ["pages", projectId], queryFn: () => api.get<S["PagesInfo"]>(`/projects/${projectId}/pages`) });

/** What is known of a ref's files: their languages, the commits, the size. */
const useRepoStats = (projectId: number, ref: string) =>
  useQuery({
    queryKey: ["repo-stats", projectId, ref],
    queryFn: () => api.get<S["RepoStats"]>(`/projects/${projectId}/repository/stats${qs({ ref })}`),
    staleTime: 60_000,
  });

/** The project's releases, the newest first. */
const useReleases = (projectId: number) =>
  useQuery({ queryKey: ["releases", projectId], queryFn: () => api.get<S["ReleaseDto"][]>(`/projects/${projectId}/releases?per_page=50`) });

type CommunityKind = "license" | "security" | "contributing" | "conduct" | "changelog" | "codeowners";
type Community = { kind: CommunityKind; icon: ReactNode; path: string };

/** The files a project shows about itself (GitHub's community files), at the root. */
const COMMUNITY: { kind: CommunityKind; icon: ReactNode; re: RegExp }[] = [
  { kind: "license", icon: <Scale size={15} />, re: /^(licen[cs]e|copying)(\.(md|txt|rst))?$/i },
  { kind: "security", icon: <ShieldCheck size={15} />, re: /^security(\.(md|txt|rst))?$/i },
  { kind: "contributing", icon: <Handshake size={15} />, re: /^contributing(\.(md|txt|rst))?$/i },
  { kind: "conduct", icon: <UsersIcon size={15} />, re: /^code[_-]of[_-]conduct(\.(md|txt|rst))?$/i },
  { kind: "changelog", icon: <HistoryIcon size={15} />, re: /^(changelog|changes|history)(\.(md|txt|rst))?$/i },
  { kind: "codeowners", icon: <UserCheck size={15} />, re: /^codeowners$/i },
];

function communityFiles(entries: S["TreeEntry"][]): Community[] {
  const out: Community[] = [];
  for (const c of COMMUNITY) {
    const e = entries.find((x) => x.kind === "blob" && c.re.test(x.name));
    if (e) out.push({ kind: c.kind, icon: c.icon, path: e.path });
  }
  return out;
}

/** The common licenses by name, recognized from the first lines of the file. */
function licenseName(text: string): string | null {
  const t = text.replace(/\s+/g, " ");
  const known: [RegExp, string][] = [
    [/MIT License|Permission is hereby granted, free of charge/i, "MIT"],
    [/Apache License,? Version 2\.0/i, "Apache-2.0"],
    [/GNU AFFERO GENERAL PUBLIC LICENSE Version 3/i, "AGPL-3.0"],
    [/GNU LESSER GENERAL PUBLIC LICENSE Version 3/i, "LGPL-3.0"],
    [/GNU GENERAL PUBLIC LICENSE Version 3/i, "GPL-3.0"],
    [/GNU GENERAL PUBLIC LICENSE Version 2/i, "GPL-2.0"],
    [/Mozilla Public License,? (Version|v\.) 2\.0/i, "MPL-2.0"],
    [/BSD 3-Clause|Neither the name of/i, "BSD-3-Clause"],
    [/BSD 2-Clause|Redistribution and use in source and binary forms/i, "BSD-2-Clause"],
    [/ISC License/i, "ISC"],
    [/This is free and unencumbered software released into the public domain/i, "Unlicense"], // not words: its name
  ];
  return known.find(([re]) => re.test(t))?.[1] ?? null;
}

/**
 * A ref's community files, and its license by name when it is a common one (read from the
 * file's first lines): About's rows and the facts' license. `isLoading` while it is not known
 * yet whether there is one.
 */
function useLicense(ctx: Ctx, ref: string) {
  const { p } = ctx;
  const { root } = useRootEntries(p.id, ref);
  const files = communityFiles(root.data?.entries ?? []);
  const file = files.find((f) => f.kind === "license")?.path;
  const name = useQuery({
    queryKey: ["license", p.id, root.data?.commit, file],
    queryFn: async () => {
      const r = await fetch(`${ctx.web}/-/raw/${encodeURIComponent(root.data!.commit)}/${encPath(file!)}`, { credentials: "same-origin" });
      return r.ok ? licenseName((await r.text()).slice(0, 4000)) : null;
    },
    enabled: !!file && !!root.data,
    staleTime: Infinity,
  });
  return { files, name: name.data ?? null, isLoading: root.isLoading || (!!file && name.isLoading) };
}

/** "MIT license"; the Unlicense is one by its name already. */
const licenseText = (name: string) => (name === "Unlicense" ? name : say("about.license_named", { name })); // not words: its name

/** A day with its year: "Jul 22, 2026". */
const fullDay = (d: string) => inLocale(new Date(`${d}T00:00:00`), { month: "short", day: "numeric", year: "numeric" });

/**
 * What the page says nowhere else: the license by name and the project's community files, since
 * when it exists (its first commit; until counted, when it was created here), its size. The
 * README, the branch and the commits are the page's own.
 */
function AboutCard({ ctx, gitRef, started }: { ctx: Ctx; gitRef: string; started?: string | null }) {
  const { p } = ctx;
  const { t } = useTranslation("overview");
  const stats = useRepoStats(p.id, gitRef);
  const license = useLicense(ctx, gitRef);
  return (
    <aside className="repo-about" aria-label={t("about.label")}>
      <section className="side-card">
        <h2>{t("about.title")}</h2>
        {/* the description is under the project's name, in the header */}
        <ul>
          {license.files.map((f) => (
            <li key={f.path}>
              {f.icon}
              <Link to={refLink(ctx.web, "blob", gitRef, f.path)}>{f.kind === "license" && license.name ? licenseText(license.name) : t(`community.${f.kind}`)}</Link>
            </li>
          ))}
          <li>
            <CalendarDays size={15} />
            <span title={started ? undefined : moment(p.created_at)}>{started ? t("about.started", { day: fullDay(started) }) : t("about.created", { when: ago(p.created_at) })}</span>
          </li>
          {/* while the size comes, its row keeps its place: nothing under it moves */}
          {stats.isLoading ? (
            <li>
              <HardDrive size={15} />
              <span>
                <span className="skeleton" style={{ width: 56 }} />
              </span>
            </li>
          ) : (
            stats.data && (
              <li>
                <HardDrive size={15} />
                <span>
                  {size(stats.data.repository_bytes)}
                  {/* // not words: a product's name */}
                  {stats.data.lfs_objects > 0 && ` · LFS ${size(stats.data.lfs_bytes)}`}
                </span>
              </li>
            )
          )}
        </ul>
      </section>
    </aside>
  );
}
