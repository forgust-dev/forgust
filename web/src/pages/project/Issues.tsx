import { useState, type FormEvent } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, GitMerge, GitPullRequestClosed, GitPullRequestArrow, MessageSquare, Pencil, Plus, RotateCcw, Trash2 } from "lucide-react";
import { api, plural, qs, timeAgo, type S } from "../../api/client";
import { AuthorLink, Avatar, Badge, ConfidentialMark, Empty, ErrorBox, Field, FieldGroup, FilterTabs, ImportedMark, InternalMark, InternalToggle, ListHead, Q, SearchField, authorOf, Pager, useDebounced, useNamed } from "../../components/ui";
import { Select, Switch } from "../../components/controls";
import { TemplatePicker } from "../../components/templates";
import { MarkdownEditor } from "../../components/MarkdownEditor";
import { EditLabelsButton, LabelChip, LabelList, LabelPicker, MilestoneChip, SystemText, useLabels } from "../../components/labels";
import { EditPeopleButton, PeopleAvatars, PeopleList, PeoplePicker } from "../../components/people";
import { useSession } from "../../session";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import { ActivityHead, Timeline, mergeRuns, systemEvent, threadsOf, type ActivityShows, type LogEntry } from "../../components/timeline";
import { usePref } from "../../shell/theme";
import type { Ctx } from "./Project";
import { DueDateFact, MilestoneFact, day, overdue, useMilestones } from "./Milestones";
import { ReactionBar } from "../../components/Reactions";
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
  const { user } = useSession();
  const [params, setParams] = useSearchParams();
  const state = (params.get("state") as State) || "opened";
  const label = params.get("label") ?? "";
  const milestone = params.get("milestone") ?? "";
  const milestones = useMilestones(ctx.p.id, "all");
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 250);
  const [page, setPage] = useState(1);
  const labels = useLabels(ctx.p.id);
  const set = (k: string, v: string) => {
    const next = new URLSearchParams(params);
    if (v) next.set(k, v);
    else next.delete(k);
    setParams(next, { replace: true });
    setPage(1);
  };
  const q = useQuery({
    queryKey: ["issues", ctx.p.id, state, label, milestone, term, page],
    queryFn: () => api.get<S["IssueList"]>(`/projects/${ctx.p.id}/issues${qs({ state, label, milestone, search: term, page, per_page: PER_PAGE })}`),
    placeholderData: (prev) => prev,
  });
  const labelTo = (l: S["Label"]) => `${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`;
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed("Issues");
  const newIssue = user && (
    <Link className="btn primary" to={`${ctx.web}/-/issues/new`}>
      <Plus size={14} /> New issue
    </Link>
  );
  return (
    <div className="stack list-page">
      <ListHead title="Issues">{!named && newIssue}</ListHead>
      <div className="list-toolbar">
        <FilterTabs
          label="State"
          value={state}
          onChange={(v) => set("state", v === "opened" ? "" : v)}
          options={[
            { value: "opened", label: "Open", count: q.data?.opened },
            { value: "closed", label: "Closed", count: q.data?.closed },
            { value: "all", label: "All", count: q.data && q.data.opened + q.data.closed },
          ]}
        />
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
          <SearchField value={search} onChange={(v) => (setSearch(v), setPage(1))} placeholder="Filter by title or #number" />
          {named && newIssue}
        </div>
      </div>
      <Q q={q}>
        {(d) =>
          d.issues.length === 0 ? (
            <Empty>
              {search || label || milestone ? (
                "No issue matches."
              ) : state === "opened" ? (
                <>
                  No open issues.{" "}
                  {user && (
                    <Link to={`${ctx.web}/-/issues/new`} className="strong-link">
                      Open one
                    </Link>
                  )}
                </>
              ) : (
                `No ${state === "all" ? "" : `${state} `}issues.`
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
                      <LabelList labels={i.labels} to={labelTo} />
                    </div>
                    <div className="row-meta">
                      <span>#{i.iid}</span>
                      <span>
                        {i.state === "closed" && i.closed_at ? `closed ${timeAgo(i.closed_at)}` : `opened ${timeAgo(i.created_at)}`} by <AuthorLink x={i} />
                      </span>
                      {i.milestone_title && (
                        <span>
                          <MilestoneChip web={ctx.web} id={i.milestone_id} title={i.milestone_title} />
                        </span>
                      )}
                      {i.due_date && (
                        <span className={i.state === "opened" && overdue(i.due_date) ? "error-text nowrap" : "nowrap"} title="Due date">
                          due {day(i.due_date)}
                        </span>
                      )}
                    </div>
                  </div>
                  <PeopleAvatars people={i.assignees} label="Assignee" />
                  {i.notes_count > 0 && (
                    <span className="row-comments" title={`${i.notes_count} comment${i.notes_count === 1 ? "" : "s"}`}>
                      <MessageSquare size={14} /> {i.notes_count}
                    </span>
                  )}
                  <span className="row-time" title={new Date(i.updated_at).toLocaleString()}>
                    {timeAgo(i.updated_at)}
                  </span>
                </div>
              ))}
            </div>
          )
        }
      </Q>
      <Pager page={page} count={q.data?.issues.length ?? 0} perPage={PER_PAGE} onPage={setPage} labels={["Newer", "Older"]} />
    </div>
  );
}

export function NewIssue({ ctx }: { ctx: Ctx }) {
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
      title="New issue"
      sub="Report a bug, propose a change, or ask a question."
      action="Create issue"
      ready={!!title.trim()}
      submit={create}
      back={`${ctx.web}/-/issues`}
      side={
        <>
          <PeopleChoice projectId={ctx.p.id} label="Assignees" people={assignees} onChange={setAssignees} />
          {/* labels and milestones sort the work: for those who do it */}
          {ctx.p.can_push && (
            <>
              <Choice label="Labels">
                <LabelList labels={(all.data ?? []).filter((l) => labels.includes(l.name))} />
                <LabelPicker projectId={ctx.p.id} manage={`${ctx.web}/-/labels`} value={labels} onChange={setLabels} trigger={<EditLabelsButton>{labels.length > 0 ? "Edit" : "Choose"}</EditLabelsButton>} />
              </Choice>
              <MilestoneFact ctx={ctx} current={milestone} canEdit onChange={setMilestone} />
            </>
          )}
          <DueDateFact value={due} open canEdit onChange={setDue} />
          <Choice label="Visibility" hint={whoSees(confidential)}>
            <Switch checked={confidential} onChange={setConfidential}>
              Confidential
            </Switch>
          </Choice>
        </>
      }
    >
      <Field label="Title">
        <input className="create-name" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} placeholder="What is wrong, or what you would like" />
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
const whoSees = (confidential: boolean) => (confidential ? "Only Reporters and up, the author and assignees can see it." : "Everyone who can see the project can see it.");

export function IssuePage({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const qc = useQueryClient();
  const toast = useToast();
  const path = `/projects/${ctx.p.id}/issues/${iid}`;
  const q = useQuery({ queryKey: ["issue", ctx.p.id, iid], queryFn: () => api.get<S["IssueDetail"]>(path) });
  usePageTitle(q.data && `${q.data.title} · Issue #${iid}`);
  const notes = useQuery({ queryKey: ["issue", ctx.p.id, iid, "notes"], queryFn: () => api.get<S["IssueNoteDto"][]>(`${path}/notes`) });
  const labels = useLabels(ctx.p.id);
  const [editing, setEditing] = useState(false);
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["issue", ctx.p.id, iid] });
    qc.invalidateQueries({ queryKey: ["issues", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["labels", ctx.p.id] });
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
                <span aria-hidden="true">·</span>
                <span>
                  <AuthorLink x={i} /> opened {timeAgo(i.created_at)}
                </span>
                {i.updated_at !== i.created_at && (
                  <>
                    <span aria-hidden="true">·</span>
                    <span>updated {timeAgo(i.updated_at)}</span>
                  </>
                )}
              </>
            }
            title={i.title}
            words={
              i.can_edit &&
              (i.state === "opened" ? (
                <button className="btn" onClick={() => update({ state_event: "close" }, "Issue closed")}>
                  <CheckCircle2 size={14} /> Close issue
                </button>
              ) : (
                <button className="btn" onClick={() => update({ state_event: "reopen" }, "Issue reopened")}>
                  <RotateCcw size={14} /> Reopen issue
                </button>
              ))
            }
            edit={i.can_edit && !editing && { label: "Edit title and description", onClick: () => setEditing(true) }}
          />
          <div className="mr-layout with-panel issue-layout">
            <div className="mr-main">
              <div className="stack" style={{ gap: 28 }}>
                {editing ? (
                  <EditIssue projectId={ctx.p.id} i={i} path={path} done={() => (setEditing(false), refresh())} />
                ) : (
                  <section className="mr-description markdown" aria-label="Description">
                    {i.description ? <Markdown html={i.description_html} /> : <p className="muted">No description.</p>}
                  </section>
                )}
                <ReactionBar base={path} />
                <Q q={notes}>{(list) => <IssueActivity ctx={ctx} i={i} notes={list} labels={labels.data} refresh={refresh} />}</Q>
              </div>
            </div>
            <aside className="mr-aside" aria-label="Issue details">
              <section className="mr-facts">
                <div className="fact">
                  <span className="fact-label">Assignees</span>
                  <div className="fact-value column">
                    <PeopleList people={i.assignees} />
                    {i.can_assign && (
                      <PeoplePicker projectId={ctx.p.id} label="Assignees" selected={i.assignees} onChange={(ids) => update({ assignee_ids: ids })} trigger={<EditPeopleButton />} />
                    )}
                  </div>
                </div>
                <div className="fact">
                  <span className="fact-label">Labels</span>
                  <div className="fact-value column">
                    {i.labels.length === 0 ? <span className="muted">None</span> : <LabelList labels={i.labels} to={(l) => `${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`} />}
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
                    <span className="fact-label">Merge requests</span>
                    <div className="fact-value column related-mrs">
                      {i.merge_requests.map((m) => (
                        <Link key={m.iid} to={`${ctx.web}/-/merge_requests/${m.iid}`} className="related-mr" title={m.closes ? `Closes this issue when it merges` : `Mentions this issue`}>
                          <MrStateMark state={m.state} />
                          <span className="ellipsis">{m.title}</span>
                          <span className="faint nowrap">!{m.iid}</span>
                          {m.closes && <Badge>closes</Badge>}
                        </Link>
                      ))}
                    </div>
                  </div>
                )}
                {(i.can_set_confidential || i.confidential) && (
                  <div className="fact">
                    <span className="fact-label">Visibility</span>
                    <div className="fact-value column">
                      {i.can_set_confidential ? (
                        <Switch checked={i.confidential} onChange={(v) => update({ confidential: v }, v ? "Issue made confidential" : "Issue made visible to everyone")}>
                          Confidential
                        </Switch>
                      ) : (
                        <span>Confidential</span>
                      )}
                      <span className="muted small">{whoSees(i.confidential)}</span>
                    </div>
                  </div>
                )}
                <DueDateFact value={i.due_date} open={i.state === "opened"} canEdit={i.can_edit} onChange={(d) => update({ due_date: d })} />
                <div className="fact">
                  <span className="fact-label">Author</span>
                  <div className="fact-value">
                    <Avatar name={authorOf(i)} username={i.author_username} />
                    <AuthorLink x={i} />
                    <ImportedMark x={i} />
                  </div>
                </div>
                <div className="fact">
                  <span className="fact-label">Created</span>
                  <div className="fact-value" title={new Date(i.created_at).toLocaleString()}>
                    {new Date(i.created_at).toLocaleDateString([], { day: "numeric", month: "short", year: "numeric" })}
                  </div>
                </div>
              </section>
            </aside>
          </div>
        </div>
      )}
    </Q>
  );
}

function EditIssue({ projectId, i, path, done }: { projectId: number; i: S["IssueDetail"]; path: string; done: () => void }) {
  const [title, setTitle] = useState(i.title);
  const [description, setDescription] = useState(i.description);
  const [error, setError] = useState<unknown>(null);
  return (
    <form
      className="mr-card stack"
      onSubmit={async (e) => {
        e.preventDefault();
        try {
          await api.put(path, { title, description });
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
      <Field label="Description">
        <MarkdownEditor projectId={projectId} rows={8} value={description} onChange={setDescription} label="Description" />
      </Field>
      <div className="row">
        <button className="btn primary" disabled={!title.trim()}>
          Save
        </button>
        <button type="button" className="btn" onClick={done}>
          Cancel
        </button>
      </div>
    </form>
  );
}

function IssueActivity({ ctx, i, notes, labels, refresh }: { ctx: Ctx; i: S["IssueDetail"]; notes: S["IssueNoteDto"][]; labels?: S["LabelWithCounts"][]; refresh: () => void }) {
  const { user } = useSession();
  const milestones = useMilestones(ctx.p.id, "all");
  const toast = useToast();
  const [body, setBody] = useState("");
  const [internal, setInternal] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [shows, setShows] = usePref<ActivityShows>("issue.activity", "all");
  const path = `/projects/${ctx.p.id}/issues/${i.iid}`;
  const send = async (close?: boolean) => {
    try {
      if (body.trim()) await api.post(`${path}/notes`, { body, internal });
      if (close != null) await api.put(path, { state_event: close ? "close" : "reopen" });
      // History hides comments: back to everything, so the new one shows
      if (shows === "history" && body.trim()) setShows("all");
      setBody("");
      setInternal(false);
      setError(null);
      refresh();
    } catch (err) {
      setError(err);
    }
  };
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
    <section className="activity" aria-label="Activity">
      <ActivityHead shows={shows} onShow={setShows} />
      <Timeline entries={entries} />
      {user ? (
        <form
          className="composer"
          onSubmit={(e) => {
            e.preventDefault();
            send();
          }}
        >
          <ErrorBox error={error} />
          <MarkdownEditor projectId={ctx.p.id} rows={3} placeholder={internal ? "Leave an internal comment" : "Leave a comment"} value={body} onChange={setBody} label="Comment" commands="issue" />
          <div className="row wrap" style={{ justifyContent: "flex-end" }}>
            {i.can_comment_internal && <InternalToggle grow checked={internal} onChange={setInternal} />}
            {i.can_edit && (
              <button type="button" className="btn" onClick={() => send(i.state === "opened")}>
                {i.state === "opened" ? (body.trim() ? "Close with comment" : "Close issue") : body.trim() ? "Reopen with comment" : "Reopen issue"}
              </button>
            )}
            <button className="btn primary" disabled={!body.trim()}>
              Comment
            </button>
          </div>
        </form>
      ) : (
        <p className="muted small">
          <Link to={`/login?next=${encodeURIComponent(location.pathname)}`}>Sign in</Link> to comment.
        </p>
      )}
    </section>
  );
}

/**
 * A comment with the replies under it, as a merge request's: Reply opens a box under the last;
 * a reply is as internal as its thread.
 */
function IssueThread({ ctx, i, root, replies, refresh, toast }: { ctx: Ctx; i: S["IssueDetail"]; root: S["IssueNoteDto"]; replies: S["IssueNoteDto"][]; refresh: () => void; toast: ReturnType<typeof useToast> }) {
  const { user } = useSession();
  const [reply, setReply] = useState("");
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const send = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await api.post(`/projects/${ctx.p.id}/issues/${i.iid}/notes`, { body: reply, parent_id: root.id });
      setReply("");
      setOpen(false);
      setError(null);
      refresh();
    } catch (err) {
      setError(err);
    }
  };
  return (
    <div id={`note_${root.id}`} className={`thread plain ${root.internal ? "internal" : ""}`}>
      <div className="thread-notes">
        {[root, ...replies].map((n) => (
          <IssueComment key={n.id} ctx={ctx} i={i} n={n} root={root} replies={n.id === root.id ? replies.length : 0} refresh={refresh} toast={toast} />
        ))}
        <ErrorBox error={error} />
        {user &&
          (open ? (
            <form className="stack" style={{ gap: 6 }} onSubmit={send}>
              <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={reply} onChange={setReply} placeholder={root.internal ? "Reply internally…" : "Reply…"} label="Reply" commands="issue" />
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
          ))}
      </div>
    </div>
  );
}

/** One comment of a thread: its author edits it; they, or a Maintainer, delete it (the first one with its replies). */
function IssueComment({ ctx, i, n, root, replies, refresh, toast }: { ctx: Ctx; i: S["IssueDetail"]; n: S["IssueNoteDto"]; root: S["IssueNoteDto"]; replies: number; refresh: () => void; toast: ReturnType<typeof useToast> }) {
  const { user } = useSession();
  const confirm = useConfirm();
  const [editing, setEditing] = useState(false);
  const [body, setBody] = useState(n.body);
  const path = `/projects/${ctx.p.id}/issues/${i.iid}/notes/${n.id}`;
  const own = user?.id === n.author_id;
  return (
    <div className="note">
      {/* the first one's face is the timeline's */}
      {n.id !== root.id && <Avatar name={authorOf(n)} username={n.author_username} />}
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="note-meta">
          <strong>
            <AuthorLink x={n} />
          </strong>{" "}
          <span className="faint">{timeAgo(n.created_at)}</span>
          {/* replies to an internal thread are internal too: its tint says so */}
          {n.internal && (n.id === root.id || !root.internal) && <InternalMark />}
          <ImportedMark x={n} />
          {own && !editing && (
            <button className="link-btn small" onClick={() => setEditing(true)}>
              Edit
            </button>
          )}
          {(own || ctx.p.can_admin) && (
            <button
              className="link-btn small danger"
              aria-label="Delete comment"
              onClick={async () => {
                const body = replies ? `${replies === 1 ? "Its reply goes" : `Its ${replies} replies go`} with it.` : undefined;
                if (!(await confirm({ title: "Delete this comment?", body, action: "Delete comment", danger: true }))) return;
                await api.del(path).catch(toast.error);
                refresh();
              }}
            >
              Delete
            </button>
          )}
        </div>
        {editing ? (
          <form
            className="stack"
            style={{ gap: 6 }}
            onSubmit={async (e) => {
              e.preventDefault();
              try {
                await api.put(path, { body });
                setEditing(false);
                refresh();
              } catch (err) {
                toast.error(err);
              }
            }}
          >
            <MarkdownEditor projectId={ctx.p.id} autoFocus rows={3} value={body} onChange={setBody} label="Edit comment" />
            <div className="row">
              <button className="btn primary small" disabled={!body.trim()}>
                Save
              </button>
              <button type="button" className="btn small" onClick={() => setEditing(false)}>
                Cancel
              </button>
            </div>
          </form>
        ) : (
          <>
            <Markdown className="markdown" html={n.body_html} />
            <ReactionBar base={`/projects/${ctx.p.id}/issues/${i.iid}`} noteId={n.id} />
          </>
        )}
      </div>
    </div>
  );
}

// ------------------------------------------------------------------ labels page

export function LabelsPage({ ctx }: { ctx: Ctx }) {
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
  const named = useNamed("Labels");
  const addLabel = ctx.p.can_push && (
    <button className="btn primary" onClick={() => setEditing("new")}>
      <Plus size={14} /> Add a label
    </button>
  );
  return (
    <div className="stack list-page">
      <ListHead title="Labels" sub="Sort issues and merge requests by topic, priority or team.">
        {!named && addLabel}
      </ListHead>
      <FormDialog open={editing != null} onClose={close} title={editing === "new" ? "Add a label" : "Edit the label"}>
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
        <SearchField value={search} onChange={setSearch} placeholder="Filter labels" />
        {named && addLabel && <div className="toolbar-end">{addLabel}</div>}
      </div>
      <Q q={labels}>
        {(all) => {
          const list = all.filter((l) => l.name.toLowerCase().includes(search.toLowerCase()) || l.description.toLowerCase().includes(search.toLowerCase()));
          if (list.length === 0) return <Empty>{search ? "No label matches." : ctx.p.can_push ? "No labels yet. Create one to sort issues and merge requests." : "No labels yet."}</Empty>;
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
                      {l.open_issues > 0 ? <Link to={`${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`}>{plural(l.open_issues, "open issue")}</Link> : <span>{plural(0, "open issue")}</span>}
                      <span className="faint">·</span>
                      <span>{plural(l.open_merge_requests, "open merge request")}</span>
                    </span>
                    {ctx.p.can_push && (
                      <>
                        <button className="icon-btn" aria-label={`Edit ${l.name}`} title="Edit" onClick={() => setEditing(l.id)}>
                          <Pencil size={15} />
                        </button>
                        <button
                          className="icon-btn"
                          aria-label={`Delete ${l.name}`}
                          title="Delete"
                          onClick={async () => {
                            const ok = await confirm({
                              title: `Delete the label “${l.name}”?`,
                              body: "It is removed from every issue and merge request.",
                              action: "Delete label",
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
        <Field label="Name">
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="bug" />
        </Field>
        <Field label="Description">
          <input value={description} onChange={(e) => setDescription(e.target.value)} placeholder="Something does not work" />
        </Field>
        <FieldGroup label="Color">
          <div className="swatches">
            {SWATCHES.map((s) => (
              <button key={s} type="button" className={`swatch ${s === color ? "on" : ""}`} style={{ background: s }} aria-label={s} aria-pressed={s === color} onClick={() => setColor(s)} />
            ))}
            <input className="swatch-hex" value={color} onChange={(e) => setColor(e.target.value)} aria-label="Hex color" />
          </div>
        </FieldGroup>
      <div className="modal-actions">
        <span className="grow">{name.trim() && <LabelChip label={{ name: name.trim(), color: /^#[0-9a-f]{6}$/i.test(color) ? color : "var(--text-faint)", description }} />}</span>
        <button type="button" className="btn" onClick={onCancel}>
          Cancel
        </button>
        <button className="btn primary" disabled={!name.trim()}>
          {label ? "Save" : "Create label"}
        </button>
      </div>
    </form>
  );
}

/** A merge request's state as a small colored icon. */
function MrStateMark({ state }: { state: string }) {
  if (state === "merged") return <GitMerge size={14} className="mr-mark merged" aria-label="Merged" />;
  if (state === "closed") return <GitPullRequestClosed size={14} className="mr-mark closed" aria-label="Closed" />;
  return <GitPullRequestArrow size={14} className="mr-mark opened" aria-label="Open" />;
}
