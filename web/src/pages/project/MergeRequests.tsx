import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api, ApiError, plural, qs, refLink, timeAgo, type S } from "../../api/client";
import { useSession } from "../../session";
import { awaiting, AuthorLink, Avatar, Badge, Empty, ErrorBox, Field, FilterTabs, ImportedMark, InternalMark, InternalToggle, ListHead, Q, SearchField, Spinner, UserLink, authorOf, noteAuthor, useDebounced, useNamed, useWaiting } from "../../components/ui";
import { MarkdownEditor } from "../../components/MarkdownEditor";
import { TemplatePicker } from "../../components/templates";
import { StateMark, StateOf, issueLook, mrLook } from "../../components/states";
import { EditLabelsButton, LabelList, LabelPicker, MilestoneChip, SystemText, Ticked, useLabels } from "../../components/labels";
import { EditPeopleButton, PeopleAvatars, PeopleList, PeoplePicker, ReviewerList } from "../../components/people";
import { Popover, Segmented, Select, Switch } from "../../components/controls";
import { ArrowRight, Check, CheckCircle2, ChevronDown, ChevronRight, Circle, CircleAlert, Clock3, FileDiff, FileText, GitBranch, GitPullRequestClosed, MessageSquare, FileWarning, PanelRightClose, PanelRightOpen, Pencil, Plus, RotateCcw, XCircle } from "lucide-react";
import { attentionQuery, fetchers, keys, usePrefetch } from "../../prefetch";
import { Lasted, StatusIcon, isActive, statusLabel } from "./ci/Status";
import { isSystemPipeline, pipelineQuery, usePipeline } from "./ci/Pipelines";
import { usePref } from "../../shell/theme";
import { useAct, useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { useCiLive } from "../../shell/live";
import { useNarrow } from "../../shell/media";
import { PagedDiff, lineKey, type Coverage, type LineKey, type NewComment, type Review, type Says } from "./Diff";
import { CommitList, CommitRow } from "./History";
import { useSignatures } from "./Signatures";
import type { Ctx } from "./Project";
import { MilestoneFact, useMilestones } from "./Milestones";
import { ReactionBar } from "../../components/Reactions";
import { MrCoverage, MrTestSummary } from "./ci/Tests";
import { MrSecurity } from "./Security";
import { StackChip, StackMap, RecentBranchBanner, StackOnFact, useOpenMrs, useStackTargets } from "./MrStack";
import { useBranches } from "./Code";
import { Markdown } from "../../components/Markdown";
import { Ring } from "../../components/decide";
import { readinessChecks, readinessScore } from "../../components/readiness";
import { Timeline, mergeRuns, systemEvent, type LogEntry } from "../../components/timeline";
import { BlockFaces, ChipName } from "./blockMark";
import { FactWords, SmartCard, askWords, smartTo } from "./MrSmartCard";
import { SmartLine, StillRead } from "./MrSmartLine";
import { offered, stillRead } from "./mrSmart";
import { useAskToReview, useLiveUpdates, useMrAct, useMrBlocks, useMrCodeOwners, useMrLines, useMrSmart } from "./mrQueries";
import { usePageTitle } from "../../shell/title";
import { Choice, CreatePage, MarkdownField, PeopleChoice } from "../../components/Create";

export function MergeRequestList({ ctx }: { ctx: Ctx }) {
  const [state, setState] = useState<"opened" | "merged" | "closed" | "all">("opened");
  const [search, setSearch] = useState("");
  // a request once typing pauses, not per key
  const term = useDebounced(search, 250);
  // the label and the milestone are in the address, as the issues'
  const [params, setParams] = useSearchParams();
  const label = params.get("label") ?? "";
  const milestone = params.get("milestone") ?? "";
  const set = (k: string, v: string) => {
    const next = new URLSearchParams(params);
    if (v) next.set(k, v);
    else next.delete(k);
    setParams(next, { replace: true });
  };
  const labels = useLabels(ctx.p.id);
  const milestones = useMilestones(ctx.p.id, "all");
  const q = useQuery({
    queryKey: ["mrs", ctx.p.id, state, term, label, milestone],
    queryFn: () => api.get<S["MrListItem"][]>(`/projects/${ctx.p.id}/merge_requests${qs({ state, search: term, label, milestone, per_page: 100 })}`),
  });
  const counts = useQuery({
    queryKey: ["mrs", ctx.p.id, "count", term, label, milestone],
    queryFn: () => api.get<S["MrCount"]>(`/projects/${ctx.p.id}/merge_requests_count${qs({ search: term, label, milestone })}`),
  });
  const labelTo = (l: S["Label"]) => `${ctx.web}/-/merge_requests?label=${encodeURIComponent(l.name)}`;
  const c = counts.data;
  const { lines, waiting } = useMrLines(ctx, q.data);
  // the branches you just pushed stand above the list, which waits for their line
  const attention = useQuery({ ...attentionQuery(ctx.p.id), enabled: ctx.p.can_push });
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed("Merge requests");
  const newMr = ctx.p.can_push && (
    <Link className="btn primary" to={`${ctx.web}/-/merge_requests/new`}>
      <Plus size={14} /> New merge request
    </Link>
  );
  return (
    <div className="stack list-page">
      <ListHead title="Merge requests">{!named && newMr}</ListHead>
      <div className="list-toolbar">
        <FilterTabs
          label="State"
          value={state}
          onChange={setState}
          options={[
            { value: "opened", label: "Open", count: c?.opened },
            { value: "merged", label: "Merged", count: c?.merged },
            { value: "closed", label: "Closed", count: c?.closed },
            { value: "all", label: "All", count: c && c.opened + c.merged + c.closed },
          ]}
        />
        {/* the search and the button keep together as the row wraps */}
        <div className="toolbar-end">
          {(labels.data?.length ?? 0) > 0 && (
            <Select
              label="Label"
              value={label}
              onChange={(v) => set("label", v)}
              options={[{ value: "", label: "Any label" }, ...(labels.data ?? []).map((l) => ({ value: l.name, label: l.name }))]}
              style={{ width: 170 }}
            />
          )}
          {(milestones.data?.length ?? 0) > 0 && (
            <Select
              label="Milestone"
              value={milestone}
              onChange={(v) => set("milestone", v)}
              options={[{ value: "", label: "Any milestone" }, { value: "None", label: "No milestone" }, ...(milestones.data ?? []).map((m) => ({ value: m.title, label: m.title }))]}
              style={{ width: 170 }}
            />
          )}
          <SearchField value={search} onChange={setSearch} placeholder="Filter by title or branch" />
          {named && newMr}
        </div>
      </div>
      {state === "opened" && <RecentBranchBanner ctx={ctx} />}
      <Q q={q} hold={waiting || awaiting(attention)}>
        {(list) =>
          list.length === 0 ? (
            <Empty>
              {search ? <>No merge request matches “{search}”.</> : label || milestone ? <>No merge request matches.</> : state === "opened" ? <>No open merge requests. Push a branch and open one to start a review.</> : <>No {state === "all" ? "" : `${state} `}merge requests.</>}
            </Empty>
          ) : (
            <div className="list rows">
              {list.map((m) => (
                <div className="item mr-row" key={m.id}>
                  <MrStateIcon state={m.state} draft={m.draft} />
                  <div className="grow" style={{ minWidth: 0 }}>
                    <div className="row-title wrap">
                      <MrLink ctx={ctx} m={m} />
                      <StackChip stack={m.stack} />
                      <LabelList labels={m.labels} to={labelTo} />
                    </div>
                    <div className="row-meta">
                      <span>!{m.iid}</span>
                      <span>
                        {m.state === "merged" && m.merged_at ? `merged ${timeAgo(m.merged_at)}` : m.state === "closed" && m.closed_at ? `closed ${timeAgo(m.closed_at)}` : `opened ${timeAgo(m.created_at)}`} by <AuthorLink x={m} />
                      </span>
                      {m.milestone_title && (
                        <span>
                          <MilestoneChip web={ctx.web} id={m.milestone_id} title={m.milestone_title} />
                        </span>
                      )}
                      {lines?.has(m.iid) && <SmartLine s={lines.get(m.iid)!} to={smartTo(ctx, m)} />}
                    </div>
                  </div>
                  <PeopleAvatars people={m.assignees} label="Assignee" />
                  <PeopleAvatars people={m.reviewers} label="Reviewer" />
                  <span className="mr-row-route hide-narrow" title={`${m.source_branch} → ${m.target_branch}`}>
                    <span className="ref-chip small">{m.source_branch}</span>
                    <ArrowRight size={13} className="faint" />
                    <span className="ref-chip small">{m.target_branch}</span>
                  </span>
                  <span className="row-time" title={new Date(m.updated_at).toLocaleString()}>
                    {timeAgo(m.updated_at)}
                  </span>
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </div>
  );
}

function MrStateIcon({ state, draft }: { state: string; draft: boolean }) {
  return <StateMark look={mrLook(state, draft)} className="row-icon" />;
}

function MrLink({ ctx, m }: { ctx: Ctx; m: S["MergeRequest"] }) {
  const pf = usePrefetch({ kind: "mr", pid: ctx.p.id, iid: m.iid });
  return (
    <Link to={`${ctx.web}/-/merge_requests/${m.iid}`} className="row-title" {...pf}>
      {m.draft && <span className="draft-tag">Draft</span>}
      <span className="ellipsis">{m.title}</span>
    </Link>
  );
}

/** A title from a branch's name: `fix/stock-count` → "Stock count". */
const titleOf = (branch: string) =>
  branch
    .replace(/^.*\//, "")
    .replace(/[-_]/g, " ")
    .replace(/^./, (c) => c.toUpperCase());

export function NewMergeRequest({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const nav = useNavigate();
  const [params] = useSearchParams();
  const { user } = useSession();
  const branches = useBranches(ctx);
  const openMrs = useOpenMrs(ctx);
  // the branches you pushed last (the server's rule, as the line over the lists)
  const attention = useQuery(attentionQuery(ctx.p.id));
  const names = (branches.data ?? []).map((b) => b.name);
  const options = names.map((n) => ({ value: n, label: n }));
  const [from, setFrom] = useState(params.get("source") ?? "");
  const [into, setInto] = useState(params.get("target") ?? ctx.p.default_branch ?? "");
  const [stackOn, setStackOn] = useState(params.get("stack_on") ?? "");
  // until one is chosen, the branch you pushed last that no open merge request takes into this one
  // yet, else the one with the latest commit that has something to merge
  const taken = new Set((openMrs.data ?? []).filter((m) => m.target_branch === into).map((m) => m.source_branch));
  const free = (n: string) => n !== into && !taken.has(n) && names.includes(n);
  const yours = (attention.data?.pushed_branches ?? []).map((b) => b.name).find(free);
  // what each branch has that the default one has not (the Branches page's counts), asked only
  // then: one already in it is passed over (yours, the server passes over)
  const counted = !from && !yours && !!into && into === ctx.p.default_branch;
  const details = useQuery({
    queryKey: ["branches", ctx.p.id, "", "details"],
    queryFn: () => api.get<S["BranchDto"][]>(`${ctx.base}/branches${qs({ search: "", per_page: 100, details: true })}`),
    enabled: counted && !!attention.data && !!branches.data,
  });
  const merged = new Set(counted ? (details.data ?? []).filter((b) => b.ahead === 0).map((b) => b.name) : []);
  const latest = (branches.data ?? [])
    .filter((b) => free(b.name) && !merged.has(b.name))
    .sort((a, b) => (b.commit?.committed_at ?? 0) - (a.commit?.committed_at ?? 0));
  const source = from || (yours ?? latest[0]?.name ?? "");
  const stackable = useStackTargets(ctx).filter((t) => t.branch !== source);
  const below = stackable.find((t) => String(t.iid) === stackOn);
  // stacked, it goes into the branch of the one under it
  const target = below?.branch ?? into;
  // one already open for these branches: the server would refuse a second
  const already = (openMrs.data ?? []).find((m) => m.source_branch === source && m.target_branch === target);
  // what it would bring: nothing, and there is no merge request to open (the preview below asks the same)
  const changes = useQuery({
    queryKey: ["compare", ctx.p.id, target, source],
    queryFn: () => api.get<S["CompareResponse"]>(`${ctx.base}/compare${qs({ from: target, to: source, limit: 1 })}`),
    enabled: !!source && !!target && source !== target,
  });
  const nothing = changes.data?.commits.length === 0;
  // the branch's name, until something else is written
  const [written, setTitle] = useState<string>();
  const title = written ?? titleOf(source);
  const [description, setDescription] = useState("");
  const [reviewers, setReviewers] = useState<S["UserBrief"][]>([]);
  const [assignees, setAssignees] = useState<S["UserBrief"][]>([]);
  const [milestone, setMilestone] = useState(0);
  const [removeSource, setRemoveSource] = useState(true);
  const [squash, setSquash] = useState(false);
  const [draft, setDraft] = useState(false);
  const create = async () => {
    const m = await api.post<S["MergeRequest"]>(`/projects/${ctx.p.id}/merge_requests`, {
      source_branch: source,
      target_branch: target,
      title,
      description,
      draft,
      squash,
      remove_source_branch: removeSource,
      stack_on_iid: below?.iid,
      reviewer_ids: reviewers.map((p) => p.id),
      assignee_ids: assignees.map((p) => p.id),
      milestone_id: milestone || undefined,
    });
    // the lists of open ones, the menu's count and what the Smart View's map says they may break;
    // and what its milestone counts
    for (const key of ["mrs", "milestones"]) qc.invalidateQueries({ queryKey: [key, ctx.p.id] });
    nav(`${ctx.web}/-/merge_requests/${m.iid}`);
  };
  // it comes with what its choices are made from: none slips in later among the others
  if ([useWaiting(branches), useWaiting(openMrs), useWaiting(attention), useWaiting(details)].some(Boolean)) return <Spinner page />;
  const same = !!source && source === target;
  return (
    <CreatePage
      title="New merge request"
      sub="Propose merging the changes of one branch into another."
      action="Create merge request"
      ready={!!source && !!target && !same && !already && !nothing && !!title.trim()}
      submit={create}
      back={`${ctx.web}/-/merge_requests`}
      lead={
        <>
          <span className="create-lead-part">
            <span>From</span>
            <Select label="Source branch" value={source} onChange={setFrom} placeholder="Choose a branch" options={options} />
          </span>
          <span className="create-lead-part">
            <ArrowRight size={16} className="faint" aria-hidden />
            <span>into</span>
            <Select label="Target branch" value={target} onChange={setInto} disabled={!!below} options={options} />
          </span>
          {same && <span className="error-text small">A branch does not merge into itself: choose another one.</span>}
          {already && (
            <span className="small">
              <Link to={`${ctx.web}/-/merge_requests/${already.iid}`}>!{already.iid}</Link> already merges <code>{source}</code> into <code>{target}</code>.
            </span>
          )}
          {!already && nothing && (
            <span className="small">
              Nothing to merge: <code>{source}</code> is already in <code>{target}</code>.
            </span>
          )}
          {!source && (
            <span className="small">
              {names.some((n) => n !== into) ? (
                // there are some, but none to propose: say why
                <>
                  Every branch is already in <code>{into}</code> or has its merge request: push a new one first.
                </>
              ) : (
                "Nothing to merge yet: push another branch first."
              )}
            </span>
          )}
        </>
      }
      side={
        <>
          <PeopleChoice projectId={ctx.p.id} label="Reviewers" people={reviewers} onChange={setReviewers} leaveOut={user ? [user.id] : []} />
          <PeopleChoice projectId={ctx.p.id} label="Assignees" people={assignees} onChange={setAssignees} />
          <MilestoneFact ctx={ctx} current={milestone} canEdit onChange={setMilestone} />
          {stackable.length > 0 && (
            <Choice label="Stack on" hint={below && "It goes into that one's branch, and merges after it."}>
              <Select
                label="Stack on"
                value={below ? stackOn : ""}
                onChange={setStackOn}
                options={[{ value: "", label: "Nothing" }, ...stackable.map((t) => ({ value: String(t.iid), label: `!${t.iid} ${t.title}`, hint: t.branch }))]}
              />
            </Choice>
          )}
          <Choice label="On merge">
            <Switch checked={removeSource} onChange={setRemoveSource}>
              Delete the source branch
            </Switch>
            <Switch checked={squash} onChange={setSquash}>
              Squash its commits
            </Switch>
          </Choice>
          <Choice label="Draft">
            <Switch checked={draft} onChange={setDraft}>
              Not ready to merge
            </Switch>
          </Choice>
        </>
      }
      after={source && target && !same && <ChangesPreview ctx={ctx} from={target} to={source} />}
    >
      <Field label="Title">
        <input className="create-name" value={title} onChange={(e) => setTitle(e.target.value)} placeholder="What it changes" />
      </Field>
      <MarkdownField
        projectId={ctx.p.id}
        rows={11}
        value={description}
        onChange={setDescription}
        template={<TemplatePicker projectId={ctx.p.id} kind="merge_request" description={description} setDescription={setDescription} />}
      />
    </CreatePage>
  );
}

/** What a new merge request would bring: its commits and its diff. */
function ChangesPreview({ ctx, from, to }: { ctx: Ctx; from: string; to: string }) {
  const q = useQuery({
    queryKey: ["compare", ctx.p.id, from, to],
    queryFn: () => api.get<S["CompareResponse"]>(`${ctx.base}/compare${qs({ from, to, limit: 1 })}`),
  });
  return (
    <section className="stack new-mr-preview">
      <h2 className="section-title">Changes</h2>
      <Q q={q}>
        {(c) =>
          c.commits.length === 0 ? (
            <Empty>
              <code>{to}</code> has nothing that is not already in <code>{from}</code>.
            </Empty>
          ) : (
            <div className="stack">
              <CommitList ctx={ctx} list={c.commits} />
              <PagedDiff web={ctx.web} url={(offset) => `${ctx.base}/compare${qs({ from, to, offset })}`} pick={(v) => (v as S["CompareResponse"]).diff} />
            </div>
          )
        }
      </Q>
    </section>
  );
}

type Tab = "overview" | "commits" | "diffs";


export function MergeRequestPage({ ctx, iid, tab }: { ctx: Ctx; iid: number; tab: Tab }) {
  useLiveUpdates(ctx.p.id);
  const q = useQuery({ queryKey: keys.mr(ctx.p.id, iid), queryFn: () => fetchers.mr(ctx.p.id, iid) });
  usePageTitle(q.data && `${q.data.title} · Merge request !${iid}`);
  // the readiness card's own questions (Readiness, same keys), asked with the merge request
  // rather than once it is shown: the overview comes in one piece, where the card used to
  // push all below it down as it came (half a phone's screen)
  const open = tab === "overview" && (q.data?.state ?? "opened") === "opened";
  const path = `/projects/${ctx.p.id}/merge_requests/${iid}`;
  const status = useQuery({ queryKey: ["mr", ctx.p.id, iid, "status"], queryFn: () => api.get<S["MergeStatus"]>(`${path}/merge_status`), enabled: open });
  const pipes = useQuery({ queryKey: ["mr-pipelines", ctx.p.id, iid], queryFn: () => api.get<S["PipelineSummary"][]>(`${path}/pipelines`), enabled: open });
  // and its pipeline's jobs, which the card lists
  const ciIid = pipes.data?.find((x) => !isSystemPipeline(x))?.iid;
  const jobs = useQuery({ ...pipelineQuery(ctx.p.id, ciIid ?? 0), enabled: open && ciIid != null });
  // and what it does to the Smart View's blocks, whatever its state: its card is over the description
  // (its diff, where a line says who still reads what goes, waits for it by itself)
  const waiting = useWaiting(useMrBlocks(ctx, tab === "commits" ? undefined : iid));
  const owners = useMrCodeOwners(ctx, tab === "overview" ? iid : undefined);
  const holding = tab === "overview" && (waiting || awaiting(owners) || (open && (awaiting(status) || awaiting(pipes) || (ciIid != null && awaiting(jobs)))));
  // a tab that shows stays: a loader for what comes later (a first pipeline's jobs) would take away
  // a comment being written
  const [shown, setShown] = useState<Tab>();
  if (!holding && shown !== tab) setShown(tab);
  const base = `${ctx.web}/-/merge_requests/${iid}`;
  const nav = useNavigate();
  const [panel, setPanel] = usePref("mr.panel", true);
  const narrow = useNarrow();
  const [editing, setEditing] = useState(false);
  return (
    <Q q={q}>
      {(m) => {
        if (holding && shown !== tab) return <Spinner />;
        const v = m.versions[0];
        const canEdit = m.can_edit && m.state !== "merged";
        // where the details go under (900 px and less) they take no room from the rest: always
        // there, no button hides them
        const aside = (panel || narrow) && tab === "overview";
        // what it does to the Smart View's blocks comes before what it says of itself; in one
        // column, the details first, right under what the merge box says of it
        const under = aside && narrow;
        const card = <SmartCard ctx={ctx} m={m} said={under && m.state === "opened"} aside={aside} />;
        return (
          <div className="stack" style={{ gap: 0 }}>
            <header className="mr-head">
              <div className="mr-status">
                <StateOf look={mrLook(m.state, m.draft)} />
                <span>!{m.iid}</span>
                <span aria-hidden="true">·</span>
                <span>
                  <AuthorLink x={m} /> opened {timeAgo(m.created_at)}
                </span>
                {m.updated_at !== m.created_at && (
                  <>
                    <span aria-hidden="true">·</span>
                    <span>updated {timeAgo(m.updated_at)}</span>
                  </>
                )}
              </div>
              <div className="row" style={{ alignItems: "flex-start" }}>
                <h1 className="mr-title grow">{m.title}</h1>
                {canEdit && !editing && (
                  <button
                    className="icon-btn bordered"
                    aria-label="Edit title and description"
                    title="Edit title and description"
                    onClick={() => {
                      setEditing(true);
                      // through the router: the overview, where the form is, shows
                      if (tab !== "overview") nav(base);
                    }}
                  >
                    <Pencil size={15} />
                  </button>
                )}
              </div>
              <div className="mr-route">
                <Link className="ref-chip" to={refLink(ctx.web, "tree", m.source_branch)}>
                  <GitBranch size={13} />
                  {m.source_branch}
                </Link>
                <span className="mr-route-arrow">
                  <span className="line" />
                  {v ? `${v.commits_count} commit${v.commits_count === 1 ? "" : "s"}` : ""}
                  <ArrowRight size={15} />
                </span>
                <Link className="ref-chip" to={refLink(ctx.web, "tree", m.target_branch)}>
                  <GitBranch size={13} />
                  {m.target_branch}
                </Link>
              </div>
            </header>
            <nav className="tabs mr-tabs">
              <Link to={base} className={tab === "overview" ? "active" : ""}>
                Overview
              </Link>
              <Link to={`${base}/commits`} className={tab === "commits" ? "active" : ""}>
                Commits <span className="tab-count">{v?.commits_count ?? 0}</span>
              </Link>
              <Link to={`${base}/diffs`} className={tab === "diffs" ? "active" : ""}>
                Changes <span className="tab-count">{v?.files_count ?? 0}</span>
                {v && <DiffBar add={v.additions} del={v.deletions} />}
              </Link>
              <span className="grow" />
              {tab === "overview" && !narrow && (
                <button className="icon-btn" onClick={() => setPanel(!panel)} aria-pressed={panel} title={panel ? "Hide details panel" : "Show details panel"} aria-label="Toggle details panel">
                  {panel ? <PanelRightClose size={16} /> : <PanelRightOpen size={16} />}
                </button>
              )}
            </nav>
            {/* readiness and details belong to the overview; commits and changes get the full width */}
            <div className={`mr-layout ${aside ? "with-panel" : ""} ${tab === "diffs" ? "wide" : ""}`}>
              <div className="mr-main">
                {tab === "overview" && <Overview ctx={ctx} m={m} card={!under && card} editing={editing && canEdit} setEditing={setEditing} />}
                {tab === "commits" && <MrCommits ctx={ctx} iid={iid} />}
                {tab === "diffs" && <Changes ctx={ctx} m={m} />}
              </div>
              {aside && <MrAside ctx={ctx} m={m} card={under && card} />}
            </div>
          </div>
        );
      }}
    </Q>
  );
}

/** Five squares, green for additions and red for deletions, in proportion. */
function DiffBar({ add, del }: { add: number; del: number }) {
  const total = add + del;
  const greens = total === 0 ? 0 : Math.max(add > 0 ? 1 : 0, Math.min(del > 0 ? 4 : 5, Math.round((5 * add) / total)));
  const reds = total === 0 ? 0 : 5 - greens;
  return (
    <span className="diff-bar" role="img" aria-label={`${add} additions, ${del} deletions`} title={`+${add} −${del}`}>
      {Array.from({ length: 5 }, (_, i) => (
        <span key={i} className={i < greens ? "add" : i < greens + reds ? "del" : ""} />
      ))}
    </span>
  );
}

function useNotes(ctx: Ctx, iid: number, version?: number) {
  return useQuery({
    queryKey: ["mr", ctx.p.id, iid, "notes", version ?? "latest"],
    queryFn: () => api.get<S["NoteDto"][]>(`/projects/${ctx.p.id}/merge_requests/${iid}/notes${qs({ version })}`),
  });
}

/** Pipelines of this MR (MR and branch pipelines), newest first. */
function useMrPipelines(ctx: Ctx, m: S["MrDetail"]) {
  useCiLive(ctx.p.id);
  return useQuery({
    queryKey: ["mr-pipelines", ctx.p.id, m.iid],
    queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${ctx.p.id}/merge_requests/${m.iid}/pipelines`),
  });
}

function Overview({ ctx, m, card, editing, setEditing }: { ctx: Ctx; m: S["MrDetail"]; card: ReactNode; editing: boolean; setEditing: (e: boolean) => void }) {
  const notes = useNotes(ctx, m.iid);
  const qc = useQueryClient();
  const refresh = () => qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  return (
    <div className="stack" style={{ gap: 28 }}>
      <StackMap ctx={ctx} m={m} />
      {card}
      {editing ? (
        <EditMr
          projectId={ctx.p.id}
          m={m}
          path={path}
          done={() => {
            setEditing(false);
            refresh();
          }}
        />
      ) : (
        <section className="mr-description markdown" aria-label="Description">
          {m.description ? <Markdown html={m.description_html} /> : <p className="muted">No description.</p>}
        </section>
      )}
      <ReactionBar base={path} />
      <MrTestSummary ctx={ctx} iid={m.iid} />
      <MrCoverage ctx={ctx} iid={m.iid} target={m.target_branch} />
      <MrSecurity ctx={ctx} iid={m.iid} />
      <Q q={notes}>{(list) => <Activity ctx={ctx} m={m} notes={list} />}</Q>
    </div>
  );
}

/** Right column: merge readiness (open MRs) or outcome, then facts and actions; `card`, what goes
 *  under the first. */
function MrAside({ ctx, m, card }: { ctx: Ctx; m: S["MrDetail"]; card: ReactNode }) {
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const act = useMrAct(ctx, m.iid);
  return (
    <aside className="mr-aside" aria-label="Merge request details">
      {m.state === "opened" ? (
        <Readiness ctx={ctx} m={m} card={card} />
      ) : (
        <>
          <section className="mr-card">
            <h2 className="mr-card-title">{m.state === "merged" ? "Merged" : "Closed"}</h2>
            <p className="small muted" style={{ margin: "6px 0 0" }}>
              {m.state === "merged" ? (
                <>
                  into <code>{m.target_branch}</code>
                  {m.merge_commit_sha && (
                    <>
                      {" "}
                      as <Link to={`${ctx.web}/-/commit/${m.merge_commit_sha}`}>{m.merge_commit_sha.slice(0, 8)}</Link>
                    </>
                  )}
                  {m.merged_at && ` · ${timeAgo(m.merged_at)}`}
                </>
              ) : (
                m.closed_at && `${timeAgo(m.closed_at)}`
              )}
            </p>
          </section>
          {card}
        </>
      )}
      <section className="mr-facts">
        <div className="fact">
          <span className="fact-label">Approvals</span>
          <div className="fact-value">
            {m.approvals.length === 0 ? (
              // merged or closed, none will come
              <span className="muted">{m.state === "opened" ? "None yet" : "No approval"}</span>
            ) : (
              <span className="avatars">
                {m.approvals.map((a) => (
                  <Avatar key={a.user_id} name={a.name || a.username} username={a.username} ok title={`${a.name || a.username} approved ${timeAgo(a.created_at)}`} />
                ))}
              </span>
            )}
            {m.can_approve &&
              (m.approved_by_me ? (
                <button className="btn small" onClick={() => act(() => api.post(`${path}/unapprove`), "Approval revoked")}>
                  Revoke
                </button>
              ) : (
                <button className="btn small primary" onClick={() => act(() => api.post(`${path}/approve`), "Approved")}>
                  Approve
                </button>
              ))}
            {m.can_approve && <RequestChanges onSubmit={async (body) => void (await act(() => api.post(`${path}/request_changes`, { body }), "Changes requested"))} />}
          </div>
        </div>
        <div className="fact">
          <span className="fact-label">Assignees</span>
          <div className="fact-value column">
            <PeopleList people={m.assignees} />
            {m.can_edit && m.state !== "merged" && (
              <PeoplePicker
                projectId={ctx.p.id}
                label="Assignees"
                selected={m.assignees}
                onChange={(ids) => act(() => api.put(path, { assignee_ids: ids }), "Assignees updated")}
                trigger={<EditPeopleButton />}
              />
            )}
          </div>
        </div>
        <div className="fact">
          <span className="fact-label">Reviewers</span>
          <div className="fact-value column">
            <ReviewerList
              reviewers={m.reviewers}
              onRerequest={m.can_edit && m.state === "opened" ? (r) => act(() => api.post(`${path}/reviewers/${r.id}/rerequest`), `Asked ${r.username} to review again`) : undefined}
            />
            {m.can_edit && m.state !== "merged" && (
              <PeoplePicker
                projectId={ctx.p.id}
                label="Reviewers"
                selected={m.reviewers}
                leaveOut={m.author_id ? [m.author_id] : []}
                onChange={(ids) => act(() => api.put(path, { reviewer_ids: ids }), "Reviewers updated")}
                trigger={<EditPeopleButton />}
              />
            )}
          </div>
        </div>
        <CodeOwnersFact ctx={ctx} m={m} />
        <BlocksFact ctx={ctx} m={m} />
        <div className="fact">
          <span className="fact-label">Versions</span>
          <div className="fact-value column">
            {m.versions.map((v) => (
              <span key={v.id} className="small">
                v{v.version} · <code>{v.head_sha.slice(0, 8)}</code> <span className="faint">{timeAgo(v.created_at)}</span>
              </span>
            ))}
          </div>
        </div>
        <div className="fact">
          <span className="fact-label">Labels</span>
          <div className="fact-value column">
            {m.labels.length === 0 ? <span className="muted">None</span> : <LabelList labels={m.labels} />}
            {ctx.p.can_push && m.state !== "merged" && (
              <LabelPicker
                projectId={ctx.p.id}
                manage={`${ctx.web}/-/labels`}
                value={m.labels.map((l) => l.name)}
                onChange={(names) => act(() => api.put(`${path}/labels`, { labels: names }), "Labels updated")}
                trigger={<EditLabelsButton />}
              />
            )}
          </div>
        </div>
        <MilestoneFact
          ctx={ctx}
          current={m.milestone_id}
          title={m.milestone_title}
          canEdit={ctx.p.can_push && m.state !== "merged"}
          onChange={(id) => act(() => api.put(path, { milestone_id: id }), "Milestone updated")}
        />
        {m.closes_issues.length > 0 && (
          <div className="fact">
            <span className="fact-label">Closes</span>
            <div className="fact-value column related-mrs">
              {m.closes_issues.map((i) => (
                <Link key={i.iid} to={`${ctx.web}/-/issues/${i.iid}`} className="related-mr" title="Closed when this merge request merges">
                  <StateMark look={issueLook(i.state)} size={14} />
                  <span className="ellipsis">{i.title}</span>
                  <span className="faint nowrap">#{i.iid}</span>
                </Link>
              ))}
            </div>
          </div>
        )}
        <StackOnFact ctx={ctx} m={m} />
        <div className="fact">
          <span className="fact-label">Author</span>
          <div className="fact-value">
            <Avatar name={authorOf(m)} username={m.author_username} />
            <AuthorLink x={m} />
            <ImportedMark x={m} />
          </div>
        </div>
        {m.can_edit && m.state !== "merged" && (
          <div className="fact">
            {m.state === "opened" ? (
              <button className="btn small" onClick={() => act(() => api.post(`${path}/close`), "Merge request closed")}>
                <GitPullRequestClosed size={14} /> Close merge request
              </button>
            ) : (
              <button className="btn small" onClick={() => act(() => api.post(`${path}/reopen`), "Merge request reopened")}>
                <RotateCcw size={14} /> Reopen merge request
              </button>
            )}
          </div>
        )}
      </section>
    </aside>
  );
}

/** Under the AI's comment that holds `/describe`'s suggestion: Apply, for
 *  whoever may edit the merge request, once; then who applied it. */
function AiDescriptionApply({ ctx, m, noteId }: { ctx: Ctx; m: S["MrDetail"]; noteId: number }) {
  const qc = useQueryClient();
  const confirm = useConfirm();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}/ai_review`;
  // one request for every comment of the page (the same key)
  const q = useQuery({ queryKey: ["mr", ctx.p.id, m.iid, "ai_review"], queryFn: () => api.get<S["AiReviewStatus"]>(path) });
  // the merge request's title and description change too
  const act = useAct(() => qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] }));
  const d = q.data?.describe;
  if (!d || d.note_id !== noteId) return null;
  if (d.applied) {
    return (
      <div className="suggestion-state small">
        <Check size={13} /> Description applied
      </div>
    );
  }
  if (!d.can_apply || !d.title) return null;
  const title = d.title;
  return (
    <button
      className="btn small primary suggestion-apply"
      onClick={async () => {
        const ok = await confirm({
          title: "Apply the suggested description?",
          body: <>The title becomes “{title}”, and the AI&apos;s description replaces the current one. The suggestion stays in this comment.</>,
          action: "Apply",
        });
        if (ok) await act(() => api.post(`${path}/description`), "Description applied");
      }}
    >
      <FileText size={14} /> Apply description
    </button>
  );
}

/** "Request changes" asks what to change: the comment goes on the timeline
 *  with the verdict, and the reviewer's state links to it. */
function RequestChanges({ onSubmit }: { onSubmit: (body: string) => Promise<void> }) {
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      label="Request changes"
      trigger={
        <button className="btn small" type="button">
          Request changes
        </button>
      }
    >
      <form
        className="request-changes"
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          await onSubmit(body.trim());
          setBusy(false);
          setBody("");
          setOpen(false);
        }}
      >
        <strong>Request changes</strong>
        <p className="small muted">Say what to change. Merging waits until you approve, or are asked to review again.</p>
        <textarea autoFocus rows={5} value={body} onChange={(e) => setBody(e.target.value)} placeholder="What should change?" aria-label="What should change" />
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <button type="button" className="btn small" onClick={() => setOpen(false)}>
            Cancel
          </button>
          <button className="btn small danger" disabled={!body.trim() || busy}>
            Request changes
          </button>
        </div>
      </form>
    </Popover>
  );
}

function EditMr({ projectId, m, path, done }: { projectId: number; m: S["MrDetail"]; path: string; done: () => void }) {
  const [title, setTitle] = useState(m.title);
  const [description, setDescription] = useState(m.description);
  const [draft, setDraft] = useState(m.draft);
  const [removeSource, setRemoveSource] = useState(m.remove_source_branch);
  const [error, setError] = useState<unknown>(null);
  return (
    <form
      className="mr-card stack"
      onSubmit={async (e) => {
        e.preventDefault();
        try {
          await api.put(path, { title, description, draft, remove_source_branch: removeSource });
          done();
        } catch (err) {
          setError(err);
        }
      }}
    >
      <ErrorBox error={error} />
      <Field label="Title">
        <input value={title} onChange={(e) => setTitle(e.target.value)} />
      </Field>
      <Field label="Description" hint="Markdown">
        <MarkdownEditor projectId={projectId} rows={8} value={description} onChange={setDescription} label="Description" />
      </Field>
      <Switch checked={draft} onChange={setDraft}>
        Draft (cannot be merged)
      </Switch>
      <Switch checked={removeSource} onChange={setRemoveSource}>
        Delete the source branch when merged
      </Switch>
      <div className="row">
        <button className="btn primary">Save</button>
        <button type="button" className="btn" onClick={done}>
          Cancel
        </button>
      </div>
    </form>
  );
}

type Check = { key: string; tone: "ok" | "warn" | "bad" | "none"; text: ReactNode; action?: ReactNode };

const METHODS: { value: S["MergeMethod"]; label: string }[] = [
  { value: "merge", label: "Merge" },
  { value: "squash", label: "Squash" },
  { value: "rebase", label: "Rebase" },
  { value: "fast_forward", label: "Fast-forward" },
];

/** What stands between this MR and a merge, and the merge itself; `card`, between the two. */
function Readiness({ ctx, m, card }: { ctx: Ctx; m: S["MrDetail"]; card: ReactNode }) {
  const qc = useQueryClient();
  const toast = useToast();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const st = useQuery({ queryKey: ["mr", ctx.p.id, m.iid, "status"], queryFn: () => api.get<S["MergeStatus"]>(`${path}/merge_status`) });
  const pipelines = useMrPipelines(ctx, m);
  // a pipeline must pass and none ran: has the branch a workflow to run one at all?
  const head = st.data?.pipeline_required && !st.data.pipeline_status && pipelines.data?.length === 0 ? st.data.head_sha : undefined;
  const workflows = useQuery({
    queryKey: ["tree", ctx.p.id, head, ".forgust/workflows"],
    queryFn: () =>
      api.get<S["TreeResponse"]>(`${ctx.base}/tree${qs({ ref: head, path: ".forgust/workflows" })}`).then(
        (t) => t.entries.length > 0,
        (e) => (e instanceof ApiError && e.status === 404 ? false : Promise.reject(e)),
      ),
    enabled: !!head,
  });
  const alerts = useMrSmart(ctx, m)?.alerts ?? [];
  const [method, setMethod] = useState<S["MergeMethod"]>(m.squash ? "squash" : "merge");
  const [removeSource, setRemoveSource] = useState(m.remove_source_branch);
  const [busy, setBusy] = useState(false);
  const act = useAct(
    () => {
      qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
      qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
    },
    { always: true },
  );
  const run = async (f: () => Promise<unknown>, done: string) => {
    setBusy(true);
    await act(f, done);
    setBusy(false);
  };
  // the checks are the page's emphasized card; what to do about them (merge, the train, auto-merge) follows
  return (
    <div className="readiness">
      <Q q={st}>
        {(s) => {
          // the merge request's CI: not an AI review or a scan run on the same commit
          const p = pipelines.data?.find((x) => !isSystemPipeline(x));
          const pstatus = s.pipeline_status ?? p?.status;
          const canRebase = s.user_can_merge && !s.fast_forward && s.conflicts.length === 0;
          // which checks there are and how they stand: shared with the rings of "Your work"
          const checks: Check[] = readinessChecks(s, p?.status, m.approvals.length).map((c): Check => {
            if (c.kind === "pipeline") {
              // required, and nothing to run one: what to do about it, for whoever can
              const none = !pstatus && workflows.data === false;
              return {
                key: c.key,
                tone: c.tone,
                text: pstatus ? `Pipeline${p ? ` #${p.iid}` : ""} ${statusLabel(pstatus)}` : none ? "A pipeline must pass, and this branch has no workflow" : "No pipeline for the latest commit",
                action: p ? (
                  <Link className="small" to={`${ctx.web}/-/pipelines/${p.iid}`}>
                    Checks
                  </Link>
                ) : (
                  none && (
                    <span className="check-actions">
                      {ctx.p.can_push && (
                        <Link className="small" to={refLink(ctx.web, "new", m.source_branch, ".forgust/workflows")}>
                          Add a workflow
                        </Link>
                      )}
                      {ctx.p.can_admin && (
                        <Link className="small" to={`${ctx.web}/-/settings/merge_requests#merge-checks`}>
                          Merge checks
                        </Link>
                      )}
                    </span>
                  )
                ),
              };
            }
            if (c.kind === "approvals")
              return { key: c.key, tone: c.tone, text: `Approved by ${m.approvals.map((a) => a.username).join(", ")}` };
            if (c.kind === "rule" && c.rule) {
              const r = c.rule;
              return {
                key: c.key,
                tone: c.tone,
                text: r.satisfied ? `${r.name} approved` : `${r.name}: ${r.required - r.given} more approval${r.required - r.given === 1 ? "" : "s"}`,
                action: (
                  <span className="mono small faint">
                    {r.given}/{r.required}
                  </span>
                ),
              };
            }
            if (c.kind === "threads")
              return { key: c.key, tone: c.tone, text: s.unresolved_threads > 0 ? `${s.unresolved_threads} open thread${s.unresolved_threads === 1 ? "" : "s"}` : "All threads resolved" };
            return s.conflicts.length > 0
              ? { key: c.key, tone: c.tone, text: <>Conflicts in {s.conflicts.map((f) => <code key={f}>{f} </code>)}</> }
              : { key: c.key, tone: c.tone, text: `No conflicts with ${m.target_branch}` };
          });
          // the target moved on since the branch left it: why one would rebase, with the button, on
          // a line of its own (beside "No conflicts" the button seemed to fix something)
          if (canRebase)
            checks.push({
              key: "behind",
              tone: "none",
              text: `New commits on ${m.target_branch}`,
              action: (
                <button
                  className="link-btn small"
                  disabled={busy}
                  title={`Puts this merge request's commits on top of ${m.target_branch}`}
                  onClick={() => run(() => api.post(`${path}/rebase`), `Rebased onto ${m.target_branch}`)}
                >
                  Rebase
                </button>
              ),
            });
          // who may merge, for one who may not: the rule, in grey under the rest, not an error
          const rule = s.user_can_merge ? undefined : s.blockers.find((b) => / merge into `[^`]+`$/.test(b));
          // nothing else stands in the way: ready, for whoever may merge it
          const ready = s.can_merge || (!!rule && s.blockers.length === 1);
          // blockers the checklist does not already show
          const other = s.blockers.filter((b) => b !== rule && !/^(there are merge conflicts|approval rule|the pipeline must succeed)/.test(b));
          const { passed, total } = readinessScore(checks);
          const left = total - passed;
          // what no check sees: it holds nothing back, but "Ready to merge" would hide it
          const care = ready ? alerts : [];
          return (
            <>
              <section className="mr-card ready-card" aria-label="Merge readiness">
                <div className="readiness-head">
                  <Ring done={passed} total={total} care={care.length > 0} title={`${passed} of ${total} checks pass`} />
                  <div className="grow">
                    <h2 className={`mr-card-title${care.length ? " care" : ""}`}>
                      {care.length === 1 ? <FactWords f={care[0]} max={1} /> : care.length ? `${care.length} things to check` : ready ? "Ready to merge" : "Not ready yet"}
                    </h2>
                    {care.length > 0 && <p className="readiness-sub">{care.length === 1 ? "Does not block the merge" : "Nothing blocks the merge"}</p>}
                    {!ready && left > 0 && (
                      <p className="readiness-sub">
                        {left} check{left === 1 ? "" : "s"} left before merging
                      </p>
                    )}
                  </div>
                </div>
                <ul className="checks">
                  {checks.map((c) => (
                    <li key={c.key} className={c.tone}>
                      <CheckIcon tone={c.tone} />
                      <span className="grow">{c.text}</span>
                      {c.action}
                    </li>
                  ))}
                  {/* unless the title says it */}
                  {care.length !== 1 &&
                    alerts.map((a) => (
                      <li key={a.kind} className="warn">
                        <CheckIcon tone="warn" />
                        <span className="grow">
                          <FactWords f={a} max={1} />
                        </span>
                      </li>
                    ))}
                </ul>
                {p && <MrJobs ctx={ctx} iid={p.iid} />}
                {other.length > 0 && (
                  <ul className="blockers">
                    {other.map((b) => (
                      <li key={b}>
                        <Ticked text={b[0].toUpperCase() + b.slice(1)} />
                      </li>
                    ))}
                  </ul>
                )}
                {rule && (
                  <p className="merge-rule">
                    <Ticked text={rule[0].toUpperCase() + rule.slice(1)} />.
                  </p>
                )}
              </section>
              {card}
              {m.auto_merge_user ? (
                <div className="auto-merge-on">
                  <Clock3 size={15} />
                  <span className="grow">
                    Set to auto-merge by <strong>{m.auto_merge_user.name || m.auto_merge_user.username}</strong>: merges into <code>{m.target_branch}</code> when every check passes
                    {m.auto_merge_method && m.auto_merge_method !== "merge" ? ` (${m.auto_merge_method.replace("_", "-")})` : ""}.
                  </span>
                  {(s.user_can_merge || m.can_edit) && (
                    <button className="btn small" disabled={busy} onClick={() => run(() => api.del(`${path}/auto_merge`), "Auto-merge canceled")}>
                      Cancel
                    </button>
                  )}
                </div>
              ) : s.train_position != null ? (
                <div className="auto-merge-on">
                  <Clock3 size={15} />
                  <span className="grow">
                    {s.train_position === 1 ? (
                      <>Merges next: first on the <code>{m.target_branch}</code> merge train.</>
                    ) : (
                      <>
                        Number {s.train_position} on the <code>{m.target_branch}</code> merge train: tested on top of the {s.train_position - 1} ahead of it.
                      </>
                    )}
                  </span>
                  {(s.user_can_merge || m.can_edit) && (
                    <button className="btn small" disabled={busy} onClick={() => run(() => api.del(`${path}/merge_train`), "Removed from the merge train")}>
                      Remove
                    </button>
                  )}
                </div>
              ) : s.user_can_merge && s.merge_trains_enabled ? (
                <div className="merge-box">
                  {/* the train tests the very commit that lands: a merge commit, one squashed commit,
                      or the MR's commits rebased onto what is ahead (rebase and fast-forward alike) */}
                  <span className="fact-label">Method</span>
                  <Segmented
                    label="Merge method"
                    value={method === "fast_forward" ? "rebase" : method}
                    onChange={setMethod}
                    options={METHODS.filter((o) => o.value !== "fast_forward")}
                  />
                  <Switch checked={removeSource} onChange={setRemoveSource}>
                    Delete <code>{m.source_branch}</code> after
                  </Switch>
                  {(() => {
                    // as the server: the train runs the pipeline, everything else must be ready
                    const blockers = s.blockers.filter((b) => !b.startsWith("the pipeline must succeed"));
                    const broken = pstatus === "failed" || pstatus === "canceled";
                    const why = broken
                      ? `The pipeline ${pstatus}: push a fix first.`
                      : blockers.length > 0
                        ? `Not ready: ${blockers.join("; ")}.`
                        : null;
                    return (
                      <>
                        <button
                          className="btn primary block"
                          aria-busy={busy}
                          disabled={busy || why != null}
                          onClick={() => run(
                              () =>
                                api.post(`${path}/merge_train`, {
                                  squash: method === "squash",
                                  rebase: method === "rebase" || method === "fast_forward",
                                  remove_source_branch: removeSource,
                                }),
                              "Added to the merge train",
                            )}
                          title="Tests this merge request on top of the ones queued ahead of it, then merges it in turn"
                        >
                          <Clock3 size={15} /> {busy ? "Working…" : "Add to merge train"}
                        </button>
                        {why && <p className="small muted train-why">{why}</p>}
                      </>
                    );
                  })()}
                </div>
              ) : s.user_can_merge && (
                <div className="merge-box">
                  <span className="fact-label">Method</span>
                  <Segmented
                    label="Merge method"
                    value={method}
                    onChange={setMethod}
                    options={METHODS.map((o) => (o.value === "fast_forward" && !s.fast_forward ? { ...o, disabled: true, hint: `Rebase first: ${m.target_branch} has new commits` } : o))}
                  />
                  <Switch checked={removeSource} onChange={setRemoveSource}>
                    Delete <code>{m.source_branch}</code> after
                  </Switch>
                  {(() => {
                    const ffBlocked = method === "fast_forward" && !s.fast_forward;
                    const waiting = pstatus != null && isActive(pstatus);
                    // the head of the version shown, not the live branch: the server refuses if they differ
                    const reviewed = m.versions[0]?.head_sha ?? s.head_sha;
                    const merge = () => run(() => api.post(`${path}/merge`, { method, sha: reviewed, remove_source_branch: removeSource }), `Merged into ${m.target_branch}`);
                    // waiting for a pipeline, approvals or threads: merge once they pass
                    const auto = () =>
                      run(async () => {
                        const r = await api.post<S["AutoMergeResult"]>(`${path}/auto_merge`, { method, sha: reviewed, remove_source_branch: removeSource });
                        if (r.outcome === "merged") toast.ok(`Merged into ${m.target_branch}`);
                      }, "Set to auto-merge");
                    if (s.can_merge && !waiting) {
                      return (
                        <button className="btn primary block" aria-busy={busy} disabled={busy || ffBlocked} onClick={merge}>
                          {busy ? "Working…" : `Merge into ${m.target_branch}`}
                        </button>
                      );
                    }
                    return (
                      <>
                        <button className="btn primary block" aria-busy={busy} disabled={busy || ffBlocked || s.conflicts.length > 0 || m.draft} onClick={auto} title="Merges as you once every check passes; new commits or a failed pipeline cancel it">
                          <Clock3 size={15} /> {busy ? "Working…" : "Set to auto-merge"}
                        </button>
                        {s.can_merge && (
                          <button className="link-btn small" disabled={busy || ffBlocked} onClick={merge}>
                            Merge now, without waiting for the pipeline
                          </button>
                        )}
                      </>
                    );
                  })()}
                </div>
              )}
            </>
          );
        }}
      </Q>
    </div>
  );
}

/** The latest pipeline's jobs at a glance (name, status, duration), like
 *  GitHub's checks: open when something failed or still runs. */
function MrJobs({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const q = usePipeline(ctx, iid);
  const [open, setOpen] = useState<boolean | null>(null);
  const jobs = (q.data?.jobs ?? []).filter((j) => !j.retried).sort((a, b) => a.depth - b.depth || a.id - b.id);
  if (jobs.length === 0) return null;
  const count = (f: (s: string) => boolean) => jobs.filter((j) => f(j.status)).length;
  const failed = count((s) => s === "failed");
  const running = count((s) => isActive(s));
  const parts = [
    [count((s) => s === "success"), "passed"],
    [failed, "failed"],
    [running, "running"],
    [count((s) => s === "manual"), "manual"],
    [count((s) => s === "skipped" || s === "canceled"), "skipped"],
  ].filter(([n]) => n) as [number, string][];
  const shown = open ?? (failed > 0 || running > 0);
  return (
    <div className="mr-jobs">
      <button type="button" className="mr-jobs-toggle" aria-expanded={shown} onClick={() => setOpen(!shown)}>
        {shown ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        <span className="grow">
          {jobs.length} job{jobs.length === 1 ? "" : "s"}
          <span className="muted"> · {parts.map(([n, w]) => `${n} ${w}`).join(", ")}</span>
        </span>
      </button>
      {shown && (
        <ul className="mr-jobs-list">
          {jobs.map((j) => (
            <li key={j.id}>
              <StatusIcon status={j.status} size={14} />
              <Link className="grow ellipsis" to={`${ctx.web}/-/jobs/${j.id}`} title={`${j.name}: ${statusLabel(j.status)}`}>
                {j.name}
              </Link>
              <span className="mono small muted nowrap">{j.duration != null ? <Lasted of={j} /> : isActive(j.status) ? "…" : ""}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function CheckIcon({ tone }: { tone: Check["tone"] }) {
  if (tone === "ok") return <CheckCircle2 size={16} className="check-icon ok" aria-label="passes" />;
  if (tone === "bad") return <XCircle size={16} className="check-icon bad" aria-label="blocks the merge" />;
  if (tone === "warn") return <CircleAlert size={16} className="check-icon warn" aria-label="needs attention" />;
  return <Circle size={16} className="check-icon none" aria-hidden="true" />;
}

/**
 * A comment with its replies. Code threads (`boxed`) are framed, with their
 * file and line, open/resolved state and a resolve control.
 */
function Thread({ ctx, m, root, replies, boxed }: { ctx: Ctx; m: S["MrDetail"]; root: S["NoteDto"]; replies: S["NoteDto"][]; boxed?: boolean }) {
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const { user } = useSession();
  const [reply, setReply] = useState("");
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<unknown>(null);
  // the comment of the thread being edited, and what it says meanwhile
  const [editing, setEditing] = useState<number | null>(null);
  const [draft, setDraft] = useState("");
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
    // a reviewer's reply counts as their review (what waits for them changes)
    qc.invalidateQueries({ queryKey: ["work"] });
  };
  const send = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await api.post(`${path}/notes`, { body: reply, parent_id: root.id });
      setReply("");
      setOpen(false);
      refresh();
    } catch (err) {
      setError(err);
    }
  };
  const resolvable = root.new_line != null || root.old_line != null;
  const file = root.position?.new_path ?? root.new_path;
  const line = root.position?.new_line ?? root.new_line ?? root.old_line;
  // a comment on several lines (numbers as written, on the version it was made on)
  const start = root.start_new_line ?? root.start_old_line;
  const end = root.start_new_line != null ? root.new_line : root.old_line;
  const span = start != null && end != null && start !== end ? `lines ${start}–${end}` : null;
  return (
    <div id={`note_${root.id}`} className={`thread ${boxed ? "boxed" : "plain"} ${root.resolved_at ? "resolved" : ""} ${root.review ? "review" : ""} ${root.internal ? "internal" : ""}`}>
      {root.review === "requested_changes" && (
        <div className="thread-review">
          <FileWarning size={13} /> Requested changes
        </div>
      )}
      {!boxed && span && <div className="thread-span small muted">On {span}</div>}
      {boxed && (
        <div className="thread-head">
          <span className={`thread-state ${root.resolved_at ? "resolved" : "open"}`}>{root.resolved_at ? "Resolved" : "Open thread"}</span>
          {file && (
            <Link className="mono small" to={`${ctx.web}/-/merge_requests/${m.iid}/diffs`}>
              {file}:{span ? span.replace("lines ", "") : line}
            </Link>
          )}
          {root.outdated && <Badge>outdated</Badge>}
          {root.internal && <InternalMark />}
          <span className="grow" />
          {resolvable && (
            <button
              className="btn small"
              onClick={async () => {
                await api.post(`${path}/notes/${root.id}/resolve`, { resolved: !root.resolved_at }).catch(setError);
                refresh();
              }}
            >
              {root.resolved_at ? "Unresolve" : "Resolve thread"}
            </button>
          )}
        </div>
      )}
      <div className="thread-notes">
        {[root, ...replies].map((n) => (
          <div key={n.id} className="note">
            {(boxed || n.id !== root.id) && <Avatar name={noteAuthor(n)} username={n.author_username} />}
            <div className="grow" style={{ minWidth: 0 }}>
              <div className="note-meta">
                <strong>
                  <AuthorLink x={n} name />
                </strong>{" "}
                {n.author_bot && <Badge>bot</Badge>} <span className="faint">{timeAgo(n.created_at)}</span>
                {/* a code thread shows its own in its head; replies to an internal thread are internal too */}
                {n.internal && (n.id === root.id ? !boxed : !root.internal) && <InternalMark />}
                <ImportedMark x={n} />
                {/* as on an issue: its author edits it; they, or a Maintainer, delete it */}
                {user?.id === n.author_id && editing !== n.id && (
                  <button className="link-btn small" onClick={() => (setDraft(n.body), setEditing(n.id))}>
                    Edit
                  </button>
                )}
                {(user?.id === n.author_id || ctx.p.can_admin) && (
                  <button
                    className="link-btn small danger"
                    aria-label="Delete comment"
                    onClick={async () => {
                      if (!(await confirm({ title: "Delete this comment?", action: "Delete comment", danger: true }))) return;
                      await api.del(`${path}/notes/${n.id}`).catch(setError);
                      refresh();
                    }}
                  >
                    Delete
                  </button>
                )}
              </div>
              {editing === n.id ? (
                <form
                  className="stack"
                  style={{ gap: 6 }}
                  onSubmit={async (e) => {
                    e.preventDefault();
                    try {
                      await api.put(`${path}/notes/${n.id}`, { body: draft });
                      setEditing(null);
                      refresh();
                    } catch (err) {
                      toast.error(err);
                    }
                  }}
                >
                  <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={draft} onChange={setDraft} label="Edit comment" />
                  <div className="row">
                    <button className="btn primary small" disabled={!draft.trim()}>
                      Save
                    </button>
                    <button type="button" className="btn small" onClick={() => setEditing(null)}>
                      Cancel
                    </button>
                  </div>
                </form>
              ) : (
                <Markdown className="markdown" html={n.body_html} />
              )}
              <ReactionBar base={path} noteId={n.id} />
              {n.author_bot && <AiDescriptionApply ctx={ctx} m={m} noteId={n.id} />}
              {hasSuggestion(n.body) &&
                (n.suggestion_applied_sha ? (
                  <div className="suggestion-state small">
                    <Check size={13} /> Applied in{" "}
                    <Link to={`${ctx.web}/-/commit/${n.suggestion_applied_sha}`} className="mono">
                      {n.suggestion_applied_sha.slice(0, 8)}
                    </Link>
                  </div>
                ) : (
                  ctx.p.can_write_repository &&
                  m.state === "opened" &&
                  !root.outdated &&
                  root.new_line != null && (
                    <button
                      className="btn small primary suggestion-apply"
                      onClick={async () => {
                        try {
                          await api.post(`${path}/notes/${n.id}/apply_suggestion`);
                          toast.ok(`Suggestion committed to ${m.source_branch}`);
                        } catch (e) {
                          toast.error(e);
                        }
                        refresh();
                      }}
                    >
                      <FileDiff size={14} /> Apply suggestion
                    </button>
                  )
                ))}
            </div>
          </div>
        ))}
        <ErrorBox error={error} />
        {open ? (
          <form className="stack" style={{ gap: 6 }} onSubmit={send}>
            <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={reply} onChange={setReply} placeholder={root.internal ? "Reply internally…" : "Reply…"} label="Reply" commands="merge_request" />
            <div className="row">
              <button className="btn primary small" disabled={!reply.trim()}>
                Reply
              </button>
              <button type="button" className="btn small" onClick={() => setOpen(false)}>
                Cancel
              </button>
            </div>
          </form>
        ) : (
          <div>
            <button className="link-btn small" onClick={() => setOpen(true)}>
              Reply
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

/** A comment carrying a ```suggestion block (what the server can apply). */
function hasSuggestion(body: string) {
  return /^\s*```suggestion(:-\d+\+\d+)?\s*$/m.test(body);
}

function threadsOf(notes: S["NoteDto"][]) {
  const roots = notes.filter((n) => !n.parent_id);
  const replies = new Map<number, S["NoteDto"][]>();
  for (const n of notes) if (n.parent_id) replies.set(n.parent_id, [...(replies.get(n.parent_id) ?? []), n]);
  return { roots, replies };
}

function Activity({ ctx, m, notes }: { ctx: Ctx; m: S["MrDetail"]; notes: S["NoteDto"][] }) {
  const qc = useQueryClient();
  const [body, setBody] = useState("");
  const [internal, setInternal] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [filter, setFilter] = usePref<"all" | "comments" | "history">("mr.activity", "all");
  const pipelines = useMrPipelines(ctx, m);
  const labels = useLabels(ctx.p.id);
  const milestones = useMilestones(ctx.p.id, "all");
  const { roots, replies } = threadsOf(notes);
  // `close`: closes it (true) or reopens it (false) after the comment, if any, as an issue's box does
  const send = async (close?: boolean) => {
    const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
    try {
      if (body.trim()) await api.post(`${path}/notes`, { body, internal });
      if (close != null) await api.post(`${path}/${close ? "close" : "reopen"}`);
      setBody("");
      setInternal(false);
      setError(null);
      // History hides comments: back to everything, so the new one shows
      if (filter === "history" && body.trim()) setFilter("all");
      qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
      if (close != null) qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
      // a reviewer's comment counts as their review (what waits for them changes)
      qc.invalidateQueries({ queryKey: ["work"] });
    } catch (err) {
      setError(err);
    }
  };

  const entries: LogEntry[] = [];
  // one person's changes within a minute: a line for each list they changed (mergeRuns)
  for (const n of mergeRuns(roots)) {
    const who = <strong>{n.author_username ? <UserLink username={n.author_username} /> : "Forgust"}</strong>;
    if (n.system) {
      if (filter === "comments") continue;
      const ev = systemEvent(n.body);
      const text = <SystemText body={n.body} web={ctx.web} labels={labels.data} milestones={milestones.data} />;
      entries.push({ at: n.created_at, key: `n${n.id}`, icon: ev.icon, tone: ev.tone, body: <span>{who} {text}</span> });
      continue;
    }
    if (filter === "history") continue;
    const code = n.new_line != null || n.old_line != null;
    entries.push({
      at: n.created_at,
      key: `n${n.id}`,
      icon: code ? <MessageSquare size={12} /> : n.review ? <FileWarning size={12} /> : <Avatar name={noteAuthor(n)} username={n.author_username} />,
      tone: code ? (n.resolved_at ? "" : "warn") : n.review ? "bad" : "avatar",
      boxed: code,
      body: <Thread ctx={ctx} m={m} root={n} replies={replies.get(n.id) ?? []} boxed={code} />,
    });
  }
  if (filter !== "comments")
    for (const p of pipelines.data ?? [])
      entries.push({
        at: p.created_at,
        key: `p${p.id}`,
        icon: <StatusIcon status={p.status} size={14} />,
        tone: "plain",
        body: (
          <span>
            <Link to={`${ctx.web}/-/pipelines/${p.iid}`} className="strong-link">
              Pipeline #{p.iid}
            </Link>{" "}
            {statusLabel(p.status)}
            <span className="muted">
              {" "}
              · <code>{p.sha.slice(0, 8)}</code>
              {p.duration != null && (
                <>
                  {" "}
                  · <Lasted of={p} />
                </>
              )}
            </span>
          </span>
        ),
      });
  entries.sort((a, b) => a.at.localeCompare(b.at));

  return (
    <section className="activity" aria-label="Activity">
      <div className="activity-head">
        <h2>Activity</h2>
        <span className="rule" />
        <Segmented
          label="Show"
          value={filter}
          onChange={setFilter}
          options={[
            { value: "all", label: "All" },
            { value: "comments", label: "Comments" },
            { value: "history", label: "History" },
          ]}
        />
      </div>
      <Timeline entries={entries} />
      <form
        className="composer"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <ErrorBox error={error} />
        <MarkdownEditor projectId={ctx.p.id} rows={3} placeholder={internal ? "Leave an internal comment" : "Leave a comment"} value={body} onChange={setBody} label="Comment" commands="merge_request" />
        <div className="row wrap" style={{ justifyContent: "flex-end" }}>
          {m.can_comment_internal && <InternalToggle grow checked={internal} onChange={setInternal} />}
          {m.can_edit && m.state !== "merged" && (
            <button type="button" className="btn" onClick={() => send(m.state === "opened")}>
              {m.state === "opened" ? (body.trim() ? "Close with comment" : "Close merge request") : body.trim() ? "Reopen with comment" : "Reopen merge request"}
            </button>
          )}
          <button className="btn primary" disabled={!body.trim()}>
            Comment
          </button>
        </div>
      </form>
    </section>
  );
}

/** Who owns the changed files (CODEOWNERS), whether they approved, and a
 *  way to ask the ones who are not reviewers yet. */
function CodeOwnersFact({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const co = useMrCodeOwners(ctx, m.iid).data;
  const askToReview = useAskToReview(ctx, m, "Code owners asked to review");
  if (!co?.file || co.sections.length === 0) return null;
  return (
    <div className="fact">
      <span className="fact-label">Code owners</span>
      <div className="fact-value column">
        {co.sections.map((s) => (
          <div key={s.name} className="small" title={s.files.join("\n")}>
            <strong>{s.name || "Default"}</strong>
            {s.optional ? <span className="faint"> (optional)</span> : co.approval_required && <span className="faint"> ({s.approved_by.length}/{Math.min(s.approvals_required, Math.max(s.owners.length, 1))} approved)</span>}
            {": "}
            {s.owners.length === 0 ? <span className="faint">no eligible owner</span> : s.owners.map((o) => (
              <span key={o} className={s.approved_by.includes(o) ? "ic-ok" : undefined}>
                @{o}{" "}
              </span>
            ))}
            <span className="faint">· {s.files.length} file{s.files.length === 1 ? "" : "s"}</span>
          </div>
        ))}
        {m.can_edit && m.state === "opened" && co.suggested_reviewers.length > 0 && (
          <button className="btn small wrap" onClick={() => askToReview(co.suggested_reviewers)}>
            {askWords(co.suggested_reviewers)}
          </button>
        )}
      </div>
    </div>
  );
}

/** The Smart View's blocks the merge request changes, the most changed first, with the faces of who
 *  knows them, and a way to ask them to review it (unless CODEOWNERS says who does: its own button). */
function BlocksFact({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const mb = useMrBlocks(ctx, m.iid).data;
  const co = useMrCodeOwners(ctx, m.iid).data;
  const askToReview = useAskToReview(ctx, m);
  if (!mb?.blocks.length) return null;
  const ask = offered(mb, co);
  const to = smartTo(ctx, m);
  const shown = mb.blocks.slice(0, 6);
  return (
    <div className="fact">
      <span className="fact-label">Blocks changed</span>
      <div className="fact-value column">
        {shown.map(({ block: b, files }) => (
          <div key={b.id} className="block-line">
            <Link className="block-chip" to={to(b.id)} title={`${plural(files, "file")} changed${b.description ? `. ${b.description}` : ""}`}>
              <ChipName b={b} />
            </Link>
            <BlockFaces b={b} max={2} />
          </div>
        ))}
        {mb.blocks.length > shown.length && (
          <Link className="small" to={to()}>
            and {mb.blocks.length - shown.length} more
          </Link>
        )}
        {m.can_edit && m.state === "opened" && !ask.owners && ask.people.length > 0 && (
          <button className="btn small wrap" onClick={() => askToReview(ask.people)}>
            {askWords(ask.people)}
          </button>
        )}
      </div>
    </div>
  );
}

function MrCommits({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const q = useQuery({ queryKey: ["mr", ctx.p.id, iid, "commits"], queryFn: () => api.get<S["CommitInfo"][]>(`/projects/${ctx.p.id}/merge_requests/${iid}/commits`) });
  const signatures = useSignatures(ctx, q.data?.map((c) => c.id) ?? []);
  return (
    <Q q={q}>
      {(list) => (
        <div className="list commit-list">
          {list.map((c) => (
            <CommitRow key={c.id} ctx={ctx} c={c} signature={signatures[c.id]} />
          ))}
        </div>
      )}
    </Q>
  );
}

function Changes({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const qc = useQueryClient();
  const latest = m.versions[0]?.version ?? 1;
  const [version, setVersion] = useState(latest);
  const [from, setFrom] = useState<number | "">("");
  const notes = useNotes(ctx, m.iid, version);
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  // the lines a coverage report of this version's head marks
  const cov = useQuery({
    queryKey: ["mr-coverage", ctx.p.id, m.iid, version],
    queryFn: () => api.get<S["MrLineCoverage"]>(`${path}/coverage${qs({ version })}`),
  });
  const coverage: Coverage | undefined = useMemo(
    () => (cov.data?.files.length ? new Map(cov.data.files.map((f) => [f.path, new Map(f.lines.map((n, i) => [n, f.hits[i]]))])) : undefined),
    [cov.data],
  );

  const { threads, outdated, unresolved, replies } = useMemo(() => {
    const t = new Map<LineKey, ReactNode>();
    const unresolved = new Set<LineKey>();
    const out: S["NoteDto"][] = [];
    const { roots, replies } = threadsOf(notes.data ?? []);
    for (const n of roots) {
      if (n.system || (n.new_line == null && n.old_line == null)) continue;
      const pos = n.position;
      if (!pos) {
        out.push(n);
        continue;
      }
      const key = pos.new_line != null ? lineKey(pos.new_path ?? "", "n", pos.new_line) : lineKey(pos.old_path ?? "", "o", pos.old_line ?? 0);
      const node = <Thread ctx={ctx} m={m} root={n} replies={replies.get(n.id) ?? []} boxed />;
      if (!n.resolved_at) unresolved.add(key);
      t.set(key, t.has(key) ? (
        <>
          {t.get(key)}
          {node}
        </>
      ) : node);
    }
    return { threads: t, outdated: out, unresolved, replies };
  }, [notes.data, m]);

  // stable between renders: the diff view re-flattens its rows when it changes
  const review: Review | undefined = useMemo(
    () =>
      from === ""
        ? {
            threads,
            unresolved,
            composer: (_key, pos: NewComment, close) => (
              <Composer projectId={ctx.p.id} path={path} version={version} pos={pos} canInternal={m.can_comment_internal} close={close} onDone={() => {
                  qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
                  // a reviewer's line comment counts as their review
                  qc.invalidateQueries({ queryKey: ["work"] });
                }}
              />
            ),
          }
        : undefined,
    [from, threads, unresolved, version, path, ctx.p.id, m.iid, m.can_comment_internal, qc],
  );

  // who still reads what the latest version takes away from its base: the only ones the Smart View
  // compares
  const smart = useMrSmart(ctx, m);
  const waiting = useWaiting(useMrBlocks(ctx, m.iid));
  const says: Says | undefined = useMemo(() => {
    if (!smart || from !== "" || version !== latest) return undefined;
    return (f) => {
      const at = stillRead(smart, f);
      return at && { line: at.line, node: <StillRead blocks={at.blocks} to={smartTo(ctx, m)} /> };
    };
  }, [smart, from, version, latest, ctx.web, m.iid]);

  return (
    <div className="stack">
      <div className="row wrap small">
        <span>Compare</span>
        <Select
          style={{ width: "auto" }}
          value={String(from)}
          onChange={(v) => setFrom(v === "" ? "" : Number(v))}
          label="Base version"
          options={[
            { value: "", label: `${m.target_branch} (base)` },
            ...m.versions.filter((v) => v.version < version).map((v) => ({ value: String(v.version), label: `version ${v.version}` })),
          ]}
        />
        <span>and</span>
        <Select
          style={{ width: "auto" }}
          value={String(version)}
          onChange={(v) => setVersion(Number(v))}
          label="Version"
          options={m.versions.map((v) => ({ value: String(v.version), label: `version ${v.version}${v.version === latest ? " (latest)" : ""}` }))}
        />
        {from !== "" && <span className="muted">Comments are shown when comparing against the base.</span>}
        {coverage && cov.data?.pipeline_iid != null && (
          <span className="cov-legend muted">
            <span className="dot ic-ok" aria-hidden="true" />
            covered
            <span className="dot ic-danger" aria-hidden="true" />
            not covered
            <span className="faint">·</span>
            <Link to={`${ctx.web}/-/pipelines/${cov.data.pipeline_iid}`}>pipeline #{cov.data.pipeline_iid}</Link>
          </span>
        )}
      </div>
      {outdated.length > 0 && (
        <details className="card card-body">
          <summary>{outdated.length} outdated thread(s): their lines changed in this version</summary>
          <div className="stack" style={{ marginTop: 10 }}>
            {outdated.map((n) => (
              <Thread key={n.id} ctx={ctx} m={m} root={n} replies={replies.get(n.id) ?? []} boxed />
            ))}
          </div>
        </details>
      )}
      <PagedDiff web={ctx.web} url={(offset) => `${path}/diff${qs({ version, from_version: from === "" ? undefined : from, offset })}`} review={review} coverage={coverage} says={says} hold={waiting} />
    </div>
  );
}

function Composer({
  projectId,
  path,
  version,
  pos,
  canInternal,
  close,
  onDone,
}: {
  projectId: number;
  path: string;
  version: number;
  pos: NewComment;
  canInternal: boolean;
  close: () => void;
  onDone: () => void;
}) {
  const [body, setBody] = useState("");
  const [internal, setInternal] = useState(false);
  const [error, setError] = useState<unknown>(null);
  return (
    <form
      className="thread stack"
      style={{ gap: 6 }}
      onSubmit={async (e) => {
        e.preventDefault();
        try {
          const { text: _text, above: _above, ...position } = pos;
          await api.post(`${path}/notes`, { body, internal, position: { version, ...position } });
          close();
          onDone();
        } catch (err) {
          setError(err instanceof ApiError ? err : String(err));
        }
      }}
    >
      <ErrorBox error={error} />
      {(pos.start_new_line != null || pos.start_old_line != null) && (
        <span className="small muted">
          Commenting on lines {pos.start_new_line ?? pos.start_old_line}–{pos.new_line ?? pos.old_line}
        </span>
      )}
      <MarkdownEditor projectId={projectId} autoFocus rows={3} value={body} onChange={setBody} placeholder="Comment on this line" label="Line comment" commands="merge_request" />
      {canInternal && <InternalToggle checked={internal} onChange={setInternal} />}
      <div className="row">
        <button className="btn primary small" disabled={!body.trim()}>
          Comment
        </button>
        {pos.new_line != null && pos.text != null && (
          <button
            type="button"
            className="btn small"
            title="Propose new content for this line; the author applies it with one click"
            onClick={() => setBody((b) => `${b}${b && !b.endsWith("\n") ? "\n" : ""}\`\`\`suggestion${pos.above ? `:-${pos.above}+0` : ""}\n${pos.text}\n\`\`\`\n`)}
          >
            <FileDiff size={14} /> Suggest a change
          </button>
        )}
        <button type="button" className="btn small" onClick={close}>
          Cancel
        </button>
      </div>
    </form>
  );
}
