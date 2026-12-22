import { useMemo, useState, type ReactNode } from "react";
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useLocation } from "react-router-dom";
import {
  Archive,
  ArrowRight,
  BadgeAlert,
  BadgeCheck,
  Bot,
  Boxes,
  Building2,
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
  Lock,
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
import { api, botName, bytes, encPath, filesLink, listAnd, plural, qs, refLink, refName, timeAgo, type S } from "../../api/client";
import { AS_TYPED, Avatar, awaiting, Badge, CopyIcon, ErrorBox, Field, Spinner, StateBadge, Tile, useCopy } from "../../components/ui";
import { Segmented, Select } from "../../components/controls";
import { FormActions, FormDialog } from "../../components/FormDialog";
import { day } from "../../components/numbers";
import { chunk, useChunk } from "../../lazy";
import { useProjectEvents } from "../../shell/live";
import { NotificationBell } from "../../components/Notifications";
import { TONE_ICON } from "../../components/states";
import { useSession } from "../../session";
import { usePref } from "../../shell/theme";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { attentionQuery, keys } from "../../prefetch";
import { StatusIcon, statusLabel } from "./ci/Status";
import { Ask, brokenNow, whatFailed, whyFailed, type Broken } from "./broken";
import { blockTitle, blockTo } from "./blocks";
import { CloneMenu, ReadmeCard, useRootEntries, useRootReadme } from "./Code";
import { daysUntil } from "../../dates";
import { canClose, nextMilestone, progressOf, useMilestones } from "./Milestones";
import { RecentBranchBanner } from "./MrStack";
import { PartRows, mainParts, partsToShow, useBlocksNow, type BlocksNow } from "./parts";
import { DecisionCard, DecisionRow, useDeployDecision, useOpenFindings, useTriageDecision, useUnreleasedDecision, type Decision } from "./decisions";
import { seesFindings } from "../../shell/navItems";
import type { Ctx } from "./Project";

const VISIBILITY_ICON: Record<string, ReactNode> = { private: <Lock size={12} />, internal: <Building2 size={12} />, public: <Globe size={12} /> };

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
  const { p } = ctx;
  const { user } = useSession();
  return (
    <div className="page-head repo-head">
      <div className="row wrap" style={{ gap: 12 }}>
        <Tile name={p.name} src={p.avatar_url} big />
        <h1 style={{ margin: 0 }}>{p.name}</h1>
        <span className="pill">
          {VISIBILITY_ICON[p.visibility]}
          {p.visibility[0].toUpperCase() + p.visibility.slice(1)}
        </span>
        {p.ref_format === "reftable" && <span className="pill">reftable</span>}
        {p.object_format === "sha256" && <span className="pill" title="Its objects are named with SHA-256">SHA-256</span>}
        {p.pull_mirror && (
          <span className="pill" title={`Its branches and tags come from ${p.pull_mirror}, and are read-only here`}>
            <RefreshCw size={13} /> Mirror of {hostPath(p.pull_mirror)}
          </span>
        )}
        {p.archived && (
          <StateBadge tone="neutral" icon={Archive} title={p.archived_at ? `Archived ${new Date(p.archived_at).toLocaleString()}` : undefined}>
            Archived
          </StateBadge>
        )}
        <span className="grow" />
        {p.access_level !== "none" && <Badge>{p.access_level}</Badge>}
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
  const { user } = useSession();
  const { pathname } = useLocation();
  const qc = useQueryClient();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const count = p.star_count > 0 ? <span className="star-count">{p.star_count.toLocaleString()}</span> : null;
  if (!user) {
    return (
      <Link className="btn small star-btn" to={`/login?next=${encodeURIComponent(pathname)}`} title="Sign in to star it">
        <Star size={14} aria-hidden /> Star {count}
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
      title={p.starred ? "Starred: first in your switcher and on your Projects page" : "Star it: first in your switcher and on your Projects page"}
    >
      <Star size={14} aria-hidden /> {p.starred ? "Starred" : "Star"} {count}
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

/** Where it is's milestone: the one due next, or one without a date when none has one. */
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
        <WhereItIs ctx={ctx} release={releases.data?.[0]} milestone={shownMilestone(milestones.data)} />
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
  const milestones = useMilestones(p.id, "active");
  const environments = useEnvironments(p.id);
  const production = useProduction(p.id, environments.data);
  const pages = usePages(p.id);
  const pictures = useFirstPictures(readme.data?.html);
  const forYou = useForYou(ctx, releases.data?.[0]);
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
    [branch, entries.resolved, entries.root, readme, releases, milestones, environments, pages, contributors, install, broken, parts].some(awaiting) ||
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
          release={releases.data?.[0]}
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
  const c = tree.last_commit;
  const onParts = !!parts && shows === "parts" && !parts.waiting;
  const shown = tree.entries.length > GLANCE_ENTRIES + 1 ? tree.entries.slice(0, GLANCE_ENTRIES) : tree.entries;
  const more = tree.entries.length - shown.length;
  return (
    <section className="card code-glance" aria-label="Code">
      <div className="card-head">
        {onParts ? <Boxes size={15} className="muted" aria-hidden /> : <Code2 size={15} className="muted" aria-hidden />}
        <strong>Code</strong>
        <span className="ref-chip">{refName(gitRef)}</span>
        {parts && onShow && (
          <Segmented<CodeShows>
            label="What to show"
            value={shows}
            onChange={onShow}
            options={[
              { value: "files", label: "Files" },
              { value: "parts", label: "Main parts" },
            ]}
          />
        )}
        <div className="spacer" />
        {onParts ? (
          <Link className="small code-glance-all" to={`${web}/-/smart_view`}>
            Open the Smart View <ArrowRight size={13} aria-hidden />
          </Link>
        ) : (
          <Link className="small code-glance-all" to={filesLink(web, gitRef)}>
            Browse the files <ArrowRight size={13} aria-hidden />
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
              <span className="faint nowrap">{timeAgo(c.committer.time)}</span>
              {commits === null ? (
                <span className="skeleton" style={{ width: 72 }} />
              ) : (
                commits != null && (
                  <Link className="code-glance-commits nowrap" to={refLink(web, "commits", gitRef)} title={`The commits of ${refName(gitRef)}`}>
                    <GitCommitHorizontal size={15} aria-hidden /> {plural(commits, "commit")}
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
                  +{more} more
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
  const env = attention.data?.production ?? undefined;
  const deploy = useDeployDecision(ctx, env, env?.deployment);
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
  const [first, ...rest] = decisions;
  if (!first) return null;
  return (
    <section className="stack" aria-label="For you" style={{ gap: 8 }}>
      <div className="section-head">
        <h2 className="section-title">
          For you<span className="section-count"> {decisions.length}</span>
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

/** "Apr 30", or "Apr 30, 2025" another year. */
function dayOf(t: number) {
  const d = new Date(t * 1000);
  return d.toLocaleDateString(undefined, { month: "short", day: "numeric", year: d.getFullYear() === new Date().getFullYear() ? undefined : "numeric" });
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
  if (!c) return null;
  const first = c.weeks[0]?.week;
  // a project that began after the first week shown says since when
  const began = c.first_day && first && Date.parse(c.first_day) >= Date.parse(first) + 7 * 86_400_000 ? c.first_day : null;
  const period = began ? `since ${day(began)}` : `last ${ACTIVITY_WEEKS} weeks`;
  // its weeks start with it: none before it existed; under four, the figures say enough
  const weeks = began ? c.weeks.filter((w) => Date.parse(w.week) + 7 * 86_400_000 > Date.parse(began)) : c.weeks;
  const chart = weeks.length >= 4 ? weeks[0].week : null;
  const figures = `${plural(c.commits, "commit")} · ${plural(c.authors, "person", "people")}`;
  const bots = listAnd(c.bots.map((b) => botName(b.name)));
  return (
    <section className="side-card activity-card" aria-label="Activity">
      <div className="activity-head">
        <h2>Activity</h2>
        <Link className="small activity-more" to={`${web}/-/analytics`}>
          Analytics <ArrowRight size={13} aria-hidden />
        </Link>
      </div>
      {!c.counted ? (
        <p className="activity-wait">Counting the commits of {branch}…</p>
      ) : c.commits === 0 ? (
        <p className="activity-quiet">
          {c.bots.length > 0 ? (
            <>
              Nobody committed on {branch} in the last {ACTIVITY_WEEKS} weeks, only {bots}.
            </>
          ) : last && first && last.committer.time * 1000 < Date.parse(first) ? (
            // its last commit before the weeks shown (a merge in them is no work of its own)
            <>
              Quiet since {dayOf(last.committer.time)}: the last commit on {branch} was {timeAgo(last.committer.time)}.
            </>
          ) : (
            <>
              No commit on {branch} in the last {ACTIVITY_WEEKS} weeks.
            </>
          )}
        </p>
      ) : (
        <>
          {charts && chart ? (
            <charts.ColumnChart
              title={figures}
              sub={period}
              series={[{ label: "Commits", tone: "neutral" }]}
              points={weeks.map((w) => ({ label: day(w.week), values: [w.commits], note: w.active > 0 ? plural(w.active, "person", "people") : undefined }))}
              height={48}
              per="week"
              axes={false}
              ends={[day(chart), "This week"]}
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
  const shown = c.top.slice(0, 5);
  const others = c.authors - shown.length;
  const names = shown.map((a) => a.name || a.username || "?");
  const said = others > 0 ? `${names.join(", ")} and ${plural(others, "other")}` : listAnd(names);
  return (
    <div className="activity-people">
      <span className="avatars overlap" role="group" aria-label={`Most commits: ${said}`}>
        {shown.map((a, i) => {
          const who = `${names[i]} · ${plural(a.commits, "commit")}`;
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
        <span className="avatars-more" title={plural(others, "other person", "other people")}>
          +{others}
        </span>
      )}
      {c.bots.length > 0 && (
        <span className="activity-bots" title={`${c.bots.map((b) => `${b.name} · ${plural(b.commits, "commit")}`).join("\n")}\nBots are not counted with the people`}>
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
    <section className="side-card install-card" aria-label="Install">
      <h2>Install</h2>
      {rows.length > 0 && <ul>{folds && !open ? rows.slice(0, INSTALL_SHOWN) : rows}</ul>}
      {folds && (
        <button type="button" className="link-btn small install-more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? <ChevronUp size={14} aria-hidden /> : <ChevronDown size={14} aria-hidden />}
          {open ? "Show less" : `Show ${plural(rows.length - INSTALL_SHOWN, "more command")}`}
        </button>
      )}
      {card.incomplete && <p className="install-note">{incompleteText(card.incomplete)}</p>}
      {onAdd && (
        <>
          {empty && !card.incomplete && <p className="install-note">No package found in the default branch's manifests and README.</p>}
          <button type="button" className="btn ghost small install-add" onClick={() => setAdding(true)}>
            <Plus size={14} aria-hidden /> Add a package
          </button>
          <FormDialog open={adding} onClose={() => setAdding(false)} title="Add a package">
            {adding && <AddPackage onAdd={onAdd} onCancel={() => setAdding(false)} />}
          </FormDialog>
        </>
      )}
    </section>
  );
}

const REGISTRIES = [
  { value: "cargo", label: "crates.io" },
  { value: "npm", label: "npm" },
  { value: "pypi", label: "PyPI" },
];

/** How each registry's tool installs a library into a project, and a command for the user. */
const INSTALLED_WITH: Record<string, { library: string; command: string }> = {
  cargo: { library: "cargo add", command: "cargo install" },
  npm: { library: "npm install", command: "npm install -g" },
  pypi: { library: "uv add", command: "uv tool install" },
};

/** A package its README does not name, added by name: shown at once, verified once its registry says it is this project's. */
function AddPackage({ onAdd, onCancel }: { onAdd: SetAdded; onCancel: () => void }) {
  const [name, setName] = useState("");
  const [ecosystem, setEcosystem] = useState("cargo");
  const [usage, setUsage] = useState("library");
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const registry = REGISTRIES.find((r) => r.value === ecosystem)?.label;
  const verbs = INSTALLED_WITH[ecosystem];
  const usages = [
    { value: "library", label: `${verbs.library}: a library, added to a project` },
    { value: "command", label: `${verbs.command}: a command-line tool` },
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
      <Field label="Package name" hint={`Shown at once, and marked verified once ${registry} says the package is this project's.`}>
        <input value={name} onChange={(e) => setName(e.target.value)} autoFocus {...AS_TYPED} />
      </Field>
      <Field label="Registry">
        <Select value={ecosystem} onChange={setEcosystem} options={REGISTRIES} label="Registry" />
      </Field>
      <Field label="Installed with">
        <Select value={usage} onChange={setUsage} options={usages} label="Installed with" />
      </Field>
      <FormActions label="Add package" disabled={!name.trim()} busy={busy} onCancel={onCancel} />
    </form>
  );
}

/** Remove a package added by hand from the card, asked first. */
function RemoveButton({ pkg, onAdd }: { pkg: Package & { command: string }; onAdd: SetAdded }) {
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      className="link-btn small danger"
      aria-label={`Remove ${pkg.command} from the card`}
      aria-busy={busy || undefined}
      disabled={busy}
      onClick={async () => {
        const ok = await confirm({
          title: `Remove the package ${pkg.name}?`,
          body: "Its command leaves the card; Add a package brings it back.",
          action: "Remove package",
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
      Remove
    </button>
  );
}

/** Where a registry takes a package's address from, to tell its Maintainers where to write it. */
const ADDRESS_FIELD: Record<string, string> = {
  cargo: "repository in its Cargo.toml",
  npm: "repository in its package.json",
  pypi: "[project.urls] in its pyproject.toml",
};

/** A registry's name, leading to the package's page when it has one. */
function registryLink(r: { registry: string; url?: string | null }, children: ReactNode = r.registry) {
  return r.url ? (
    <a href={r.url} target="_blank" rel="noreferrer">
      {children}
    </a>
  ) : (
    <>{children}</>
  );
}

/** Why a command is never on the card, in words (its Maintainers only see it). */
function reasonText(u: S["InstallUnconfirmed"]): ReactNode {
  const registry = registryLink(u);
  switch (u.reason) {
    case "missing":
      return <>Not shown: {u.registry} has no package {u.name}</>;
    case "yanked":
      return <>Not shown: {u.ecosystem === "pypi" ? <>every file on {registry} was withdrawn</> : <>every version on {registry} is yanked</>}</>;
    case "no_files":
      return <>Not shown: {registry} has no file for it</>;
    case "deprecated":
      return <>Not shown: deprecated on {registry}{u.message && <> ("{u.message}")</>}</>;
    default:
      return <>Not shown</>;
  }
}

/** Why the default branch could not be read whole, in words. */
function incompleteText(why: string) {
  if (why === "too many files") return "The default branch has too many files to read: commands may be missing.";
  if (why === "a file too large") return "A file the card reads is over 4 MiB, so nothing was read: commands may be missing.";
  return `The default branch could not be read whole (${why}): commands may be missing.`;
}

/** A command never on the card: for its Maintainers, with why. */
function UnconfirmedRow({ u, onAdd }: { u: S["InstallUnconfirmed"]; onAdd?: SetAdded }) {
  return (
    <li className="install-hidden install-unconfirmed">
      <div className="install-command">
        <code>{u.command}</code>
      </div>
      <div className="install-source">
        <span>
          {reasonText(u)}
          {!u.read && <> · added by hand</>}
        </span>
        {onAdd && !u.read && <RemoveButton pkg={u} onAdd={onAdd} />}
      </div>
    </li>
  );
}

/** Why a registry does not verify a package it says nothing against, in words. */
function unverifiedWhy(l: S["InstallLine"]) {
  switch (l.reason) {
    case "pending":
      return `waiting for ${l.registry}'s answer`;
    case "not_asked":
      return `this instance does not ask ${l.registry}`;
    case "failing":
      return `${l.registry} has not answered`;
    case "no_address":
      return `${l.registry} names no address for it`;
    case "elsewhere":
      return `${l.registry} says it lives at ${listAnd(l.addresses)}`;
  }
}

/** What verified a command, or why it is not, in words: the tip of its mark. A Maintainer is
 *  told where to write the project's address when the registry names none. */
function verificationText(l: S["InstallLine"], hidden: boolean, maintainer: boolean) {
  if (l.verified) {
    if (l.via === "mirror") return `Verified: ${l.registry} names ${l.address}, which this project mirrors`;
    if (l.via === "import") return `Verified: ${l.registry} names ${l.address}, where this project was imported from`;
    return `Verified: ${l.registry} names this project as the package's source`;
  }
  const why = unverifiedWhy(l);
  const word = hidden ? "" : " Shown on the word of the project's maintainers.";
  const hint = maintainer && l.reason === "no_address" ? ` Add this project's address to the ${ADDRESS_FIELD[l.ecosystem]}.` : "";
  return `Not verified${why ? `: ${why}` : ""}.${word}${hint}`;
}

/** A command's mark beside its registry: "verified" in green, else "not verified" in amber; what
 *  verified it, or why not, in its tip. */
function VerifiedMark({ l, hidden, maintainer }: { l: S["InstallLine"]; hidden: boolean; maintainer: boolean }) {
  const tip = verificationText(l, hidden, maintainer);
  const [Icon, tone, word] = l.verified ? [BadgeCheck, TONE_ICON.ok, "verified"] : [BadgeAlert, TONE_ICON.warn, "not verified"];
  return (
    <span className={`install-mark ${l.verified ? "install-verified" : "install-unverified"} ${tone}`} tabIndex={0} title={tip}>
      <Icon size={13} aria-hidden /> {word}
      <span className="visually-hidden">: {tip}</span>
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
        <button type="button" className="icon-btn small-icon" title="Copy" aria-label={`Copy ${l.command}`} onClick={() => copy(l.command)}>
          <CopyIcon copied={copied} size={14} />
        </button>
      </div>
      <div className="install-source">
        <span>
          {registryLink(
            l,
            <>
              {l.registry}
              {l.version && <> · {l.version}</>}
            </>,
          )}
          <VerifiedMark l={l} hidden={hidden} maintainer={!!onAdd} />
          {!l.read && onAdd && <> · added by hand</>}
        </span>
        {!l.read && onAdd && <RemoveButton pkg={l} onAdd={onAdd} />}
        {onHide && (
          <button
            type="button"
            className="link-btn small"
            aria-label={`${hidden ? "Show" : "Hide"} ${l.command} ${hidden ? "to" : "from"} visitors`}
            aria-busy={busy || undefined}
            disabled={busy}
            onClick={toggle}
          >
            {hidden ? "Show" : "Hide"}
          </button>
        )}
      </div>
    </li>
  );
}

/** "due in 6 days", "due today", "3 days late". */
function dueText(due: string) {
  const d = daysUntil(due);
  if (d < 0) return `${plural(-d, "day")} late`;
  if (d === 0) return "due today";
  if (d === 1) return "due tomorrow";
  return `due in ${d} days`;
}

/** A production deployment that ran, in words: "deployed" once it went through, else that it
 *  runs or failed. */
function deployText(d: S["Deployment"]) {
  if (d.status === "running") return `Deployment #${d.iid} running`;
  const when = timeAgo(d.finished_at ?? d.created_at);
  return d.status === "success" ? `${d.tag ? `${d.ref} deployed` : "Deployed"} ${when}` : `Deployment #${d.iid} failed ${when}`;
}

/** The most parts broken now that Where it is names; the others are counted. */
const BROKEN_SHOWN = 3;

/**
 * Where the project is: its default branch's own latest pipeline and the parts of the Smart View
 * broken there now, each with who to ask; production (its address and its newest deployment that
 * ran) and its Pages site, its latest release, and the milestone it works towards. Each row only
 * when the project has it; no card when it has none.
 */
function WhereItIs({
  ctx,
  pipeline,
  broken,
  production = [],
  site,
  release,
  milestone,
}: {
  ctx: Ctx;
  pipeline?: ToldPipeline;
  broken?: S["BrokenBlocks"];
  production?: Ran[];
  site?: S["PagesInfo"];
  release?: S["ReleaseDto"];
  milestone?: S["Milestone"];
}) {
  const parts = broken?.blocks ?? [];
  if (!pipeline && !parts.length && production.length === 0 && !site && !release && !milestone) return null;
  const more = parts.length - Math.min(parts.length, BROKEN_SHOWN) + (broken?.more ?? 0);
  const ref = ctx.p.default_branch ?? "main";
  const progress = milestone && progressOf(milestone);
  const pct = progress && progress.total > 0 ? Math.round((progress.done / progress.total) * 100) : 0;
  return (
    <section className="side-card where-card" aria-label="Where it is">
      <h2>Where it is</h2>
      <ul>
        {pipeline && (
          <li>
            <StatusIcon status={pipeline.status} size={15} />
            <div>
              <strong>{ref}</strong>
              <Link to={`${ctx.web}/-/pipelines/${pipeline.iid}`}>
                Pipeline #{pipeline.iid} {statusLabel(pipeline.status).toLowerCase()}, {timeAgo(pipeline.created_at)}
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
            <Link to={`${ctx.web}/-/smart_view`}>And {plural(more, "more broken part")}</Link>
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
              <strong>Pages</strong>
              <a className="where-site" href={site.url} target="_blank" rel="noreferrer">
                {siteName(site.url)}
              </a>
              <span>Published {timeAgo(site.deployment.created_at)}</span>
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
                Released {timeAgo(release.released_at)}
                {release.links.length + release.sources.length > 0 && <> · {plural(release.links.length + release.sources.length, "asset")}</>}
              </span>
            </div>
          </li>
        )}
        {milestone && progress && (
          <li>
            <MilestoneIcon size={15} />
            <div>
              <Link to={`${ctx.web}/-/milestones/${milestone.id}`}>
                <strong>{milestone.title}</strong>
              </Link>
              <span title={progress.title}>
                {progress.total > 0 ? `${progress.done} of ${progress.total} done` : "Nothing in it yet"}
                {canClose(milestone) ? " · can be closed" : milestone.due_date && <> · {dueText(milestone.due_date)}</>}
              </span>
              {progress.total > 0 && (
                <div className="ms-bar" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label={`${milestone.title} progress`}>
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

/** A part broken now, as on the pipeline that broke it: its name into the Smart View, what fails
 *  into why, and who to ask. */
function BrokenRow({ web, b }: { web: string; b: Broken }) {
  return (
    <li className="where-broken">
      <StatusIcon status="failed" size={15} />
      <div>
        <Link to={blockTo(web, b.block.id)} title="See it in the Smart View">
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
  const total = langs.reduce((t, l) => t + l.bytes, 0) || 1;
  const shown = langs.filter((l) => l.bytes / total >= 0.005).slice(0, 8);
  const rest = total - shown.reduce((t, l) => t + l.bytes, 0);
  const counted = lines && !lines.too_large ? lines : undefined;
  // each language's lines (0 until counted); Other's, what the shown ones leave
  const byName = new Map(counted?.languages.map((l) => [l.name, l.lines]));
  const lined = shown.map((l) => ({ name: l.name, color: l.color, bytes: l.bytes, lines: byName.get(l.name) ?? 0 }));
  const otherLines = (counted?.lines ?? 0) - lined.reduce((t, l) => t + l.lines, 0);
  const rows = [...lined, ...(rest > 0 ? [{ name: "Other", color: "var(--text-faint)", bytes: rest, lines: otherLines }] : [])];
  const pct = (b: number) => {
    const v = (100 * b) / total;
    return v >= 10 ? v.toFixed(0) : v.toFixed(1);
  };
  return (
    <section className="side-card languages">
      <h2>
        Languages
        {lines === null ? (
          <span className="skeleton" style={{ width: 80 }} />
        ) : (
          counted && <span className="lang-lines">{plural(counted.lines, "line")}</span>
        )}
      </h2>
      <div className="lang-bar" role="img" aria-label={rows.map((r) => `${r.name} ${pct(r.bytes)}%`).join(", ")}>
        {rows.map((r) => (
          <span key={r.name} style={{ flexGrow: r.bytes, background: r.color }} title={`${r.name} ${pct(r.bytes)}%`} />
        ))}
      </div>
      <ul>
        {rows.map((r) => (
          <li key={r.name}>
            <span className="lang-dot" style={{ background: r.color }} />
            <strong>{r.name}</strong> <span className="muted">{pct(r.bytes)}%</span>
            {r.lines > 0 && <span className="lang-lines">{plural(r.lines, "line")}</span>}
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
type Ran = { env: S["EnvironmentRow"]; d: S["Deployment"] };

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

/** The project's releases, the latest first: the same request as the Releases page. */
const useReleases = (projectId: number) =>
  useQuery({ queryKey: ["releases", projectId], queryFn: () => api.get<S["ReleaseDto"][]>(`/projects/${projectId}/releases?per_page=50`) });

type Community = { kind: string; label: string; icon: ReactNode; path: string };

/** The files a project shows about itself (GitHub's community files), at the root. */
const COMMUNITY: { kind: string; label: string; icon: ReactNode; re: RegExp }[] = [
  { kind: "license", label: "License", icon: <Scale size={15} />, re: /^(licen[cs]e|copying)(\.(md|txt|rst))?$/i },
  { kind: "security", label: "Security policy", icon: <ShieldCheck size={15} />, re: /^security(\.(md|txt|rst))?$/i },
  { kind: "contributing", label: "Contributing", icon: <Handshake size={15} />, re: /^contributing(\.(md|txt|rst))?$/i },
  { kind: "conduct", label: "Code of conduct", icon: <UsersIcon size={15} />, re: /^code[_-]of[_-]conduct(\.(md|txt|rst))?$/i },
  { kind: "changelog", label: "Changelog", icon: <HistoryIcon size={15} />, re: /^(changelog|changes|history)(\.(md|txt|rst))?$/i },
  { kind: "codeowners", label: "Code owners", icon: <UserCheck size={15} />, re: /^codeowners$/i },
];

function communityFiles(entries: S["TreeEntry"][]): Community[] {
  const out: Community[] = [];
  for (const c of COMMUNITY) {
    const e = entries.find((x) => x.kind === "blob" && c.re.test(x.name));
    if (e) out.push({ kind: c.kind, label: c.label, icon: c.icon, path: e.path });
  }
  return out;
}

/** The common licenses, recognized from the first lines of the file. */
function licenseName(text: string): string | null {
  const t = text.replace(/\s+/g, " ");
  const known: [RegExp, string][] = [
    [/MIT License|Permission is hereby granted, free of charge/i, "MIT license"],
    [/Apache License,? Version 2\.0/i, "Apache-2.0 license"],
    [/GNU AFFERO GENERAL PUBLIC LICENSE Version 3/i, "AGPL-3.0 license"],
    [/GNU LESSER GENERAL PUBLIC LICENSE Version 3/i, "LGPL-3.0 license"],
    [/GNU GENERAL PUBLIC LICENSE Version 3/i, "GPL-3.0 license"],
    [/GNU GENERAL PUBLIC LICENSE Version 2/i, "GPL-2.0 license"],
    [/Mozilla Public License,? (Version|v\.) 2\.0/i, "MPL-2.0 license"],
    [/BSD 3-Clause|Neither the name of/i, "BSD-3-Clause license"],
    [/BSD 2-Clause|Redistribution and use in source and binary forms/i, "BSD-2-Clause license"],
    [/ISC License/i, "ISC license"],
    [/This is free and unencumbered software released into the public domain/i, "Unlicense"],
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

/** A day with its year: "Jul 22, 2026". */
const fullDay = (d: string) => new Date(`${d}T00:00:00`).toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" });

/**
 * What the page says nowhere else: the license by name and the project's community files, since
 * when it exists (its first commit; until counted, when it was created here), its size. The
 * README, the branch and the commits are the page's own.
 */
function AboutCard({ ctx, gitRef, started }: { ctx: Ctx; gitRef: string; started?: string | null }) {
  const { p } = ctx;
  const stats = useRepoStats(p.id, gitRef);
  const license = useLicense(ctx, gitRef);
  return (
    <aside className="repo-about" aria-label="About this project">
      <section className="side-card">
        <h2>About</h2>
        {/* the description is under the project's name, in the header */}
        <ul>
          {license.files.map((f) => (
            <li key={f.path}>
              {f.icon}
              <Link to={refLink(ctx.web, "blob", gitRef, f.path)}>{f.kind === "license" && license.name ? license.name : f.label}</Link>
            </li>
          ))}
          <li>
            <CalendarDays size={15} />
            <span title={started ? undefined : new Date(p.created_at).toLocaleString()}>{started ? `Started ${fullDay(started)}` : `Created ${timeAgo(p.created_at)}`}</span>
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
                  {bytes(stats.data.repository_bytes)}
                  {stats.data.lfs_objects > 0 && ` · LFS ${bytes(stats.data.lfs_bytes)}`}
                </span>
              </li>
            )
          )}
        </ul>
      </section>
    </aside>
  );
}
