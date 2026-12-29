import { Fragment, useState, type FormEvent, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useAhead, useQuery, useQueryClient, keepPreviousData } from "../../api/query";
import { CheckCircle2, GitMerge, GitPullRequestClosed, GitPullRequestArrow, MessageSquare, Pencil, Plus, RotateCcw, Trash2 } from "lucide-react";
import { api, qs, type S } from "../../api/client";
import { ago, day, moment } from "../../words";
import { AuthorLink, Avatar, Badge, ConfidentialMark, Empty, ErrorBox, Field, FieldGroup, FilterTabs, ImportedMark, InternalMark, InternalToggle, ListHead, Q, SearchField, authorOf, Pager, useNamed, useSend, useListed } from "../../components/ui";
import { Select, Switch } from "../../components/controls";
import { useListAddress } from "../../components/listAddress";
import { TemplatePicker, templatesOf } from "../../components/templates";
import { MarkdownEditor } from "../../components/MarkdownEditor";
import { EditLabelsButton, LabelChip, LabelLine, LabelList, LabelPicker, MilestoneChip, SystemText, useLabels } from "../../components/labels";
import { EditPeopleButton, PeopleAvatars, PeopleList, PeoplePicker } from "../../components/people";
import { useSession } from "../../session";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { ActivityHead, Timeline, mergeRuns, systemEvent, threadsOf, type ActivityShows, type LogEntry } from "../../components/timeline";
import { usePref } from "../../shell/theme";
import { useOneColumn } from "../../shell/media";
import type { Ctx } from "./Project";
import { DueDateFact, MilestoneFact, overdue, useMilestones } from "./Milestones";
import { ReachOf } from "./reach";
import { reactionsOf, ReactionBar } from "../../components/Reactions";
import { Markdown } from "../../components/Markdown";
import { StateMark, StateOf, issueLook } from "../../components/states";
import { DetailHead } from "../../components/DetailHead";
import { FormDialog, useJustAdded } from "../../components/FormDialog";
import { Choice, CreatePage, MarkdownField, PeopleChoice } from "../../components/Create";
import { usePageTitle } from "../../shell/title";

type State = "opened" | "closed" | "all";

function IssueIcon({ state }: { state: string }) {
  return <StateMark look={issueLook(state)} className="row-icon" />;
}

const PER_PAGE = 50;

export function IssueList({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["issues", "common"]);
  const qc = useQueryClient();
  const { user } = useSession();
  const { params, set, search: term, typed, setTyped, page, setPage } = useListAddress();
  const state = (params.get("state") as State) || "opened";
  const label = params.get("label") ?? "";
  const milestone = params.get("milestone") ?? "";
  const milestones = useMilestones(ctx.p.id, "all");
  const labels = useLabels(ctx.p.id);
  const q = useQuery({
    queryKey: ["issues", ctx.p.id, state, label, milestone, term, page],
    queryFn: () => api.get<S["IssueList"]>(`/projects/${ctx.p.id}/issues${qs({ state, label, milestone, search: term, page, per_page: PER_PAGE })}`),
    placeholderData: keepPreviousData,
  });
  const listed = useListed(q, { state, filtered: !!(term || label || milestone) });
  const labelTo = (l: S["Label"]) => `${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`;
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("title"));
  // asked for as the pointer comes to the button: its page arrives with them
  const askTemplates = () => void qc.prefetchQuery(templatesOf(ctx.p.id, "issue"));
  const newIssue = user && (
    <Link className="btn primary" to={`${ctx.web}/-/issues/new`} onMouseEnter={askTemplates} onFocus={askTemplates}>
      <Plus size={14} /> <span className="btn-words">{t("new")}</span>
    </Link>
  );
  return (
    <div className="stack list-page">
      <ListHead title={t("title")}>{!named && newIssue}</ListHead>
      <div className="list-toolbar">
        <FilterTabs
          label={t("state")}
          value={state}
          onChange={(v) => set("state", v === "opened" ? "" : v)}
          options={[
            { value: "opened", label: t("tabs.open"), count: q.data?.opened },
            { value: "closed", label: t("tabs.closed"), count: q.data?.closed },
            { value: "all", label: t("tabs.all"), count: q.data && q.data.opened + q.data.closed },
          ]}
        />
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
              // not words: the server's name for issues on none
              options={[{ value: "", label: t("filter.any_milestone") }, { value: "None", label: t("filter.no_milestone") }, ...(milestones.data ?? []).map((m) => ({ value: m.title, label: m.title }))]}
              style={{ width: 170 }}
            />
          )}
          {/* the search and the button keep together as the row wraps */}
          <span className="toolbar-find">
            <SearchField value={typed} onChange={setTyped} placeholder={t("filter.search")} />
            {named && newIssue}
          </span>
        </div>
      </div>
      <Q q={q}>
        {(d) =>
          d.issues.length === 0 ? (
            <Empty>
              {listed.filtered ? (
                t("none.match")
              ) : listed.state === "opened" ? (
                user ? (
                  <Trans t={t} i18nKey="none.open_link" components={{ new: <Link to={`${ctx.web}/-/issues/new`} className="strong-link" /> }} />
                ) : (
                  t("none.open")
                )
              ) : (
                t(listed.state === "all" ? "none.all" : "none.closed")
              )}
            </Empty>
          ) : (
            <div className="list rows">
              {d.issues.map((i) => (
                <div className="item issue-row" key={i.id}>
                  <IssueIcon state={i.state} />
                  <div className="grow" style={{ minWidth: 0 }}>
                    <div className="row-title wrap">
                      <Link to={`${ctx.web}/-/issues/${i.iid}`} className="ellipsis">
                        {i.title}
                      </Link>
                      {i.confidential && <ConfidentialMark />}
                      <LabelLine labels={i.labels} to={labelTo} />
                    </div>
                    <div className="row-meta">
                      <span>#{i.iid}</span>
                      <span>
                        {i.state === "closed" && i.closed_at ? (
                          <Trans t={t} i18nKey="row.closed" values={{ when: ago(i.closed_at) }} components={{ who: <AuthorLink x={i} /> }} />
                        ) : (
                          <Trans t={t} i18nKey="row.opened" values={{ when: ago(i.created_at) }} components={{ who: <AuthorLink x={i} /> }} />
                        )}
                      </span>
                      {i.milestone_title && <MilestoneChip web={ctx.web} id={i.milestone_id} title={i.milestone_title} />}
                      {i.due_date && (
                        <span className={i.state === "opened" && overdue(i.due_date) ? "error-text nowrap" : "nowrap"} title={t("row.due_title")}>
                          {t("row.due", { date: day(i.due_date) })}
                        </span>
                      )}
                    </div>
                  </div>
                  <PeopleAvatars people={i.assignees} label={t("assignee")} />
                  {i.notes_count > 0 && (
                    <span className="row-comments" title={t("row.comments", { count: i.notes_count })}>
                      <MessageSquare size={14} /> {i.notes_count}
                    </span>
                  )}
                  <span className="row-time" title={moment(i.updated_at)}>
                    {ago(i.updated_at)}
                  </span>
                </div>
              ))}
            </div>
          )
        }
      </Q>
      <Pager q={q} page={page} count={q.data?.issues.length} perPage={PER_PAGE} onPage={setPage} labels={[t("common:pager.newer"), t("common:pager.older")]} />
    </div>
  );
}

export function NewIssue({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["issues", "common"]);
  const nav = useNavigate();
  const qc = useQueryClient();
  // prefilled from elsewhere (`?title=&description=`): the Smart View's "Open an issue"
  const [prefill] = useSearchParams();
  const [title, setTitle] = useState(prefill.get("title") ?? "");
  const [description, setDescription] = useState(prefill.get("description") ?? "");
  const [assignees, setAssignees] = useState<S["UserBrief"][]>([]);
  const [labels, setLabels] = useState<string[]>([]);
  const [milestone, setMilestone] = useState(0);
  const [due, setDue] = useState("");
  const [confidential, setConfidential] = useState(false);
  const all = useLabels(ctx.p.id);
  const create = async () => {
    const i = await api.post<S["IssueDto"]>(`/projects/${ctx.p.id}/issues`, {
      title,
      description,
      assignee_ids: assignees.map((p) => p.id),
      labels,
      milestone_id: milestone || undefined,
      due_date: due || undefined,
      confidential,
    });
    // its list, and what counts the issues of a label or of a milestone
    for (const key of ["issues", "labels", "milestones"]) qc.invalidateQueries({ queryKey: [key, ctx.p.id] });
    nav(`${ctx.web}/-/issues/${i.iid}`);
  };
  return (
    <CreatePage
      title={t("new")}
      sub={t("create.sub")}
      action={t("create.action")}
      ready={!!title.trim()}
      submit={create}
      back={`${ctx.web}/-/issues`}
      side={
        <>
          <PeopleChoice projectId={ctx.p.id} label={t("assignees")} people={assignees} onChange={setAssignees} />
          {/* labels and milestones sort the work: for those who do it */}
          {ctx.p.can_push && (
            <>
              <Choice label={t("labels_title")}>
                <LabelList labels={(all.data ?? []).filter((l) => labels.includes(l.name))} />
                <LabelPicker projectId={ctx.p.id} manage={`${ctx.web}/-/labels`} value={labels} onChange={setLabels} trigger={<EditLabelsButton>{labels.length > 0 ? t("common:actions.edit") : t("common:actions.choose")}</EditLabelsButton>} />
              </Choice>
              <MilestoneFact ctx={ctx} current={milestone} canEdit onChange={setMilestone} />
            </>
          )}
          <DueDateFact value={due} open canEdit onChange={setDue} />
          <Choice label={t("visibility")} hint={t(whoSees(confidential))}>
            <Switch checked={confidential} onChange={setConfidential}>
              {t("confidential")}
            </Switch>
          </Choice>
        </>
      }
    >
      <Field label={t("create.name")}>
        <input className="create-name" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t("create.placeholder")} />
      </Field>
      <MarkdownField
        projectId={ctx.p.id}
        rows={14}
        value={description}
        onChange={setDescription}
        template={<TemplatePicker projectId={ctx.p.id} kind="issue" description={description} setDescription={setDescription} />}
      />
    </CreatePage>
  );
}

/** Who sees an issue, under its Confidential switch. */
const whoSees = (confidential: boolean) => (confidential ? "sees_confidential" : "sees_everyone");

export function IssuePage({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const { t } = useTranslation(["issues", "common"]);
  const qc = useQueryClient();
  const toast = useToast();
  const path = `/projects/${ctx.p.id}/issues/${iid}`;
  const q = useQuery({ queryKey: ["issue", ctx.p.id, iid], queryFn: () => api.get<S["IssueDetail"]>(path) });
  usePageTitle(q.data && t("page_title", { title: q.data.title, iid }));
  const notes = useQuery({ queryKey: ["issue", ctx.p.id, iid, "notes"], queryFn: () => api.get<S["IssueNoteDto"][]>(`${path}/notes`) });
  useAhead(reactionsOf(path));
  const labels = useLabels(ctx.p.id);
  const [editing, setEditing] = useState(false);
  const narrow = useOneColumn();
  // ends once the issue and its comments are read again
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["issues", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["labels", ctx.p.id] });
    return qc.invalidateQueries({ queryKey: ["issue", ctx.p.id, iid] });
  };
  const update = async (body: object, done?: string) => {
    try {
      await api.put(path, body);
      if (done) toast.ok(done);
      refresh();
    } catch (e) {
      toast.error(e);
    }
  };
  // beside what the issue says; in one column, right under it
  const facts = (i: S["IssueDetail"]) => (
    <aside className="mr-aside" aria-label={t("details")}>
      <section className="mr-facts">
        <div className="fact">
          <span className="fact-label">{t("assignees")}</span>
          <div className="fact-value column">
            <PeopleList people={i.assignees} />
            {i.can_assign && (
              <PeoplePicker projectId={ctx.p.id} label={t("assignees")} selected={i.assignees} onChange={(ids) => update({ assignee_ids: ids })} trigger={<EditPeopleButton />} />
            )}
          </div>
        </div>
        <div className="fact">
          <span className="fact-label">{t("labels_title")}</span>
          <div className="fact-value column">
            {i.labels.length === 0 ? <span className="muted">{t("no_labels")}</span> : <LabelList labels={i.labels} to={(l) => `${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`} />}
            {i.can_label && (
              <LabelPicker
                projectId={ctx.p.id}
                manage={`${ctx.web}/-/labels`}
                value={i.labels.map((l) => l.name)}
                onChange={(names) => update({ labels: names })}
                trigger={<EditLabelsButton />}
              />
            )}
          </div>
        </div>
        <MilestoneFact ctx={ctx} current={i.milestone_id} title={i.milestone_title} canEdit={i.can_label} onChange={(id) => update({ milestone_id: id })} />
        {i.merge_requests.length > 0 && (
          <div className="fact stacked">
            <span className="fact-label">{t("mrs.title")}</span>
            <div className="fact-value column related-mrs">
              {i.merge_requests.map((m) => (
                <Fragment key={m.iid}>
                  <Link to={`${ctx.web}/-/merge_requests/${m.iid}`} className="related-mr" title={t(m.closes ? "mrs.closes_hint" : "mrs.mentions_hint")}>
                    <MrStateMark state={m.state} />
                    <span className="ellipsis">{m.title}</span>
                    <span className="faint nowrap">!{m.iid}</span>
                    {m.closes && <Badge>{t("mrs.closes")}</Badge>}
                  </Link>
                  {m.closes && m.state === "merged" && <ReachOf ctx={ctx} of={{ merge_request: m.iid }} />}
                </Fragment>
              ))}
            </div>
          </div>
        )}
        {(i.can_set_confidential || i.confidential) && (
          <div className="fact">
            <span className="fact-label">{t("visibility")}</span>
            <div className="fact-value column">
              {i.can_set_confidential ? (
                <Switch checked={i.confidential} onChange={(v) => update({ confidential: v }, t(v ? "made_confidential" : "made_visible"))}>
                  {t("confidential")}
                </Switch>
              ) : (
                <span>{t("confidential")}</span>
              )}
              <span className="muted small">{t(whoSees(i.confidential))}</span>
            </div>
          </div>
        )}
        <DueDateFact value={i.due_date} open={i.state === "opened"} canEdit={i.can_edit} onChange={(d) => update({ due_date: d })} />
        <div className="fact">
          <span className="fact-label">{t("author")}</span>
          <div className="fact-value">
            <Avatar name={authorOf(i)} username={i.author_username} />
            <AuthorLink x={i} name />
            <ImportedMark x={i} />
          </div>
        </div>
        <div className="fact">
          <span className="fact-label">{t("created")}</span>
          <div className="fact-value" title={moment(i.created_at)}>
            {day(i.created_at)}
          </div>
        </div>
      </section>
    </aside>
  );
  return (
    <Q q={q}>
      {(i) => (
        <div className="stack">
          <DetailHead
            state={
              <>
                <StateOf look={issueLook(i.state)} />
                {i.confidential && <ConfidentialMark />}
                <span>#{i.iid}</span>
                <span>
                  <Trans t={t} i18nKey="head.opened" values={{ when: ago(i.created_at) }} components={{ who: <AuthorLink x={i} /> }} />
                </span>
                {i.updated_at !== i.created_at && <span>{t("head.updated", { when: ago(i.updated_at) })}</span>}
              </>
            }
            title={i.title}
            words={
              i.can_edit &&
              (i.state === "opened" ? (
                <button className="btn" onClick={() => update({ state_event: "close" }, t("closed_done"))}>
                  <CheckCircle2 size={14} /> {t("close")}
                </button>
              ) : (
                <button className="btn" onClick={() => update({ state_event: "reopen" }, t("reopened_done"))}>
                  <RotateCcw size={14} /> {t("reopen")}
                </button>
              ))
            }
            edit={i.can_edit && !editing && { label: t("head.edit"), onClick: () => setEditing(true) }}
          />
          <div className={narrow ? "mr-layout" : "mr-layout with-panel"}>
            <div className="mr-main">
              <div className="stack" style={{ gap: 28 }}>
                {editing ? (
                  <EditIssue projectId={ctx.p.id} i={i} path={path} refresh={refresh} close={() => setEditing(false)} />
                ) : (
                  <section className="mr-description markdown" aria-label={t("description")}>
                    {i.description ? <Markdown html={i.description_html} /> : <p className="muted">{t("no_description")}</p>}
                  </section>
                )}
                <ReactionBar base={path} />
                {narrow && facts(i)}
                <Q q={notes}>{(list) => <IssueActivity ctx={ctx} i={i} notes={list} labels={labels.data} refresh={refresh} />}</Q>
              </div>
            </div>
            {!narrow && facts(i)}
          </div>
        </div>
      )}
    </Q>
  );
}

function EditIssue({ projectId, i, path, refresh, close }: { projectId: number; i: S["IssueDetail"]; path: string; refresh: () => Promise<unknown>; close: () => void }) {
  const { t } = useTranslation(["issues", "common"]);
  const [title, setTitle] = useState(i.title);
  const [description, setDescription] = useState(i.description);
  const { busy, error, send } = useSend();
  return (
    <form
      className="mr-card stack"
      onSubmit={(e) => {
        e.preventDefault();
        void send(() => api.put(path, { title, description }).then(refresh), close);
      }}
    >
      <ErrorBox error={error} />
      <Field label={t("create.name")}>
        <input value={title} onChange={(e) => setTitle(e.target.value)} />
      </Field>
      <Field label={t("description")}>
        <MarkdownEditor projectId={projectId} rows={8} value={description} onChange={setDescription} label={t("description")} />
      </Field>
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

function IssueActivity({ ctx, i, notes, labels, refresh }: { ctx: Ctx; i: S["IssueDetail"]; notes: S["IssueNoteDto"][]; labels?: S["LabelWithCounts"][]; refresh: () => Promise<unknown> }) {
  const { t } = useTranslation(["issues", "common"]);
  const { user } = useSession();
  const milestones = useMilestones(ctx.p.id, "all");
  const toast = useToast();
  const [body, setBody] = useState("");
  const [internal, setInternal] = useState(false);
  const { busy, error, send: sendBox } = useSend();
  const [shows, setShows] = usePref<ActivityShows>("issue.activity", "all");
  const path = `/projects/${ctx.p.id}/issues/${i.iid}`;
  const send = (close?: boolean) =>
    sendBox(
      async () => {
        if (body.trim()) await api.post(`${path}/notes`, { body, internal });
        if (close != null) await api.put(path, { state_event: close ? "close" : "reopen" });
        // History hides comments: back to everything, so the new one shows
        if (shows === "history" && body.trim()) setShows("all");
        await refresh();
      },
      () => {
        setBody("");
        setInternal(false);
      },
    );
  const { roots, replies } = threadsOf(notes);
  const entries: LogEntry[] = [];
  // one person's changes within a minute: a line for each list they changed (mergeRuns)
  for (const n of mergeRuns(roots)) {
    if (n.system) {
      if (shows === "comments") continue;
      const ev = systemEvent(n.body, "issue");
      entries.push({
        at: n.created_at,
        key: `n${n.id}`,
        icon: ev.icon,
        tone: ev.tone,
        body: (
          <span>
            <strong>
              <AuthorLink x={n} />
            </strong>{" "}
            <SystemText body={n.body} web={ctx.web} labels={labels} milestones={milestones.data} />
          </span>
        ),
      });
      continue;
    }
    if (shows === "history") continue;
    entries.push({
      at: n.created_at,
      key: `n${n.id}`,
      icon: <Avatar name={authorOf(n)} username={n.author_username} />,
      tone: "avatar",
      body: <IssueThread ctx={ctx} i={i} root={n} replies={replies.get(n.id) ?? []} refresh={refresh} toast={toast} />,
    });
  }
  return (
    <section className="activity" aria-label={t("common:activity.title")}>
      <ActivityHead shows={shows} onShow={setShows} />
      <Timeline entries={entries} />
      {user ? (
        <form
          className="composer"
          onSubmit={(e) => {
            e.preventDefault();
            void send();
          }}
        >
          <ErrorBox error={error} />
          <MarkdownEditor projectId={ctx.p.id} rows={3} placeholder={t(internal ? "comment.leave_internal" : "comment.leave")} value={body} onChange={setBody} label={t("comment.label")} commands="issue" />
          <div className="row wrap" style={{ justifyContent: "flex-end" }}>
            {i.can_comment_internal && <InternalToggle grow checked={internal} onChange={setInternal} />}
            <div className="row composer-send">
              {i.can_edit && (
                <button type="button" className="btn" disabled={busy} onClick={() => send(i.state === "opened")}>
                  {t(i.state === "opened" ? (body.trim() ? "close_with" : "close") : body.trim() ? "reopen_with" : "reopen")}
                </button>
              )}
              <button className="btn primary" aria-busy={busy} disabled={busy || !body.trim()}>
                {t("comment.send")}
              </button>
            </div>
          </div>
        </form>
      ) : (
        <p className="muted small">
          <Trans t={t} i18nKey="comment.sign_in" components={{ in: <Link to={`/login?next=${encodeURIComponent(location.pathname)}`} /> }} />
        </p>
      )}
    </section>
  );
}

/**
 * A comment with the replies under it, as a merge request's: Reply opens a box under the last;
 * a reply is as internal as its thread.
 */
function IssueThread({ ctx, i, root, replies, refresh, toast }: { ctx: Ctx; i: S["IssueDetail"]; root: S["IssueNoteDto"]; replies: S["IssueNoteDto"][]; refresh: () => Promise<unknown>; toast: ReturnType<typeof useToast> }) {
  const { t } = useTranslation(["issues", "common"]);
  const { user } = useSession();
  const [reply, setReply] = useState("");
  const [open, setOpen] = useState(false);
  const { busy, error, send } = useSend();
  const last = replies.at(-1) ?? root;
  const answer = (e: FormEvent) => {
    e.preventDefault();
    void send(
      () => api.post(`/projects/${ctx.p.id}/issues/${i.iid}/notes`, { body: reply, parent_id: root.id }).then(refresh),
      () => {
        setReply("");
        setOpen(false);
      },
    );
  };
  return (
    <div id={`note_${root.id}`} className={`thread plain ${root.internal ? "internal" : ""}`}>
      <div className="thread-notes">
        {[root, ...replies].map((n) => (
          <IssueComment key={n.id} ctx={ctx} i={i} n={n} root={root} replies={n.id === root.id ? replies.length : 0} refresh={refresh} toast={toast}>
            {user && !open && n === last && (
              <button className="link-btn small" onClick={() => setOpen(true)}>
                {t("comment.reply")}
              </button>
            )}
          </IssueComment>
        ))}
        <ErrorBox error={error} />
        {open && (
          <form className="stack" style={{ gap: 6 }} onSubmit={answer}>
            <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={reply} onChange={setReply} placeholder={t(root.internal ? "comment.reply_internal" : "comment.reply_placeholder")} label={t("comment.reply_label")} commands="issue" />
            <div className="row">
              <button className="btn primary small" aria-busy={busy} disabled={busy || !reply.trim()}>
                {t("comment.reply")}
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

/** One comment of a thread: its author edits it; they, or a Maintainer, delete it (the first one with
 *  its replies). `children`: what ends its reactions' line (Reply, under the last). */
function IssueComment({ ctx, i, n, root, replies, refresh, toast, children }: { ctx: Ctx; i: S["IssueDetail"]; n: S["IssueNoteDto"]; root: S["IssueNoteDto"]; replies: number; refresh: () => Promise<unknown>; toast: ReturnType<typeof useToast>; children?: ReactNode }) {
  const { t } = useTranslation(["issues", "common"]);
  const { user } = useSession();
  const confirm = useConfirm();
  const [editing, setEditing] = useState(false);
  const [body, setBody] = useState(n.body);
  const { busy, error, send } = useSend();
  const path = `/projects/${ctx.p.id}/issues/${i.iid}/notes/${n.id}`;
  const own = user?.id === n.author_id;
  return (
    <div className="note">
      {/* the first one's face is the timeline's */}
      {n.id !== root.id && <Avatar name={authorOf(n)} username={n.author_username} />}
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="note-meta">
          <strong>
            <AuthorLink x={n} name />
          </strong>{" "}
          <span className="faint">{ago(n.created_at)}</span>
          {/* replies to an internal thread are internal too: its tint says so */}
          {n.internal && (n.id === root.id || !root.internal) && <InternalMark />}
          <ImportedMark x={n} />
          <span className="note-acts">
            {own && !editing && (
              <button className="link-btn small" onClick={() => setEditing(true)}>
                {t("common:actions.edit")}
              </button>
            )}
            {(own || ctx.p.can_admin) && (
              <button
                className="link-btn small danger"
                aria-label={t("comment.delete")}
                onClick={async () => {
                  const body = replies ? t("comment.delete_replies", { count: replies }) : undefined;
                  if (!(await confirm({ title: t("comment.delete_title"), body, action: t("comment.delete"), danger: true }))) return;
                  await api.del(path).catch(toast.error);
                  refresh();
                }}
              >
                {t("common:actions.delete")}
              </button>
            )}
          </span>
        </div>
        {editing ? (
          <form
            className="stack"
            style={{ gap: 6 }}
            onSubmit={(e) => {
              e.preventDefault();
              void send(() => api.put(path, { body }).then(refresh), () => setEditing(false));
            }}
          >
            <ErrorBox error={error} />
            <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={body} onChange={setBody} label={t("comment.edit")} />
            <div className="row">
              <button className="btn primary small" aria-busy={busy} disabled={busy || !body.trim()}>
                {t("common:actions.save")}
              </button>
              <button type="button" className="btn small" onClick={() => setEditing(false)}>
                {t("common:actions.cancel")}
              </button>
            </div>
          </form>
        ) : (
          <>
            <Markdown className="markdown" html={n.body_html} />
            <div className="note-foot">
              <ReactionBar base={`/projects/${ctx.p.id}/issues/${i.iid}`} noteId={n.id} />
              {children}
            </div>
          </>
        )}
      </div>
    </div>
  );
}

// ------------------------------------------------------------------ labels page

export function LabelsPage({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["issues", "common"]);
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const labels = useLabels(ctx.p.id);
  const [search, setSearch] = useState("");
  const [editing, setEditing] = useState<number | "new" | null>(null);
  const fresh = useJustAdded();
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["labels", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["issues", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["issue", ctx.p.id] });
  };
  const target = typeof editing === "number" ? labels.data?.find((l) => l.id === editing) : undefined;
  const close = () => setEditing(null);
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("labels.title"));
  const addLabel = ctx.p.can_push && (
    <button className="btn primary" onClick={() => setEditing("new")}>
      <Plus size={14} /> {t("labels.add_a")}
    </button>
  );
  return (
    <div className="stack list-page">
      <ListHead title={t("labels.title")} sub={t("labels.sub")}>
        {!named && addLabel}
      </ListHead>
      <FormDialog open={editing != null} onClose={close} title={t(editing === "new" ? "labels.add_a" : "labels.edit_title")}>
        {(editing === "new" || target) && (
          <LabelForm
            key={String(editing)}
            ctx={ctx}
            label={target}
            onCancel={close}
            onSaved={(name) => {
              fresh.mark(name);
              close();
              refresh();
            }}
          />
        )}
      </FormDialog>
      <div className="list-toolbar plain">
        <SearchField value={search} onChange={setSearch} placeholder={t("labels.filter")} />
        {named && addLabel && <div className="toolbar-end">{addLabel}</div>}
      </div>
      <Q q={labels}>
        {(all) => {
          const list = all.filter((l) => l.name.toLowerCase().includes(search.toLowerCase()) || l.description.toLowerCase().includes(search.toLowerCase()));
          if (list.length === 0) return <Empty>{t(search ? "labels.no_match" : ctx.p.can_push ? "labels.none_create" : "labels.none")}</Empty>;
          return (
            <div className="list rows">
              {list.map((l) => (
                  <div className={"item label-row" + fresh.fresh(l.name)} key={l.id}>
                    <div className="label-row-name">
                      <LabelChip label={l} />
                    </div>
                    <span className="grow muted small ellipsis">{l.description}</span>
                    {/* what it is on, in words; the issues it is on are a click away */}
                    <span className="label-row-counts muted">
                      {l.open_issues > 0 ? <Link to={`${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`}>{t("labels.open_issues", { count: l.open_issues })}</Link> : <span>{t("labels.open_issues", { count: 0 })}</span>}
                      <span className="faint">·</span>
                      <span>{t("labels.open_mrs", { count: l.open_merge_requests })}</span>
                    </span>
                    {ctx.p.can_push && (
                      <>
                        <button className="icon-btn" aria-label={t("labels.edit", { name: l.name })} title={t("common:actions.edit")} onClick={() => setEditing(l.id)}>
                          <Pencil size={15} />
                        </button>
                        <button
                          className="icon-btn"
                          aria-label={t("labels.delete", { name: l.name })}
                          title={t("common:actions.delete")}
                          onClick={async () => {
                            const ok = await confirm({
                              title: t("labels.delete_title", { name: l.name }),
                              body: t("labels.delete_body"),
                              action: t("labels.delete_action"),
                              danger: true,
                            });
                            if (!ok) return;
                            try {
                              await api.del(`/projects/${ctx.p.id}/labels/${l.id}`);
                              refresh();
                            } catch (e) {
                              toast.error(e);
                            }
                          }}
                        >
                          <Trash2 size={15} />
                        </button>
                      </>
                    )}
                  </div>
              ))}
            </div>
          );
        }}
      </Q>
    </div>
  );
}

const SWATCHES = ["#6366f1", "#0ea5e9", "#14b8a6", "#22c55e", "#eab308", "#f97316", "#ef4444", "#ec4899", "#a855f7", "#64748b"];

/** A label to add or change, in its window: its chip shows as it is typed. */
function LabelForm({ ctx, label, onSaved, onCancel }: { ctx: Ctx; label?: S["LabelWithCounts"]; onSaved: (name: string) => void; onCancel: () => void }) {
  const { t } = useTranslation(["issues", "common"]);
  const [name, setName] = useState(label?.name ?? "");
  const [color, setColor] = useState(label?.color ?? SWATCHES[Math.floor(Math.random() * SWATCHES.length)]);
  const [description, setDescription] = useState(label?.description ?? "");
  const [error, setError] = useState<unknown>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    try {
      if (label) await api.put(`/projects/${ctx.p.id}/labels/${label.id}`, { name, color, description });
      else await api.post(`/projects/${ctx.p.id}/labels`, { name, color, description });
      onSaved(name.trim());
    } catch (err) {
      setError(err);
    }
  };
  return (
    <form className="stack" onSubmit={submit}>
      <ErrorBox error={error} />
        <Field label={t("labels.name")}>
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder={t("labels.name_example")} />
        </Field>
        <Field label={t("labels.description")}>
          <input value={description} onChange={(e) => setDescription(e.target.value)} placeholder={t("labels.description_example")} />
        </Field>
        <FieldGroup label={t("labels.color")}>
          <div className="swatches">
            {SWATCHES.map((s) => (
              <button key={s} type="button" className={`swatch ${s === color ? "on" : ""}`} style={{ background: s }} aria-label={s} aria-pressed={s === color} onClick={() => setColor(s)} />
            ))}
            <input className="swatch-hex" value={color} onChange={(e) => setColor(e.target.value)} aria-label={t("labels.hex")} />
          </div>
        </FieldGroup>
      <div className="modal-actions">
        <span className="grow">{name.trim() && <LabelChip label={{ name: name.trim(), color: /^#[0-9a-f]{6}$/i.test(color) ? color : "var(--text-faint)", description }} />}</span>
        <button type="button" className="btn" onClick={onCancel}>
          {t("common:actions.cancel")}
        </button>
        <button className="btn primary" disabled={!name.trim()}>
          {label ? t("common:actions.save") : t("labels.add")}
        </button>
      </div>
    </form>
  );
}

/** A merge request's state as a small colored icon. */
function MrStateMark({ state }: { state: string }) {
  const { t } = useTranslation();
  if (state === "merged") return <GitMerge size={14} className="mr-mark merged" aria-label={t("state.merged")} />;
  if (state === "closed") return <GitPullRequestClosed size={14} className="mr-mark closed" aria-label={t("state.closed")} />;
  return <GitPullRequestArrow size={14} className="mr-mark opened" aria-label={t("state.opened")} />;
}
