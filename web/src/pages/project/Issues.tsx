import { Fragment, useState, type FormEvent, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useAhead, useQuery, useQueryClient } from "../../api/query";
import { CheckCircle2, RotateCcw } from "lucide-react";
import { api, type S } from "../../api/client";
import { ago, moment } from "../../words";
import { AuthorLink, Avatar, Badge, ConfidentialMark, ErrorBox, Field, ImportedMark, InternalMark, InternalToggle, Q, authorOf, useSend } from "../../components/ui";
import { Switch } from "../../components/controls";
import { TemplatePicker } from "../../components/templates";
import { MarkdownEditor } from "../../components/MarkdownEditor";
import { EditLabelsButton, LabelList, LabelPicker, SystemText, useLabels } from "../../components/labels";
import { useSession } from "../../session";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { ActivityHead, Timeline, mergeRuns, systemEvent, threadsOf, useNews, type ActivityShows, type LogEntry } from "../../components/timeline";
import { usePref } from "../../shell/theme";
import { useOneColumn } from "../../shell/media";
import type { Ctx } from "./Project";
import { DueDateFact, MilestoneFact, useMilestones } from "./Milestones";
import { recount } from "./milestones/stands";
import { ReachOf } from "./reach";
import { reactionsOf, ReactionBar } from "../../components/Reactions";
import { Markdown } from "../../components/Markdown";
import { StateMark, StateOf, issueLook, mrLook } from "../../components/states";
import { DetailHead } from "../../components/DetailHead";
import { Choice, CreatePage, MarkdownField, PeopleChoice } from "../../components/Create";
import { usePageTitle } from "../../shell/title";

import { IssuePath, useClosing } from "./IssuePath";
import { issueQuery } from "./issueNext";

export { IssueList } from "./IssueList";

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
    for (const key of ["issues", "labels"]) qc.invalidateQueries({ queryKey: [key, ctx.p.id] });
    recount(qc, ctx.p.id);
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
  const q = useQuery(issueQuery(ctx, iid));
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
    recount(qc, ctx.p.id);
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
  const aside = (i: S["IssueDetail"]) => <IssueAside ctx={ctx} i={i} update={update} />;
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
                <span title={moment(i.created_at)}>
                  <Trans t={t} i18nKey="head.opened" values={{ when: ago(i.created_at) }} components={{ who: <AuthorLink x={i} /> }} />
                </span>
                <ImportedMark x={i} />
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
                {narrow && aside(i)}
                <Q q={notes}>{(list) => <IssueActivity ctx={ctx} i={i} notes={list} labels={labels.data} refresh={refresh} />}</Q>
              </div>
            </div>
            {!narrow && aside(i)}
          </div>
        </div>
      )}
    </Q>
  );
}

/** How far it got, then its details: what the card above them does not say. */
function IssueAside({ ctx, i, update }: { ctx: Ctx; i: S["IssueDetail"]; update: (body: object, done?: string) => Promise<void> }) {
  const { t } = useTranslation(["issues", "common"]);
  const goes = useClosing(ctx, i);
  const others = i.merge_requests.filter((m) => m.iid !== goes.mr?.iid);
  return (
    <aside className="mr-aside" aria-label={t("details")}>
      <IssuePath ctx={ctx} i={i} goes={goes} onAssign={(ids) => void update({ assignee_ids: ids })} />
      <section className="mr-facts">
        <DueDateFact value={i.due_date} open={i.state === "opened"} canEdit={i.can_edit} onChange={(d) => update({ due_date: d })} />
        <MilestoneFact ctx={ctx} current={i.milestone_id} title={i.milestone_title} canEdit={i.can_label} onChange={(id) => update({ milestone_id: id })} />
        <div className="fact">
          <span className="fact-label">{t("labels_title")}</span>
          <div className="fact-value with-edit">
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
        {others.length > 0 && (
          <div className="fact stacked">
            <span className="fact-label">{t(goes.mr ? "mrs.others" : "mrs.title")}</span>
            <div className="fact-value column related-mrs">
              {others.map((m) => (
                <Fragment key={m.iid}>
                  <Link to={`${ctx.web}/-/merge_requests/${m.iid}`} className="related-mr" title={t(m.closes ? "mrs.closes_hint" : "mrs.mentions_hint")}>
                    <StateMark look={mrLook(m.state, m.draft)} size={14} />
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
      </section>
    </aside>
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
  const isNew = useNews(ctx.p.id, `#${i.iid}`, notes);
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
        isNew: isNew(n),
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
      isNew: isNew(n),
      body: <IssueThread ctx={ctx} i={i} root={n} replies={replies.get(n.id) ?? []} isNew={isNew} refresh={refresh} toast={toast} />,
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
function IssueThread({ ctx, i, root, replies, isNew, refresh, toast }: { ctx: Ctx; i: S["IssueDetail"]; root: S["IssueNoteDto"]; replies: S["IssueNoteDto"][]; isNew: (n: S["IssueNoteDto"]) => boolean; refresh: () => Promise<unknown>; toast: ReturnType<typeof useToast> }) {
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
          <IssueComment key={n.id} ctx={ctx} i={i} n={n} root={root} replies={n.id === root.id ? replies.length : 0} isNew={n.id !== root.id && !isNew(root) && isNew(n)} refresh={refresh} toast={toast}>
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
function IssueComment({ ctx, i, n, root, replies, isNew, refresh, toast, children }: { ctx: Ctx; i: S["IssueDetail"]; n: S["IssueNoteDto"]; root: S["IssueNoteDto"]; replies: number; isNew?: boolean; refresh: () => Promise<unknown>; toast: ReturnType<typeof useToast>; children?: ReactNode }) {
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
          {isNew && <span className="note-new">{t("common:activity.new")}</span>}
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
