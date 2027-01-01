import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Link, useLocation, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useAhead, useQueries, useQuery, useQueryClient } from "../../api/query";
import { api, qs, refLink, type S } from "../../api/client";
import { ago, dayTime, listed, moment } from "../../words";
import { useSession } from "../../session";
import { awaiting, AuthorLink, Avatar, Badge, Empty, ErrorBox, Field, ImportedMark, InternalMark, InternalToggle, Q, Spinner, UserLink, noteAuthor, useSend, useWaiting, Tabs } from "../../components/ui";
import { MarkdownEditor } from "../../components/MarkdownEditor";
import { TemplatePicker, defaultOf, startedFrom, useTemplates } from "../../components/templates";
import { StateMark, StateOf, issueLook, mrLook } from "../../components/states";
import { DetailHead } from "../../components/DetailHead";
import { EditLabelsButton, LabelList, LabelPicker, SystemText, useLabels } from "../../components/labels";
import { EditPeopleButton, PeopleList, PeoplePicker } from "../../components/people";
import { Select, Switch } from "../../components/controls";
import { ArrowRight, Check, ChevronDown, FileDiff, FileText, GitBranch, GitPullRequestClosed, MessageSquare, FileWarning, PanelRightClose, PanelRightOpen, RotateCcw, Tag } from "lucide-react";
import { attentionQuery, fetchers, keys } from "../../prefetch";
import { Lasted, StatusIcon, statusWord } from "./ci/Status";
import { pipelineQuery } from "./ci/Pipelines";
import { usePref } from "../../shell/theme";
import { useAct, useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { useOneColumn } from "../../shell/media";
import { PagedDiff, firstOf, lineKey, type Coverage, type LineKey, type NewComment, type Review, type Says } from "./Diff";
import { CommitList, CommitRow } from "./History";
import { useSignatures } from "./Signatures";
import type { Ctx } from "./Project";
import { MilestoneFact, useMilestones } from "./Milestones";
import { opening, recount } from "./milestones/stands";
import { ReactionBar, reactionsOf } from "../../components/Reactions";
import { MrCoverage, MrTestSummary, mrCoverage, mrTests } from "./ci/Tests";
import { MrSecurity, mrSecurity } from "./Security";
import { StackMap, StackOnFact, openMrsOf, useOpenMrs, useStackTargets } from "./MrStack";
import { useBranches, useBranchPage } from "./Code";
import { Markdown } from "../../components/Markdown";
import { ActivityHead, Timeline, mergeRuns, pushOf, systemEvent, threadsOf, useNews, type ActivityShows, type LogEntry } from "../../components/timeline";
import { BlockFaces, ChipName } from "./blockMark";
import { issueOfBranch, issueQuery } from "./issueNext";
import { Answers, MrPath, OwnerLines, Reviews, ciPipelines, useMrPipelines } from "./MrPath";
import { SmartCard, askWords, smartTo } from "./MrSmartCard";
import { StillRead } from "./MrSmartLine";
import { lastReview, notesOf, pushesOf, useMrRefresh, useNotes } from "./mrNotes";
import { offered, stillRead } from "./mrSmart";
import { ReplayButton } from "./Replay";
import { reachQuery } from "./reach";
import { clashesQuery, mrCommitsQuery, mrStatusQuery, useAskToReview, useLiveUpdates, useMrAct, useMrBlocks, useMrCodeOwners, useMrSmart } from "./mrQueries";
import { usePageTitle } from "../../shell/title";
import { Choice, CreatePage, MarkdownField, PeopleChoice } from "../../components/Create";

export { MergeRequestList } from "./MrList";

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
  const merged = new Set(counted ? (details.data ?? []).filter((b) => b.ahead === 0).map((b) => b.name) : []);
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
  // a branch named after an issue (its page made it): the merge request has its title, and closes it once it lands
  // where that counts
  const iid = into === ctx.p.default_branch ? issueOfBranch(source) : 0;
  const issue = useQuery({ ...issueQuery(ctx, iid), enabled: iid > 0 });
  const named = issue.data?.state === "opened" ? issue.data : undefined;
  const closes = named && `Closes #${named.iid}`;
  // that, or the branch's name, until something else is written
  const [written, setTitle] = useState<string>();
  const title = written ?? named?.title ?? titleOf(source);
  const templates = useTemplates(ctx.p.id, "merge_request");
  const [text, setDescription] = useState<string>();
  const description = text ?? startedFrom(defaultOf(templates.data), closes);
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
  // it comes with what its choices are made from: none slips in later among the others; once here, it stays, whatever
  // another branch asks for
  const waits = [useWaiting(branches), useWaiting(openMrs), useWaiting(attention), useWaiting(details), useWaiting(templates), useWaiting(issue)].some(Boolean);
  const [here, setHere] = useState(false);
  if (!waits && !here) setHere(true);
  if (waits && !here) return <Spinner page />;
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
        template={<TemplatePicker projectId={ctx.p.id} kind="merge_request" description={description} setDescription={setDescription} ends={closes} />}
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
  // the card's own questions (MrPath, same keys), asked with the merge request
  // rather than once it is shown: the overview comes in one piece, where the card used to
  // push all below it down as it came (half a phone's screen)
  const open = tab === "overview" && (q.data?.state ?? "opened") === "opened";
  const path = `/projects/${ctx.p.id}/merge_requests/${iid}`;
  const status = useQuery({ ...mrStatusQuery(ctx, iid), enabled: open });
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
        // column, right under what its steps say of it
        const card = <SmartCard ctx={ctx} m={m} said={narrow && m.state === "opened"} aside={aside || narrow} />;
        return (
          <div className="stack" style={{ gap: 0 }}>
            <DetailHead
              state={
                <>
                  <StateOf look={mrLook(m.state, m.draft)} />
                  <span>!{m.iid}</span>
                  <span title={moment(m.created_at)}>
                    <Trans t={t} i18nKey="page.opened" values={{ when: ago(m.created_at) }} components={{ who: <AuthorLink x={m} /> }} />
                  </span>
                  <ImportedMark x={m} />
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
                  <MrPath ctx={ctx} m={m} />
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

/** What it says and what was said of it; in one column (`narrow`), whether it can merge first, then
 *  its details right under its description. */
function Overview({ ctx, m, card, narrow, editing, setEditing }: { ctx: Ctx; m: S["MrDetail"]; card: ReactNode; narrow: boolean; editing: boolean; setEditing: (e: boolean) => void }) {
  const { t } = useTranslation("mergeRequests");
  const notes = useNotes(ctx, m.iid);
  const refresh = useMrRefresh(ctx, m.iid);
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  return (
    <div className="stack" style={{ gap: 28 }}>
      {narrow && <MrPath ctx={ctx} m={m} card={card} />}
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

/** Its details, and what is done from them: what its card does not say (whose turn it is, who reviews it). */
function MrFacts({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const { user } = useSession();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const act = useMrAct(ctx, m.iid);
  return (
    <section className="mr-facts">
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
      <div className="fact">
        <span className="fact-label">{t("assignees")}</span>
        <div className="fact-value with-edit">
          <PeopleList people={m.assignees} />
          {m.can_edit && m.state !== "merged" && (
            <PeoplePicker
              projectId={ctx.p.id}
              label={t("assignees")}
              selected={m.assignees}
              onChange={(ids) => act(() => api.put(path, { assignee_ids: ids }))}
              trigger={<EditPeopleButton>{m.assignees.length ? undefined : t("common:actions.assign")}</EditPeopleButton>}
            />
          )}
        </div>
      </div>
      {/* open, its card says who reviews it */}
      {m.state !== "opened" && m.reviewers.length + m.approvals.length > 0 && (
        <div className="fact">
          <span className="fact-label">{t("reviewers")}</span>
          <div className="fact-value">
            <Reviews m={m} me={user?.id} />
          </div>
        </div>
      )}
      <CodeOwnersFact ctx={ctx} m={m} />
      <div className="fact">
        <span className="fact-label">{t("facts.labels")}</span>
        <div className="fact-value with-edit">
          {m.labels.length === 0 ? <span className="muted">{t("facts.no_labels")}</span> : <LabelList labels={m.labels} />}
          {ctx.p.can_push && m.state !== "merged" && (
            <LabelPicker
              projectId={ctx.p.id}
              manage={`${ctx.web}/-/labels`}
              value={m.labels.map((l) => l.name)}
              onChange={(names) => act(() => api.put(`${path}/labels`, { labels: names }))}
              trigger={<EditLabelsButton />}
            />
          )}
        </div>
      </div>
      <BlocksFact ctx={ctx} m={m} />
      <MilestoneFact
        ctx={ctx}
        current={m.milestone_id}
        title={m.milestone_title}
        canEdit={ctx.p.can_push && m.state !== "merged"}
        onChange={(id) => act(() => api.put(path, { milestone_id: id }))}
      />
      <StackOnFact ctx={ctx} m={m} />
    </section>
  );
}

/** The AI's status on a merge request, and `act`, which reads it again after, with the merge request:
 *  one request for every comment of the page (the same key). */
function useAiStatus(ctx: Ctx, m: S["MrDetail"]) {
  const qc = useQueryClient();
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}/ai_review`;
  const { data } = useQuery({ queryKey: ["mr", ctx.p.id, m.iid, "ai_review"], queryFn: () => api.get<S["AiReviewStatus"]>(path) });
  const act = useAct(() => qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, m.iid] }));
  return { path, status: data, act };
}

/** A comment of a bot's. One of the AI's that suggests something is a line that says what, with Apply under it for
 *  whoever may, once; all it says is in the fold. */
function BotNote({ ctx, m, n }: { ctx: Ctx; m: S["MrDetail"]; n: S["NoteDto"] }) {
  const { t } = useTranslation("mergeRequests");
  const { status } = useAiStatus(ctx, m);
  const body = <Markdown className="markdown" html={n.body_html} />;
  const d = status?.describe?.note_id === n.id ? status.describe : null;
  const l = status?.labels?.note_id === n.id ? status.labels : null;
  if (!d && !l) return body;
  const what = d
    ? d.applied ? t("describe.applied") : t("describe.suggested", { title: d.title })
    : l?.applied ? t("ai_labels.applied") : t("ai_labels.suggested", { labels: listed(l?.labels ?? []) });
  return (
    <>
      <details className="ai-suggestion">
        <summary>{what}</summary>
        {body}
      </details>
      <AiDescriptionApply ctx={ctx} m={m} noteId={n.id} />
      <AiLabelsApply ctx={ctx} m={m} noteId={n.id} />
    </>
  );
}

/** `/describe`'s suggestion, for whoever may edit the merge request. */
function AiDescriptionApply({ ctx, m, noteId }: { ctx: Ctx; m: S["MrDetail"]; noteId: number }) {
  const { t } = useTranslation("mergeRequests");
  const confirm = useConfirm();
  const { path, status, act } = useAiStatus(ctx, m);
  const d = status?.describe;
  if (!d?.can_apply || d.note_id !== noteId) return null;
  const onApply = async () => {
    const ok = await confirm({ title: t("describe.title"), body: t("describe.body", { title: d.title }), action: t("describe.action") });
    if (ok) await act(() => api.post(`${path}/description`), t("describe.applied"));
  };
  return (
    <button className="btn small primary suggestion-apply" onClick={onApply}>
      <FileText size={14} /> {t("describe.apply")}
    </button>
  );
}

/** `/labels`' suggestion, for whoever can push. They add to those it has, and come off like any other: not asked first. */
function AiLabelsApply({ ctx, m, noteId }: { ctx: Ctx; m: S["MrDetail"]; noteId: number }) {
  const { t } = useTranslation("mergeRequests");
  const { path, status, act } = useAiStatus(ctx, m);
  const l = status?.labels;
  if (!l?.can_apply || l.note_id !== noteId) return null;
  const onApply = () => act(() => api.post(`${path}/labels`), t("ai_labels.applied"));
  return (
    <button className="btn small primary suggestion-apply" onClick={onApply}>
      <Tag size={14} /> {t("ai_labels.apply")}
    </button>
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

/**
 * A comment with its replies. Code threads (`boxed`) are framed, with their
 * file and line, open/resolved state and a resolve control; one that was resolved takes a line, which a click opens.
 * `isNew` marks the replies that came since the reader's last visit.
 */
function Thread({ ctx, m, root, replies, boxed, isNew }: { ctx: Ctx; m: S["MrDetail"]; root: S["NoteDto"]; replies: S["NoteDto"][]; boxed?: boolean; isNew?: (n: S["NoteDto"]) => boolean }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const { hash } = useLocation();
  const came = !!isNew && !isNew(root) ? replies.filter(isNew) : [];
  // one resolved while it is read stays as it is; so does one a link leads to, or with something new in it
  const [folded, setFolded] = useState(!!boxed && !!root.resolved_at && hash !== `#note_${root.id}` && !came.length);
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
  if (folded && root.resolved_at) return <FoldedThread root={root} count={replies.length + 1} at={file && `${file}:${span ?? line}`} open={() => setFolded(false)} />;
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
          {root.resolved_at && (
            <button type="button" className="icon-btn thread-fold" aria-expanded title={t("thread.fold")} aria-label={t("thread.fold")} onClick={() => setFolded(true)}>
              <ChevronDown size={14} />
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
                {came.includes(n) && <span className="note-new">{t("common:activity.new")}</span>}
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
              ) : n.author_bot ? (
                <BotNote ctx={ctx} m={m} n={n} />
              ) : (
                <Markdown className="markdown" html={n.body_html} />
              )}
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

/** A thread that was resolved: who began it and its first words, where, and how many comments it holds. */
function FoldedThread({ root, count, at, open }: { root: S["NoteDto"]; count: number; at?: string | null; open: () => void }) {
  const { t } = useTranslation(["mergeRequests", "turns"]);
  const says = useMemo(() => opening(root.body) || new DOMParser().parseFromString(root.body_html, "text/html").body.textContent?.trim(), [root.body, root.body_html]);
  return (
    <button type="button" id={`note_${root.id}`} className="thread-line" aria-expanded={false} onClick={open}>
      <Check size={14} className="ic-ok" aria-hidden />
      <span className="visually-hidden">{t("thread.resolved")} </span>
      <Avatar name={noteAuthor(root)} username={root.author_username} title={noteAuthor(root)} />
      <span className="ellipsis grow">{says}</span>
      {at && (
        <span className="mono faint thread-at" title={at}>
          {at.slice(at.lastIndexOf("/") + 1)}
        </span>
      )}
      <span className="thread-count" title={t("turns:row.comments", { count })}>
        <MessageSquare size={13} aria-hidden /> {count}
      </span>
      <ChevronDown size={14} aria-hidden />
    </button>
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
  const isNew = useNews(ctx.p.id, `!${m.iid}`, [...notes, ...(pipelines.data ?? [])]);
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
      entries.push({ at: n.created_at, key: `n${n.id}`, icon: ev.icon, tone: ev.tone, isNew: isNew(n), body: <span>{alone ? text : <>{who} {text}</>}{changed}</span> });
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
      isNew: isNew(n),
      body: <Thread ctx={ctx} m={m} root={n} replies={replies.get(n.id) ?? []} boxed={code} isNew={isNew} />,
    });
  }
  if (filter !== "comments")
    for (const p of pipelines.data ?? [])
      entries.push({
        at: p.created_at,
        key: `p${p.id}`,
        icon: <StatusIcon status={p.status} size={14} />,
        tone: "plain",
        isNew: isNew(p),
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

/** Who owns the changed files (CODEOWNERS), and whether they approved. Open and their approval asked for, its card says it. */
function CodeOwnersFact({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const { t } = useTranslation("mergeRequests");
  const co = useMrCodeOwners(ctx, m.iid).data;
  if (!co?.file || !co.sections.some((s) => s.owners.length || s.approved_by.length) || (m.state === "opened" && co.approval_required)) return null;
  return (
    <div className="fact">
      <span className="fact-label">{t("owners.title")}</span>
      <div className="fact-value column">
        <OwnerLines of={co} />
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

/** Under the last file: whoever reviews it answers where they have read. */
function EndOfChanges({ ctx, m, since }: { ctx: Ctx; m: S["MrDetail"]; since: boolean }) {
  const { t } = useTranslation("mergeRequests");
  const { user } = useSession();
  if (!user) return null;
  return (
    <section className="end-of-changes" aria-label={t("end.title")}>
      <Avatar name={user.name || user.username} username={user.username} />
      <div className="grow">
        <strong>{t("end.title")}</strong>
        <span className="muted small">{m.approved_by_me ? t("end.approved") : since ? t("end.since") : t("end.last", { count: m.versions[0]?.files_count ?? 1 })}</span>
      </div>
      <Answers ctx={ctx} m={m} last />
    </section>
  );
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
  const pushes = pushesOf(m.versions);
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
      // of the latest version alone, read to its end
      foot={!push && version === latest && m.state === "opened" && m.can_approve && <EndOfChanges ctx={ctx} m={m} since={partial} />}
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
