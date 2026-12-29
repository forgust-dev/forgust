import { useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient, keepPreviousData } from "../../api/query";
import { CalendarClock, CalendarDays, CheckCircle2, CircleDot, GitMerge, Milestone as MilestoneIcon, Plus, RotateCcw } from "lucide-react";
import { api, qs, type S } from "../../api/client";
import { day, listed } from "../../words";
import { closable, daysUntil, localIso, nextDue } from "../../dates";
import { ConfidentialMark, Empty, Field, FilterTabs, ListHead, Q, StateBadge, useNamed, useListed } from "../../components/ui";
import { DecideCard, Ring, type DecideRow } from "../../components/decide";
import { Select } from "../../components/controls";
import { Choice, CreatePage, MarkdownField } from "../../components/Create";
import { DateField } from "../../components/DateField";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import type { Ctx } from "./Project";
import { Markdown } from "../../components/Markdown";
import { StateMark, StateOf, issueLook, mrLook } from "../../components/states";
import { DetailHead } from "../../components/DetailHead";
import { usePageTitle } from "../../shell/title";

type M = S["Milestone"];

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "milestones");

/** `later`: what a list still closed offers, which its page does not wait for. */
export function useMilestones(projectId: number, state: "active" | "closed" | "all" = "active", { later = false } = {}) {
  return useQuery({ queryKey: ["milestones", projectId, state], queryFn: () => api.get<M[]>(`/projects/${projectId}/milestones${qs({ state })}`), placeholderData: keepPreviousData, meta: { later } });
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
  const title = [issues > 0 && say("issues_closed", { done: m.closed_issues, count: issues }), mrs > 0 && say("mrs_merged", { done: m.merged_merge_requests, count: mrs })].filter(Boolean).join(", ");
  return { done: m.closed_issues + m.merged_merge_requests, total: issues + mrs, title: title || say("empty") };
}

/** What is still open in a milestone. */
const leftOf = (m: M) => m.open_issues + m.open_merge_requests;

/** Nothing left in it, and something done or its date past: it can be closed, it is not late. */
export const canClose = (m: M) => m.state === "active" && closable(m.due_date, leftOf(m), m.closed_issues + m.merged_merge_requests);

function dueIn(d: string) {
  const n = daysUntil(d);
  if (n < 0) return say("late_by", { count: -n });
  if (n === 0) return say("due_today");
  if (n === 1) return say("due_tomorrow");
  return say("due_in", { count: n });
}

/** What is left in a milestone, in words. */
function leftText(m: M) {
  return listed([m.open_issues > 0 && say("issues", { count: m.open_issues }), m.open_merge_requests > 0 && say("mrs", { count: m.open_merge_requests })].filter((x) => x !== false));
}

/** The open milestone due first that still has work in it (late ones too): what it still needs;
 *  when nothing is left in it, closing it. */
function NextMilestone({ ctx, m, onClose }: { ctx: Ctx; m: M; onClose: () => void }) {
  const { t } = useTranslation("milestones");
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
      label={t("next.label", { title: m.title })}
      eyebrow={
        close && p.done > 0 ? (
          <>
            <CheckCircle2 size={14} aria-hidden /> {t("next.done")}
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
      sub={left > 0 ? t("left", { what: leftText(m) }) : t(p.done > 0 ? "next.done_close" : "next.empty_close")}
      actions={
        close ? (
          ctx.p.can_push && (
            <button type="button" className="btn run" onClick={onClose}>
              {t("next.close", { title: m.title })}
            </button>
          )
        ) : (
          <Link className="btn run" to={`${ctx.web}/-/milestones/${m.id}`}>
            {t("next.open", { title: m.title })}
          </Link>
        )
      }
      rowsTitle={rows.length > 0 ? t("next.still") : undefined}
      rows={rows}
      foot={left > rows.length && rows.length > 0 ? t("next.more", { count: left - rows.length }) : undefined}
    />
  );
}

function Progress({ m }: { m: M }) {
  const { t } = useTranslation("milestones");
  const { done, total, title } = progressOf(m);
  // an empty one has no progress to draw
  if (total === 0)
    return (
      <div className="ms-progress">
        <span className="small faint nowrap">{t("empty")}</span>
      </div>
    );
  const pct = Math.round((done / total) * 100);
  return (
    <div className="ms-progress" title={title}>
      <div className="ms-bar" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label={t("progress", { title: m.title })}>
        <span style={{ width: `${pct}%` }} />
      </div>
      <span className="small muted nowrap ms-pct">{t("complete", { pct })}</span>
    </div>
  );
}

function Dates({ m }: { m: M }) {
  const { t } = useTranslation("milestones");
  if (!m.start_date && !m.due_date) return <span className="faint">{t("no_dates")}</span>;
  // late: open, past its date, with work left (with none left, it can be closed)
  const late = m.state === "active" && overdue(m.due_date) && leftOf(m) > 0;
  return (
    <span className={late ? "error-text" : undefined}>
      {m.start_date && day(m.start_date)}
      {m.start_date && m.due_date && " – "}
      {m.due_date && (m.start_date ? day(m.due_date) : t("due", { date: day(m.due_date) }))}
      {late && ` ${t("late")}`}
      {canClose(m) && <span className="muted"> · {t("closable")}</span>}
    </span>
  );
}

/** The active milestone due first with work left in it (`nextDue`); none without dates. */
export const nextMilestone = (list: M[]) => nextDue(list.filter((m) => m.state === "active"), leftOf);

export function MilestonesPage({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("milestones");
  const [params, setParams] = useSearchParams();
  const state = (params.get("state") as "active" | "closed" | "all") || "active";
  const q = useMilestones(ctx.p.id, state);
  const shown = useListed(q, state);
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
      toast.ok(t("closed_done", { title: m.title }));
    } catch (e) {
      toast.error(e);
    }
  };
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("title"));
  const newMilestone = ctx.p.can_push && (
    <Link className="btn primary" to={`${ctx.web}/-/milestones/new`}>
      <Plus size={14} /> {t("new")}
    </Link>
  );
  return (
    <div className="stack list-page">
      <ListHead title={t("title")} sub={t("sub")}>
        {!named && newMilestone}
      </ListHead>
      {next && <NextMilestone ctx={ctx} m={next} onClose={() => close(next)} />}
      <div className="list-toolbar plain">
        <FilterTabs
          label={t("state")}
          value={state}
          onChange={(v) => setParams(v === "active" ? {} : { state: v }, { replace: true })}
          options={[
            { value: "active", label: t("tabs.open") },
            { value: "closed", label: t("tabs.closed") },
            { value: "all", label: t("tabs.all") },
          ]}
        />
        {named && newMilestone && <div className="toolbar-end">{newMilestone}</div>}
      </div>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>{t(shown === "active" ? "none_open" : "none")}</Empty>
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
                          {t("closed")}
                        </StateBadge>
                      )}
                    </div>
                    <div className="row-meta">
                      <Dates m={m} />
                      <span>
                        {t("issues", { count: m.open_issues + m.closed_issues })} · {t("mrs", { count: m.open_merge_requests + m.merged_merge_requests })}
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
  const { t } = useTranslation("milestones");
  if (m.state !== "active") return null;
  const left = m.open_issues + m.open_merge_requests;
  const p = progressOf(m);
  if (complete(m)) {
    return (
      <DecideCard
        label={t("next.done")}
        eyebrow={
          <>
            <CheckCircle2 size={14} aria-hidden /> {t("next.done")}
          </>
        }
        ring={<Ring done={p.done} total={p.total} title={p.title} />}
        title={t("decide.complete", { title: m.title })}
        sub={`${[m.closed_issues > 0 && t("decide.issues_closed", { count: m.closed_issues }), m.merged_merge_requests > 0 && t("decide.mrs_merged", { count: m.merged_merge_requests })].filter(Boolean).join(", ")}.`}
        actions={
          ctx.p.can_push && (
            <button type="button" className="btn run" onClick={onClose}>
              {t("close")}
            </button>
          )
        }
      />
    );
  }
  if (m.due_date && overdue(m.due_date) && left > 0) {
    return (
      <DecideCard
        label={t("decide.late")}
        late
        eyebrow={
          <>
            <CalendarClock size={14} aria-hidden /> {dueIn(m.due_date)}
          </>
        }
        ring={<Ring done={p.done} total={p.total} title={p.title} />}
        title={t("left", { what: leftText(m) })}
        sub={t("decide.late_text", { title: m.title, date: day(m.due_date) })}
        actions={
          ctx.p.can_push && (
            <Link className="btn run" to={`${ctx.web}/-/milestones/${m.id}/edit`}>
              {t("decide.change")}
            </Link>
          )
        }
      />
    );
  }
  return null;
}

export function MilestonePage({ ctx, id }: { ctx: Ctx; id: number }) {
  const { t } = useTranslation(["milestones", "common"]);
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const path = `/projects/${ctx.p.id}/milestones/${id}`;
  const q = useQuery({ queryKey: ["milestone", ctx.p.id, id], queryFn: () => api.get<S["MilestoneDetail"]>(path) });
  usePageTitle(q.data && t("page_title", { title: q.data.title }));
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
      title: t("delete_title", { title: m.title }),
      body: t("delete_body"),
      action: t("delete"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(path);
      qc.invalidateQueries({ queryKey: ["milestones", ctx.p.id] });
      toast.ok(t("deleted", { title: m.title }));
      nav(`${ctx.web}/-/milestones`);
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <Q q={q}>
      {(m) => (
        <div className="stack list-page">
          <DetailHead
            state={
              <>
                <StateOf look={issueLook(m.state === "closed" ? "closed" : "opened")} />
                <Dates m={m} />
              </>
            }
            title={m.title}
            words={
              // once everything is done, closing it is the card's action
              ctx.p.can_push &&
              !complete(m) && (
                <button className="btn" onClick={() => setState(m.state === "active" ? "closed" : "active")}>
                  {m.state === "active" ? <CheckCircle2 size={14} /> : <RotateCcw size={14} />}
                  {t(m.state === "active" ? "close" : "reopen")}
                </button>
              )
            }
            edit={ctx.p.can_push && { label: t("edit_named", { title: m.title }), title: t("common:actions.edit"), to: `${ctx.web}/-/milestones/${m.id}/edit` }}
            remove={ctx.p.can_push && { label: t("delete_named", { title: m.title }), title: t("common:actions.delete"), onClick: () => remove(m) }}
          />
          <MilestoneDecision ctx={ctx} m={m} onClose={() => setState("closed")} />
          <Progress m={m} />
          {m.description && <Markdown className="markdown" html={m.description_html} />}
          <section className="stack" style={{ gap: 8 }} aria-label={t("issues_title")}>
            <h2 className="section-title">
              {t("issues_title")} <span className="section-count">{m.open_issues + m.closed_issues}</span>
            </h2>
            <Q q={issues}>
              {(d) =>
                d.issues.length === 0 ? (
                  <Empty>{t("no_issues")}</Empty>
                ) : (
                  <div className="list rows">
                    {/* the open ones first, as what is left is read first */}
                    {[...d.issues]
                      .sort((a, b) => Number(a.state === "closed") - Number(b.state === "closed") || a.iid - b.iid)
                      .map((i) => (
                        <div className="item whole-title" key={i.id}>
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
            <section className="stack" style={{ gap: 8 }} aria-label={t("mrs_title")}>
              <h2 className="section-title">
                {t("mrs_title")} <span className="section-count">{m.open_merge_requests + m.merged_merge_requests}</span>
              </h2>
              <Q q={mrs}>
                {(list) =>
                  list.length === 0 ? (
                    <Empty>{t("no_mrs")}</Empty>
                  ) : (
                    <div className="list rows">
                      {[...list]
                        .sort((a, b) => Number(a.state !== "opened") - Number(b.state !== "opened") || a.iid - b.iid)
                        .map((r) => (
                          <div className="item whole-title" key={r.id}>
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
  const { t } = useTranslation("milestones");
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
      title={m ? t("form.edit", { title: m.title }) : t("new")}
      sub={!m && t("form.sub")}
      action={t(m ? "form.save" : "form.create")}
      ready={!!title.trim()}
      submit={save}
      back={m ? `${ctx.web}/-/milestones/${m.id}` : `${ctx.web}/-/milestones`}
      side={
        <>
          <Choice label={t("start_date")}>
            <DateField label={t("start_date")} value={start} onChange={setStart} />
          </Choice>
          <Choice label={t("due_date")}>
            <DateField label={t("due_date")} value={due} onChange={setDue} />
          </Choice>
        </>
      }
    >
      <Field label={t("form.title")}>
        <input className="create-name" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t("form.title_example")} />
      </Field>
      <MarkdownField projectId={ctx.p.id} rows={10} value={description} onChange={setDescription} />
    </CreatePage>
  );
}

/** Sidebar fact: the milestone, editable by those who may set labels. */
export function MilestoneFact({ ctx, current, title, canEdit, onChange }: { ctx: Ctx; current?: number | null; title?: string | null; canEdit: boolean; onChange: (id: number) => void }) {
  const { t } = useTranslation("milestones");
  const list = useMilestones(ctx.p.id, "active", { later: true });
  const options = [{ value: "0", label: t("fact.no_milestone") }, ...(list.data ?? []).map((m) => ({ value: String(m.id), label: m.title }))];
  if (current && title && !options.some((o) => o.value === String(current))) options.push({ value: String(current), label: title });
  return (
    <div className="fact">
      <span className="fact-label">{t("fact.label")}</span>
      <div className="fact-value column">
        {canEdit ? (
          <Select label={t("fact.label")} value={String(current ?? 0)} onChange={(v) => onChange(Number(v))} options={options} />
        ) : current && title ? (
          <Link to={`${ctx.web}/-/milestones/${current}`}>
            <MilestoneIcon size={13} /> {title}
          </Link>
        ) : (
          <span className="muted">{t("fact.none")}</span>
        )}
      </div>
    </div>
  );
}

/** Sidebar fact: an issue's due date. */
export function DueDateFact({ value, open, canEdit, onChange }: { value?: string | null; open: boolean; canEdit: boolean; onChange: (d: string) => void }) {
  const { t } = useTranslation("milestones");
  return (
    <div className="fact">
      <span className="fact-label">{t("due_date")}</span>
      <div className="fact-value column">
        {canEdit ? (
          <>
            <DateField label={t("due_date")} value={value ?? ""} onChange={onChange} />
            {/* past, and still open: said in red, as the list does */}
            {open && value && overdue(value) && <span className="error-text small">{dueIn(value)}</span>}
          </>
        ) : value ? (
          <span className={open && overdue(value) ? "error-text" : undefined}>
            <CalendarDays size={13} /> {day(value)}
          </span>
        ) : (
          <span className="muted">{t("fact.no_date")}</span>
        )}
      </div>
    </div>
  );
}
