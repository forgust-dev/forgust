import { useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CalendarClock, CalendarDays, CheckCircle2, CircleDot, GitMerge, Milestone as MilestoneIcon, Pencil, Plus, Trash2 } from "lucide-react";
import { api, plural, qs, type S } from "../../api/client";
import { closable, daysUntil, localIso, nextDue } from "../../dates";
import { ConfidentialMark, Empty, Field, FilterTabs, ListHead, Q, StateBadge, useNamed } from "../../components/ui";
import { DecideCard, Ring, type DecideRow } from "../../components/decide";
import { Select } from "../../components/controls";
import { Choice, CreatePage, MarkdownField } from "../../components/Create";
import { DateField } from "../../components/DateField";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import type { Ctx } from "./Project";
import { Markdown } from "../../components/Markdown";
import { StateMark, issueLook, mrLook } from "../../components/states";
import { usePageTitle } from "../../shell/title";

type M = S["Milestone"];

export function useMilestones(projectId: number, state: "active" | "closed" | "all" = "active") {
  return useQuery({ queryKey: ["milestones", projectId, state], queryFn: () => api.get<M[]>(`/projects/${projectId}/milestones${qs({ state })}`) });
}

/** A date (`YYYY-MM-DD`) as people read it, without a time zone shift. */
export function day(d: string) {
  const [y, m, dd] = d.split("-").map(Number);
  return new Date(y, m - 1, dd).toLocaleDateString([], { day: "numeric", month: "short", year: "numeric" });
}

/** Past due (and still open). */
export function overdue(d?: string | null) {
  if (!d) return false;
  return d < localIso();
}

/** How far a milestone is: its issues closed and its merge requests merged, together, as what
 *  is left is said ("2 issues and 1 merge request left"). */
export function progressOf(m: M) {
  const issues = m.open_issues + m.closed_issues;
  const mrs = m.open_merge_requests + m.merged_merge_requests;
  const title = [issues > 0 && `${m.closed_issues} of ${plural(issues, "issue")} closed`, mrs > 0 && `${m.merged_merge_requests} of ${plural(mrs, "merge request")} merged`].filter(Boolean).join(", ");
  return { done: m.closed_issues + m.merged_merge_requests, total: issues + mrs, title: title || "Nothing in it yet" };
}

/** What is still open in a milestone. */
const leftOf = (m: M) => m.open_issues + m.open_merge_requests;

/** Nothing left in it, and something done or its date past: it can be closed, it is not late. */
export const canClose = (m: M) => m.state === "active" && closable(m.due_date, leftOf(m), m.closed_issues + m.merged_merge_requests);

function dueIn(d: string) {
  const n = daysUntil(d);
  if (n < 0) return `Past due by ${plural(-n, "day")}`;
  if (n === 0) return "Due today";
  if (n === 1) return "Due tomorrow";
  return `Due in ${plural(n, "day")}`;
}


/** What is left in a milestone, in words. */
function leftText(m: M) {
  const parts = [m.open_issues > 0 && plural(m.open_issues, "issue"), m.open_merge_requests > 0 && plural(m.open_merge_requests, "merge request")].filter(Boolean);
  return parts.join(" and ");
}

/** The open milestone due first that still has work in it (late ones too): what it still needs;
 *  when nothing is left in it, closing it. */
function NextMilestone({ ctx, m, onClose }: { ctx: Ctx; m: M; onClose: () => void }) {
  const issues = useQuery({
    queryKey: ["issues", ctx.p.id, "milestone", m.id, "opened"],
    queryFn: () => api.get<S["IssueList"]>(`/projects/${ctx.p.id}/issues${qs({ milestone: m.title, state: "opened", per_page: 4 })}`),
    enabled: m.open_issues > 0,
  });
  const mrs = useQuery({
    queryKey: ["mrs", ctx.p.id, "milestone", m.id, "opened"],
    queryFn: () => api.get<S["MrListItem"][]>(`/projects/${ctx.p.id}/merge_requests${qs({ milestone: m.title, state: "opened", per_page: 4 })}`),
    enabled: m.open_merge_requests > 0 && ctx.p.can_read_code,
  });
  const p = progressOf(m);
  const left = m.open_issues + m.open_merge_requests;
  // merge requests first: they are the closest to done
  const rows: DecideRow[] = [
    ...(mrs.data ?? []).map((r) => ({
      key: `mr${r.id}`,
      icon: <GitMerge size={15} className="row-ic" />,
      text: <Link to={`${ctx.web}/-/merge_requests/${r.iid}`}>{r.title}</Link>,
      aside: `!${r.iid}`,
    })),
    ...(issues.data?.issues ?? []).map((i) => ({
      key: `i${i.id}`,
      icon: <CircleDot size={15} className="row-ic" />,
      text: <Link to={`${ctx.web}/-/issues/${i.iid}`}>{i.title}</Link>,
      aside: `#${i.iid}`,
    })),
  ].slice(0, 4);
  const close = canClose(m);
  return (
    <DecideCard
      label={`Next milestone: ${m.title}`}
      eyebrow={
        close && p.done > 0 ? (
          <>
            <CheckCircle2 size={14} aria-hidden /> Everything is done
          </>
        ) : (
          <>
            <CalendarClock size={14} aria-hidden /> {dueIn(m.due_date!)} · {day(m.due_date!)}
          </>
        )
      }
      // late: past its date with work left; with nothing left it waits to be closed
      late={left > 0 && daysUntil(m.due_date!) < 0}
      ring={<Ring done={p.done} total={p.total} title={p.title} />}
      title={m.title}
      sub={left > 0 ? `${leftText(m)} left` : p.done > 0 ? "Everything is done: it can be closed." : "Nothing is in it and its date has passed: it can be closed."}
      actions={
        close ? (
          ctx.p.can_push && (
            <button type="button" className="btn run" onClick={onClose}>
              Close {m.title}
            </button>
          )
        ) : (
          <Link className="btn run" to={`${ctx.web}/-/milestones/${m.id}`}>
            Open {m.title}
          </Link>
        )
      }
      rowsTitle={rows.length > 0 ? "Still open" : undefined}
      rows={rows}
      foot={left > rows.length && rows.length > 0 ? `And ${left - rows.length} more.` : undefined}
    />
  );
}

function Progress({ m }: { m: M }) {
  const { done, total, title } = progressOf(m);
  // an empty one has no progress to draw
  if (total === 0)
    return (
      <div className="ms-progress">
        <span className="small faint nowrap">Nothing in it yet</span>
      </div>
    );
  const pct = Math.round((done / total) * 100);
  return (
    <div className="ms-progress" title={title}>
      <div className="ms-bar" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label={`${m.title} progress`}>
        <span style={{ width: `${pct}%` }} />
      </div>
      <span className="small muted nowrap ms-pct">{pct}% complete</span>
    </div>
  );
}

function Dates({ m }: { m: M }) {
  if (!m.start_date && !m.due_date) return <span className="faint">No dates</span>;
  // late: open, past its date, with work left (with none left, it can be closed)
  const late = m.state === "active" && overdue(m.due_date) && leftOf(m) > 0;
  return (
    <span className={late ? "error-text" : undefined}>
      {m.start_date && day(m.start_date)}
      {m.start_date && m.due_date && " – "}
      {m.due_date && (m.start_date ? day(m.due_date) : `Due ${day(m.due_date)}`)}
      {late && " (past due)"}
      {canClose(m) && <span className="muted"> · can be closed</span>}
    </span>
  );
}

/** The active milestone due first with work left in it (`nextDue`); none without dates. */
export const nextMilestone = (list: M[]) => nextDue(list.filter((m) => m.state === "active"), leftOf);

export function MilestonesPage({ ctx }: { ctx: Ctx }) {
  const [params, setParams] = useSearchParams();
  const state = (params.get("state") as "active" | "closed" | "all") || "active";
  const q = useMilestones(ctx.p.id, state);
  // the open one due first, whatever the tab shows
  const open = useMilestones(ctx.p.id, "active");
  const next = nextMilestone(open.data ?? []);
  const qc = useQueryClient();
  const toast = useToast();
  const close = async (m: M) => {
    try {
      await api.put(`/projects/${ctx.p.id}/milestones/${m.id}`, { state: "closed" });
      qc.invalidateQueries({ queryKey: ["milestones", ctx.p.id] });
      qc.invalidateQueries({ queryKey: ["milestone", ctx.p.id, m.id] });
      toast.ok(`Milestone ${m.title} closed`);
    } catch (e) {
      toast.error(e);
    }
  };
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed("Milestones");
  const newMilestone = ctx.p.can_push && (
    <Link className="btn primary" to={`${ctx.web}/-/milestones/new`}>
      <Plus size={14} /> New milestone
    </Link>
  );
  return (
    <div className="stack list-page">
      <ListHead title="Milestones" sub="Goals with dates that issues and merge requests work towards.">
        {!named && newMilestone}
      </ListHead>
      {next && <NextMilestone ctx={ctx} m={next} onClose={() => close(next)} />}
      <div className="list-toolbar plain">
        <FilterTabs
          label="State"
          value={state}
          onChange={(v) => setParams(v === "active" ? {} : { state: v }, { replace: true })}
          options={[
            { value: "active", label: "Open" },
            { value: "closed", label: "Closed" },
            { value: "all", label: "All" },
          ]}
        />
        {named && newMilestone && <div className="toolbar-end">{newMilestone}</div>}
      </div>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>{state === "active" ? "No open milestones." : "No milestones."}</Empty>
          ) : (
            <div className="list rows">
              {list.map((m) => (
                <div className="item ms-row" key={m.id}>
                  <span className="row-icon faint">
                    <MilestoneIcon size={16} />
                  </span>
                  <div className="grow" style={{ minWidth: 0 }}>
                    <div className="row-title">
                      <Link to={`${ctx.web}/-/milestones/${m.id}`} className="ellipsis">
                        {m.title}
                      </Link>
                      {m.state === "closed" && (
                        <StateBadge tone="neutral" icon={CheckCircle2}>
                          Closed
                        </StateBadge>
                      )}
                    </div>
                    <div className="row-meta">
                      <Dates m={m} />
                      <span>
                        {plural(m.open_issues + m.closed_issues, "issue")} · {plural(m.open_merge_requests + m.merged_merge_requests, "merge request")}
                      </span>
                    </div>
                  </div>
                  <Progress m={m} />
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </div>
  );
}

/** Open, with everything in it done: ready to be closed. */
function complete(m: M) {
  return m.state === "active" && leftOf(m) === 0 && m.closed_issues + m.merged_merge_requests > 0;
}

/**
 * A milestone's decision, when it has one: close it once everything in it is
 * done, or move its date once it is past due with work left. Nothing otherwise.
 */
function MilestoneDecision({ ctx, m, onClose }: { ctx: Ctx; m: M; onClose: () => void }) {
  if (m.state !== "active") return null;
  const left = m.open_issues + m.open_merge_requests;
  const p = progressOf(m);
  if (complete(m)) {
    return (
      <DecideCard
        label="Everything is done"
        eyebrow={
          <>
            <CheckCircle2 size={14} aria-hidden /> Everything is done
          </>
        }
        ring={<Ring done={p.done} total={p.total} title={p.title} />}
        title={`${m.title} is complete`}
        sub={`${[m.closed_issues > 0 && plural(m.closed_issues, "issue") + " closed", m.merged_merge_requests > 0 && plural(m.merged_merge_requests, "merge request") + " merged"].filter(Boolean).join(", ")}.`}
        actions={
          ctx.p.can_push && (
            <button type="button" className="btn run" onClick={onClose}>
              Close milestone
            </button>
          )
        }
      />
    );
  }
  if (m.due_date && overdue(m.due_date) && left > 0) {
    return (
      <DecideCard
        label="Past due"
        late
        eyebrow={
          <>
            <CalendarClock size={14} aria-hidden /> {dueIn(m.due_date)}
          </>
        }
        ring={<Ring done={p.done} total={p.total} title={p.title} />}
        title={`${leftText(m)} left`}
        sub={`${m.title} was due ${day(m.due_date)}: finish what is left, or give it a new date.`}
        actions={
          ctx.p.can_push && (
            <Link className="btn run" to={`${ctx.web}/-/milestones/${m.id}/edit`}>
              Change the due date
            </Link>
          )
        }
      />
    );
  }
  return null;
}

export function MilestonePage({ ctx, id }: { ctx: Ctx; id: number }) {
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const path = `/projects/${ctx.p.id}/milestones/${id}`;
  const q = useQuery({ queryKey: ["milestone", ctx.p.id, id], queryFn: () => api.get<S["MilestoneDetail"]>(path) });
  usePageTitle(q.data && `${q.data.title} · Milestone`);
  const issues = useQuery({
    queryKey: ["issues", ctx.p.id, "milestone", id, q.data?.title],
    queryFn: () => api.get<S["IssueList"]>(`/projects/${ctx.p.id}/issues${qs({ milestone: q.data!.title, state: "all", per_page: 100 })}`),
    enabled: !!q.data,
  });
  const mrs = useQuery({
    queryKey: ["mrs", ctx.p.id, "milestone", id, q.data?.title],
    queryFn: () => api.get<S["MrListItem"][]>(`/projects/${ctx.p.id}/merge_requests${qs({ milestone: q.data!.title, state: "all", per_page: 100 })}`),
    enabled: !!q.data && ctx.p.can_read_code,
  });
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["milestone", ctx.p.id, id] });
    qc.invalidateQueries({ queryKey: ["milestones", ctx.p.id] });
  };
  const setState = async (state: string) => {
    try {
      await api.put(path, { state });
      refresh();
    } catch (e) {
      toast.error(e);
    }
  };
  const remove = async (m: M) => {
    const ok = await confirm({
      title: `Delete the milestone ${m.title}?`,
      body: "Its issues and merge requests stay, without a milestone.",
      action: "Delete milestone",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(path);
      qc.invalidateQueries({ queryKey: ["milestones", ctx.p.id] });
      toast.ok(`Milestone ${m.title} deleted`);
      nav(`${ctx.web}/-/milestones`);
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <Q q={q}>
      {(m) => (
        <div className="stack list-page">
          <ListHead
            title={
              <span className="row" style={{ gap: 8 }}>
                <MilestoneIcon size={18} /> {m.title}{" "}
                {m.state === "closed" && (
                  <StateBadge tone="neutral" icon={CheckCircle2}>
                    Closed
                  </StateBadge>
                )}
              </span>
            }
            sub={<Dates m={m} />}
          >
            {ctx.p.can_push && (
              <div className="row" style={{ gap: 6 }}>
                {/* once everything is done, closing it is the card's action */}
                {!complete(m) && (
                  <button className="btn" onClick={() => setState(m.state === "active" ? "closed" : "active")}>
                    {m.state === "active" ? "Close milestone" : "Reopen milestone"}
                  </button>
                )}
                <Link className="icon-btn bordered" to={`${ctx.web}/-/milestones/${m.id}/edit`} title="Edit" aria-label={`Edit milestone ${m.title}`}>
                  <Pencil size={15} />
                </Link>
                <button className="icon-btn bordered" title="Delete" aria-label={`Delete milestone ${m.title}`} onClick={() => remove(m)}>
                  <Trash2 size={15} />
                </button>
              </div>
            )}
          </ListHead>
          <MilestoneDecision ctx={ctx} m={m} onClose={() => setState("closed")} />
          <Progress m={m} />
          {m.description && <Markdown className="markdown" html={m.description_html} />}
          <section className="stack" style={{ gap: 8 }} aria-label="Issues">
            <h2 className="section-title">
              Issues <span className="section-count">{m.open_issues + m.closed_issues}</span>
            </h2>
            <Q q={issues}>
              {(d) =>
                d.issues.length === 0 ? (
                  <Empty>No issues on this milestone.</Empty>
                ) : (
                  <div className="list rows">
                    {/* the open ones first, as what is left is read first */}
                    {[...d.issues]
                      .sort((a, b) => Number(a.state === "closed") - Number(b.state === "closed") || a.iid - b.iid)
                      .map((i) => (
                        <div className="item" key={i.id}>
                          <StateMark look={issueLook(i.state)} size={15} />
                          <span className="row-title grow">
                            <Link to={`${ctx.web}/-/issues/${i.iid}`} className="ellipsis">
                              {i.title}
                            </Link>
                            {i.confidential && <ConfidentialMark />}
                          </span>
                          <span className="faint small">#{i.iid}</span>
                        </div>
                      ))}
                  </div>
                )
              }
            </Q>
          </section>
          {ctx.p.can_read_code && (
            <section className="stack" style={{ gap: 8 }} aria-label="Merge requests">
              <h2 className="section-title">
                Merge requests <span className="section-count">{m.open_merge_requests + m.merged_merge_requests}</span>
              </h2>
              <Q q={mrs}>
                {(list) =>
                  list.length === 0 ? (
                    <Empty>No merge requests on this milestone.</Empty>
                  ) : (
                    <div className="list rows">
                      {[...list]
                        .sort((a, b) => Number(a.state !== "opened") - Number(b.state !== "opened") || a.iid - b.iid)
                        .map((r) => (
                          <div className="item" key={r.id}>
                            <StateMark look={mrLook(r.state)} size={15} />
                            <span className="row-title grow">
                              <Link to={`${ctx.web}/-/merge_requests/${r.iid}`} className="ellipsis">
                                {r.title}
                              </Link>
                            </span>
                            <span className="faint small">!{r.iid}</span>
                          </div>
                        ))}
                    </div>
                  )
                }
              </Q>
            </section>
          )}
        </div>
      )}
    </Q>
  );
}

export function MilestoneForm({ ctx, id }: { ctx: Ctx; id?: number }) {
  const q = useQuery({ queryKey: ["milestone", ctx.p.id, id], queryFn: () => api.get<M>(`/projects/${ctx.p.id}/milestones/${id}`), enabled: id != null });
  if (id != null) return <Q q={q}>{(m) => <Form ctx={ctx} m={m} />}</Q>;
  return <Form ctx={ctx} />;
}

function Form({ ctx, m }: { ctx: Ctx; m?: M }) {
  const nav = useNavigate();
  const qc = useQueryClient();
  const [title, setTitle] = useState(m?.title ?? "");
  const [description, setDescription] = useState(m?.description ?? "");
  const [start, setStart] = useState(m?.start_date ?? "");
  const [due, setDue] = useState(m?.due_date ?? "");
  const save = async () => {
    const body = { title: title.trim(), description, start_date: start, due_date: due };
    const saved = m ? await api.put<M>(`/projects/${ctx.p.id}/milestones/${m.id}`, body) : await api.post<M>(`/projects/${ctx.p.id}/milestones`, body);
    qc.invalidateQueries({ queryKey: ["milestones", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["milestone", ctx.p.id, saved.id] });
    nav(`${ctx.web}/-/milestones/${saved.id}`);
  };
  return (
    <CreatePage
      title={m ? `Edit ${m.title}` : "New milestone"}
      sub={!m && "A goal, its date, and what it takes to reach it."}
      action={m ? "Save changes" : "Create milestone"}
      ready={!!title.trim()}
      submit={save}
      back={m ? `${ctx.web}/-/milestones/${m.id}` : `${ctx.web}/-/milestones`}
      side={
        <>
          <Choice label="Start date">
            <DateField label="Start date" value={start} onChange={setStart} />
          </Choice>
          <Choice label="Due date">
            <DateField label="Due date" value={due} onChange={setDue} />
          </Choice>
        </>
      }
    >
      <Field label="Title">
        <input className="create-name" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} placeholder="v1.0" />
      </Field>
      <MarkdownField projectId={ctx.p.id} rows={10} value={description} onChange={setDescription} />
    </CreatePage>
  );
}

/** Sidebar fact: the milestone, editable by those who may set labels. */
export function MilestoneFact({ ctx, current, title, canEdit, onChange }: { ctx: Ctx; current?: number | null; title?: string | null; canEdit: boolean; onChange: (id: number) => void }) {
  const list = useMilestones(ctx.p.id, "active");
  const options = [{ value: "0", label: "No milestone" }, ...(list.data ?? []).map((m) => ({ value: String(m.id), label: m.title }))];
  if (current && title && !options.some((o) => o.value === String(current))) options.push({ value: String(current), label: title });
  return (
    <div className="fact">
      <span className="fact-label">Milestone</span>
      <div className="fact-value column">
        {canEdit ? (
          <Select label="Milestone" value={String(current ?? 0)} onChange={(v) => onChange(Number(v))} options={options} />
        ) : current && title ? (
          <Link to={`${ctx.web}/-/milestones/${current}`}>
            <MilestoneIcon size={13} /> {title}
          </Link>
        ) : (
          <span className="muted">None</span>
        )}
      </div>
    </div>
  );
}

/** Sidebar fact: an issue's due date. */
export function DueDateFact({ value, open, canEdit, onChange }: { value?: string | null; open: boolean; canEdit: boolean; onChange: (d: string) => void }) {
  return (
    <div className="fact">
      <span className="fact-label">Due date</span>
      <div className="fact-value column">
        {canEdit ? (
          <>
            <DateField label="Due date" value={value ?? ""} onChange={onChange} />
            {/* past, and still open: said in red, as the list does */}
            {open && value && overdue(value) && <span className="error-text small">{dueIn(value)}</span>}
          </>
        ) : value ? (
          <span className={open && overdue(value) ? "error-text" : undefined}>
            <CalendarDays size={13} /> {day(value)}
          </span>
        ) : (
          <span className="muted">None</span>
        )}
      </div>
    </div>
  );
}
