import { useCallback, useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, queryOptions, useAhead, useQueries, useQuery, useQueryClient } from "../../api/query";
import { api, ApiError, qs, refLink, type S } from "../../api/client";
import { ago, dayTime, moment } from "../../words";
import { useSession } from "../../session";
import { awaiting, AuthorLink, Avatar, Badge, Empty, ErrorBox, Field, FilterTabs, ImportedMark, InternalMark, InternalToggle, ListHead, Q, SearchField, Spinner, UserLink, authorOf, noteAuthor, useNamed, useSend, useWaiting, Tabs, useListed } from "../../components/ui";
import { MarkdownEditor } from "../../components/MarkdownEditor";
import { TemplatePicker, templatesOf } from "../../components/templates";
import { StateMark, StateOf, issueLook, mrLook } from "../../components/states";
import { DetailHead } from "../../components/DetailHead";
import { EditLabelsButton, LabelLine, LabelList, LabelPicker, MilestoneChip, SystemText, Ticked, useLabels } from "../../components/labels";
import { EditPeopleButton, PeopleAvatars, PeopleList, PeoplePicker, ReviewerList } from "../../components/people";
import { Popover, Segmented, Select, Switch } from "../../components/controls";
import { ArrowRight, Check, CheckCircle2, ChevronDown, ChevronRight, Circle, CircleAlert, Clock3, FileDiff, FileText, GitBranch, GitPullRequestClosed, MessageSquare, FileWarning, PanelRightClose, PanelRightOpen, Plus, RotateCcw, XCircle } from "lucide-react";
import { attentionQuery, fetchers, keys, usePrefetch } from "../../prefetch";
import { Lasted, StatusIcon, isActive, statusWord } from "./ci/Status";
import { isSystemPipeline, pipelineQuery, usePipeline } from "./ci/Pipelines";
import { usePref } from "../../shell/theme";
import { useAct, useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { useCiLive } from "../../shell/live";
import { useOneColumn } from "../../shell/media";
import { PagedDiff, firstOf, lineKey, type Coverage, type LineKey, type NewComment, type Review, type Says } from "./Diff";
import { CommitList, CommitRow } from "./History";
import { useSignatures } from "./Signatures";
import type { Ctx } from "./Project";
import { MilestoneFact, useMilestones } from "./Milestones";
import { recount } from "./milestones/stands";
import { ReactionBar, reactionsOf } from "../../components/Reactions";
import { MrCoverage, MrTestSummary, mrCoverage, mrTests } from "./ci/Tests";
import { MrSecurity, mrSecurity } from "./Security";
import { StackChip, StackMap, RecentBranchBanner, StackOnFact, openMrsOf, useOpenMrs, useStackTargets } from "./MrStack";
import { useBranches, useBranchPage } from "./Code";
import { Markdown } from "../../components/Markdown";
import { Ring } from "../../components/decide";
import { isReady, mergeRule, readinessChecks, readinessScore, trainBlockers } from "../../components/readiness";
import { ActivityHead, Timeline, mergeRuns, pushOf, systemEvent, threadsOf, type ActivityShows, type LogEntry } from "../../components/timeline";
import { BlockFaces, ChipName } from "./blockMark";
import { FactWords, SmartCard, askWords, smartTo } from "./MrSmartCard";
import { SmartLine, StillRead } from "./MrSmartLine";
import { FileNames, andSome } from "./mapWords";
import { offered, stillRead } from "./mrSmart";
import { ReplayButton } from "./Replay";
import { ReachLine, goesOn, reachQuery } from "./reach";
import { clashesQuery, mrCommitsQuery, useAskToReview, useLiveUpdates, useMrAct, useMrBlocks, useMrCodeOwners, useMrLines, useMrSmart } from "./mrQueries";
import { useListAddress } from "../../components/listAddress";
import { usePageTitle } from "../../shell/title";
import { Choice, CreatePage, MarkdownField, PeopleChoice } from "../../components/Create";

type Listed = "opened" | "merged" | "closed" | "all";

export function MergeRequestList({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("mergeRequests");
  // the state, the label, the milestone and the search are in the address, as the issues'
  const { params, set, search: term, typed, setTyped } = useListAddress();
  const state = (params.get("state") as Listed) || "opened";
  const label = params.get("label") ?? "";
  const milestone = params.get("milestone") ?? "";
  const labels = useLabels(ctx.p.id);
  const milestones = useMilestones(ctx.p.id, "all");
  const q = useQuery({
    queryKey: ["mrs", ctx.p.id, state, term, label, milestone],
    queryFn: () => api.get<S["MrListItem"][]>(`/projects/${ctx.p.id}/merge_requests${qs({ state, search: term, label, milestone, per_page: 100 })}`),
    placeholderData: keepPreviousData,
  });
  const listed = useListed(q, { state, term, picked: !!label || !!milestone });
  const counts = useQuery({
    queryKey: ["mrs", ctx.p.id, "count", term, label, milestone],
    queryFn: () => api.get<S["MrCount"]>(`/projects/${ctx.p.id}/merge_requests_count${qs({ search: term, label, milestone })}`),
    placeholderData: keepPreviousData,
  });
  const labelTo = (l: S["Label"]) => `${ctx.web}/-/merge_requests?label=${encodeURIComponent(l.name)}`;
  const c = counts.data;
  const { lines, waiting } = useMrLines(ctx, q.data);
  // the branches you just pushed stand above the list, which waits for their line
  const attention = useQuery({ ...attentionQuery(ctx.p.id), enabled: ctx.p.can_push });
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("title"));
  const newMr = ctx.p.can_push && (
    <Link className="btn primary" to={`${ctx.web}/-/merge_requests/new`}>
      <Plus size={14} /> {t("new")}
    </Link>
  );
  return (
    <div className="stack list-page">
      <ListHead title={t("title")}>{!named && newMr}</ListHead>
      <div className="list-toolbar">
        <FilterTabs
          label={t("state")}
          value={state}
          onChange={(v) => set("state", v === "opened" ? "" : v)}
          options={[
            { value: "opened", label: t("tabs.open"), count: c?.opened },
            { value: "merged", label: t("tabs.merged"), count: c?.merged },
            { value: "closed", label: t("tabs.closed"), count: c?.closed },
            { value: "all", label: t("tabs.all"), count: c && c.opened + c.merged + c.closed },
          ]}
        />
        {/* the search and the button keep together as the row wraps */}
        <div className="toolbar-end">
          {(labels.data?.length ?? 0) > 0 && (
            <Select
              label={t("filter.label")}
              value={label}
              onChange={(v) => set("label", v)}
              options={[{ value: "", label: t("filter.any_label") }, ...(labels.data ?? []).map((l) => ({ value: l.name, label: l.name }))]}
              style={{ width: 170 }}
            />
          )}
          {(milestones.data?.length ?? 0) > 0 && (
            <Select
              label={t("filter.milestone")}
              value={milestone}
              onChange={(v) => set("milestone", v)}
              // not words: the server's name for merge requests on none
              options={[{ value: "", label: t("filter.any_milestone") }, { value: "None", label: t("filter.no_milestone") }, ...(milestones.data ?? []).map((m) => ({ value: m.title, label: m.title }))]}
              style={{ width: 170 }}
            />
          )}
          <SearchField value={typed} onChange={setTyped} placeholder={t("filter.search")} />
          {named && newMr}
        </div>
      </div>
      {state === "opened" && <RecentBranchBanner ctx={ctx} />}
      <Q q={q} hold={waiting || awaiting(attention)}>
        {(list) =>
          list.length === 0 ? (
            <Empty>
              {listed.term ? t("none.search", { search: listed.term }) : listed.picked ? t("none.match") : t(`none.${listed.state === "opened" ? "open" : listed.state}`)}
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
                      <LabelLine labels={m.labels} to={labelTo} />
                    </div>
                    <div className="row-meta">
                      <span>!{m.iid}</span>
                      <span>
                        {m.state === "merged" && m.merged_at ? (
                          <Trans t={t} i18nKey="row.merged" values={{ when: ago(m.merged_at) }} components={{ who: <AuthorLink x={m} /> }} />
                        ) : m.state === "closed" && m.closed_at ? (
                          <Trans t={t} i18nKey="row.closed" values={{ when: ago(m.closed_at) }} components={{ who: <AuthorLink x={m} /> }} />
                        ) : (
                          <Trans t={t} i18nKey="row.opened" values={{ when: ago(m.created_at) }} components={{ who: <AuthorLink x={m} /> }} />
                        )}
                      </span>
                      {m.milestone_title && <MilestoneChip web={ctx.web} id={m.milestone_id} title={m.milestone_title} />}
                      {lines?.has(m.iid) && <SmartLine s={lines.get(m.iid)!} to={smartTo(ctx, m)} />}
                    </div>
                  </div>
                  <PeopleAvatars people={m.assignees} label={t("assignee")} />
                  <PeopleAvatars people={m.reviewers} label={t("reviewer")} />
                  <span className="mr-row-route hide-narrow" title={`${m.source_branch} → ${m.target_branch}`}>
                    <span className="ref-chip small">{m.source_branch}</span>
                    <ArrowRight size={13} className="faint" />
                    <span className="ref-chip small">{m.target_branch}</span>
                  </span>
                  <span className="row-time" title={moment(m.updated_at)}>
                    {ago(m.updated_at)}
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
  const { t } = useTranslation("mergeRequests");
  const pf = usePrefetch({ kind: "mr", pid: ctx.p.id, iid: m.iid });
  return (
    <Link to={`${ctx.web}/-/merge_requests/${m.iid}`} className="row-title" {...pf}>
      {m.draft && <span className="draft-tag">{t("draft")}</span>}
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
  const { t } = useTranslation("mergeRequests");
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
  const details = useBranchPage(ctx, "", 1, counted && !!attention.data && !!branches.data);
  const merged = new Set(counted ? (details.data ?? []).filter((b) => b.ahead === 0 || b.merged).map((b) => b.name) : []);
  const latest = (branches.data ?? [])
    .filter((b) => free(b.name) && !merged.has(b.name))
    .sort((a, b) => (b.commit?.committed_at ?? 0) - (a.commit?.committed_at ?? 0));
  const source = from || (yours ?? latest[0]?.name ?? "");
  const stackable = useStackTargets(ctx).filter((x) => x.branch !== source);
  const below = stackable.find((x) => String(x.iid) === stackOn);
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
    qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
    recount(qc, ctx.p.id);
    nav(`${ctx.web}/-/merge_requests/${m.iid}`);
  };
  useAhead(templatesOf(ctx.p.id, "merge_request"));
  // it comes with what its choices are made from: none slips in later among the others
  if ([useWaiting(branches), useWaiting(openMrs), useWaiting(attention), useWaiting(details)].some(Boolean)) return <Spinner page />;
  const same = !!source && source === target;
  return (
    <CreatePage
      title={t("new")}
      sub={t("create.sub")}
      action={t("create.action")}
      ready={!!source && !!target && !same && !already && !nothing && !!title.trim()}
      submit={create}
      back={`${ctx.web}/-/merge_requests`}
      lead={
        <>
          <span className="create-lead-part">
            <span>{t("create.from")}</span>
            <Select label={t("create.source")} value={source} onChange={setFrom} placeholder={t("create.choose")} options={options} />
          </span>
          <span className="create-lead-part">
            <ArrowRight size={16} className="faint" aria-hidden />
            <span>{t("create.into")}</span>
            <Select label={t("create.target")} value={target} onChange={setInto} disabled={!!below} options={options} />
          </span>
          {same && <span className="error-text small">{t("create.same")}</span>}
          {already && (
            <span className="small">
              <Trans t={t} i18nKey="create.already" values={{ iid: already.iid, source, target }} components={{ a: <Link to={`${ctx.web}/-/merge_requests/${already.iid}`} />, code: <code /> }} />
            </span>
          )}
          {!already && nothing && (
            <span className="small">
              <Trans t={t} i18nKey="create.nothing" values={{ source, target }} components={{ code: <code /> }} />
            </span>
          )}
          {!source && (
            <span className="small">
              {names.some((n) => n !== into) ? (
                // there are some, but none to propose: say why
                <Trans t={t} i18nKey="create.all_merged" values={{ target: into }} components={{ code: <code /> }} />
              ) : (
                t("create.no_branch")
              )}
            </span>
          )}
        </>
      }
      side={
        <>
          <PeopleChoice projectId={ctx.p.id} label={t("reviewers")} people={reviewers} onChange={setReviewers} leaveOut={user ? [user.id] : []} />
          <PeopleChoice projectId={ctx.p.id} label={t("assignees")} people={assignees} onChange={setAssignees} />
          <MilestoneFact ctx={ctx} current={milestone} canEdit onChange={setMilestone} />
          {stackable.length > 0 && (
            <Choice label={t("create.stack_on")} hint={below && t("create.stack_hint")}>
              <Select
                label={t("create.stack_on")}
                value={below ? stackOn : ""}
                onChange={setStackOn}
                options={[{ value: "", label: t("create.stack_none") }, ...stackable.map((x) => ({ value: String(x.iid), label: `!${x.iid} ${x.title}`, hint: x.branch }))]}
              />
            </Choice>
          )}
          <Choice label={t("create.on_merge")}>
            <Switch checked={removeSource} onChange={setRemoveSource}>
              {t("create.delete_source")}
            </Switch>
            <Switch checked={squash} onChange={setSquash}>
              {t("create.squash")}
            </Switch>
          </Choice>
          <Choice label={t("draft")}>
            <Switch checked={draft} onChange={setDraft}>
              {t("create.not_ready")}
            </Switch>
          </Choice>
        </>
      }
      after={source && target && !same && <ChangesPreview ctx={ctx} from={target} to={source} />}
    >
      <Field label={t("name")}>
        <input className="create-name" value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t("create.placeholder")} />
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
  const { t } = useTranslation("mergeRequests");
  const q = useQuery({
    queryKey: ["compare", ctx.p.id, from, to],
    queryFn: () => api.get<S["CompareResponse"]>(`${ctx.base}/compare${qs({ from, to, limit: 1 })}`),
  });
  const diff = (offset: number) => `${ctx.base}/compare${qs({ from, to, offset })}`;
  useAhead(firstOf(diff));
  return (
    <section className="stack new-mr-preview">
      <h2 className="section-title">{t("create.changes")}</h2>
      <Q q={q}>
        {(c) =>
          c.commits.length === 0 ? (
            <Empty>
              <Trans t={t} i18nKey="create.no_changes" values={{ to, from }} components={{ code: <code /> }} />
            </Empty>
          ) : (
            <div className="stack">
              <CommitList ctx={ctx} list={c.commits} />
              <PagedDiff web={ctx.web} url={diff} pick={(v) => (v as S["CompareResponse"]).diff} />
            </div>
          )
        }
      </Q>
    </section>
  );
}

type Tab = "overview" | "commits" | "diffs";


export function MergeRequestPage({ ctx, iid, tab }: { ctx: Ctx; iid: number; tab: Tab }) {
  const { t } = useTranslation("mergeRequests");
  useLiveUpdates(ctx.p.id);
  const q = useQuery({ queryKey: keys.mr(ctx.p.id, iid), queryFn: () => fetchers.mr(ctx.p.id, iid) });
  usePageTitle(q.data && t("page.title", { title: q.data.title, iid }));
  // the readiness card's own questions (Readiness, same keys), asked with the merge request
  // rather than once it is shown: the overview comes in one piece, where the card used to
  // push all below it down as it came (half a phone's screen)
  const open = tab === "overview" && (q.data?.state ?? "opened") === "opened";
  const path = `/projects/${ctx.p.id}/merge_requests/${iid}`;
  const status = useQuery({ queryKey: ["mr", ctx.p.id, iid, "status"], queryFn: () => api.get<S["MergeStatus"]>(`${path}/merge_status`), enabled: open });
  const pipes = useQuery({ queryKey: ["mr-pipelines", ctx.p.id, iid], queryFn: () => api.get<S["PipelineSummary"][]>(`${path}/pipelines`), enabled: open });
  // and its pipelines' jobs, which the card lists
  const ci = ciPipelines(status.data, pipes.data);
  const jobs = useQueries({ queries: ci.map((x) => ({ ...pipelineQuery(ctx.p.id, x.iid), enabled: open })) });
  // and what it does to the Smart View's blocks, whatever its state: its card is over the description
  // (its diff, where a line says who still reads what goes, waits for it by itself)
  const waiting = useWaiting(useMrBlocks(ctx, tab === "commits" ? undefined : iid));
  // and which others its merge puts in conflict: a line over the button that merges it
  const comparing = useWaiting(useQuery({ ...clashesQuery(ctx, iid), enabled: open && ctx.p.can_push }));
  // or, once merged, how far it got: what its card says
  const following = useWaiting(useQuery({ ...reachQuery(ctx, { merge_request: iid }), enabled: tab === "overview" && ctx.p.can_read_code && q.data?.state === "merged" }));
  const owners = useMrCodeOwners(ctx, tab === "overview" ? iid : undefined);
  // and what stands under its description, and in its side card (StackOnFact)
  useAhead(...(tab === "overview" ? [notesOf(ctx, iid), reactionsOf(path), mrTests(ctx, iid), mrCoverage(ctx, iid), mrSecurity(ctx, iid), open && ctx.p.can_push && openMrsOf(ctx)] : []));
  const holding = tab === "overview" && (waiting || following || awaiting(owners) || (open && (comparing || awaiting(status) || awaiting(pipes) || jobs.some(awaiting))));
  // a tab that shows stays: a loader for what comes later (a first pipeline's jobs) would take away
  // a comment being written
  const [shown, setShown] = useState<Tab>();
  if (!holding && shown !== tab) setShown(tab);
  const base = `${ctx.web}/-/merge_requests/${iid}`;
  const nav = useNavigate();
  const [panel, setPanel] = usePref("mr.panel", true);
  const narrow = useOneColumn();
  const [editing, setEditing] = useState(false);
  const act = useMrAct(ctx, iid);
  return (
    <Q q={q}>
      {(m) => {
        if (holding && shown !== tab) return <Spinner />;
        const v = m.versions[0];
        const canEdit = m.can_edit && m.state !== "merged";
        // in one column (1000 px and less) the details take no room from the rest: always there, no
        // button hides them
        const aside = panel && !narrow && tab === "overview";
        // what it does to the Smart View's blocks comes before what it says of itself; in one
        // column, right under what the merge box says of it
        const card = <SmartCard ctx={ctx} m={m} said={narrow && m.state === "opened"} aside={aside || narrow} />;
        return (
          <div className="stack" style={{ gap: 0 }}>
            <DetailHead
              state={
                <>
                  <StateOf look={mrLook(m.state, m.draft)} />
                  <span>!{m.iid}</span>
                  <span>
                    <Trans t={t} i18nKey="page.opened" values={{ when: ago(m.created_at) }} components={{ who: <AuthorLink x={m} /> }} />
                  </span>
                  {m.updated_at !== m.created_at && <span>{t("page.updated", { when: ago(m.updated_at) })}</span>}
                </>
              }
              title={m.title}
              words={
                m.state === "merged" ? (
                  ctx.p.can_write_repository && <ReplayButton ctx={ctx} how="revert" path={path} branch={m.target_branch} />
                ) : canEdit &&
                (m.state === "opened" ? (
                  <button className="btn" onClick={() => act(() => api.post(`${path}/close`), t("page.closed_done"))}>
                    <GitPullRequestClosed size={14} /> {t("page.close")}
                  </button>
                ) : (
                  <button className="btn" onClick={() => act(() => api.post(`${path}/reopen`), t("page.reopened_done"))}>
                    <RotateCcw size={14} /> {t("page.reopen")}
                  </button>
                ))
              }
              edit={
                canEdit &&
                !editing && {
                  label: t("page.edit"),
                  onClick: () => {
                    setEditing(true);
                    // through the router: the overview, where the form is, shows
                    if (tab !== "overview") nav(base);
                  },
                }
              }
            >
              <div className="mr-route">
                <Link className="ref-chip" to={refLink(ctx.web, "tree", m.source_branch)}>
                  <GitBranch size={13} />
                  {m.source_branch}
                </Link>
                <span className="mr-route-arrow">
                  <span className="line" />
                  {v ? t("commits", { count: v.commits_count }) : ""}
                  <ArrowRight size={15} />
                </span>
                <Link className="ref-chip" to={refLink(ctx.web, "tree", m.target_branch)}>
                  <GitBranch size={13} />
                  {m.target_branch}
                </Link>
              </div>
            </DetailHead>
            <Tabs
              className="mr-tabs"
              items={[
                { to: base, end: true, on: tab === "overview", label: t("page.overview") },
                {
                  to: `${base}/commits`,
                  on: tab === "commits",
                  label: (
                    <>
                      {t("page.commits")} <span className="tab-count">{v?.commits_count ?? 0}</span>
                    </>
                  ),
                },
                {
                  to: `${base}/diffs`,
                  on: tab === "diffs",
                  label: (
                    <>
                      {t("page.changes")} <span className="tab-count">{v?.files_count ?? 0}</span>
                      {v && <DiffBar add={v.additions} del={v.deletions} />}
                    </>
                  ),
                },
              ]}
            >
              <span className="grow" />
              {tab === "overview" && !narrow && (
                <button className="icon-btn" onClick={() => setPanel(!panel)} aria-pressed={panel} title={panel ? t("page.hide_panel") : t("page.show_panel")} aria-label={t("page.toggle_panel")}>
                  {panel ? <PanelRightClose size={16} /> : <PanelRightOpen size={16} />}
                </button>
              )}
            </Tabs>
            {/* readiness and details belong to the overview; commits and changes get the full width */}
            <div className={`mr-layout ${aside ? "with-panel" : ""} ${tab === "diffs" ? "wide" : ""}`}>
              <div className="mr-main">
                {tab === "overview" && <Overview ctx={ctx} m={m} card={card} narrow={narrow} editing={editing && canEdit} setEditing={setEditing} />}
                {tab === "commits" && <MrCommits ctx={ctx} iid={iid} />}
                {tab === "diffs" && <Changes ctx={ctx} m={m} />}
              </div>
              {aside && (
                <aside className="mr-aside" aria-label={t("facts.details")}>
                  <MergeState ctx={ctx} m={m} />
                  <MrFacts ctx={ctx} m={m} />
                </aside>
              )}
            </div>
          </div>
        );
      }}
    </Q>
  );
}

/** Five squares, green for additions and red for deletions, in proportion. */
function DiffBar({ add, del }: { add: number; del: number }) {
  const { t } = useTranslation("mergeRequests");
  const total = add + del;
  const greens = total === 0 ? 0 : Math.max(add > 0 ? 1 : 0, Math.min(del > 0 ? 4 : 5, Math.round((5 * add) / total)));
  const reds = total === 0 ? 0 : 5 - greens;
  return (
    <span className="diff-bar" role="img" aria-label={t("page.lines", { add, del })} title={`+${add} −${del}`}>
      {Array.from({ length: 5 }, (_, i) => (
        <span key={i} className={i < greens ? "add" : i < greens + reds ? "del" : ""} />
      ))}
    </span>
  );
}

const notesOf = (ctx: Ctx, iid: number, version?: number) =>
  queryOptions({
    queryKey: ["mr", ctx.p.id, iid, "notes", version ?? "latest"],
    queryFn: () => api.get<S["NoteDto"][]>(`/projects/${ctx.p.id}/merge_requests/${iid}/notes${qs({ version })}`),
  });
const useNotes = (ctx: Ctx, iid: number, version?: number) => useQuery(notesOf(ctx, iid, version));

/** Reads a merge request again after a write, and what waits for the reader (a reviewer's comment
 *  counts as their review); ends once its head and its comments are there, not the slower rest. */
function useMrRefresh(ctx: Ctx, iid: number) {
  const qc = useQueryClient();
  const pid = ctx.p.id;
  // stable: the diff's comment boxes hold it (`review`)
  return useCallback(() => {
    const mr = ["mr", pid, iid];
    void qc.invalidateQueries({ queryKey: mr });
    void qc.invalidateQueries({ queryKey: ["work"] });
    const joined = { cancelRefetch: false };
    return Promise.all([qc.refetchQueries({ queryKey: mr, exact: true, type: "active" }, joined), qc.refetchQueries({ queryKey: [...mr, "notes"], type: "active" }, joined)]);
  }, [qc, pid, iid]);
}

/** The merge request's CI: each workflow's pipeline for its latest commit, which the merge check
 *  reads, else the newest it had; not an AI review or a scan. */
const ciPipelines = (s?: S["MergeStatus"], all?: S["PipelineSummary"][]): S["WorkflowPipeline"][] =>
  s?.pipelines.length ? s.pipelines : (all ?? []).filter((x) => !isSystemPipeline(x)).slice(0, 1);

/** Pipelines of this MR (MR and branch pipelines), newest first. */
function useMrPipelines(ctx: Ctx, m: S["MrDetail"]) {
  useCiLive(ctx.p.id);
  return useQuery({
    queryKey: ["mr-pipelines", ctx.p.id, m.iid],
    queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${ctx.p.id}/merge_requests/${m.iid}/pipelines`),
  });
}

/** What it says and what was said of it; in one column (`narrow`), whether it can merge first, then
 *  its details right under its description. */
function Overview({ ctx, m, card, narrow, editing, setEditing }: { ctx: Ctx; m: S["MrDetail"]; card: ReactNode; narrow: boolean; editing: boolean; setEditing: (e: boolean) => void }) {
  const { t } = useTranslation("mergeRequests");
  const notes = useNotes(ctx, m.iid);
  const refresh = useMrRefresh(ctx, m.iid);
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  return (
    <div className="stack" style={{ gap: 28 }}>
      {narrow && <MergeState ctx={ctx} m={m} card={card} />}
      <StackMap ctx={ctx} m={m} />
      {!narrow && card}
      {editing ? (
        <EditMr projectId={ctx.p.id} m={m} path={path} refresh={refresh} close={() => setEditing(false)} />
      ) : (
        <section className="mr-description markdown" aria-label={t("page.description")}>
          {m.description ? <Markdown html={m.description_html} /> : <p className="muted">{t("page.no_description")}</p>}
        </section>
      )}
      <ReactionBar base={path} />
      {narrow && (
        <aside className="mr-aside" aria-label={t("facts.details")}>
          <MrFacts ctx={ctx} m={m} />
        </aside>
      )}
      <MrTestSummary ctx={ctx} iid={m.iid} />
      <MrCoverage ctx={ctx} iid={m.iid} target={m.target_branch} />
      <MrSecurity ctx={ctx} iid={m.iid} />
      <Q q={notes}>{(list) => <Activity ctx={ctx} m={m} notes={list} />}</Q>
    </div>
  );
}

/** Whether it can merge (open), or how it ended; `card`, what goes under. */
function MergeState({ ctx, m, card }: { ctx: Ctx; m: S["MrDetail"]; card?: ReactNode }) {
  const { t } = useTranslation("mergeRequests");
  const merged = m.state === "merged";
  const reach = useQuery({ ...reachQuery(ctx, { merge_request: m.iid }), enabled: merged && ctx.p.can_read_code }).data;
  if (m.state === "opened") return <Readiness ctx={ctx} m={m} card={card} />;
  return (
    <>
      <section className="mr-card">
        <h2 className="mr-card-title">{merged ? t("merged") : t("closed")}</h2>
        {merged && reach && goesOn(reach, m.target_branch) ? (
          <ReachLine web={ctx.web} reach={reach} into={{ branch: m.target_branch, commit: m.merge_commit_sha, at: m.merged_at }} />
        ) : (
          <p className="small muted" style={{ margin: "6px 0 0" }}>
            {merged ? (
              <>
                <Trans
                  t={t}
                  i18nKey={m.merge_commit_sha ? "facts.merged_as" : "facts.merged"}
                  values={{ target: m.target_branch, sha: m.merge_commit_sha?.slice(0, 8) }}
                  components={{ code: <code />, a: <Link to={`${ctx.web}/-/commit/${m.merge_commit_sha}`} /> }}
                />
                {m.merged_at && ` · ${ago(m.merged_at)}`}
              </>
            ) : (
              m.closed_at && ago(m.closed_at)
            )}
          </p>
        )}
      </section>
      {card}
    </>
  );
}

/** Its details, and what is done from them. */
function MrFacts({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const { t } = useTranslation("mergeRequests");
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const act = useMrAct(ctx, m.iid);
  return (
    <section className="mr-facts">
      <div className="fact with-actions">
        <span className="fact-label">{t("facts.approvals")}</span>
        <div className="fact-value">
          {m.approvals.length === 0 ? (
            // merged or closed, none will come
            <span className="muted">{m.state === "opened" ? t("facts.none_yet") : t("facts.no_approval")}</span>
          ) : (
            <span className="avatars">
              {m.approvals.map((a) => (
                <Avatar key={a.user_id} name={a.name || a.username} username={a.username} ok title={t("facts.approved_when", { name: a.name || a.username, when: ago(a.created_at) })} />
              ))}
            </span>
          )}
        </div>
        {/* the two answers of a review, side by side under who gave theirs */}
        {m.can_approve && (
          <div className="fact-actions">
            {m.approved_by_me ? (
              <button className="btn" onClick={() => act(() => api.post(`${path}/unapprove`), t("facts.revoked"))}>
                {t("facts.revoke")}
              </button>
            ) : (
              <button className="btn primary" onClick={() => act(() => api.post(`${path}/approve`), t("facts.approved"))}>
                {t("facts.approve")}
              </button>
            )}
            <RequestChanges onSubmit={async (body) => void (await act(() => api.post(`${path}/request_changes`, { body }), t("facts.changes_requested")))} />
          </div>
        )}
      </div>
      <div className="fact">
        <span className="fact-label">{t("assignees")}</span>
        <div className="fact-value column">
          <PeopleList people={m.assignees} />
          {m.can_edit && m.state !== "merged" && (
            <PeoplePicker
              projectId={ctx.p.id}
              label={t("assignees")}
              selected={m.assignees}
              onChange={(ids) => act(() => api.put(path, { assignee_ids: ids }), t("facts.assignees_updated"))}
              trigger={<EditPeopleButton />}
            />
          )}
        </div>
      </div>
      <div className="fact">
        <span className="fact-label">{t("reviewers")}</span>
        <div className="fact-value column">
          <ReviewerList
            reviewers={m.reviewers}
            onRerequest={m.can_edit && m.state === "opened" ? (r) => act(() => api.post(`${path}/reviewers/${r.id}/rerequest`), t("facts.asked_again", { name: r.username })) : undefined}
          />
          {m.can_edit && m.state !== "merged" && (
            <PeoplePicker
              projectId={ctx.p.id}
              label={t("reviewers")}
              selected={m.reviewers}
              leaveOut={m.author_id ? [m.author_id] : []}
              onChange={(ids) => act(() => api.put(path, { reviewer_ids: ids }), t("facts.reviewers_updated"))}
              trigger={<EditPeopleButton />}
            />
          )}
        </div>
      </div>
      <CodeOwnersFact ctx={ctx} m={m} />
      <BlocksFact ctx={ctx} m={m} />
      <div className="fact">
        <span className="fact-label">{t("facts.labels")}</span>
        <div className="fact-value column">
          {m.labels.length === 0 ? <span className="muted">{t("facts.no_labels")}</span> : <LabelList labels={m.labels} />}
          {ctx.p.can_push && m.state !== "merged" && (
            <LabelPicker
              projectId={ctx.p.id}
              manage={`${ctx.web}/-/labels`}
              value={m.labels.map((l) => l.name)}
              onChange={(names) => act(() => api.put(`${path}/labels`, { labels: names }), t("facts.labels_updated"))}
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
        onChange={(id) => act(() => api.put(path, { milestone_id: id }), t("facts.milestone_updated"))}
      />
      {m.closes_issues.length > 0 && (
        <div className="fact">
          <span className="fact-label">{t("facts.closes")}</span>
          <div className="fact-value column related-mrs">
            {m.closes_issues.map((i) => (
              <Link key={i.iid} to={`${ctx.web}/-/issues/${i.iid}`} className="related-mr" title={t("facts.closes_hint")}>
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
        <span className="fact-label">{t("facts.author")}</span>
        <div className="fact-value">
          <Avatar name={authorOf(m)} username={m.author_username} />
          <AuthorLink x={m} />
          <ImportedMark x={m} />
        </div>
      </div>
    </section>
  );
}

/** Under the AI's comment that holds `/describe`'s suggestion: Apply, for
 *  whoever may edit the merge request, once; then who applied it. */
function AiDescriptionApply({ ctx, m, noteId }: { ctx: Ctx; m: S["MrDetail"]; noteId: number }) {
  const { t } = useTranslation("mergeRequests");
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
        <Check size={13} /> {t("describe.applied")}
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
          title: t("describe.title"),
          body: t("describe.body", { title }),
          action: t("describe.action"),
        });
        if (ok) await act(() => api.post(`${path}/description`), t("describe.applied"));
      }}
    >
      <FileText size={14} /> {t("describe.apply")}
    </button>
  );
}

/** "Request changes" asks what to change: the comment goes on the timeline
 *  with the verdict, and the reviewer's state links to it. */
function RequestChanges({ onSubmit }: { onSubmit: (body: string) => Promise<void> }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      label={t("request.title")}
      trigger={
        <button className="btn" type="button">
          {t("request.title")}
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
        <strong>{t("request.title")}</strong>
        <p className="small muted">{t("request.text")}</p>
        <textarea autoFocus rows={5} value={body} onChange={(e) => setBody(e.target.value)} placeholder={t("request.placeholder")} aria-label={t("request.label")} />
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <button type="button" className="btn small" onClick={() => setOpen(false)}>
            {t("common:actions.cancel")}
          </button>
          <button className="btn small danger" disabled={!body.trim() || busy}>
            {t("request.title")}
          </button>
        </div>
      </form>
    </Popover>
  );
}

/** A title that makes a draft (`is_draft_title` in services/mr.rs). */
const draftTitle = (title: string) => /^\s*(draft:|\[draft\]|\(draft\)|wip:|\[wip\])/i.test(title);

function EditMr({ projectId, m, path, refresh, close }: { projectId: number; m: S["MrDetail"]; path: string; refresh: () => Promise<unknown>; close: () => void }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const [title, setTitle] = useState(m.title);
  const [description, setDescription] = useState(m.description);
  const [draft, setDraft] = useState(m.draft);
  const [removeSource, setRemoveSource] = useState(m.remove_source_branch);
  const { busy, error, send } = useSend();
  return (
    <form
      className="mr-card stack"
      onSubmit={(e) => {
        e.preventDefault();
        void send(() => api.put(path, { title, description, draft, remove_source_branch: removeSource }).then(refresh), close);
      }}
    >
      <ErrorBox error={error} />
      <Field label={t("name")}>
        <input
          value={title}
          onChange={(e) => {
            const now = draftTitle(e.target.value);
            // "Draft:" typed or taken off: the switch follows, and may be set otherwise after
            if (now !== draftTitle(title)) setDraft(now);
            setTitle(e.target.value);
          }}
        />
      </Field>
      <Field
        label={t("page.description")}
        hint="Markdown" // not words: its name
      >
        <MarkdownEditor projectId={projectId} rows={8} value={description} onChange={setDescription} label={t("page.description")} />
      </Field>
      <Switch checked={draft} onChange={setDraft}>
        {t("edit.draft")}
      </Switch>
      <Switch checked={removeSource} onChange={setRemoveSource}>
        {t("edit.delete_source")}
      </Switch>
      <div className="row">
        <button className="btn primary" aria-busy={busy} disabled={busy || !title.trim()}>
          {t("common:actions.save")}
        </button>
        <button type="button" className="btn" onClick={close}>
          {t("common:actions.cancel")}
        </button>
      </div>
    </form>
  );
}

type Check = { key: string; tone: "ok" | "warn" | "bad" | "none"; text: ReactNode; action?: ReactNode };

const METHODS: S["MergeMethod"][] = ["merge", "squash", "rebase", "fast_forward"];

/** What stands between this MR and a merge, and the merge itself; `card`, between the two. */
function Readiness({ ctx, m, card }: { ctx: Ctx; m: S["MrDetail"]; card: ReactNode }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const methods = METHODS.map((value) => ({ value, label: t(`method.${value}`) }));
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
        (tree) => tree.entries.length > 0,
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
          const ci = ciPipelines(s, pipelines.data);
          // where the check leads: to the one that tells the status
          const p = ci.find((x) => x.iid === s.pipeline_iid) ?? ci[0];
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
                text:
                  !pstatus || !p
                    ? t(none ? "ready.no_workflow" : "ready.no_pipeline")
                    : ci.length > 1
                      ? t("ready.workflows", { count: ci.length, status: statusWord(pstatus) })
                      : t("ready.pipeline_n", { iid: p.iid, status: statusWord(pstatus) }),
                action: p ? (
                  <Link className="small" to={`${ctx.web}/-/pipelines/${p.iid}`}>
                    {t("ready.checks")}
                  </Link>
                ) : (
                  none && (
                    <span className="check-actions">
                      {ctx.p.can_push && (
                        <Link className="small" to={refLink(ctx.web, "new", m.source_branch, ".forgust/workflows")}>
                          {t("ready.add_workflow")}
                        </Link>
                      )}
                      {ctx.p.can_admin && (
                        <Link className="small" to={`${ctx.web}/-/settings/merge_requests#merge-checks`}>
                          {t("ready.merge_checks")}
                        </Link>
                      )}
                    </span>
                  )
                ),
              };
            }
            if (c.kind === "approvals")
              return { key: c.key, tone: c.tone, text: t("approved_by", { who: m.approvals.map((a) => a.username).join(", ") }) };
            if (c.kind === "rule" && c.rule) {
              const r = c.rule;
              return {
                key: c.key,
                tone: c.tone,
                text: r.satisfied ? t("ready.rule_ok", { name: r.name }) : t("ready.rule_left", { name: r.name, count: r.required - r.given }),
                action: (
                  <span className="mono small faint">
                    {r.given}/{r.required}
                  </span>
                ),
              };
            }
            if (c.kind === "threads")
              return { key: c.key, tone: c.tone, text: s.unresolved_threads > 0 ? t("ready.threads", { count: s.unresolved_threads }) : t("ready.threads_ok") };
            return s.conflicts.length > 0
              ? { key: c.key, tone: c.tone, text: <Trans t={t} i18nKey="ready.conflicts" components={{ files: <>{s.conflicts.map((f) => <code key={f}>{f} </code>)}</> }} /> }
              : { key: c.key, tone: c.tone, text: t("ready.no_conflicts", { target: m.target_branch }) };
          });
          // the target moved on since the branch left it: why one would rebase, with the button, on
          // a line of its own (beside "No conflicts" the button seemed to fix something)
          if (canRebase)
            checks.push({
              key: "behind",
              tone: "none",
              text: t("ready.behind", { target: m.target_branch }),
              action: (
                <button
                  className="link-btn small"
                  disabled={busy}
                  title={t("ready.rebase_hint", { target: m.target_branch })}
                  onClick={() => run(() => api.post(`${path}/rebase`), t("ready.rebased", { target: m.target_branch }))}
                >
                  {t("ready.rebase")}
                </button>
              ),
            });
          // who may merge, for one who may not: the rule, in grey under the rest, not an error
          const rule = mergeRule(s);
          const ready = isReady(s);
          // blockers the checklist does not already show
          const other = s.blockers.filter((b) => b !== rule && !/^(there are merge conflicts|approval rule|the pipeline must succeed)/.test(b));
          const { passed, total } = readinessScore(checks);
          const left = total - passed;
          // what no check sees: it holds nothing back, but "Ready to merge" would hide it
          const care = ready ? alerts : [];
          return (
            <>
              <section className="mr-card ready-card" aria-label={t("ready.title")}>
                <div className="readiness-head">
                  <Ring done={passed} total={total} care={care.length > 0} title={t("ready.pass", { count: passed, total })} />
                  <div className="grow">
                    <h2 className={`mr-card-title${care.length ? " care" : ""}`}>
                      {care.length === 1 ? <FactWords f={care[0]} max={1} /> : care.length ? t("ready.care", { count: care.length }) : ready ? t("ready.yes") : t("ready.no")}
                    </h2>
                    {care.length > 0 && <p className="readiness-sub">{care.length === 1 ? t("ready.care_one") : t("ready.care_none")}</p>}
                    {!ready && left > 0 && (
                      <p className="readiness-sub">{t("ready.left", { count: left })}</p>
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
                  {s.user_can_merge && <Clashes ctx={ctx} iid={m.iid} />}
                </ul>
                {ci.map((x) => (
                  <MrJobs key={x.iid} ctx={ctx} iid={x.iid} workflow={ci.length > 1 ? x.workflow : undefined} />
                ))}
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
                    <Trans
                      t={t}
                      i18nKey={m.auto_merge_method && m.auto_merge_method !== "merge" ? "auto.on_method" : "auto.on"}
                      // the methods' own names: squash, rebase, fast-forward
                      values={{ name: m.auto_merge_user.name || m.auto_merge_user.username, target: m.target_branch, method: m.auto_merge_method?.replace("_", "-") }}
                      components={{ who: <strong />, code: <code /> }}
                    />
                  </span>
                  {(s.user_can_merge || m.can_edit) && (
                    <button className="btn small" disabled={busy} onClick={() => run(() => api.del(`${path}/auto_merge`), t("auto.canceled"))}>
                      {t("common:actions.cancel")}
                    </button>
                  )}
                </div>
              ) : s.train_position != null ? (
                <div className="auto-merge-on">
                  <Clock3 size={15} />
                  <span className="grow">
                    {s.train_position === 1 ? (
                      <Trans t={t} i18nKey="train.first" values={{ target: m.target_branch }} components={{ code: <code /> }} />
                    ) : (
                      <Trans t={t} i18nKey="train.nth" count={s.train_position - 1} values={{ n: s.train_position, target: m.target_branch }} components={{ code: <code /> }} />
                    )}
                  </span>
                  {s.can_leave_train && (
                    <button className="btn small" disabled={busy} onClick={() => run(() => api.del(`${path}/merge_train`), t("train.removed"))}>
                      {t("train.remove")}
                    </button>
                  )}
                </div>
              ) : s.user_can_merge && s.merge_trains_enabled ? (
                <div className="merge-box">
                  {/* the train tests the very commit that lands: a merge commit, one squashed commit,
                      or the MR's commits rebased onto what is ahead (rebase and fast-forward alike) */}
                  <span className="fact-label">{t("method.title")}</span>
                  <Segmented
                    label={t("method.label")}
                    value={method === "fast_forward" ? "rebase" : method}
                    onChange={setMethod}
                    options={methods.filter((o) => o.value !== "fast_forward")}
                  />
                  <Switch checked={removeSource} onChange={setRemoveSource}>
                    <Trans t={t} i18nKey="method.delete_after" values={{ branch: m.source_branch }} components={{ code: <code /> }} />
                  </Switch>
                  {(() => {
                    const broken = pstatus === "failed" || pstatus === "canceled";
                    // what else holds it back is said above, a line each
                    const why = broken ? t(pstatus === "failed" ? "train.failed" : "train.canceled") : trainBlockers(s).length > 0 ? t("train.checks_first") : null;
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
                              t("train.added"),
                            )}
                          title={t("train.hint")}
                        >
                          <Clock3 size={15} /> {busy ? t("working") : t("train.add")}
                        </button>
                        {why && <p className="small muted train-why">{why}</p>}
                      </>
                    );
                  })()}
                </div>
              ) : s.user_can_merge && (
                <div className="merge-box">
                  <span className="fact-label">{t("method.title")}</span>
                  <Segmented
                    label={t("method.label")}
                    value={method}
                    onChange={setMethod}
                    options={methods.map((o) => (o.value === "fast_forward" && !s.fast_forward ? { ...o, disabled: true, hint: t("method.rebase_first", { target: m.target_branch }) } : o))}
                  />
                  <Switch checked={removeSource} onChange={setRemoveSource}>
                    <Trans t={t} i18nKey="method.delete_after" values={{ branch: m.source_branch }} components={{ code: <code /> }} />
                  </Switch>
                  {(() => {
                    const ffBlocked = method === "fast_forward" && !s.fast_forward;
                    const waiting = pstatus != null && isActive(pstatus);
                    // the head of the version shown, not the live branch: the server refuses if they differ
                    const reviewed = m.versions[0]?.head_sha ?? s.head_sha;
                    const merge = () => run(() => api.post(`${path}/merge`, { method, sha: reviewed, remove_source_branch: removeSource }), t("ready.merged", { target: m.target_branch }));
                    // waiting for a pipeline, approvals or threads: merge once they pass
                    const auto = () =>
                      run(async () => {
                        const r = await api.post<S["AutoMergeResult"]>(`${path}/auto_merge`, { method, sha: reviewed, remove_source_branch: removeSource });
                        if (r.outcome === "merged") toast.ok(t("ready.merged", { target: m.target_branch }));
                      }, t("auto.set_done"));
                    if (s.can_merge && !waiting) {
                      return (
                        <button className="btn primary block" aria-busy={busy} disabled={busy || ffBlocked} onClick={merge}>
                          {busy ? t("working") : t("ready.merge", { target: m.target_branch })}
                        </button>
                      );
                    }
                    return (
                      <>
                        <button className="btn primary block" aria-busy={busy} disabled={busy || ffBlocked || s.conflicts.length > 0 || m.draft} onClick={auto} title={t("auto.hint")}>
                          <Clock3 size={15} /> {busy ? t("working") : t("auto.set")}
                        </button>
                        {s.can_merge && (
                          <button className="link-btn small" disabled={busy || ffBlocked} onClick={merge}>
                            {t("ready.merge_now")}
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

/** What merging it does to others: said here, as the Commits page does under both, for whoever decides
 *  which one goes first. Nothing is wrong with this one: its ring and its title stay as they are. */
function Clashes({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const { t } = useTranslation("mergeRequests");
  const clashes = useQuery(clashesQuery(ctx, iid)).data ?? [];
  if (clashes.length === 0) return null;
  const others = clashes.flatMap((c) => c.iids.filter((n) => n !== iid));
  const files = [...new Set(clashes.flatMap((c) => c.files))];
  const link = (n: number) => (
    <Link key={n} to={`${ctx.web}/-/merge_requests/${n}`}>
      !{n}
    </Link>
  );
  return (
    <li className="warn">
      <CheckIcon tone="warn" />
      <span className="grow" title={files.join("\n")}>
        <Trans t={t} i18nKey="ready.clash" count={clashes.length} components={{ mrs: <>{andSome(others.map(link), 3)}</>, files: <FileNames of={files} /> }} />
      </span>
    </li>
  );
}

/** A pipeline's jobs at a glance (name, status, duration), like GitHub's
 *  checks: open when something failed or still runs. `workflow`: its name,
 *  where several have a pipeline. */
function MrJobs({ ctx, iid, workflow }: { ctx: Ctx; iid: number; workflow?: string }) {
  const { t } = useTranslation("mergeRequests");
  const q = usePipeline(ctx, iid);
  const [open, setOpen] = useState<boolean | null>(null);
  const jobs = (q.data?.jobs ?? []).filter((j) => !j.retried).sort((a, b) => a.depth - b.depth || a.id - b.id);
  if (jobs.length === 0) {
    // a workflow that doesn't read has no job: its pipeline says why
    if (!workflow || !q.data) return null;
    return (
      <div className="mr-jobs">
        <Link className="mr-jobs-toggle" to={`${ctx.web}/-/pipelines/${iid}`}>
          <ChevronRight size={14} visibility="hidden" />
          <StatusIcon status={q.data.status} size={14} />
          <span className="grow">
            <strong>{workflow}</strong> <span className="muted">{statusWord(q.data.status)}</span>
          </span>
        </Link>
      </div>
    );
  }
  const count = (f: (s: string) => boolean) => jobs.filter((j) => f(j.status)).length;
  const failed = count((s) => s === "failed");
  const running = count((s) => isActive(s));
  const parts = [
    ["passed", count((s) => s === "success")],
    ["failed", failed],
    ["running", running],
    ["manual", count((s) => s === "manual")],
    ["skipped", count((s) => s === "skipped" || s === "canceled")],
  ] as const;
  const shown = open ?? (failed > 0 || running > 0);
  return (
    <div className="mr-jobs">
      <button type="button" className="mr-jobs-toggle" aria-expanded={shown} onClick={() => setOpen(!shown)}>
        {shown ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        {workflow && q.data && <StatusIcon status={q.data.status} size={14} />}
        <span className="grow">
          {workflow && <strong>{workflow} </strong>}
          {t("jobs.all", { count: jobs.length })}
          <span className="muted"> · {parts.flatMap(([how, n]) => (n ? [t(`jobs.${how}`, { count: n })] : [])).join(", ")}</span>
        </span>
      </button>
      {shown && (
        <ul className="mr-jobs-list">
          {jobs.map((j) => (
            <li key={j.id}>
              <StatusIcon status={j.status} size={14} />
              <Link className="grow ellipsis" to={`${ctx.web}/-/jobs/${j.id}`} title={`${j.name}: ${statusWord(j.status)}`}>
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
  const { t } = useTranslation(["mergeRequests", "common"]);
  if (tone === "ok") return <CheckCircle2 size={16} className="check-icon ok" aria-label={t("ready.passes")} />;
  if (tone === "bad") return <XCircle size={16} className="check-icon bad" aria-label={t("ready.blocks")} />;
  if (tone === "warn") return <CircleAlert size={16} className="check-icon warn" aria-label={t("common:ring.care")} />;
  return <Circle size={16} className="check-icon none" aria-hidden="true" />;
}

/**
 * A comment with its replies. Code threads (`boxed`) are framed, with their
 * file and line, open/resolved state and a resolve control.
 */
function Thread({ ctx, m, root, replies, boxed }: { ctx: Ctx; m: S["MrDetail"]; root: S["NoteDto"]; replies: S["NoteDto"][]; boxed?: boolean }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const toast = useToast();
  const confirm = useConfirm();
  const { user } = useSession();
  const [reply, setReply] = useState("");
  const [open, setOpen] = useState(false);
  const { busy, error, setError, send } = useSend();
  // the comment of the thread being edited, and what it says meanwhile
  const [editing, setEditing] = useState<number | null>(null);
  const [draft, setDraft] = useState("");
  const edit = useSend();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const refresh = useMrRefresh(ctx, m.iid);
  const answer = (e: FormEvent) => {
    e.preventDefault();
    void send(
      () => api.post(`${path}/notes`, { body: reply, parent_id: root.id }).then(refresh),
      () => {
        setReply("");
        setOpen(false);
      },
    );
  };
  const resolvable = root.new_line != null || root.old_line != null;
  const file = root.position?.new_path ?? root.new_path;
  const line = root.position?.new_line ?? root.new_line ?? root.old_line;
  // a comment on several lines (numbers as written, on the version it was made on)
  const start = root.start_new_line ?? root.start_old_line;
  const end = root.start_new_line != null ? root.new_line : root.old_line;
  const span = start != null && end != null && start !== end ? `${start}–${end}` : null;
  const last = replies.at(-1) ?? root;
  return (
    <div id={`note_${root.id}`} className={`thread ${boxed ? "boxed" : "plain"} ${root.resolved_at ? "resolved" : ""} ${root.review ? "review" : ""} ${root.internal ? "internal" : ""}`}>
      {root.review === "requested_changes" && (
        <div className="thread-review">
          <FileWarning size={13} /> {t("thread.requested")}
        </div>
      )}
      {!boxed && span && <div className="thread-span small muted">{t("thread.on_lines", { span })}</div>}
      {boxed && (
        <div className="thread-head">
          <span className={`thread-state ${root.resolved_at ? "resolved" : "open"}`}>{root.resolved_at ? t("thread.resolved") : t("thread.open")}</span>
          {file && (
            <Link className="mono small" to={`${ctx.web}/-/merge_requests/${m.iid}/diffs`}>
              {file}:{span ?? line}
            </Link>
          )}
          {root.outdated && <Badge>{t("thread.outdated")}</Badge>}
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
              {root.resolved_at ? t("thread.unresolve") : t("thread.resolve")}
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
                {n.author_bot && <Badge>{t("thread.bot")}</Badge>} <span className="faint">{ago(n.created_at)}</span>
                {/* a code thread shows its own in its head; replies to an internal thread are internal too */}
                {n.internal && (n.id === root.id ? !boxed : !root.internal) && <InternalMark />}
                <ImportedMark x={n} />
                {/* as on an issue: its author edits it; they, or a Maintainer, delete it */}
                <span className="note-acts">
                  {user?.id === n.author_id && editing !== n.id && (
                    <button className="link-btn small" onClick={() => (setDraft(n.body), edit.setError(null), setEditing(n.id))}>
                      {t("common:actions.edit")}
                    </button>
                  )}
                  {(user?.id === n.author_id || ctx.p.can_admin) && (
                    <button
                      className="link-btn small danger"
                      aria-label={t("thread.delete")}
                      onClick={async () => {
                        // the first one goes with its replies
                        const more = n.id === root.id ? replies.length : 0;
                        const body = more ? t("thread.delete_replies", { count: more }) : undefined;
                        if (!(await confirm({ title: t("thread.delete_title"), body, action: t("thread.delete"), danger: true }))) return;
                        await api.del(`${path}/notes/${n.id}`).catch(setError);
                        refresh();
                      }}
                    >
                      {t("common:actions.delete")}
                    </button>
                  )}
                </span>
              </div>
              {editing === n.id ? (
                <form
                  className="stack"
                  style={{ gap: 6 }}
                  onSubmit={(e) => {
                    e.preventDefault();
                    void edit.send(() => api.put(`${path}/notes/${n.id}`, { body: draft }).then(refresh), () => setEditing(null));
                  }}
                >
                  <ErrorBox error={edit.error} />
                  <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={draft} onChange={setDraft} label={t("thread.edit")} />
                  <div className="row">
                    <button className="btn primary small" aria-busy={edit.busy} disabled={edit.busy || !draft.trim()}>
                      {t("common:actions.save")}
                    </button>
                    <button type="button" className="btn small" onClick={() => setEditing(null)}>
                      {t("common:actions.cancel")}
                    </button>
                  </div>
                </form>
              ) : (
                <Markdown className="markdown" html={n.body_html} />
              )}
              {n.author_bot && <AiDescriptionApply ctx={ctx} m={m} noteId={n.id} />}
              {hasSuggestion(n.body) &&
                (n.suggestion_applied_sha ? (
                  <div className="suggestion-state small">
                    <Check size={13} />{" "}
                    <Trans
                      t={t}
                      i18nKey="thread.applied_in"
                      values={{ sha: n.suggestion_applied_sha.slice(0, 8) }}
                      components={{ a: <Link to={`${ctx.web}/-/commit/${n.suggestion_applied_sha}`} className="mono" /> }}
                    />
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
                          toast.ok(t("thread.committed", { branch: m.source_branch }));
                        } catch (e) {
                          toast.error(e);
                        }
                        refresh();
                      }}
                    >
                      <FileDiff size={14} /> {t("thread.apply")}
                    </button>
                  )
                ))}
              <div className="note-foot">
                <ReactionBar base={path} noteId={n.id} />
                {n === last && !open && (
                  <button className="link-btn small" onClick={() => setOpen(true)}>
                    {t("thread.reply")}
                  </button>
                )}
              </div>
            </div>
          </div>
        ))}
        <ErrorBox error={error} />
        {open && (
          <form className="stack" style={{ gap: 6 }} onSubmit={answer}>
            <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={reply} onChange={setReply} placeholder={root.internal ? t("thread.reply_internal") : t("thread.reply_placeholder")} label={t("thread.reply_label")} commands="merge_request" />
            <div className="row">
              <button className="btn primary small" aria-busy={busy} disabled={busy || !reply.trim()}>
                {t("thread.reply")}
              </button>
              <button type="button" className="btn small" onClick={() => setOpen(false)}>
                {t("common:actions.cancel")}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}

/** A comment carrying a ```suggestion block (what the server can apply). */
function hasSuggestion(body: string) {
  return /^\s*```suggestion(:-\d+\+\d+)?\s*$/m.test(body);
}

function Activity({ ctx, m, notes }: { ctx: Ctx; m: S["MrDetail"]; notes: S["NoteDto"][] }) {
  const { t } = useTranslation("mergeRequests");
  const qc = useQueryClient();
  const refresh = useMrRefresh(ctx, m.iid);
  const [body, setBody] = useState("");
  const [internal, setInternal] = useState(false);
  const { busy, error, send: sendBox } = useSend();
  const [filter, setFilter] = usePref<ActivityShows>("mr.activity", "all");
  const pipelines = useMrPipelines(ctx, m);
  const labels = useLabels(ctx.p.id);
  const milestones = useMilestones(ctx.p.id, "all");
  const { roots, replies } = threadsOf(notes);
  // `close`: closes it (true) or reopens it (false) after the comment, if any, as an issue's box does
  const send = (close?: boolean) =>
    sendBox(
      async () => {
        const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
        if (body.trim()) await api.post(`${path}/notes`, { body, internal });
        if (close != null) await api.post(`${path}/${close ? "close" : "reopen"}`);
        // History hides comments: back to everything, so the new one shows
        if (filter === "history" && body.trim()) setFilter("all");
        if (close != null) void qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
        await refresh();
      },
      () => {
        setBody("");
        setInternal(false);
      },
    );

  const entries: LogEntry[] = [];
  // one person's changes within a minute: a line for each list they changed (mergeRuns)
  for (const n of mergeRuns(roots)) {
    if (n.system) {
      if (filter === "comments") continue;
      const push = pushOf(n.body);
      // an older note, "added version 3 (2 commits)", was written for a new target too: nothing was pushed
      const v = m.versions.findIndex((v) => v.version === push);
      if (v >= 0 && m.versions[v].head_sha === m.versions[v + 1]?.head_sha) continue;
      const ev = systemEvent(n.body);
      const text = <SystemText body={n.body} web={ctx.web} labels={labels.data} milestones={milestones.data} />;
      // a push whose author is not said was made by an account deleted since, not by Forgust
      const who = <strong>{n.author_username ? <UserLink username={n.author_username} /> : push != null ? noteAuthor(n) : "Forgust"}</strong>;
      // but by nobody known (a mirror, a deploy key), it is a sentence of its own: "2 commits were pushed"
      const alone = push != null && !n.author_username && !/^(force-)?pushed |^updated /.test(n.body);
      const changed = push != null && (
        <>
          {" "}
          <Link className="small" to={`${ctx.web}/-/merge_requests/${m.iid}/diffs?push=${push}`}>
            {t("activity.what_changed")}
          </Link>
        </>
      );
      entries.push({ at: n.created_at, key: `n${n.id}`, icon: ev.icon, tone: ev.tone, body: <span>{alone ? text : <>{who} {text}</>}{changed}</span> });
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
              {t("activity.pipeline", { iid: p.iid })}
            </Link>{" "}
            {statusWord(p.status)}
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
    <section className="activity" aria-label={t("activity.title")}>
      <ActivityHead shows={filter} onShow={setFilter} />
      <Timeline entries={entries} />
      <form
        className="composer"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <ErrorBox error={error} />
        <MarkdownEditor projectId={ctx.p.id} rows={3} placeholder={internal ? t("activity.leave_internal") : t("activity.leave")} value={body} onChange={setBody} label={t("activity.label")} commands="merge_request" />
        <div className="row wrap" style={{ justifyContent: "flex-end" }}>
          {m.can_comment_internal && <InternalToggle grow checked={internal} onChange={setInternal} />}
          <div className="row composer-send">
            {m.can_edit && m.state !== "merged" && (
              <button type="button" className="btn" disabled={busy} onClick={() => send(m.state === "opened")}>
                {m.state === "opened" ? (body.trim() ? t("activity.close_with") : t("page.close")) : body.trim() ? t("activity.reopen_with") : t("page.reopen")}
              </button>
            )}
            <button className="btn primary" aria-busy={busy} disabled={busy || !body.trim()}>
              {t("activity.send")}
            </button>
          </div>
        </div>
      </form>
    </section>
  );
}

/** Who owns the changed files (CODEOWNERS), whether they approved, and a
 *  way to ask the ones who are not reviewers yet. */
function CodeOwnersFact({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const { t } = useTranslation("mergeRequests");
  const co = useMrCodeOwners(ctx, m.iid).data;
  const askToReview = useAskToReview(ctx, m, t("owners.asked"));
  if (!co?.file || co.sections.length === 0) return null;
  return (
    <div className="fact">
      <span className="fact-label">{t("owners.title")}</span>
      <div className="fact-value column">
        {co.sections.map((s) => (
          <div key={s.name} className="small" title={s.files.join("\n")}>
            <Trans
              t={t}
              i18nKey="owners.line"
              components={{
                section: (
                  <>
                    <strong>{s.name || t("owners.default")}</strong>
                    {s.optional ? (
                      <span className="faint"> {t("owners.optional")}</span>
                    ) : (
                      co.approval_required && <span className="faint"> {t("owners.approved", { done: s.approved_by.length, total: Math.min(s.approvals_required, Math.max(s.owners.length, 1)) })}</span>
                    )}
                  </>
                ),
                people: (
                  <>
                    {s.owners.length === 0 ? <span className="faint">{t("owners.none")}</span> : s.owners.map((o) => (
                      <span key={o} className={s.approved_by.includes(o) ? "ic-ok" : undefined}>
                        @{o}{" "}
                      </span>
                    ))}
                  </>
                ),
              }}
            />
            <span className="faint">· {t("owners.files", { count: s.files.length })}</span>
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
  const { t } = useTranslation("mergeRequests");
  const mb = useMrBlocks(ctx, m.iid).data;
  const co = useMrCodeOwners(ctx, m.iid).data;
  const askToReview = useAskToReview(ctx, m);
  if (!mb?.blocks.length) return null;
  const ask = offered(mb, co);
  const to = smartTo(ctx, m);
  const shown = mb.blocks.slice(0, 6);
  return (
    <div className="fact stacked">
      <span className="fact-label">{t("blocks.title")}</span>
      <div className="fact-value column">
        {shown.map(({ block: b, files }) => (
          <div key={b.id} className="block-line">
            <Link className="block-chip" to={to(b.id)} title={`${t("blocks.files", { count: files })}${b.description ? `. ${b.description}` : ""}`}>
              <ChipName b={b} />
            </Link>
            <BlockFaces b={b} max={2} />
          </div>
        ))}
        {mb.blocks.length > shown.length && (
          <Link className="small" to={to()}>
            {t("and_more", { count: mb.blocks.length - shown.length })}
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
  const q = useQuery(mrCommitsQuery(ctx, iid));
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

/** When the viewer last reviewed it (a comment on a line, an approval, changes requested), and the
 *  version they had before them. */
function lastReview(notes: S["NoteDto"][], versions: S["MrDiff"][], me: string) {
  const mine = notes.filter((n) => n.author_username === me && (n.system ? n.body === "approved" || n.body === "requested changes" : n.review != null || n.new_line != null || n.old_line != null));
  const last = mine.at(-1);
  if (!last) return undefined;
  const at = Date.parse(last.created_at);
  const version = last.version ?? versions.find((v) => Date.parse(v.created_at) <= at)?.version;
  return version == null ? undefined : { at, version };
}

/**
 * The Changes tab: all that the merge request changes, or, once it was pushed to again, what came
 * since the viewer's review (`?since=review`) or what one push changed (`?push=`, by its version).
 */
function Changes({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const { t } = useTranslation("mergeRequests");
  const { user } = useSession();
  const refresh = useMrRefresh(ctx, m.iid);
  const [params, setParams] = useSearchParams();
  const latest = m.versions[0]?.version ?? 1;
  // what is read stays as it was opened: what is pushed meanwhile waits for its button
  const [seen, setSeen] = useState(latest);
  // newest first; a new target makes a version too, with nothing pushed
  const pushes = m.versions.filter((v, i) => i + 1 < m.versions.length && m.versions[i + 1].head_sha !== v.head_sha);
  const push = pushes.find((v) => String(v.version) === params.get("push"));
  const version = push?.version ?? seen;
  const [opened] = useState(version);
  const notes = useNotes(ctx, m.iid, version);
  // the review they came back after: a comment written here is not a new one to start from
  const [mine, setMine] = useState<ReturnType<typeof lastReview> | null>(null);
  if (mine === null && notes.data) setMine(user && user.username !== m.author_username ? lastReview(notes.data, m.versions, user.username) : undefined);
  const reviewed = mine && pushes.some((v) => v.version > mine.version && v.version <= seen) ? mine : undefined;
  const sinceReview = !push && params.get("since") === "review";
  const from = push ? push.version - 1 : sinceReview ? reviewed?.version : undefined;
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
    const at = new Map<LineKey, ReactNode>();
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
      at.set(key, at.has(key) ? (
        <>
          {at.get(key)}
          {node}
        </>
      ) : node);
    }
    return { threads: at, outdated: out, unresolved, replies };
  }, [notes.data, m]);

  // stable between renders: the diff view re-flattens its rows when it changes
  const partial = from != null;
  const review: Review = useMemo(
    () => ({
      threads,
      unresolved,
      newSide: partial,
      composer: (_key, pos: NewComment, close) => (
        // the old path is the merge request's, not the last push's
        <Composer projectId={ctx.p.id} path={path} version={version} pos={partial ? { ...pos, old_path: pos.new_path } : pos} canInternal={m.can_comment_internal} close={close} refresh={refresh} />
      ),
    }),
    [partial, threads, unresolved, version, path, ctx.p.id, m.can_comment_internal, refresh],
  );

  // who still reads what the latest version takes away from its base: the only ones the Smart View
  // compares
  const smart = useMrSmart(ctx, m);
  const waiting = useWaiting(useMrBlocks(ctx, m.iid));
  const says: Says | undefined = useMemo(() => {
    if (!smart || partial || version !== latest) return undefined;
    return (f) => {
      const at = stillRead(smart, f);
      return at && { line: at.line, node: <StillRead blocks={at.blocks} to={smartTo(ctx, m)} /> };
    };
  }, [smart, partial, version, latest, ctx.web, m.iid]);

  // two of the same minute go by their commit too
  const times = pushes.map((v) => dayTime(Date.parse(v.created_at)));
  const pushed = (v: S["MrDiff"], i: number) => {
    const when = times[i];
    const twin = times.indexOf(when) !== times.lastIndexOf(when);
    return { value: String(v.version), label: twin ? t("versions.pushed_as", { when, sha: v.head_sha.slice(0, 8) }) : t("versions.pushed", { when }), group: t("versions.one_push") };
  };
  // pushed once, there is nothing to choose from
  const which = pushes.length > 0 && (
    <Select
      style={{ width: "auto" }}
      label={t("versions.which")}
      value={push ? String(push.version) : partial ? "review" : ""}
      onChange={(v) => setParams(v === "" ? {} : v === "review" ? { since: v } : { push: v }, { replace: true })}
      options={[
        { value: "", label: t("versions.all") },
        ...(reviewed ? [{ value: "review", label: t("versions.reviewed", { when: dayTime(reviewed.at) }) }] : []),
        ...pushes.map(pushed),
      ]}
    />
  );
  const newer = !push && latest > seen && (
    <button className="btn small" onClick={() => setSeen(latest)}>
      {t("versions.show_new")}
    </button>
  );
  const legend = coverage && cov.data?.pipeline_iid != null && (
    <span className="cov-legend muted">
      <span className="dot ic-ok" aria-hidden="true" />
      {t("versions.covered")}
      <span className="dot ic-danger" aria-hidden="true" />
      {t("versions.not_covered")}
      <span className="faint">·</span>
      <Link to={`${ctx.web}/-/pipelines/${cov.data.pipeline_iid}`}>{t("versions.pipeline", { iid: cov.data.pipeline_iid })}</Link>
    </span>
  );
  // since a review known from the comments: which one, before its diff is asked for
  if (sinceReview && awaiting(notes)) return <Spinner />;
  return (
    <PagedDiff
      web={ctx.web}
      url={(offset) => `${path}/diff${qs({ version, from_version: from, offset })}`}
      review={review}
      coverage={coverage}
      says={says}
      // it opens with its comments, which stand between its lines and above them
      hold={waiting || (version === opened && awaiting(notes))}
      empty={push ? t("versions.nothing_pushed") : partial ? t("versions.nothing_reviewed") : undefined}
      tools={
        (which || legend) && (
          <>
            {which}
            {newer}
            {legend}
          </>
        )
      }
      lead={
        outdated.length > 0 && (
          <details className="card card-body">
            <summary>{t("versions.behind", { count: outdated.length })}</summary>
            <div className="stack" style={{ marginTop: 10 }}>
              {outdated.map((n) => (
                <Thread key={n.id} ctx={ctx} m={m} root={n} replies={replies.get(n.id) ?? []} boxed />
              ))}
            </div>
          </details>
        )
      }
    />
  );
}

function Composer({
  projectId,
  path,
  version,
  pos,
  canInternal,
  close,
  refresh,
}: {
  projectId: number;
  path: string;
  version: number;
  pos: NewComment;
  canInternal: boolean;
  close: () => void;
  refresh: () => Promise<unknown>;
}) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const [body, setBody] = useState("");
  const [internal, setInternal] = useState(false);
  const { busy, error, send } = useSend();
  return (
    <form
      className="thread stack"
      style={{ gap: 6 }}
      onSubmit={(e) => {
        e.preventDefault();
        const { text: _text, above: _above, ...position } = pos;
        void send(() => api.post(`${path}/notes`, { body, internal, position: { version, ...position } }).then(refresh), close);
      }}
    >
      <ErrorBox error={error} />
      {(pos.start_new_line != null || pos.start_old_line != null) && (
        <span className="small muted">
          {t("composer.lines", { span: `${pos.start_new_line ?? pos.start_old_line}–${pos.new_line ?? pos.old_line}` })}
        </span>
      )}
      <MarkdownEditor projectId={projectId} autoFocus rows={3} value={body} onChange={setBody} placeholder={t("composer.placeholder")} label={t("composer.label")} commands="merge_request" />
      {canInternal && <InternalToggle checked={internal} onChange={setInternal} />}
      <div className="row">
        <button className="btn primary small" aria-busy={busy} disabled={busy || !body.trim()}>
          {t("activity.send")}
        </button>
        {pos.new_line != null && pos.text != null && (
          <button
            type="button"
            className="btn small"
            title={t("composer.suggest_hint")}
            onClick={() => setBody((b) => `${b}${b && !b.endsWith("\n") ? "\n" : ""}\`\`\`suggestion${pos.above ? `:-${pos.above}+0` : ""}\n${pos.text}\n\`\`\`\n`)}
          >
            <FileDiff size={14} /> {t("composer.suggest")}
          </button>
        )}
        <button type="button" className="btn small" onClick={close}>
          {t("common:actions.cancel")}
        </button>
      </div>
    </form>
  );
}
