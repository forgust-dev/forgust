import { useEffect, useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api, ApiError, plural, qs, refLink, timeAgo, type S } from "../../api/client";
import { useSession } from "../../session";
import { awaiting, AuthorLink, Avatar, Badge, Empty, ErrorBox, Field, FilterTabs, ImportedMark, InternalMark, InternalToggle, ListHead, PathCode, Q, SearchField, Spinner, UserLink, authorOf, noteAuthor, useDebounced, useNamed } from "../../components/ui";
import { MarkdownEditor } from "../../components/MarkdownEditor";
import { TemplatePicker } from "../../components/templates";
import { StateMark, StateOf, issueLook, mrLook } from "../../components/states";
import { EditLabelsButton, LabelList, LabelPicker, MilestoneChip, SystemText, useLabels } from "../../components/labels";
import { EditPeopleButton, PeopleAvatars, PeopleList, PeoplePicker, ReviewerList } from "../../components/people";
import { Popover, Segmented, Select, Switch } from "../../components/controls";
import { ArrowRight, Check, CheckCircle2, ChevronDown, ChevronRight, Circle, CircleAlert, Clock3, FileDiff, Dot, GitBranch, GitCommitHorizontal, GitMerge, MessageSquare, Milestone as MilestoneIcon, Plus, FileWarning, Tag, PanelRightClose, PanelRightOpen, Pencil, RotateCcw, X, XCircle } from "lucide-react";
import { fetchers, keys, usePrefetch } from "../../prefetch";
import { StatusIcon, duration, isActive, statusLabel } from "./ci/Status";
import { isSystemPipeline, pipelineQuery, usePipeline } from "./ci/Pipelines";
import { usePref } from "../../shell/theme";
import { useAct, useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { useCiLive, useProjectEvents } from "../../shell/live";
import { PagedDiff, lineKey, type Coverage, type LineKey, type NewComment, type Review } from "./Diff";
import { CommitList, CommitRow } from "./History";
import { useSignatures } from "./Signatures";
import type { Ctx } from "./Project";
import { MilestoneFact, useMilestones } from "./Milestones";
import { ReactionBar } from "../../components/Reactions";
import { MrCoverage, MrTestSummary } from "./ci/Tests";
import { MrSecurity } from "./Security";
import { StackChip, StackMap, RecentBranchBanner, StackOnFact, useStackTargets } from "./MrStack";
import { useBranches } from "./Code";
import { Markdown } from "../../components/Markdown";
import { Ring } from "../../components/decide";
import { readinessChecks, readinessScore } from "../../components/readiness";
import { Timeline, type LogEntry } from "../../components/timeline";
import { CONTRACT_KIND, LINK_VERB, blockTitle, whoKnows } from "./blocks";
import { chapterTitle } from "./mapHistory";
import { usePageTitle } from "../../shell/title";

/** Invalidate MR queries when the server reports a change (shared SSE stream). */
export function useLiveUpdates(projectId: number) {
  const qc = useQueryClient();
  useProjectEvents(projectId, (ev) => {
    if (ev.type === "merge_request") {
      qc.invalidateQueries({ queryKey: ["mr", projectId, ev.iid] });
      qc.invalidateQueries({ queryKey: ["mrs", projectId] });
    }
    // a push to a source branch arrives as a merge_request event; one to a target
    // branch only changes whether MRs can merge: refresh just their status
    if (ev.type === "push") qc.invalidateQueries({ predicate: (q) => q.queryKey[0] === "mr" && q.queryKey[1] === projectId && q.queryKey[3] === "status" });
    // a Smart View map came in: the blocks a merge request changes are read from it
    if (ev.type === "smart_view") qc.invalidateQueries({ predicate: (q) => q.queryKey[0] === "mr" && q.queryKey[1] === projectId && q.queryKey[3] === "blocks" });
  });
}


export function MergeRequestList({ ctx }: { ctx: Ctx }) {
  const [state, setState] = useState<"opened" | "merged" | "closed" | "all">("opened");
  const [search, setSearch] = useState("");
  // a request once typing pauses, not per key
  const term = useDebounced(search, 250);
  const q = useQuery({
    queryKey: ["mrs", ctx.p.id, state, term],
    queryFn: () => api.get<S["MrListItem"][]>(`/projects/${ctx.p.id}/merge_requests${qs({ state, search: term, per_page: 100 })}`),
  });
  const counts = useQuery({
    queryKey: ["mrs", ctx.p.id, "count", term],
    queryFn: () => api.get<S["MrCount"]>(`/projects/${ctx.p.id}/merge_requests_count${qs({ search: term })}`),
  });
  const c = counts.data;
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed("Merge requests");
  const newMr = ctx.p.can_push && (
    <Link className="btn primary" to={`${ctx.web}/-/merge_requests/new`}>
      New merge request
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
          <SearchField value={search} onChange={setSearch} placeholder="Filter by title or branch" />
          {named && newMr}
        </div>
      </div>
      {state === "opened" && <RecentBranchBanner ctx={ctx} />}
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>
              {search ? <>No merge request matches “{search}”.</> : state === "opened" ? <>No open merge requests. Push a branch and open one to start a review.</> : <>No {state === "all" ? "" : `${state} `}merge requests.</>}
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
                      <LabelList labels={m.labels} />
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

export function NewMergeRequest({ ctx }: { ctx: Ctx }) {
  const nav = useNavigate();
  const [params] = useSearchParams();
  const branches = useBranches(ctx);
  const [source, setSource] = useState(params.get("source") ?? "");
  const [target, setTarget] = useState(params.get("target") ?? ctx.p.default_branch ?? "");
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [draft, setDraft] = useState(false);
  const [squash, setSquash] = useState(false);
  const [removeSource, setRemoveSource] = useState(true);
  const [stackOn, setStackOn] = useState(params.get("stack_on") ?? "");
  const [error, setError] = useState<unknown>(null);
  const names = (branches.data ?? []).map((b) => b.name);
  const stackTargets = useStackTargets(ctx).filter((t) => t.branch !== source);
  const below = stackTargets.find((t) => String(t.iid) === stackOn);
  useEffect(() => {
    if (below) setTarget(below.branch);
  }, [below?.branch]);
  useEffect(() => {
    if (!source && names.length) setSource(names.find((n) => n !== target) ?? "");
  }, [names.length]);
  useEffect(() => {
    if (!title && source) setTitle(source.replace(/^.*\//, "").replace(/[-_]/g, " ").replace(/^./, (c) => c.toUpperCase()));
  }, [source]);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    try {
      const m = await api.post<S["MergeRequest"]>(`/projects/${ctx.p.id}/merge_requests`, {
        source_branch: source,
        target_branch: target,
        title,
        description,
        draft,
        squash,
        remove_source_branch: removeSource,
        stack_on_iid: below ? below.iid : undefined,
      });
      nav(`${ctx.web}/-/merge_requests/${m.iid}`);
    } catch (err) {
      setError(err);
    }
  };
  return (
    <div className="stack list-page">
      <ListHead title="New merge request" sub="Propose merging the changes of one branch into another." />
      <form className="stack" style={{ maxWidth: 760 }} onSubmit={submit}>
        <ErrorBox error={error} />
        <div className="grid2">
          <Field label="Source branch">
            <Select value={source} onChange={setSource} placeholder="Choose a branch" options={names.map((n) => ({ value: n, label: n }))} />
          </Field>
          <Field label="Target branch">
            <Select value={target} onChange={setTarget} disabled={!!below} options={names.map((n) => ({ value: n, label: n }))} />
          </Field>
        </div>
        {stackTargets.length > 0 && (
          <Field label="Stack on" hint="Build on another open merge request: this one targets its branch and merges after it.">
            <Select
              value={stackOn}
              onChange={setStackOn}
              options={[{ value: "", label: "Nothing (a standalone merge request)" }, ...stackTargets.map((t) => ({ value: String(t.iid), label: `!${t.iid} ${t.title} (${t.branch})` }))]}
            />
          </Field>
        )}
        <Field label="Title">
          <input value={title} onChange={(e) => setTitle(e.target.value)} />
        </Field>
        <Field label="Description" hint="Markdown">
          <div className="stack" style={{ gap: 6 }}>
            <TemplatePicker projectId={ctx.p.id} kind="merge_request" description={description} setDescription={setDescription} />
            <MarkdownEditor projectId={ctx.p.id} rows={8} value={description} onChange={setDescription} label="Description" />
          </div>
        </Field>
        <div className="row wrap" style={{ gap: 20 }}>
          <label className="check">
            <input type="checkbox" checked={draft} onChange={(e) => setDraft(e.target.checked)} />
            Draft (cannot be merged yet)
          </label>
          <label className="check">
            <input type="checkbox" checked={squash} onChange={(e) => setSquash(e.target.checked)} />
            Squash commits when merging
          </label>
          <label className="check">
            <input type="checkbox" checked={removeSource} onChange={(e) => setRemoveSource(e.target.checked)} />
            Delete the source branch when merged
          </label>
        </div>
        <div>
          <button className="btn primary large" disabled={!source || !target || source === target || !title}>
            Create merge request
          </button>
        </div>
      </form>
      {source && target && source !== target && <ChangesPreview ctx={ctx} from={target} to={source} />}
    </div>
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
              <PagedDiff url={(offset) => `${ctx.base}/compare${qs({ from, to, offset })}`} pick={(v) => (v as S["CompareResponse"]).diff} />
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
  const holding = open && (awaiting(status) || awaiting(pipes) || (ciIid != null && awaiting(jobs)));
  const base = `${ctx.web}/-/merge_requests/${iid}`;
  const nav = useNavigate();
  const [panel, setPanel] = usePref("mr.panel", true);
  const [editing, setEditing] = useState(false);
  return (
    <Q q={q}>
      {(m) => {
        if (holding) return <Spinner />;
        const v = m.versions[0];
        const canEdit = m.can_edit && m.state !== "merged";
        const aside = panel && tab === "overview";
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
              {tab === "overview" && (
                <button className="icon-btn" onClick={() => setPanel(!panel)} aria-pressed={panel} title={panel ? "Hide details panel" : "Show details panel"} aria-label="Toggle details panel">
                  {panel ? <PanelRightClose size={16} /> : <PanelRightOpen size={16} />}
                </button>
              )}
            </nav>
            {/* readiness and details belong to the overview; commits and changes get the full width */}
            <div className={`mr-layout ${aside ? "with-panel" : ""} ${tab === "diffs" ? "wide" : ""}`}>
              <div className="mr-main">
                {tab === "overview" && <Overview ctx={ctx} m={m} editing={editing && canEdit} setEditing={setEditing} />}
                {tab === "commits" && <MrCommits ctx={ctx} iid={iid} />}
                {tab === "diffs" && <Changes ctx={ctx} m={m} />}
              </div>
              {aside && <MrAside ctx={ctx} m={m} />}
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

function Overview({ ctx, m, editing, setEditing }: { ctx: Ctx; m: S["MrDetail"]; editing: boolean; setEditing: (e: boolean) => void }) {
  const notes = useNotes(ctx, m.iid);
  const qc = useQueryClient();
  const refresh = () => qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  return (
    <div className="stack" style={{ gap: 28 }}>
      <StackMap ctx={ctx} m={m} />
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

/** Right column: merge readiness (open MRs) or outcome, then facts and actions. */
function MrAside({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const qc = useQueryClient();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const act = useAct(() => {
    qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
    qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
    // a review given or asked changes what waits for whom: Home, and the menu's "N to review"
    qc.invalidateQueries({ queryKey: ["work"] });
  });
  return (
    <aside className="mr-aside" aria-label="Merge request details">
      {m.state === "opened" ? (
        <Readiness ctx={ctx} m={m} />
      ) : (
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
      )}
      <section className="mr-facts">
        <div className="fact">
          <span className="fact-label">Approvals</span>
          <div className="fact-value">
            {m.approvals.length === 0 ? (
              <span className="muted">None yet</span>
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
        <AiReviewFact ctx={ctx} m={m} />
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
                onChange={(ids) => act(() => api.put(path, { reviewer_ids: ids }), "Reviewers updated")}
                trigger={<EditPeopleButton />}
              />
            )}
          </div>
        </div>
        <CodeOwnersFact
          ctx={ctx}
          iid={m.iid}
          canEdit={m.can_edit && m.state === "opened"}
          onAsk={(ids) => act(() => api.put(path, { reviewer_ids: [...m.reviewers.map((r) => r.id), ...ids] }), "Code owners asked to review")}
        />
        <BlocksFact
          ctx={ctx}
          m={m}
          canEdit={m.can_edit && m.state === "opened"}
          onAsk={(ids) => act(() => api.put(path, { reviewer_ids: [...m.reviewers.map((r) => r.id), ...ids] }), "Asked to review")}
        />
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
                Close merge request
              </button>
            ) : (
              <button className="btn small" onClick={() => act(() => api.post(`${path}/reopen`), "Merge request reopened")}>
                Reopen
              </button>
            )}
          </div>
        )}
      </section>
    </aside>
  );
}

const AI_REVIEW_STATE: Record<string, string> = {
  pending: "Reviewing…",
  outdated: "Reviewed an older version",
  failed: "Failed",
};

/** AI review: the latest review of this merge request, and asking for one. */
function AiReviewFact({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const qc = useQueryClient();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}/ai_review`;
  const key = ["mr", ctx.p.id, m.iid, "ai_review"];
  const q = useQuery({
    queryKey: key,
    queryFn: () => api.get<S["AiReviewStatus"]>(path),
    // the run's end also comes as a merge request event; this covers a missed one
    refetchInterval: (query) => (query.state.data?.latest?.state === "pending" ? 15_000 : false),
  });
  const act = useAct(() => qc.invalidateQueries({ queryKey: key }));
  const s = q.data;
  if (!s || (!s.available && !s.latest)) return null;
  const r = s.latest;
  const pending = r?.state === "pending";
  // each line comment opens a thread (the summary is always posted)
  const threads = (n: number) => (n > 0 ? `${n} thread${n === 1 ? "" : "s"}` : r?.incremental ? "No new threads" : "No threads, summary only");
  const label = !r
    ? "Not reviewed yet"
    : r.state === "posted"
      ? `${threads(r.comments_posted)}${r.current ? "" : " on an older version"}`
      : (AI_REVIEW_STATE[r.state] ?? r.state);
  return (
    <div className="fact">
      <span className="fact-label">AI review</span>
      <div className="fact-value column">
        <span className={r?.state === "failed" ? "small" : "small muted"}>
          {r ? <Link to={`${ctx.web}/-/pipelines/${r.pipeline_iid}`}>{label}</Link> : label}
          {r?.finished_at && ` · ${timeAgo(r.finished_at)}`}
        </span>
        {r?.state === "failed" && r.error && <span className="small faint">{r.error}</span>}
        {s.can_request && (
          <button
            className="btn small"
            disabled={pending}
            title={s.endpoint ? `Sends the changes to ${s.endpoint}` : undefined}
            onClick={() => act(() => api.post(path), "AI review requested")}
          >
            {!r || r.state === "failed" ? "Request AI review" : r.current ? "Review again" : "Review new changes"}
          </button>
        )}
      </div>
    </div>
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
  { value: "fast_forward", label: "FF" },
];

/** What stands between this MR and a merge, and the merge itself. */
function Readiness({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const qc = useQueryClient();
  const toast = useToast();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const st = useQuery({ queryKey: ["mr", ctx.p.id, m.iid, "status"], queryFn: () => api.get<S["MergeStatus"]>(`${path}/merge_status`) });
  const pipelines = useMrPipelines(ctx, m);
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
          const checks: Check[] = readinessChecks(s, p?.status).map((c): Check => {
            if (c.kind === "pipeline")
              return {
                key: c.key,
                tone: c.tone,
                text: pstatus ? `Pipeline${p ? ` #${p.iid}` : ""} ${statusLabel(pstatus)}` : "No pipeline for the latest commit",
                action: p && (
                  <Link className="small" to={`${ctx.web}/-/pipelines/${p.iid}`}>
                    Checks
                  </Link>
                ),
              };
            if (c.kind === "approvals")
              return { key: c.key, tone: c.tone, text: m.approvals.length ? `Approved by ${m.approvals.map((a) => a.username).join(", ")}` : "No approval required" };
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
              : {
                  key: c.key,
                  tone: c.tone,
                  text: `No conflicts with ${m.target_branch}`,
                  action: canRebase && (
                    <button className="link-btn small" disabled={busy} onClick={() => run(() => api.post(`${path}/rebase`), `Rebased onto ${m.target_branch}`)}>
                      Rebase
                    </button>
                  ),
                };
          });
          // blockers the checklist does not already show
          const other = s.blockers.filter((b) => !/^(there are merge conflicts|approval rule|the pipeline must succeed)/.test(b));
          const { passed, total } = readinessScore(checks);
          const left = total - passed;
          return (
            <>
              <section className="mr-card ready-card" aria-label="Merge readiness">
                <div className="readiness-head">
                  <Ring done={passed} total={total} title={`${passed} of ${total} checks pass`} />
                  <div className="grow">
                    <h2 className="mr-card-title">{s.can_merge ? "Ready to merge" : "Not ready yet"}</h2>
                    {!s.can_merge && left > 0 && (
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
                </ul>
                {p && <MrJobs ctx={ctx} iid={p.iid} />}
                {other.length > 0 && (
                  <ul className="blockers">
                    {other.map((b) => (
                      <li key={b}>{b[0].toUpperCase() + b.slice(1)}</li>
                    ))}
                  </ul>
                )}
              </section>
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
                    options={METHODS.map((o) => (o.value === "fast_forward" && !s.fast_forward ? { ...o, disabled: true, hint: `Rebase first: ${m.target_branch} has moved` } : o))}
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
  const jobs = (q.data?.jobs ?? []).filter((j) => !j.retried).sort((a, b) => a.stage_idx - b.stage_idx || a.id - b.id);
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
              <Link className="grow ellipsis" to={j.bridge && j.downstream ? `/${j.downstream.project_path}/-/pipelines/${j.downstream.iid}` : `${ctx.web}/-/jobs/${j.id}`} title={`${j.name}: ${statusLabel(j.status)}`}>
                {j.name}
              </Link>
              <span className="faint small nowrap hide-narrow">{j.stage}</span>
              <span className="mono small muted nowrap">{j.duration != null ? duration(j.duration) : isActive(j.status) ? "…" : ""}</span>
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
                {user?.id === n.author_id && (
                  <button
                    className="link-btn small danger"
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
              <Markdown className="markdown" html={n.body_html} />
              <ReactionBar base={path} noteId={n.id} />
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

/** Icon and wording for a system note. */
export function systemEvent(body: string): { icon: ReactNode; tone: string } {
  if (body.startsWith("merged")) return { icon: <GitMerge size={12} />, tone: "merged" };
  if (body === "approved") return { icon: <Check size={12} />, tone: "ok-solid" };
  if (body.startsWith("added version")) return { icon: <GitCommitHorizontal size={12} />, tone: "" };
  if (body === "closed") return { icon: <X size={12} />, tone: "bad" };
  if (body === "reopened") return { icon: <RotateCcw size={12} />, tone: "" };
  if (body.startsWith("added ~") || body.startsWith("removed ~")) return { icon: <Tag size={12} />, tone: "" };
  if (body.startsWith("changed milestone") || body.startsWith("removed milestone")) return { icon: <MilestoneIcon size={12} />, tone: "" };
  if (body === "requested changes") return { icon: <FileWarning size={12} />, tone: "bad" };
  return { icon: <Dot size={12} />, tone: "" };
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
  const send = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await api.post(`/projects/${ctx.p.id}/merge_requests/${m.iid}/notes`, { body, internal });
      setBody("");
      setInternal(false);
      // History hides comments: back to everything, so the new one shows
      if (filter === "history") setFilter("all");
      qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] });
      // a reviewer's comment counts as their review (what waits for them changes)
      qc.invalidateQueries({ queryKey: ["work"] });
    } catch (err) {
      setError(err);
    }
  };

  const entries: LogEntry[] = [];
  for (const n of roots) {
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
              {p.duration != null && ` · ${duration(p.duration)}`}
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
      <form className="composer" onSubmit={send}>
        <ErrorBox error={error} />
        <MarkdownEditor projectId={ctx.p.id} rows={3} placeholder={internal ? "Leave an internal comment" : "Leave a comment"} value={body} onChange={setBody} label="Comment" commands="merge_request" />
        <div className="row wrap" style={{ justifyContent: "flex-end" }}>
          {m.can_comment_internal && <InternalToggle grow checked={internal} onChange={setInternal} />}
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
function CodeOwnersFact({ ctx, iid, canEdit, onAsk }: { ctx: Ctx; iid: number; canEdit: boolean; onAsk: (ids: number[]) => void }) {
  const q = useQuery({
    queryKey: ["mr", ctx.p.id, iid, "code-owners"],
    queryFn: () => api.get<S["CodeOwners"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/code_owners`),
    enabled: ctx.p.can_read_code,
  });
  const co = q.data;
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
        {canEdit && co.suggested_reviewers.length > 0 && (
          <button className="btn small" onClick={() => onAsk(co.suggested_reviewers.map((u) => u.id))}>
            Ask {co.suggested_reviewers.map((u) => `@${u.username}`).join(", ")} to review
          </button>
        )}
      </div>
    </div>
  );
}

/** The Smart View's blocks the merge request changes, who knows them, and a way to ask them to
 *  review it; in the Smart View, lit up. */
function BlocksFact({ ctx, m, canEdit, onAsk }: { ctx: Ctx; m: S["MrDetail"]; canEdit: boolean; onAsk: (ids: number[]) => void }) {
  const head = m.versions.reduce<S["MrDetail"]["versions"][number] | undefined>((a, v) => (!a || v.version > a.version ? v : a), undefined)?.head_sha;
  const q = useQuery({
    queryKey: ["mr", ctx.p.id, m.iid, "blocks", head],
    queryFn: () => api.get<S["MrBlocks"]>(`/projects/${ctx.p.id}/merge_requests/${m.iid}/blocks`),
    enabled: ctx.p.can_read_code && !!head,
    staleTime: 60_000,
  });
  // who CODEOWNERS has it suggest already is asked by its own button (same query as its fact)
  const co = useQuery({
    queryKey: ["mr", ctx.p.id, m.iid, "code-owners"],
    queryFn: () => api.get<S["CodeOwners"]>(`/projects/${ctx.p.id}/merge_requests/${m.iid}/code_owners`),
    enabled: ctx.p.can_read_code,
  });
  const mb = q.data;
  if (!mb) return null;
  const changes = mb.changes && <MapChangesFact ctx={ctx} m={m} c={mb.changes} />;
  if (!mb.blocks.length) return changes ?? null;
  const owners = new Set((co.data?.sections.length ? co.data.suggested_reviewers : []).map((u) => u.id));
  const ask = mb.suggested_reviewers.filter((u) => !owners.has(u.id));
  const smart = (extra: Record<string, string>) => `${ctx.web}/-/smart_view${qs({ mr: m.iid, ...extra })}`;
  const shown = mb.blocks.slice(0, 6);
  return (
    <>
    <div className="fact">
      <span className="fact-label">Blocks</span>
      <div className="fact-value column">
        {shown.map(({ block: b, files }) => {
          const who = whoKnows(b, 2);
          return (
            <div key={b.id} className="small" title={b.description ?? undefined}>
              <Link to={smart({ block: b.id })}>{blockTitle(b)}</Link>
              <span className="faint">
                {" "}
                · {files} file{files === 1 ? "" : "s"}
                {who.length > 0 && ` · ${who.join(", ")}`}
              </span>
            </div>
          );
        })}
        {mb.blocks.length > shown.length && <span className="small faint">and {mb.blocks.length - shown.length} more</span>}
        <Link className="small" to={smart({})}>
          See them in the Smart View
        </Link>
        {canEdit && ask.length > 0 && (
          <button className="btn small" onClick={() => onAsk(ask.map((u) => u.id))}>
            Ask {ask.map((u) => `@${u.username}`).join(", ")} to review
          </button>
        )}
      </div>
    </div>
    {changes}
    </>
  );
}

/** What the merge request changes to the Smart View's map: blocks and links that come or go
 *  through the files it changes, then what its migrations do to a database, then the contracts it
 *  changes (an API's description, a `.proto`, a GraphQL schema) and who reads them; and, never cut,
 *  the migrations already there it changes. Nothing when its architecture stays as it is. */
function MapChangesFact({ ctx, m, c }: { ctx: Ctx; m: S["MrDetail"]; c: S["MapChanges"] }) {
  // eight lines, the others on asking: none is hidden for good
  const [all, setAll] = useState(false);
  const lines: ReactNode[] = [];
  const at = (id: string) => <Link to={`${ctx.web}/-/smart_view${qs({ mr: m.iid, block: id })}`}>{id}</Link>;
  for (const b of c.blocks_added) lines.push(<div key={`a${b.id}`} className="small">Adds the block {at(b.id)}</div>);
  for (const b of c.blocks_removed) lines.push(<div key={`r${b.id}`} className="small">Removes the block <b>{b.id}</b></div>);
  for (const r of c.blocks_renamed) lines.push(<div key={`n${r.to.id}`} className="small">Renames the block <b>{chapterTitle(r.from)}</b> to {at(r.to.id)}</div>);
  for (const ch of c.blocks_changed) {
    // its kind when that changes, else its role: one compared with the same, never with the other
    const [is, was] = ch.block.kind !== ch.kind_before ? [ch.block.kind, ch.kind_before] : [ch.block.role ?? "no role", ch.role_before ?? "no role"];
    lines.push(<div key={`c${ch.block.id}`} className="small">{at(ch.block.id)} becomes {is}, from {was}</div>);
  }
  for (const l of c.links_added) lines.push(<div key={`la ${l.from} ${l.kind} ${l.to}`} className="small" title={`Read in ${l.via}`}>{at(l.from)} now {LINK_VERB[l.kind]} {at(l.to)}</div>);
  for (const l of c.links_removed) lines.push(<div key={`lr ${l.from} ${l.kind} ${l.to}`} className="small" title={`Read in ${l.via}`}>{at(l.from)} no longer {LINK_VERB[l.kind]} {at(l.to)}</div>);
  // a database's next, a line a folder: a column dropped is told whatever else changes
  for (const g of c.migrations) if (g.done.length || g.more || g.unread) lines.push(<MigrationsChange key={`m${g.path}`} g={g} at={at} />);
  // the contracts last: a change to many (a `.proto` and the OpenAPI files generated from it) would
  // leave the blocks out of the eight lines
  for (const k of c.contracts) lines.push(<ContractChange key={`k${k.path}`} k={k} at={at} />);
  const alert = <MigrationsAlert groups={c.migrations} />;
  if (!lines.length && !c.migrations.some((g) => g.edited.length || g.removed.length)) return null;
  const shown = all ? lines : lines.slice(0, 8);
  return (
    <div className="fact">
      <span className="fact-label">Map changes</span>
      <div className="fact-value column">
        {shown}
        {lines.length > shown.length && (
          <button type="button" className="link-btn small" onClick={() => setAll(true)}>
            and {lines.length - shown.length} more
          </button>
        )}
        {alert}
      </div>
    </div>
  );
}

/** One thing migrations do to a database, in words: `Drops the column users.email`. */
function dbChange(d: S["MapDbChange"]): ReactNode {
  const name = <PathCode text={d.name} at="." />;
  const col = <PathCode text={`${d.name}.${d.column ?? ""}`} at="." />;
  const to = <PathCode text={d.to ?? ""} at="." />;
  switch (d.what) {
    case "create_table": return <>Creates the table {name}</>;
    case "drop_table": return <>Drops the table {name}</>;
    case "recreate_table": return <>Recreates the table {name}</>;
    case "rename_table": return <>Renames the table {name} to {to}</>;
    case "create_view": return <>Creates the view {name}</>;
    case "drop_view": return <>Drops the view {name}</>;
    case "change_view": return <>Changes the view {name}</>;
    case "add_column": return <>Adds the column {col}</>;
    case "drop_column": return <>Drops the column {col}</>;
    case "rename_column": return <>Renames the column {col} to {to}</>;
    case "change_column": return d.to ? <>Changes the type of {col} to {to}</> : <>Changes the column {col}</>;
    case "require_column": return <>Makes {col} required</>;
    case "add_value": return <>Adds the value {to} to the type {name}</>;
    case "rename_value": return <>Renames the value {d.column} of the type {name} to {to}</>;
    case "delete_rows": return <>Deletes rows of {name}</>;
    case "update_rows": return <>Updates rows of {name}</>;
    case "insert_rows": return <>Inserts rows into {name}</>;
  }
}

/** Several of a kind, counted: `Creates 4 tables`. */
const DB_COUNTED: Record<S["MapDbWhat"], (n: number) => string> = {
  create_table: (n) => `Creates ${n} tables`,
  drop_table: (n) => `Drops ${n} tables`,
  recreate_table: (n) => `Recreates ${n} tables`,
  rename_table: (n) => `Renames ${n} tables`,
  create_view: (n) => `Creates ${n} views`,
  drop_view: (n) => `Drops ${n} views`,
  change_view: (n) => `Changes ${n} views`,
  add_column: (n) => `Adds ${n} columns`,
  drop_column: (n) => `Drops ${n} columns`,
  rename_column: (n) => `Renames ${n} columns`,
  change_column: (n) => `Changes ${n} columns`,
  require_column: (n) => `Makes ${n} columns required`,
  add_value: (n) => `Adds ${n} values`,
  rename_value: (n) => `Renames ${n} values`,
  delete_rows: (n) => `Deletes rows of ${n} tables`,
  update_rows: (n) => `Updates rows of ${n} tables`,
  insert_rows: (n) => `Inserts rows into ${n} tables`,
};

/** What a merge request's migrations do to a database: its folder, then a row a change, what goes
 *  or changes first, each named (code reading the database counts on it), then what comes, counted
 *  by kind; the statements assay does not read; and the block that runs them. */
function MigrationsChange({ g, at }: { g: S["MapMigrationsChange"]; at: (id: string) => ReactNode }) {
  const SHOWN = 3;
  const rows: ReactNode[] = [];
  // a folder of migrations that comes with it: a database of its own
  if (g.how === "added") rows.push(<Change key="f">Adds the database</Change>);
  const away = g.done.filter((d) => d.takes_away);
  away.slice(0, SHOWN).forEach((d, i) => rows.push(<Change key={`r${i}`} away>{dbChange(d)}</Change>));
  if (away.length > SHOWN) rows.push(<Change key="r+" away>{plural(away.length - SHOWN, "more change")}</Change>);
  // what comes, a row a kind in the order they first come
  const kinds = new Map<S["MapDbWhat"], S["MapDbChange"][]>();
  for (const d of g.done.filter((d) => !d.takes_away)) kinds.set(d.what, [...(kinds.get(d.what) ?? []), d]);
  [...kinds].forEach(([what, of]) => rows.push(<Change key={what}>{of.length === 1 ? dbChange(of[0]) : DB_COUNTED[what](of.length)}</Change>));
  if (g.more > 0) rows.push(<Change key="a+">{plural(g.more, "more change")}</Change>);
  return (
    <div className="map-change">
      <div className="map-change-head">
        <Badge>Database</Badge> <PathCode text={g.path} />
      </div>
      {rows.length > 0 && <ul>{rows}</ul>}
      {g.unread > 0 && <div className="faint">{plural(g.unread, "statement")} not read</div>}
      {g.readers.length > 0 && <div className="faint">Run by {andList(g.readers.map(at))}</div>}
    </div>
  );
}

/** A row of what a merge request does to a contract or a database: what takes something away (code
 *  reading it may count on it) marked as needing care, what adds with a plus. */
function Change({ away, children }: { away?: boolean; children: ReactNode }) {
  return (
    <li className={away ? "away" : undefined}>
      {away ? <CircleAlert size={13} role="img" aria-label="Needs care:" /> : <Plus size={13} aria-hidden />}
      <span>{children}</span>
    </li>
  );
}

/** The migrations already there that a merge request changes or removes, a row each, which the eight
 *  never cut: a database that ran them does not run them again. */
function MigrationsAlert({ groups }: { groups: S["MapMigrationsChange"][] }) {
  const of = (list: "edited" | "removed", more: "more_edited" | "more_removed") => {
    // by their path in their folder: `0001_init.sql`, `2021-08-16-004209_fix/up.sql`
    const names = groups.flatMap((g) => g[list].map((p) => (p.startsWith(`${g.path}/`) ? p.slice(g.path.length + 1) : p)));
    return { names, n: names.length + groups.reduce((sum, g) => sum + g[more], 0) };
  };
  const which = ({ names, n }: { names: string[]; n: number }) => {
    if (n === 1) return <>the migration <PathCode text={names[0]} /></>;
    const named: ReactNode[] = names.slice(0, 2).map((p) => <PathCode key={p} text={p} />);
    if (n > named.length) named.push(`${n - named.length} more`);
    return <>{n} migrations ({andList(named)})</>;
  };
  const parts: ReactNode[] = [];
  const edited = of("edited", "more_edited");
  if (edited.n > 0) {
    const it = edited.n === 1 ? "it" : "them";
    parts.push(<>Changes {which(edited)} already there: a database that ran {it} does not run {it} again</>);
  }
  const removed = of("removed", "more_removed");
  if (removed.n > 0) {
    const [it, they] = removed.n === 1 ? ["it", "it"] : ["them", "they"];
    parts.push(<>Removes {which(removed)} already there: a database that ran {it} keeps what {they} did</>);
  }
  if (!parts.length) return null;
  return (
    <div className="map-change migrations-alert">
      <ul>
        {parts.map((p, i) => (
          <Change key={i} away>
            {p}
          </Change>
        ))}
      </ul>
    </div>
  );
}

/** What a contract's types are called: an OpenAPI description's schemas; a `.proto`'s messages
 *  and enums, a GraphQL schema's types. */
const TYPES_WORD: Record<S["MapContractKind"], string> = { openapi: "schema", proto: "type", graphql: "type" };

/** An element of a contract, named: `GET /pets`, `rpc Payments.Charge`, the schema `Pet`, the
 *  type `Order.Line`, the field `Pet.name`. */
function contractElement(e: S["MapContractElement"], of: S["MapContractKind"]): ReactNode {
  if (e.kind === "operation") return <PathCode text={e.name} />;
  // a narrow column breaks a nested name after its dots, never inside a field's number
  const name = (e.schema ? `${e.schema}.${e.name}` : e.name).replace(" = ", "\u00a0=\u00a0");
  return (
    <>
      the {e.kind === "schema" ? TYPES_WORD[of] : e.kind} <PathCode text={name} at="." />
    </>
  );
}

/** Words as a sentence lists them: "a, b and c". */
const andList = (items: ReactNode[]) =>
  items.map((n, i) => (
    <span key={i}>
      {i > 0 && (i === items.length - 1 ? " and " : ", ")}
      {n}
    </span>
  ));

/** What a merge request changes to a contract: its kind and file, then a row a change, what it
 *  removes first, each named (a reader may count on it), then its operations added, named, and the
 *  rest it adds in one row, counted; and the blocks that read it. */
function ContractChange({ k, at }: { k: S["MapContractChange"]; at: (id: string) => ReactNode }) {
  const SHOWN = 3;
  const rows: ReactNode[] = [];
  if (k.how === "removed") rows.push(<Change key="f" away>Removes the file</Change>);
  if (k.how === "added") rows.push(<Change key="f">Adds the file</Change>);
  if (k.how === "changed") {
    k.removed.slice(0, SHOWN).forEach((e, i) => rows.push(<Change key={`r${i}`} away>Removes {contractElement(e, k.kind)}</Change>));
    const more = k.removed.length - Math.min(k.removed.length, SHOWN) + k.more_removed;
    if (more > 0) rows.push(<Change key="r+" away>Removes {more} more</Change>);
    const ops = k.added.filter((e) => e.kind === "operation");
    ops.slice(0, SHOWN).forEach((e, i) => rows.push(<Change key={`o${i}`}>Adds {contractElement(e, k.kind)}</Change>));
    const rest: ReactNode[] = [];
    if (ops.length > SHOWN) rest.push(plural(ops.length - SHOWN, "more operation"));
    for (const kind of ["schema", "field", "value"] as const) {
      const of = k.added.filter((e) => e.kind === kind);
      if (of.length === 1) rest.push(contractElement(of[0], k.kind));
      else if (of.length > 1) rest.push(plural(of.length, kind === "schema" ? TYPES_WORD[k.kind] : kind));
    }
    if (k.more_added > 0) rest.push(`${k.more_added} more`);
    if (rest.length > 0) rows.push(<Change key="a">Adds {andList(rest)}</Change>);
  }
  return (
    <div className="map-change">
      <div className="map-change-head">
        <Badge>{CONTRACT_KIND[k.kind]}</Badge> <PathCode text={k.path} />
      </div>
      {rows.length > 0 && <ul>{rows}</ul>}
      {k.readers.length > 0 && <div className="faint">Read by {andList(k.readers.map(at))}</div>}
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
      <PagedDiff url={(offset) => `${path}/diff${qs({ version, from_version: from === "" ? undefined : from, offset })}`} review={review} coverage={coverage} />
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
